// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Applies what one checkpoint changed to the head (CP-41), or undoes it there (CP-42) (`cherryPick.ts`).

use super::branch::predecessor;
use super::files::{same, snapshots};
use super::merge::{all_paths, merge_trees};
use super::merge_state::{MergeState, Operation, conflicts, refused};
use super::replay::Tree;
use super::{Engine, LOG};
use crate::model::{Checkpoint, FileSnapshot};
use crate::store::audit::Event;
use knox_types::checkpoint::ApplyResult;
use knox_util::js;
use std::collections::HashMap;

/// The files that a checkpoint renamed, from the path that a pick finds to the one that it writes.
fn renames(files: &[FileSnapshot], operation: Operation) -> Vec<(String, String)> {
    let renamed = files.iter().filter(|file| !file.is_deleted()).filter_map(|file| Some((file.renamed_from.as_ref()?.replace('\\', "/"), file.posix_path())));
    let renamed = renamed.filter(|(from, to)| !from.is_empty() && !to.is_empty() && from != to);
    if operation == Operation::Revert { renamed.map(|(from, to)| (to, from)).collect() } else { renamed.collect() }
}

/// The tree as if it had the renames already, so that a renamed file merges as one.
fn renamed(tree: &Tree, renames: &[(String, String)]) -> Tree {
    let mut tree = tree.clone();
    for (from, to) in renames {
        if !tree.contains_key(to)
            && let Some(file) = tree.shift_remove(from)
        {
            tree.insert(to.clone(), file);
        }
    }
    tree
}

/// The name of a checkpoint for people.
pub(super) fn name(checkpoint: &Checkpoint) -> &str {
    checkpoint.label.as_deref().filter(|label| !label.is_empty()).unwrap_or(&checkpoint.description)
}

fn parents(checkpoint: &Checkpoint) -> Vec<&String> {
    match &checkpoint.parent_checkpoint_ids {
        Some(parents) if !parents.is_empty() => parents.iter().collect(),
        _ => checkpoint.parent_checkpoint_id.iter().collect(),
    }
}

impl Engine {
    /// Applies what a checkpoint changed to the head, as a new checkpoint.
    pub fn cherry_pick(&self, id: &str) -> anyhow::Result<ApplyResult> {
        let Some(source) = self.find(id) else { return Ok(refused(format!("Checkpoint {id} not found"))) };
        let Some(parent) = predecessor(&self.history(), &source).map(|parent| parent.id.clone()) else {
            return Ok(refused("Cannot cherry-pick a root checkpoint (no parent delta)"));
        };
        self.apply_changes(&source, &parent, Operation::CherryPick)
    }

    /// Undoes what a checkpoint changed, as a new checkpoint; later changes stay. `mainline` names the parent of a merge
    /// that stays, from 1.
    pub fn revert(&self, id: &str, mainline: Option<usize>) -> anyhow::Result<ApplyResult> {
        let Some(source) = self.find(id) else { return Ok(refused(format!("Checkpoint {id} not found"))) };
        if parents(&source).len() > 1 && mainline.is_none() {
            return Ok(refused("Cannot revert a merge checkpoint without mainline (pass mainline: 1 for the first parent)"));
        }
        let mainline = mainline.unwrap_or(1);
        let parent = mainline.checked_sub(1).and_then(|at| parents(&source).get(at).map(|id| (*id).clone()));
        let Some(parent) = parent else { return Ok(refused(format!("Merge checkpoint has no parent at mainline {mainline}"))) };
        self.apply_changes(&source, &parent, Operation::Revert)
    }

    /// Merges the way from `parent` to `source`, or back, into the head (`applyCheckpointDelta`).
    fn apply_changes(&self, source: &Checkpoint, parent: &str, operation: Operation) -> anyhow::Result<ApplyResult> {
        if let Some(message) = self.busy() {
            return Ok(refused(message));
        }
        let Some(head) = self.head() else { return Ok(refused("No checkpoint to apply onto")) };
        let is_revert = operation == Operation::Revert;
        let (base, theirs) = if is_revert { (source.id.as_str(), parent) } else { (parent, source.id.as_str()) };
        let trees = [base, theirs, &head].map(|id| self.tree(id).inspect_err(|error| LOG.warn(format!("Cannot rebuild {id}: {error:#}"))));
        let [Ok(base), Ok(theirs), Ok(ours)] = trees else { return Ok(refused("Could not reconstruct parent, source, or HEAD")) };

        let renames = renames(&self.load(&source.id)?.file_snapshots, operation);
        let (mut merged, disputed) = merge_trees(&renamed(&base, &renames), &theirs, &renamed(&ours, &renames));
        let disputed = self.merge_contents(&mut merged, disputed)?;
        // 2.x compared with the renamed tree. It did not see changes of the old file, and lost them.
        let is_written = |path: &&str| !same(&ours, &merged, path) || disputed.iter().any(|conflict| conflict.path == **path);
        let paths: Vec<&str> = all_paths(&[&ours, &merged, &theirs]).into_iter().filter(is_written).collect();
        let unsaved = self.overlapping(&paths, &[&ours, &merged, &theirs]);
        let details = |event: Event| event.detail("ontoId", head.as_str()).detail("mode", if is_revert { "inverse" } else { "forward" });
        let failure = |error: String, count: usize| {
            let event = details(Event::failure(operation.action(), error).resource(&source.id));
            self.audit(event.detail("conflictCount", count));
        };
        if !unsaved.is_empty() {
            failure(format!("dirty: {}", unsaved.join(", ")), unsaved.len());
            return Ok(ApplyResult { conflicts: conflicts(&unsaved), ..refused("Working tree has overlapping uncheckpointed changes") });
        }

        let named = name(source);
        let reverted = format!("Revert \"{named}\"");
        let tags = vec![operation.name().to_owned(), source.id.clone()];
        let description = if is_revert { reverted.clone() } else { source.description.clone() };
        let label = if is_revert { Some(reverted) } else { source.label.clone() }.filter(|label| !label.is_empty());
        let intent = source.intent.clone().filter(|intent| !is_revert && !intent.is_empty());
        if !disputed.is_empty() {
            let paths: Vec<String> = disputed.iter().map(|conflict| conflict.path.clone()).collect();
            let target_branch = {
                let state = self.state();
                state.active_branch.clone().filter(|_| state.detached.is_none())
            };
            let state = MergeState {
                operation,
                source_id: source.id.clone(),
                target_id: head.clone(),
                source_head_id: Some(source.id.clone()),
                target_head_id: head.clone(),
                target_branch_id: target_branch,
                lca_id: None,
                conflict_paths: Vec::new(),
                pre_merge_checkpoint_id: Some(head.clone()),
                source_name: Some(named.into()),
                target_name: None,
                ours_label: Some("HEAD".into()),
                theirs_label: Some(if named.is_empty() { js::truncate(&source.id, 11).into() } else { named.into() }),
                tags: Some(tags),
                description: Some(description),
                label,
                intent,
                auto_merged: None,
                auto_merged_paths: None,
                inventory: None,
                created_at: None,
            };
            self.begin_conflict(state, &ours, &merged, &disputed)?;
            failure(format!("conflicts: {}", paths.join(", ")), paths.len());
            self.history_changed();
            return Ok(ApplyResult { conflicts: conflicts(&paths), merge_in_progress: Some(true), ..ApplyResult::default() });
        }

        let origins: HashMap<String, String> = renames.into_iter().map(|(from, to)| (to, from)).collect();
        let files = snapshots(&ours, &merged, &origins);
        if files.is_empty() {
            self.audit(details(Event::success(operation.action()).resource(&source.id)).detail("empty", true));
            return Ok(ApplyResult { success: true, empty: Some(true), ..ApplyResult::default() });
        }
        let written = self.write_files(&self.file_changes(&ours, &merged))?;
        let info = Checkpoint { description, label, intent, tags: Some(tags), ..Checkpoint::default() };
        let event = details(Event::success(operation.action())).detail("sourceId", source.id.as_str());
        let (id, written) = self.commit_written(written, info, files, &merged, event)?;
        LOG.info(format!("The {} of {} onto {head} is {id}", operation.name(), source.id));
        Ok(ApplyResult { success: true, checkpoint_id: Some(id), restored_files: written.written, removed_files: written.removed, ..ApplyResult::default() })
    }
}
