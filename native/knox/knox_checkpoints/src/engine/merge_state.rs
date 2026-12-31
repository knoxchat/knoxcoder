// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `merge-head.json`: a merge, a cherry-pick or a revert that waits until the user resolved its conflicts (CP-43,
//! `mergeState.ts`).

use super::branch::lineage;
use super::files::{New, same, snapshots};
use super::merge::{Conflict, all_paths, conflict_markers, has_conflict_markers};
use super::replay::{FileState, Tree};
use super::{Engine, LOG};
use crate::json;
use crate::model::Checkpoint;
use crate::store::audit::{self, Action};
use crate::store::{atomic, blobs};
use anyhow::Context;
use knox_types::checkpoint::{ApplyResult, CheckpointConflict, CheckpointOutcome};
use knox_util::{clock, js};
use serde::{Deserialize, Serialize};
use serde_with::skip_serializing_none;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;

pub const FILENAME: &str = "merge-head.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    Merge,
    CherryPick,
    Revert,
}

impl Operation {
    pub fn name(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::CherryPick => "cherry-pick",
            Self::Revert => "revert",
        }
    }

    pub(super) fn action(self) -> Action {
        match self {
            Self::Merge => Action::Branch,
            Self::CherryPick => Action::CherryPick,
            Self::Revert => Action::Revert,
        }
    }
}

/// A file as it was merged.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergedFile {
    pub path: String,
    pub hash: Option<String>,
    pub encoding: String,
    pub size: u64,
    pub deleted: Option<bool>,
}

/// `CheckpointMergeState`.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeState {
    pub operation: Operation,
    /// Branches for a merge, checkpoints for the others.
    pub source_id: String,
    pub target_id: String,
    pub source_head_id: Option<String>,
    pub target_head_id: String,
    /// Unset for a pick onto a checked-out checkpoint. 2.x wrote the branch that was left there, and moved it.
    pub target_branch_id: Option<String>,
    pub lca_id: Option<String>,
    pub conflict_paths: Vec<String>,
    pub pre_merge_checkpoint_id: Option<String>,
    pub source_name: Option<String>,
    pub target_name: Option<String>,
    pub ours_label: Option<String>,
    pub theirs_label: Option<String>,
    pub tags: Option<Vec<String>>,
    pub description: Option<String>,
    pub label: Option<String>,
    pub intent: Option<String>,
    /// Every file of the merged tree without the conflicts, and those that the merge deleted (2.x left them out).
    pub auto_merged: Option<Vec<MergedFile>>,
    /// The files that the merge changed, without the conflicts.
    pub auto_merged_paths: Option<Vec<String>>,
    /// The paths of the merged tree.
    pub inventory: Option<Vec<String>>,
    pub created_at: Option<String>,
}

pub(super) fn refused(message: impl Into<String>) -> ApplyResult {
    ApplyResult { message: Some(message.into()), ..ApplyResult::default() }
}

pub(super) fn conflicts<'a>(paths: impl IntoIterator<Item = &'a String>) -> Vec<CheckpointConflict> {
    paths.into_iter().map(|path| CheckpointConflict { path: path.clone() }).collect()
}

impl MergeState {
    /// The merged tree without the conflicts, which `target` is the start of.
    fn merged(&self, target: &Tree) -> Tree {
        let mut tree = target.clone();
        if let Some(inventory) = &self.inventory {
            let kept: HashSet<&String> = inventory.iter().chain(&self.conflict_paths).collect();
            tree.retain(|path, _| kept.contains(path));
        }
        for file in self.auto_merged.iter().flatten().filter(|file| !self.conflict_paths.contains(&file.path)) {
            if file.hash.is_none() || file.deleted == Some(true) {
                tree.shift_remove(&file.path);
            } else {
                let state = FileState { hash: file.hash.clone(), encoding: file.encoding.clone(), size: file.size, content: None };
                tree.insert(file.path.clone(), state);
            }
        }
        tree
    }

    fn default_description(&self) -> String {
        let source = self.source_name.as_ref().unwrap_or(&self.source_id);
        match self.operation {
            Operation::Merge => format!("Merge {source} into {}", self.target_name.as_ref().unwrap_or(&self.target_id)),
            Operation::CherryPick => self.source_name.clone().unwrap_or_else(|| format!("Cherry-pick {}", self.source_id)),
            Operation::Revert => format!("Revert \"{source}\""),
        }
    }

    fn default_tags(&self) -> Vec<String> {
        match self.operation {
            Operation::Merge => ["merge".into()].into_iter().chain(self.source_name.clone()).chain(self.target_name.clone()).collect(),
            operation => vec![operation.name().into(), self.source_id.clone()],
        }
    }

    /// The checkpoints that finishing or aborting needs.
    fn checkpoints(self) -> impl Iterator<Item = String> {
        [Some(self.target_head_id), self.source_head_id, self.pre_merge_checkpoint_id].into_iter().flatten()
    }
}

impl Engine {
    /// The operation that waits for the user.
    pub fn merge_state(&self) -> Option<MergeState> {
        let file = self.store.join(FILENAME);
        let state = match fs::read(&file) {
            Err(error) if error.kind() == ErrorKind::NotFound => return None,
            Err(error) => Err(anyhow::Error::from(error)),
            Ok(bytes) => json::parse(&bytes).map_err(anyhow::Error::from),
        };
        state.inspect_err(|error| LOG.warn(format!("Ignoring the unreadable file {}: {error:#}", file.display()))).ok()
    }

    /// Why no other operation may change the line now (`inProgressMergeMessage`).
    pub(super) fn busy(&self) -> Option<String> {
        let operation = self.merge_state()?.operation.name();
        Some(format!("A {operation} is already in progress. Continue or abort it first."))
    }

    /// The blobs and checkpoints that the waiting operation needs. 2.x did not keep them.
    pub(super) fn merge_blobs(&self) -> impl Iterator<Item = String> {
        self.merge_state().and_then(|state| state.auto_merged).into_iter().flatten().filter_map(|file| file.hash).filter(|hash| blobs::is_hash(hash))
    }

    pub(super) fn merge_checkpoints(&self) -> impl Iterator<Item = String> {
        self.merge_state().into_iter().flat_map(MergeState::checkpoints)
    }

    fn clear_merge_state(&self) -> anyhow::Result<()> {
        match fs::remove_file(self.store.join(FILENAME)) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error).context("cannot delete the state of the merge"),
            _ => Ok(()),
        }
    }

    /// Writes what could be merged, and both versions of the rest with conflict marks (`beginConflict`).
    ///
    /// The state is saved first, so that a merge that was cut off can be aborted. A binary file keeps the version of the
    /// workspace; 2.x deleted it.
    pub(super) fn begin_conflict(&self, mut state: MergeState, ours: &Tree, merged: &Tree, conflicts: &[Conflict]) -> anyhow::Result<()> {
        let paths: HashSet<&str> = conflicts.iter().map(|conflict| conflict.path.as_str()).collect();
        let mut files = self.file_changes(ours, merged);
        files.retain(|(path, _)| !paths.contains(path.as_str()));
        state.auto_merged_paths = Some(files.iter().map(|(path, _)| path.clone()).collect());
        let gone = files.iter().filter(|(_, new)| *new == New::Gone);
        let gone = gone.map(|(path, _)| MergedFile { path: path.clone(), hash: None, encoding: "utf8".into(), size: 0, deleted: Some(true) });
        let there = merged.iter().map(|(path, file)| {
            let (hash, encoding) = (file.hash.clone(), file.encoding.clone());
            MergedFile { path: path.clone(), hash, encoding, size: file.size, deleted: None }
        });
        state.auto_merged = Some(there.chain(gone).collect());
        state.inventory = Some(all_paths(&[merged]).into_iter().map(String::from).collect());
        state.conflict_paths = conflicts.iter().map(|conflict| conflict.path.clone()).collect();
        state.created_at = Some(clock::now_iso());

        let key = self.read_key()?;
        for conflict in conflicts {
            let text = |hash: &Option<String>| hash.as_ref().map_or_else(|| Some(String::new()), |hash| self.blob_text(hash, key.as_ref()));
            if let (Some(ours), Some(theirs)) = (text(&conflict.target), text(&conflict.source)) {
                let label = |label: &Option<String>, default: &str| label.clone().filter(|label| !label.is_empty()).unwrap_or_else(|| default.into());
                let marked = conflict_markers(&ours, &theirs, &label(&state.ours_label, "HEAD"), &label(&state.theirs_label, "theirs"));
                files.push((conflict.path.clone(), New::Bytes(marked.into_bytes())));
            } else if let Some(file) = ours.get(&conflict.path) {
                files.push((conflict.path.clone(), New::Blob(file.clone())));
            }
        }
        self.prepare_store()?;
        atomic::write(&self.store.join(FILENAME), format!("{}\n", js::stringify_pretty(&state)?).as_bytes())?;
        if let Err(error) = self.write_files(&files) {
            self.clear_merge_state()?;
            return Err(error);
        }
        Ok(())
    }

    /// Makes the checkpoint of an operation whose conflicts are resolved (`mergeContinue`).
    pub fn continue_merge(&self) -> anyhow::Result<ApplyResult> {
        let Some(state) = self.merge_state() else { return Ok(refused("No merge in progress")) };
        let target = self.tree(&state.target_head_id)?;
        let mut merged = state.merged(&target);
        let mut unresolved = Vec::new();
        let options = self.put_options()?;
        for path in &state.conflict_paths {
            if self.writable(path).is_err() {
                return Ok(ApplyResult { conflicts: conflicts(&state.conflict_paths), ..refused(format!("Unsafe conflict path {path}")) });
            }
            match self.live(path)? {
                None => drop(merged.shift_remove(path)),
                Some(bytes) if has_conflict_markers(&String::from_utf8_lossy(&bytes)) => unresolved.push(path.clone()),
                Some(bytes) => {
                    let hash = Some(blobs::put(&self.store, &bytes, &options)?);
                    let encoding = super::classify::detect(path, &bytes).as_str().into();
                    merged.insert(path.clone(), FileState { hash, encoding, size: bytes.len() as u64, content: None });
                }
            }
        }
        if !unresolved.is_empty() {
            let message = format!("Unresolved conflict markers in {}", unresolved.join(", "));
            return Ok(ApplyResult { conflicts: conflicts(&unresolved), ..refused(message) });
        }

        {
            let mut line = self.state();
            if line.detached.is_none() && state.target_branch_id.as_ref().is_some_and(|id| line.branches.iter().any(|branch| branch.id == *id)) {
                line.active_branch.clone_from(&state.target_branch_id);
            }
        }
        // Checkpoints that were made meanwhile stay on the line. 2.x put the new one beside them.
        let head = self.head().context("there is no checkpoint")?;
        let (parent, merged) = if head == state.target_head_id {
            (target, merged)
        } else {
            let history = self.history();
            let line = lineage(&history, &head).unwrap_or_default();
            if !line.iter().any(|checkpoint| checkpoint.id == state.target_head_id) {
                return Ok(refused(format!("The line has moved away from {}. Abort the {} and start again.", state.target_head_id, state.operation.name())));
            }
            let parent = self.tree(&head)?;
            let mut on_top = parent.clone();
            for path in
                all_paths(&[&target, &merged]).into_iter().filter(|path| !same(&target, &merged, path) || state.conflict_paths.iter().any(|own| own == path))
            {
                match merged.get(path) {
                    Some(file) => drop(on_top.insert(path.into(), file.clone())),
                    None => drop(on_top.shift_remove(path)),
                }
            }
            (parent, on_top)
        };
        let is_merge = state.operation == Operation::Merge;
        let info = Checkpoint {
            description: state.description.clone().filter(|text| !text.is_empty()).unwrap_or_else(|| state.default_description()),
            tags: Some(state.tags.clone().unwrap_or_else(|| state.default_tags())),
            label: state.label.clone().filter(|text| !text.is_empty()),
            intent: state.intent.clone().filter(|text| !text.is_empty()),
            parent_checkpoint_ids: state.source_head_id.clone().filter(|_| is_merge).map(|source| vec![head, source]),
            ..Checkpoint::default()
        };
        let event = audit::Event::success(state.operation.action()).detail("op", "continue").detail("operation", js_name(state.operation));
        let id = self.commit(info, snapshots(&parent, &merged, &HashMap::new()), &merged, event)?;
        self.clear_merge_state()?;
        LOG.info(format!("Finished the {} as {id}", state.operation.name()));
        Ok(ApplyResult { success: true, checkpoint_id: Some(id), ..ApplyResult::default() })
    }

    /// Puts the files that an operation changed back to how they were before it (`mergeAbort`).
    ///
    /// 2.x restored the whole workspace, and so deleted what the user had changed elsewhere and not saved.
    pub fn abort_merge(&self) -> anyhow::Result<CheckpointOutcome> {
        let done = |message| CheckpointOutcome { success: true, message };
        let Some(state) = self.merge_state() else { return Ok(done(None)) };
        let before = state.pre_merge_checkpoint_id.as_ref().unwrap_or(&state.target_head_id);
        let mut message = None;
        if self.find(before).is_none() {
            message = Some(format!("Checkpoint {before} is gone, so the files stay as they are"));
        } else {
            let tree = self.tree(before)?;
            let mut paths: HashSet<&String> = state.conflict_paths.iter().chain(state.auto_merged_paths.iter().flatten()).collect();
            if let Some(inventory) = &state.inventory {
                let inventory: HashSet<&String> = inventory.iter().collect();
                paths.extend(tree.keys().filter(|path| !inventory.contains(path)));
            }
            let mut files: Vec<(String, New)> =
                paths.into_iter().map(|path| (path.clone(), tree.get(path).map_or(New::Gone, |file| New::Blob(file.clone())))).collect();
            self.keep_left_out(&mut files);
            self.write_files(&files)?;
        }
        self.clear_merge_state()?;
        self.audit(audit::Event::success(Action::Branch).detail("op", "abort").detail("operation", js_name(state.operation)));
        self.history_changed();
        LOG.info(format!("Aborted the {}", state.operation.name()));
        Ok(done(message))
    }
}

/// The name of an operation in files.
fn js_name(operation: Operation) -> &'static str {
    match operation {
        Operation::CherryPick => "cherry_pick",
        operation => operation.name(),
    }
}
