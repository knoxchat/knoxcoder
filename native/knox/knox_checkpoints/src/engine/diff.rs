// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What differs between two checkpoints, and between a checkpoint and the workspace (`diff.ts`).

use super::branch::{by_creation, lineage, predecessor};
use super::manifest::{BATCH, LoadError};
use super::preview::{LineDelta, line_delta};
use super::renames::collapse;
use super::replay::FileState;
use super::{Engine, LOG};
use crate::model::{Checkpoint, FileSnapshot, Manifest};
use crate::store::encryption::Key;
use crate::time::Time;
use crate::{TEXTS, parallel, sandbox};
use indexmap::IndexSet;
use knox_types::checkpoint::{CheckpointDiffFile, CheckpointDiffSummary, CheckpointRef};
use knox_util::js;
use serde::Serialize;
use std::collections::HashMap;
use std::fs;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Added,
    Deleted,
    Modified,
    Renamed,
    Copied,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Deleted => "deleted",
            Self::Modified => "modified",
            Self::Renamed => "renamed",
            Self::Copied => "copied",
        }
    }
}

/// One file of a diff with both contents, as the diff editor takes it (`CheckpointFileDiff`).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileDiff {
    #[serde(rename = "relativePath")]
    pub path: String,
    pub status: Status,
    /// Where a renamed or copied file comes from (CP-40).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    pub old_content: Option<String>,
    pub new_content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_encoding: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_encoding: Option<String>,
}

/// `CheckpointDiffResult`.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Diff {
    /// Unset for the first checkpoint, which has nothing before it.
    pub old_checkpoint: Option<CheckpointRef>,
    pub new_checkpoint: CheckpointRef,
    pub files: Vec<FileDiff>,
}

/// A path that a page or a menu named, as the tree of a checkpoint has it.
fn plain(path: &str) -> String {
    let path = path.replace('\\', "/");
    path.strip_prefix("./").map(String::from).unwrap_or(path)
}

impl Diff {
    /// One file of a diff, or the message why there is nothing to show (CPG-07, `selectCheckpointFileDiff`).
    pub fn file<'a>(diff: Option<&'a Diff>, path: &str) -> Result<&'a FileDiff, String> {
        let diff = diff.ok_or_else(|| TEXTS.t("checkpoint.diff.noSnapshots"))?;
        let file = diff.files.iter().find(|file| plain(&file.path) == plain(path));
        file.filter(|file| file.old_content.is_some() || file.new_content.is_some()).ok_or_else(|| TEXTS.t("checkpoint.diff.noOriginalContent"))
    }
}

/// A file at a checkpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileText {
    /// There is no such checkpoint.
    NoCheckpoint,
    /// The checkpoint does not have the file.
    Missing,
    Binary,
    Text(String),
}

/// The text of a file and the name of its encoding.
type Text = (String, String);

fn named(checkpoint: &Checkpoint) -> CheckpointRef {
    CheckpointRef { id: checkpoint.id.clone(), description: checkpoint.description.clone(), created: checkpoint.created.to_string() }
}

fn compare(path: &str, old: Option<Text>, new: Option<Text>) -> Option<FileDiff> {
    let status = match (&old, &new) {
        (None, None) => return None,
        (Some((old, _)), Some((new, _))) if old == new => return None,
        (None, _) => Status::Added,
        (_, None) => Status::Deleted,
        _ => Status::Modified,
    };
    let ((old_content, old_encoding), (new_content, new_encoding)) = (old.unzip(), new.unzip());
    Some(FileDiff { path: path.into(), status, old_path: None, old_content, new_content, old_encoding, new_encoding })
}

/// A diff without the contents (`summarizeCheckpointDiff`).
pub fn summarize(diff: Diff) -> CheckpointDiffSummary {
    let file = |file: FileDiff| {
        let is_binary = |encoding: &Option<String>| encoding.as_deref() == Some("base64");
        let delta = if is_binary(&file.old_encoding) || is_binary(&file.new_encoding) {
            LineDelta::BINARY
        } else {
            line_delta(file.old_content.as_deref().unwrap_or_default(), file.new_content.as_deref().unwrap_or_default())
        };
        CheckpointDiffFile {
            relative_path: file.path,
            status: file.status.as_str().into(),
            old_path: file.old_path,
            additions: delta.additions,
            deletions: delta.deletions,
            hunk_count: delta.hunks,
        }
    };
    CheckpointDiffSummary { old_checkpoint: diff.old_checkpoint, new_checkpoint: diff.new_checkpoint, files: diff.files.into_iter().map(file).collect() }
}

impl Engine {
    fn text(&self, file: &FileState, key: Option<&Key>) -> anyhow::Result<Text> {
        let content = match (&file.hash, &file.content) {
            (None, Some(content)) => content.clone(),
            _ => file.encoding().decode(&file.bytes(&self.store, key)?),
        };
        Ok((content, file.encoding.clone()))
    }

    /// The text of a file at a checkpoint.
    pub fn file_at(&self, id: &str, path: &str) -> anyhow::Result<FileText> {
        let Some(tree) = self.state_at(id)? else { return Ok(FileText::NoCheckpoint) };
        let Some(file) = tree.get(&plain(path)) else { return Ok(FileText::Missing) };
        let (text, encoding) = self.text(file, self.read_key()?.as_ref())?;
        Ok(if encoding == "base64" { FileText::Binary } else { FileText::Text(text) })
    }

    /// The texts of the files that a checkpoint has in its own manifest, in their order (`hydrateSnapshotContents`). A deleted one has
    /// none, nor one that names no content.
    pub fn texts(&self, files: &[FileSnapshot]) -> anyhow::Result<Vec<Option<String>>> {
        let key = self.read_key()?;
        let state = |file: &FileSnapshot| FileState::of(file).filter(|file| file.hash.is_some() || file.content.is_some());
        let text = |file: &FileSnapshot| state(file).map(|file| anyhow::Ok(self.text(&file, key.as_ref())?.0)).transpose();
        parallel::map(files, text).into_iter().collect()
    }

    /// The manifests of `ids`, in this order. One that cannot be read shows no changes.
    pub(super) fn readable(&self, ids: &[Checkpoint]) -> Vec<Manifest> {
        let ids: Vec<String> = ids.iter().map(|checkpoint| checkpoint.id.clone()).collect();
        let readable = |loaded: Result<Manifest, LoadError>| loaded.inspect_err(|error| LOG.warn(format!("Leaving out a checkpoint: {error}"))).ok();
        ids.chunks(BATCH).flat_map(|batch| self.load_all(batch)).filter_map(readable).collect()
    }

    /// What changed from the checkpoint before `id`, or from `compare_to`, whichever of the two is older. `None` when
    /// there is no such checkpoint (`computeCheckpointDiff`).
    ///
    /// 2.x took the one before in time and everything between, also when those were on another branch.
    pub fn diff(&self, id: &str, compare_to: Option<&str>) -> anyhow::Result<Option<Diff>> {
        let history = self.chronological();
        let Some(target) = history.iter().find(|checkpoint| checkpoint.id == id) else { return Ok(None) };
        let base = match compare_to.filter(|id| !id.is_empty()) {
            Some(id) => match history.iter().find(|checkpoint| checkpoint.id == id) {
                Some(base) => Some(base),
                None => return Ok(None),
            },
            None => predecessor(&history, target),
        };
        let Some(base) = base.filter(|base| base.id != id) else {
            return Ok(Some(Diff { old_checkpoint: None, new_checkpoint: named(target), files: Vec::new() }));
        };
        let (low, high) = if by_creation(base, target).is_lt() { (base, target) } else { (target, base) };
        let line = |checkpoint: &Checkpoint| lineage(&history, &checkpoint.id).unwrap_or_default().into_iter().cloned().collect::<Vec<_>>();
        let (old_line, new_line) = (line(low), line(high));
        let common = old_line.iter().zip(&new_line).take_while(|(old, new)| old.id == new.id).count();

        // The newest snapshot of a file is its state. What neither side has is in the checkpoints before both.
        let (old_side, between) = (self.readable(&old_line[common..]), self.readable(&new_line[common..]));
        let changed = |side: &[Manifest]| side.iter().rev().flat_map(|manifest| manifest.file_snapshots.clone()).collect::<Vec<_>>();
        let (old_side, new_side) = (changed(&old_side), changed(&between));
        let mut paths: IndexSet<&str> = old_side.iter().chain(&new_side).map(|file| file.relative_path.as_str()).collect();
        paths.sort_by(|a, b| js::compare(a, b));
        let [mut old, mut new] = [&old_side, &new_side].map(|side| {
            let mut states: HashMap<String, Option<FileState>> = HashMap::new();
            for file in side {
                states.entry(file.relative_path.clone()).or_insert_with(|| FileState::of(file));
            }
            states
        });
        for batch in old_line[..common].rchunks(BATCH) {
            if old.len() == paths.len() && new.len() == paths.len() {
                break;
            }
            for file in self.readable(batch).iter().rev().flat_map(|manifest| &manifest.file_snapshots) {
                if paths.contains(file.relative_path.as_str()) {
                    for states in [&mut old, &mut new] {
                        states.entry(file.relative_path.clone()).or_insert_with(|| FileState::of(file));
                    }
                }
            }
        }

        let key = self.read_key()?;
        let changed: Vec<(&str, Option<&FileState>, Option<&FileState>)> = paths
            .iter()
            .map(|path| (*path, old.get(*path).and_then(Option::as_ref), new.get(*path).and_then(Option::as_ref)))
            .filter(|(_, old, new)| !matches!((old, new), (Some(old), Some(new)) if old.hash.is_some() && old.hash == new.hash))
            .collect();
        let text = |file: Option<&FileState>| file.map(|file| self.text(file, key.as_ref())).transpose();
        let files = parallel::map(&changed, |(path, old, new)| anyhow::Ok(compare(path, text(*old)?, text(*new)?)));
        let files = files.into_iter().filter_map(Result::transpose).collect::<anyhow::Result<Vec<_>>>()?;
        let snapshots: Vec<&FileSnapshot> = between.iter().flat_map(|manifest| &manifest.file_snapshots).collect();
        Ok(Some(Diff { old_checkpoint: Some(named(low)), new_checkpoint: named(high), files: collapse(files, &snapshots) }))
    }

    /// What changed in the workspace since a checkpoint (`computeCheckpointDiffAgainstWorkspace`).
    pub fn diff_with_workspace(&self, id: &str) -> anyhow::Result<Option<Diff>> {
        let history = self.chronological();
        let Some(target) = history.iter().position(|checkpoint| checkpoint.id == id) else { return Ok(None) };
        let Some(tree) = self.state_at(id)? else { return Ok(None) };
        let mut paths: IndexSet<String> = tree.keys().cloned().collect();
        paths.extend(self.readable(&history[target + 1..]).into_iter().flat_map(|manifest| manifest.file_snapshots).map(|file| file.relative_path));
        paths.extend(self.scan()?.inventory());
        paths.sort_by(|a, b| js::compare(a, b));

        let (settings, key) = (self.settings(), self.read_key()?);
        let paths: Vec<String> = paths.into_iter().collect();
        let files = parallel::map(&paths, |path| {
            let Ok(full) = sandbox::resolve(self.root_path(), path) else { return Ok(None) };
            let old = tree.get(path);
            let small = fs::metadata(&full).is_ok_and(|data| data.len() <= settings.max_file_size);
            let bytes = small.then(|| fs::read(&full).ok()).flatten();
            if let (Some(old), Some(bytes)) = (old, &bytes)
                && old.is(bytes)
            {
                return Ok(None);
            }
            let new = bytes.and_then(|bytes| {
                let encoding = settings.tracking.classify(path, &bytes)?;
                Some((encoding.decode(&bytes), encoding.as_str().to_owned()))
            });
            anyhow::Ok(compare(path, old.map(|old| self.text(old, key.as_ref())).transpose()?, new))
        });
        let files = files.into_iter().filter_map(Result::transpose).collect::<anyhow::Result<Vec<_>>>()?;
        let workspace = CheckpointRef { id: "workspace".into(), description: "Current workspace".into(), created: Time::now().to_string() };
        Ok(Some(Diff { old_checkpoint: Some(named(&history[target])), new_checkpoint: workspace, files: collapse(files, &[]) }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Workspace;

    #[test]
    fn a_file_of_a_diff_is_found_or_there_is_a_reason() {
        let entry = |path: &str, text: Option<&str>| FileDiff {
            path: path.into(),
            status: Status::Modified,
            old_path: None,
            old_content: text.map(String::from),
            new_content: None,
            old_encoding: None,
            new_encoding: None,
        };
        let new_checkpoint = CheckpointRef { id: "cp".into(), description: String::new(), created: String::new() };
        let diff = Diff { old_checkpoint: None, new_checkpoint, files: vec![entry("src/auth.ts", Some("a")), entry("src/empty.ts", None)] };
        for path in ["src\\auth.ts", "./src/auth.ts"] {
            assert_eq!(Diff::file(Some(&diff), path).unwrap().path, "src/auth.ts");
        }
        assert_eq!(Diff::file(None, "src/auth.ts").unwrap_err(), "Checkpoint has no file snapshots");
        for path in ["src/missing.ts", "src/empty.ts"] {
            assert_eq!(Diff::file(Some(&diff), path).unwrap_err(), "No original content to restore");
        }
    }

    #[test]
    fn a_file_has_its_text_at_each_checkpoint() {
        let ws = Workspace::new(&[("src/a.ts", "one")]);
        let first = ws.checkpoint("first");
        ws.write("src/a.ts", "two");
        ws.write("logo.png", b"\x89PNG\0\xff");
        let second = ws.checkpoint("second");
        let at = |id: &str, path: &str| ws.engine.file_at(id, path).unwrap();
        assert_eq!((at(&first, "src\\a.ts"), at(&second, "./src/a.ts")), (FileText::Text("one".into()), FileText::Text("two".into())));
        assert_eq!((at(&first, "logo.png"), at(&second, "logo.png")), (FileText::Missing, FileText::Binary));
        assert_eq!(at("gone", "src/a.ts"), FileText::NoCheckpoint);
    }

    #[test]
    fn a_file_without_content_does_not_hide_the_others() {
        let ws = Workspace::new(&[("a.ts", "one")]);
        let id = ws.checkpoint("first");
        let mut files = ws.engine.load(&id).unwrap().file_snapshots;
        files.push(FileSnapshot { relative_path: "b.ts".into(), hash: None, content: None, ..files[0].clone() });
        files.push(FileSnapshot { relative_path: "c.ts".into(), deleted: true, ..files[0].clone() });
        assert_eq!(ws.engine.texts(&files).unwrap(), [Some("one".into()), None, None]);
    }
}
