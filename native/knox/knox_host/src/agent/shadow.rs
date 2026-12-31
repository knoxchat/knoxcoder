// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The preview of code from the chat (KN-343, `shadowWorkspace.ts`): the code goes to a copy in a temporary folder, the editor
//! compares it with the file, and nothing reaches the file before the user accepts it.

use super::{LOG, file_argument, private_folder};
use crate::editor::{Pick, PickItem};
use crate::{TEXTS, Window};
use anyhow::{Context, Result, bail};
use knox_config::policy::paths::{home_dir, is_outside_workspace, normalize};
use knox_types::ToastType;
use knox_util::{atomic, js, uri};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use tempfile::TempDir;
use tokio::sync::oneshot;

const ENABLED: &str = "knoxchat.enableShadowPreview";
const LARGE_FILES: &str = "knoxchat.shadowPreviewLargeFiles";
/// A file with more lines is only previewed when `LARGE_FILES` is on.
const MAX_LINES: usize = 4000;
const VISIBLE_CONTEXT: &str = "knox.shadowDiffVisible";

/// The copies that wait for the user. The folder is there while there are any, and goes with the window.
#[derive(Default)]
pub(crate) struct ShadowWorkspace(Mutex<Copies>);

#[derive(Default)]
struct Copies {
    folder: Option<TempDir>,
    /// How many copies the folder holds, with those that are decided and not yet gone.
    staged: usize,
    last_id: u64,
    waiting: Vec<Pending>,
}

struct Pending {
    id: u64,
    /// The URIs of the file and of its copy.
    file: String,
    copy: String,
    proposed: String,
    decide: oneshot::Sender<bool>,
}

/// The user's answer; an error when another preview of the file took the place of this one.
type Decision = oneshot::Receiver<bool>;

/// A copy until it is decided. Then its file goes, also when nobody waits for the decision any more.
struct Staged<'a> {
    shadow: &'a ShadowWorkspace,
    id: u64,
    copy: String,
    folder: PathBuf,
}

impl ShadowWorkspace {
    fn copies(&self) -> MutexGuard<'_, Copies> {
        self.0.lock().unwrap()
    }

    /// A place for the copy of `file`, at `path` in a folder of its own.
    fn stage(&self, file: &str, path: &Path, proposed: &str) -> Result<(Staged<'_>, Decision)> {
        let mut copies = self.copies();
        let root = match &copies.folder {
            Some(folder) => folder.path().to_owned(),
            None => copies.folder.insert(private_folder("knox-shadow-")?).path().to_owned(),
        };
        copies.staged += 1;
        copies.last_id += 1;
        let id = copies.last_id;
        let folder = root.join(id.to_string());
        let copy = uri::editor_uri(&folder.join(path));
        // The one that waited hears that nobody decides about it.
        copies.waiting.retain(|other| other.file != file);
        let (decide, decision) = oneshot::channel();
        copies.waiting.push(Pending { id, file: file.into(), copy: copy.clone(), proposed: proposed.into(), decide });
        Ok((Staged { shadow: self, id, copy, folder }, decision))
    }

    fn is_empty(&self) -> bool {
        self.copies().waiting.is_empty()
    }

    fn decide(&self, id: u64, accept: bool) -> bool {
        let mut copies = self.copies();
        let Some(at) = copies.waiting.iter().position(|copy| copy.id == id) else { return false };
        copies.waiting.remove(at).decide.send(accept).is_ok()
    }

    /// Writes a copy as it was proposed, because it can be edited, and only what was proposed is applied. The file and its copy;
    /// `None` when it is decided. The lock keeps its folder there.
    fn restore(&self, id: u64) -> Result<Option<(String, String)>> {
        let copies = self.copies();
        let Some(copy) = copies.waiting.iter().find(|copy| copy.id == id) else { return Ok(None) };
        std::fs::write(uri::to_path(&copy.copy), &*copy.proposed).context("the copy cannot be written")?;
        Ok(Some((copy.file.clone(), copy.copy.clone())))
    }

    /// The copy whose file or copy is `uri`.
    fn find(&self, uri: &str) -> Option<u64> {
        self.copies().waiting.iter().find(|copy| copy.file == uri || copy.copy == uri).map(|copy| copy.id)
    }
}

impl Drop for Staged<'_> {
    fn drop(&mut self) {
        let mut copies = self.shadow.copies();
        copies.waiting.retain(|copy| copy.id != self.id);
        if let Err(error) = atomic::remove_folder(&self.folder)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            LOG.warn(format!("The copy of a preview stays: {error}"));
        }
        copies.staged -= 1;
        if copies.staged == 0 {
            copies.folder = None;
        }
    }
}

async fn write(copy: &str, proposed: &str) -> Result<()> {
    let path = uri::to_path(copy);
    let failed = || format!("cannot write {}", path.display());
    if let Some(folder) = path.parent() {
        tokio::fs::create_dir_all(folder).await.with_context(failed)?;
    }
    tokio::fs::write(&path, proposed).await.with_context(failed)
}

/// `UriComponents`.
pub(crate) fn components(uri: &str) -> Value {
    let (scheme, rest) = uri.split_once(':').unwrap_or(("file", uri));
    let (authority, path) = match rest.strip_prefix("//") {
        Some(rest) => rest.split_at(rest.find('/').unwrap_or(rest.len())),
        None => ("", rest),
    };
    let path = js::decode_uri_component(path).unwrap_or_else(|| path.into());
    json!({ "scheme": scheme, "authority": authority, "path": path, "query": "", "fragment": "" })
}

/// Whether a preview says more than the file itself. New and empty files get the code at once.
fn is_worth_a_preview(before: &str, proposed: &str, large_files: bool) -> bool {
    !js::trim(before).is_empty() && before != proposed && (large_files || before.split('\n').count() <= MAX_LINES)
}

/// Where the copy of a file goes: its path in the workspace, so that its tab reads like the one of the file.
fn copy_path(file: &str, folders: &[PathBuf]) -> Result<PathBuf> {
    let name = || PathBuf::from(uri::basename(file));
    if !file.starts_with("file:") {
        return Ok(name());
    }
    let path = PathBuf::from(normalize(&uri::to_path(file).to_string_lossy()));
    let dirs: Vec<String> = folders.iter().map(|folder| folder.to_string_lossy().into_owned()).collect();
    if is_outside_workspace(&path.to_string_lossy(), &dirs, &home_dir()) {
        bail!(TEXTS.t_with("agent.shadow.outsideWorkspace", &[("file", &uri::basename(file))]));
    }
    Ok(folders.iter().find_map(|folder| path.strip_prefix(folder).ok()).map_or_else(name, Path::to_owned))
}

impl Window {
    /// Shows `proposed` beside the open file `file` when the user wants to see code before it is applied. False when it shall not
    /// be applied.
    pub(crate) async fn preview(&self, file: &str, before: &str, proposed: &str) -> Result<bool> {
        let is_on = |setting| self.editor.setting(setting) == true;
        if !is_on(ENABLED) || !is_worth_a_preview(before, proposed, is_on(LARGE_FILES)) {
            return Ok(true);
        }
        let file = &self.uri_of(file).await?;
        let path = copy_path(file, &self.editor.workspace_folders().await?)?;
        let (staged, decision) = self.agent.shadow.stage(file, &path, proposed)?;
        write(&staged.copy, proposed).await?;
        self.show_staged(file, &staged.copy).await;
        self.set_context(VISIBLE_CONTEXT, true).await;

        let decided = tokio::select! {
            decided = decision => decided.ok(),
            accepted = self.ask_to_accept(file) => Some(accepted),
        };
        // The file opens in its place when it is accepted.
        if let Err(error) = self.editor.close_comparison(&staged.copy).await {
            LOG.warn(format!("The comparison stays open: {error:#}"));
        }
        drop(staged);
        self.set_context(VISIBLE_CONTEXT, !self.agent.shadow.is_empty()).await;
        if decided == Some(false) {
            let message = TEXTS.t_with("agent.shadow.changesRejected", &[("file", &uri::basename(file))]);
            self.show(ToastType::Info, message).await?;
        }
        Ok(decided == Some(true))
    }

    /// The question beside the comparison. One that is closed rejects, so that the chat does not wait for ever.
    async fn ask_to_accept(&self, file: &str) -> bool {
        let question = TEXTS.t_with("agent.shadow.previewPrompt", &[("file", &uri::basename(file))]);
        let buttons = [TEXTS.t("agent.shadow.accept"), TEXTS.t("agent.shadow.reject")];
        self.editor.notify(ToastType::Info, &question, &buttons).await.ok().flatten().as_ref() == Some(&buttons[0])
    }

    /// The file on the left, with its unsaved text, and the copy on the right. The user can still decide when this fails.
    async fn show_staged(&self, file: &str, copy: &str) {
        let title = TEXTS.t_with("agent.shadow.diffTitle", &[("file", &uri::basename(file))]);
        if let Err(error) = self.editor.run_command("_workbench.diff", vec![components(file), components(copy), json!(title)]).await {
            let message = TEXTS.t_with("agent.shadow.errorDiffView", &[("message", &format!("{error:#}"))]);
            self.reported(self.show_error(message).await).await;
        }
    }

    /// The preview that a command is for: the one of its argument, else of the active editor, the only one, or one the user picks.
    async fn preview_of(&self, argument: Option<&Value>) -> Result<Option<u64>> {
        let shadow = &self.agent.shadow;
        if let Some(file) = file_argument(argument, "uri") {
            let file = self.uri_of(&file).await?;
            let found = shadow.find(&file);
            if found.is_none() {
                let message = TEXTS.t_with("agent.shadow.noPendingChanges", &[("file", &uri::basename(&file))]);
                self.show(ToastType::Warning, message).await?;
            }
            return Ok(found);
        }
        if let Some(active) = self.editor.active_file().await?
            && let Some(id) = shadow.find(&active.path)
        {
            return Ok(Some(id));
        }
        let waiting: Vec<(u64, String)> = shadow.copies().waiting.iter().map(|copy| (copy.id, copy.file.clone())).collect();
        match waiting[..] {
            [] => self.show(ToastType::Warning, TEXTS.t("agent.shadow.noPendingAny")).await.map(|()| None),
            [(id, _)] => Ok(Some(id)),
            _ => {
                let item = |(_, file): &(u64, String)| PickItem::new(uri::basename(file)).description(uri::to_path(file).to_string_lossy());
                let pick = Pick { title: None, placeholder: TEXTS.t("agent.shadow.pickPending"), items: waiting.iter().map(item).collect() };
                Ok(self.editor.pick(pick).await?.and_then(|index| waiting.get(index)).map(|(id, _)| *id))
            }
        }
    }

    async fn decide(&self, args: &[Value], accept: bool) -> Result<Value> {
        let preview = self.preview_of(args.first()).await?;
        Ok(json!(preview.is_some_and(|id| self.agent.shadow.decide(id, accept))))
    }
}

pub(crate) async fn accept(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    window.decide(&args, true).await
}

pub(crate) async fn reject(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    window.decide(&args, false).await
}

/// Accepts the file of the argument, or all of them.
pub(crate) async fn apply(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    let shadow = &window.agent.shadow;
    let waiting: Vec<u64> = shadow.copies().waiting.iter().map(|copy| copy.id).collect();
    if file_argument(args.first(), "uri").is_some() || waiting.len() < 2 {
        return window.decide(&args, true).await;
    }
    Ok(json!(waiting.into_iter().filter(|id| shadow.decide(*id, true)).count()))
}

/// Opens the comparison again.
pub(crate) async fn show(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    if let Some(id) = window.preview_of(args.first()).await?
        && let Some((file, copy)) = window.agent.shadow.restore(id)?
    {
        window.show_staged(&file, &copy).await;
    }
    Ok(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_preview_is_for_a_change_of_a_text_that_is_not_huge() {
        let lines = |count: usize| vec!["line"; count].join("\n");
        let more = |text: &str| format!("{text}\n// patched");
        let (at_limit, over) = (lines(4000), lines(4001));
        for (before, proposed, large_files, expected) in [
            ("old", "new", false, true),
            ("   ", "b", false, false),
            ("same", "same", false, false),
            (&at_limit, &more(&at_limit), false, true),
            (&over, &more(&over), false, false),
            (&over, &more(&over), true, true),
        ] {
            assert_eq!(is_worth_a_preview(before, proposed, large_files), expected, "{} lines", before.lines().count());
        }
    }

    #[test]
    fn components_are_a_uri_in_parts() {
        let parts = |scheme: &str, authority: &str, path: &str| json!({ "scheme": scheme, "authority": authority, "path": path, "query": "", "fragment": "" });
        for (uri, expected) in [
            ("file:///w/a%20b.ts", parts("file", "", "/w/a b.ts")),
            ("untitled:Untitled-1", parts("untitled", "", "Untitled-1")),
            ("vscode-remote://ssh/w/a.ts", parts("vscode-remote", "ssh", "/w/a.ts")),
        ] {
            assert_eq!(components(uri), expected);
        }
    }

    #[test]
    fn a_copy_keeps_its_path_in_the_workspace() {
        let folders = [PathBuf::from("/tmp/knox-fixture/ws"), PathBuf::from("/tmp/knox-fixture/lib")];
        let path = |file: &str, folders: &[PathBuf]| copy_path(file, folders).ok();
        assert_eq!(path("file:///tmp/knox-fixture/ws/src/a.ts", &folders), Some("src/a.ts".into()));
        assert_eq!(path("file:///tmp/knox-fixture/lib/b.ts", &folders), Some("b.ts".into()));
        assert_eq!(path("file:///tmp/knox-fixture/ws/../other/x.ts", &folders), None);
        assert_eq!(path("file:///tmp/knox-fixture/other/x.ts", &[]), Some("x.ts".into()), "a window without a folder");
    }
}
