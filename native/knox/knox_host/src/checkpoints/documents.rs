// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Files at a checkpoint as read-only documents, alone and in the diff editor (`openFileDiff.ts`, and the content provider
//! of `CheckpointTreeProvider.ts`).
//!
//! A document is found by its URI, `knox-checkpoint:/<checkpoint>/<path>?left`. 2.x had the texts in memory, so a tab that
//! came back with the window was empty; here the store is asked.

use super::{Checkpoints, LOG};
use crate::Window;
use crate::editor::{ShowDiff, ShowDocument};
use anyhow::Result;
use knox_checkpoints::engine::diff::{Diff, FileDiff, FileText, Status};
use knox_checkpoints::{TEXTS, sandbox};
use knox_types::ToastType;
use knox_util::{js, uri};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

pub const SCHEME: &str = "knox-checkpoint";
/// The id in place of a checkpoint for the side of a diff that has nothing.
const EMPTY: &str = "empty";
const WORKSPACE: &str = "workspace";
/// How long a tab that comes back with the window waits for the stores.
const PATIENCE: Duration = Duration::from_secs(20);

const NO_SNAPSHOTS: &str = "checkpoint.diff.noSnapshots";
const NO_ORIGINAL: &str = "checkpoint.diff.noOriginalContent";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Left,
    Right,
}

fn uri_of(side: Side, checkpoint: &str, path: &str) -> String {
    let path = format!("/{}/{}", js::encode_uri_component(checkpoint), path.replace('\\', "/"));
    let file = uri::editor_uri(Path::new(&path));
    let side = if side == Side::Left { "left" } else { "right" };
    format!("{SCHEME}:{}?{side}", file.trim_start_matches("file://"))
}

/// The checkpoint and the path that a URI names.
fn parse(uri: &str) -> Option<(String, String)> {
    let path = uri.strip_prefix(SCHEME)?.strip_prefix(':')?;
    let path = path.split_once('?').map_or(path, |(path, _)| path);
    let path = js::decode_uri_component(path)?;
    let (checkpoint, path) = path.trim_start_matches('/').split_once('/')?;
    Some((js::decode_uri_component(checkpoint)?, path.to_owned()))
}

/// The two sides of a changed file. Of the workspace it is the file itself, which can be edited.
fn sides(diff: &Diff, file: &FileDiff, root: Option<&str>) -> ShowDiff {
    let old = diff.old_checkpoint.as_ref();
    // A renamed file is found under the name that it had.
    let left = uri_of(Side::Left, old.map_or(EMPTY, |old| &old.id), file.old_path.as_ref().unwrap_or(&file.path));
    let live = root.filter(|_| diff.new_checkpoint.id == WORKSPACE && file.status != Status::Deleted);
    let live = live.and_then(|root| sandbox::resolve(Path::new(root), &file.path).ok());
    let right = live.map_or_else(|| uri_of(Side::Right, &diff.new_checkpoint.id, &file.path), |path| uri::editor_uri(&path));
    let title = format!("{} ({} ↔ {})", file.path, old.map_or("checkpoint", |old| &old.description), diff.new_checkpoint.description);
    ShowDiff { left, right, title }
}

/// What to compare a checkpoint with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Against {
    Previous,
    Checkpoint(String),
    Workspace,
}

impl Checkpoints {
    /// The text of a document of [`SCHEME`]; an unknown one is empty.
    pub(super) async fn text(&self, uri: &str) -> Result<String> {
        let Some((checkpoint, path)) = parse(uri).filter(|(id, _)| id != EMPTY && id != WORKSPACE) else { return Ok(String::new()) };
        drop(tokio::time::timeout(PATIENCE, self.opened()).await);
        if self.manager.active().is_none() {
            return Ok(String::new());
        }
        Ok(match self.manager.read_at(&checkpoint, move |engine, id| engine.file_at(id, &path)).await? {
            FileText::Text(text) => text,
            FileText::NoCheckpoint | FileText::Missing | FileText::Binary => String::new(),
        })
    }

    /// A file of the active folder.
    pub(super) fn workspace_file(&self, path: &str) -> Option<PathBuf> {
        sandbox::resolve(Path::new(&self.manager.active()?.engine.root), path).ok()
    }
}

impl Window {
    async fn warn(&self, key: &str) -> Result<()> {
        self.editor.notify(ToastType::Warning, &TEXTS.t(key), &[]).await.map(drop)
    }

    /// Opens a file of a checkpoint in the diff editor, beside the graph.
    pub(crate) async fn show_checkpoint_diff(self: &Arc<Self>, id: &str, path: &str, against: Against) -> Result<()> {
        let manager = &self.checkpoints.manager;
        let diff = match against {
            Against::Previous => manager.diff(id, None).await,
            Against::Checkpoint(other) => manager.diff(id, Some(other)).await,
            Against::Workspace => manager.diff_with_workspace(id).await,
        };
        let diff = match diff {
            Ok(diff) => diff,
            Err(error) => {
                LOG.error(format!("Cannot compare the file: {error:#}"));
                return self.warn(NO_SNAPSHOTS).await;
            }
        };
        let file = match Diff::file(diff.as_ref(), path) {
            Ok(file) => file,
            Err(problem) => return self.editor.notify(ToastType::Warning, &problem, &[]).await.map(drop),
        };
        let root = manager.folder_of(id).map(|folder| folder.engine.root.clone());
        let Some(shown) = diff.as_ref().map(|diff| sides(diff, file, root.as_deref())) else { return Ok(()) };
        self.editor.show_diff(shown).await
    }

    /// Opens the text of a file at a checkpoint, beside the graph.
    pub(crate) async fn show_checkpoint_file(&self, id: &str, path: &str) -> Result<()> {
        let wanted = path.to_owned();
        let file = self.checkpoints.manager.read_at(id, move |engine, id| engine.file_at(id, &wanted)).await;
        let problem = match file {
            Ok(FileText::Text(_)) => {
                let path = path.replace('\\', "/");
                let uri = uri_of(Side::Right, id, path.strip_prefix("./").unwrap_or(&path));
                return self.editor.show_document(ShowDocument { uri, beside: true, preview: Some(true), ..ShowDocument::default() }).await;
            }
            Ok(FileText::Missing) => NO_ORIGINAL,
            Ok(FileText::Binary) => "checkpoint.graph.binaryFile",
            Ok(FileText::NoCheckpoint) => NO_SNAPSHOTS,
            Err(error) => {
                LOG.error(format!("Cannot read the file at the checkpoint: {error:#}"));
                NO_SNAPSHOTS
            }
        };
        self.warn(problem).await
    }

    /// Opens the file as it is now, beside the graph.
    pub(crate) async fn show_working_file(&self, path: &str) -> Result<()> {
        let Some(file) = self.checkpoints.workspace_file(path) else { return self.warn(NO_ORIGINAL).await };
        let request = ShowDocument { uri: uri::editor_uri(&file), beside: true, preview: Some(true), ..ShowDocument::default() };
        if let Err(error) = self.editor.show_document(request).await {
            LOG.error(format!("Cannot open {}: {error:#}", file.display()));
            return self.warn(NO_ORIGINAL).await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_types::checkpoint::CheckpointRef;

    fn diff(old: Option<&str>, new: &str, file: FileDiff) -> Diff {
        let named = |id: &str| CheckpointRef { id: id.into(), description: format!("about {id}"), created: String::new() };
        Diff { old_checkpoint: old.map(named), new_checkpoint: named(new), files: vec![file] }
    }

    fn changed(path: &str, status: Status) -> FileDiff {
        FileDiff { path: path.into(), status, old_path: None, old_content: None, new_content: None, old_encoding: None, new_encoding: None }
    }

    #[test]
    fn uris_are_those_of_2x_and_name_a_file_at_a_checkpoint() {
        let uri = uri_of(Side::Left, "cp_1", "src\\a b+(ü).rs");
        assert_eq!(uri, "knox-checkpoint:/cp_1/src/a%20b%2B%28%C3%BC%29.rs?left");
        assert_eq!(parse(&uri), Some(("cp_1".into(), "src/a b+(ü).rs".into())));
        // How the workbench and `vscode.Uri.toString(true)` write it.
        assert_eq!(parse("knox-checkpoint:/cp_1/a b.rs?right"), Some(("cp_1".into(), "a b.rs".into())));
        assert_eq!((parse("knox-checkpoint:/cp_1"), parse("file:///cp_1/a")), (None, None));
        let odd = uri_of(Side::Right, "a/b%", "x");
        assert_eq!(parse(&odd), Some(("a/b%".into(), "x".into())));
    }

    #[test]
    fn the_workspace_side_is_the_file_itself() {
        let root = Some("/tmp/knox-fixture");
        let shown = |diff: &Diff| sides(diff, &diff.files[0], root);
        let live = shown(&diff(Some("cp_1"), WORKSPACE, changed("src/a.ts", Status::Modified)));
        assert_eq!((live.right.as_str(), live.title.as_str()), ("file:///tmp/knox-fixture/src/a.ts", "src/a.ts (about cp_1 ↔ about workspace)"));
        let gone = shown(&diff(Some("cp_1"), WORKSPACE, changed("a.ts", Status::Deleted)));
        assert_eq!((gone.left.as_str(), gone.right.as_str()), ("knox-checkpoint:/cp_1/a.ts?left", "knox-checkpoint:/workspace/a.ts?right"));
        let outside = shown(&diff(Some("cp_1"), WORKSPACE, changed("../a.ts", Status::Modified)));
        assert_eq!(outside.right, "knox-checkpoint:/workspace/../a.ts?right");
        let first = shown(&diff(None, "cp_2", changed("a.ts", Status::Added)));
        assert_eq!((first.left.as_str(), first.title.as_str()), ("knox-checkpoint:/empty/a.ts?left", "a.ts (checkpoint ↔ about cp_2)"));
        let renamed = FileDiff { old_path: Some("old.ts".into()), ..changed("new.ts", Status::Renamed) };
        assert_eq!(shown(&diff(Some("cp_1"), "cp_2", renamed)).left, "knox-checkpoint:/cp_1/old.ts?left");
    }
}
