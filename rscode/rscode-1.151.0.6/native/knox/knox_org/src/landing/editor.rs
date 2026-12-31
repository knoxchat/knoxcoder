// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The files of the user as the tree where changes land (`createIdeLander` of `ports.ts`).
//!
//! The text of an open document counts, also when it is not saved: a landing is merged onto it and written through the editor. Other files
//! are read and written on the disk, whole: the reads of the editor are for models, and cut a long file.

use crate::department::LOG;
use crate::ports::{NotWritten, OrgLander, QueueTree, VerifyPurpose, VerifyTarget, Writes, Written, WrittenFile, binary_token, is_binary_token};
use crate::trees::diff::exact_text;
use crate::trees::store::look;
use crate::trees::{Trees, make_room, place, set_executable};
use anyhow::{Context, Result};
use async_trait::async_trait;
use indexmap::IndexSet;
use knox_types::Ide;
use knox_types::checkpoint::LandingCheckpointRequest;
use knox_util::{atomic, crypto, uri};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::task::spawn_blocking;

const BOM: char = '\u{feff}';

pub struct EditorLander {
    pub editor: Arc<dyn Ide>,
    /// The root of the repo.
    pub workspace: PathBuf,
    /// Where the queue verifies.
    pub trees: Arc<Trees>,
}

/// The bytes of a file; `None` when it does not exist. Every other error is one: a file that cannot be read is not absent, and must not be
/// replaced.
fn read_bytes(workspace: &Path, path: &str) -> Result<Option<Vec<u8>>> {
    match fs::read(place(workspace, path)?) {
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(None),
        bytes => bytes.map(Some).with_context(|| format!("cannot read {path}")),
    }
}

/// Puts a file in the place of the old one, with its mode.
fn replace(at: &Path, bytes: &[u8]) -> Result<()> {
    make_room(at)?;
    let old = look(at)?;
    #[cfg(unix)]
    let mode = old.map(|old| std::os::unix::fs::PermissionsExt::mode(&old.permissions()) & 0o777);
    #[cfg(not(unix))]
    let mode = old.and(None);
    atomic::write_with_mode(at, bytes, mode)?;
    // The mask of the process has taken bits away.
    #[cfg(unix)]
    if let Some(mode) = mode {
        fs::set_permissions(at, std::os::unix::fs::PermissionsExt::from_mode(mode))?;
    }
    Ok(())
}

impl EditorLander {
    /// The text of a document that is open. A notebook has no text of its own there, only that of its cells.
    async fn open_text(&self, at: &Path) -> Result<Option<String>> {
        if at.extension().is_some_and(|end| end == "ipynb") { Ok(None) } else { self.editor.open_document_text(&uri::from_path(at)).await }
    }

    async fn write_file(&self, path: &str, bytes: Option<&[u8]>) -> Result<()> {
        let at = place(&self.workspace, path)?;
        let Some(bytes) = bytes else {
            let is_there = look(&at)?.is_some();
            return if is_there { self.editor.remove_file(&uri::from_path(&at)).await } else { Ok(()) };
        };
        if let Some(text) = exact_text(bytes)
            && self.open_text(&at).await?.is_some()
        {
            // The editor keeps the mark of the file itself.
            let is_marked = read_bytes(&self.workspace, path)?.is_some_and(|old| old.starts_with(BOM.to_string().as_bytes()));
            let text = if is_marked { text.strip_prefix(BOM).unwrap_or(text) } else { text };
            return self.editor.write_file(&uri::from_path(&at), text).await;
        }
        let bytes = bytes.to_vec();
        spawn_blocking(move || replace(&at, &bytes)).await?
    }

    async fn try_write(&self, writes: &Writes) -> Result<()> {
        for (path, bytes) in writes.files()? {
            self.write_file(path, bytes).await.with_context(|| path.to_string())?;
        }
        let set = |path: &str, is_exec: bool| set_executable(&place(&self.workspace, path)?, is_exec).with_context(|| path.to_string());
        for (index, (path, is_exec)) in writes.modes.iter().enumerate() {
            if let Err(error) = set(path, *is_exec) {
                // A restore looks at contents only.
                for (path, is_exec) in writes.modes.iter().take(index) {
                    set(path, !is_exec).ok();
                }
                return Err(error);
            }
        }
        Ok(())
    }

    async fn try_restore(&self, checkpoint_id: &str, files: &[WrittenFile]) -> Result<Option<String>> {
        let checkpoints = self.editor.checkpoints().context("this editor cannot restore landing checkpoints")?;
        let (mut own, mut foreign) = (Vec::new(), Vec::new());
        for file in files {
            let now = (self as &dyn OrgLander).read_as(&file.path, file.binary).await?;
            if file.is_own_write(now.as_deref()) {
                own.push(file);
            } else if now != file.before {
                foreign.push(file.path.as_str());
            }
        }
        let mut problems: Vec<String> = Vec::new();
        if !foreign.is_empty() {
            problems.push(format!("changed since and left alone: {}", foreign.join(", ")));
        }
        if own.is_empty() {
            return Ok(problems.pop());
        }
        let paths: Vec<String> = own.iter().map(|file| file.path.clone()).collect();
        let restored = checkpoints.restore_landing(&self.workspace.to_string_lossy(), checkpoint_id, &paths).await?;
        if !restored.success {
            problems.push(restored.message.unwrap_or_else(|| "the checkpoint was not restored".into()));
        }
        // The checkpoint has what was on the disk. Text that was not saved came with the landing.
        for file in own.iter().filter(|_| restored.success) {
            if let Some(before) = file.before.as_ref().filter(|before| !is_binary_token(before))
                && self.read(&file.path).await?.as_ref() != Some(before)
            {
                self.write_file(&file.path, Some(before.as_bytes())).await?;
            }
        }
        Ok(Some(problems.join("; ")).filter(|problems| !problems.is_empty()))
    }
}

#[async_trait]
impl OrgLander for EditorLander {
    async fn checkpoint(&self, description: &str, paths: &[String], tags: &[String]) -> Result<String, NotWritten> {
        let Some(checkpoints) = self.editor.checkpoints() else { return Err(NotWritten("this editor cannot take landing checkpoints".into())) };
        let unique = |texts: &[String]| texts.iter().cloned().collect::<IndexSet<_>>().into_iter().collect::<Vec<_>>();
        let request = LandingCheckpointRequest {
            root: self.workspace.to_string_lossy().into_owned(),
            description: description.into(),
            tags: std::iter::once("org".to_string()).chain(tags.iter().cloned()).collect(),
            paths: unique(paths),
        };
        let taken = checkpoints.create_landing(request).await.map_err(|error| NotWritten(format!("could not take a workspace checkpoint ({error:#})")))?;
        taken.id.filter(|id| !id.is_empty()).ok_or_else(|| NotWritten(taken.problem.unwrap_or_else(|| "could not take a workspace checkpoint".into())))
    }

    async fn read(&self, path: &str) -> Result<Option<String>> {
        let at = place(&self.workspace, path)?;
        let (workspace, name) = (self.workspace.clone(), path.to_string());
        let bytes = spawn_blocking(move || read_bytes(&workspace, &name)).await??;
        let unsaved = self.open_text(&at).await?;
        let Some(bytes) = bytes else { return Ok(unsaved) };
        let Some(text) = exact_text(&bytes) else { return Ok(Some(binary_token(&crypto::sha256_hex(&bytes)))) };
        let (mark, saved) = text.strip_prefix(BOM).map_or(("", text), |rest| ("\u{feff}", rest));
        Ok(Some(match unsaved {
            Some(unsaved) if unsaved != saved && unsaved != text => format!("{mark}{unsaved}"),
            _ => text.into(),
        }))
    }

    async fn write(&self, writes: &Writes) -> Written {
        self.try_write(writes).await.map_err(|error| NotWritten(format!("{error:#}")))
    }

    async fn queue_tree(&self, label: &str) -> Result<Arc<dyn QueueTree>> {
        self.trees.queue_tree(label).await
    }

    async fn restore(&self, checkpoint_id: &str, files: &[WrittenFile]) -> Written {
        match self.try_restore(checkpoint_id, files).await {
            Ok(None) => Ok(()),
            Ok(Some(problem)) => Err(NotWritten(problem)),
            Err(error) => Err(NotWritten(format!("{error:#}"))),
        }
    }

    async fn clean(&self, paths: &[String]) {
        for path in paths {
            if let Err(error) = place(&self.workspace, path).and_then(|at| Ok(atomic::remove_abandoned(&at)?)) {
                LOG.warn(format_args!("what an interrupted write of {path} left is not removed: {error:#}"));
            }
        }
    }

    fn target(&self) -> VerifyTarget {
        VerifyTarget { root: self.workspace.clone(), purpose: VerifyPurpose::Integrated, note: None }
    }
}

#[cfg(test)]
mod tests;
