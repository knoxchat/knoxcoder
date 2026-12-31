// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What differs between two checkpoints, and between a checkpoint and the workspace (`diff.ts`).

use super::manifest::{BATCH, LoadError};
use super::preview::{LineDelta, line_delta};
use super::renames::collapse;
use super::replay::FileState;
use super::{Engine, LOG};
use crate::model::{Checkpoint, FileSnapshot, Manifest};
use crate::store::encryption::Key;
use crate::time::Time;
use crate::{parallel, sandbox};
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

    /// Manifests for a diff, in the order of `ids`. One that cannot be read shows no changes.
    fn readable(&self, ids: &[Checkpoint]) -> Vec<Manifest> {
        let ids: Vec<String> = ids.iter().map(|checkpoint| checkpoint.id.clone()).collect();
        let readable = |loaded: Result<Manifest, LoadError>| loaded.inspect_err(|error| LOG.warn(format!("A diff lacks a checkpoint: {error}"))).ok();
        ids.chunks(BATCH).flat_map(|batch| self.load_all(batch)).filter_map(readable).collect()
    }

    /// What changed from the checkpoint before `id`, or from `compare_to`, whichever of the two is older. `None` when
    /// there is no such checkpoint (`computeCheckpointDiff`).
    pub fn diff(&self, id: &str, compare_to: Option<&str>) -> anyhow::Result<Option<Diff>> {
        let history = self.chronological();
        let position = |id: &str| history.iter().position(|checkpoint| checkpoint.id == id);
        let Some(target) = position(id) else { return Ok(None) };
        let base = match compare_to.filter(|id| !id.is_empty()) {
            Some(id) => match position(id) {
                Some(base) => Some(base),
                None => return Ok(None),
            },
            None => target.checked_sub(1),
        };
        let Some(base) = base.filter(|base| *base != target) else {
            return Ok(Some(Diff { old_checkpoint: None, new_checkpoint: named(&history[target]), files: Vec::new() }));
        };
        let (low, high) = (base.min(target), base.max(target));

        // The newest snapshot of a file is its state; before the older checkpoint, any earlier one is.
        let between = self.readable(&history[low + 1..=high]);
        let mut paths: IndexSet<&str> = between.iter().flat_map(|manifest| &manifest.file_snapshots).map(|file| file.relative_path.as_str()).collect();
        paths.sort_by(|a, b| js::compare(a, b));
        let state = |file: &FileSnapshot| {
            let state = || FileState { hash: file.hash.clone(), encoding: file.encoding.clone(), content: file.content.clone() };
            (!file.is_deleted()).then(state)
        };
        let mut new: HashMap<&str, Option<FileState>> = HashMap::new();
        for file in between.iter().rev().flat_map(|manifest| &manifest.file_snapshots) {
            new.entry(&file.relative_path).or_insert_with(|| state(file));
        }
        let mut old: HashMap<String, Option<FileState>> = HashMap::new();
        for batch in history[..=low].rchunks(BATCH) {
            if old.len() == paths.len() {
                break;
            }
            for file in self.readable(batch).iter().rev().flat_map(|manifest| &manifest.file_snapshots) {
                if paths.contains(file.relative_path.as_str()) {
                    old.entry(file.relative_path.clone()).or_insert_with(|| state(file));
                }
            }
        }

        let key = self.read_key()?;
        let changed: Vec<(&str, Option<&FileState>, Option<&FileState>)> = paths
            .iter()
            .map(|path| (*path, old.get(*path).and_then(Option::as_ref), new.get(path).and_then(Option::as_ref)))
            .filter(|(_, old, new)| !matches!((old, new), (Some(old), Some(new)) if old.hash.is_some() && old.hash == new.hash))
            .collect();
        let text = |file: Option<&FileState>| file.map(|file| self.text(file, key.as_ref())).transpose();
        let files = parallel::map(&changed, |(path, old, new)| anyhow::Ok(compare(path, text(*old)?, text(*new)?)));
        let files = files.into_iter().filter_map(Result::transpose).collect::<anyhow::Result<Vec<_>>>()?;
        let snapshots: Vec<&FileSnapshot> = between.iter().flat_map(|manifest| &manifest.file_snapshots).collect();
        Ok(Some(Diff { old_checkpoint: Some(named(&history[low])), new_checkpoint: named(&history[high]), files: collapse(files, &snapshots) }))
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
