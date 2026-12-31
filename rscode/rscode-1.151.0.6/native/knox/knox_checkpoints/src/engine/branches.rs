// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Named lines of checkpoints: making, checking out, merging and deleting them (CP-24, CP-39, `branches.ts`).

use super::branch::{MAIN, default_branch};
use super::files::{changes, snapshots};
use super::merge::{common_ancestor, merge_trees};
use super::merge_state::{MergeState, Operation, conflicts, refused};
use super::restore::RestoreOptions;
use super::{Engine, LOG};
use crate::TEXTS;
use crate::id;
use crate::model::{Branch, Checkpoint, Detached};
use crate::settings::auto_stash_on_checkout;
use crate::store::audit::{Action, Event};
use crate::time::Time;
use anyhow::{Context, bail, ensure};
use knox_types::checkpoint::ApplyResult;
use knox_util::js;
use std::collections::{HashMap, HashSet};

/// Why a checkout was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// There is no such branch or checkpoint.
    Missing,
    /// A merge waits for the user.
    Busy,
    /// Changes would be lost.
    Dirty,
    StashFailed,
    RestoreFailed,
}

/// What a checkout did (`SwitchBranchResult`, `CheckoutCheckpointResult`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Checkout {
    pub refused: Option<Refusal>,
    pub message: Option<String>,
    pub branch_id: Option<String>,
    pub checkpoint_id: Option<String>,
    /// The checkpoint is not the head of a branch, so that new checkpoints belong to none.
    pub detached: bool,
    /// Where the changes went that no checkpoint had.
    pub stash_id: Option<String>,
    pub restored: Vec<String>,
    pub removed: Vec<String>,
}

impl Checkout {
    pub fn success(&self) -> bool {
        self.refused.is_none()
    }

    fn refused(reason: Refusal, message: impl Into<String>) -> Self {
        Self { refused: Some(reason), message: Some(message.into()), ..Self::default() }
    }
}

fn same_name(branch: &Branch, name: &str) -> bool {
    js::trim(&branch.name).to_lowercase() == js::trim(name).to_lowercase()
}

/// MC-62: `what-if/<recipe>`, then `-2`, `-3` and so on, so that a replay that runs again finds a free name.
pub fn what_if_name(branches: &[Branch], recipe_id: &str) -> String {
    let recipe: String = recipe_id.chars().filter(char::is_ascii_alphanumeric).take(8).collect();
    let stem = format!("what-if/{}", if recipe.is_empty() { "recipe" } else { &recipe });
    // Names differ by more than their case. 2.x chose one that it then refused.
    let is_free = |name: &String| !branches.iter().any(|branch| same_name(branch, name));
    std::iter::once(stem.clone()).chain((2..).map(|number| format!("{stem}-{number}"))).find(is_free).unwrap_or(stem)
}

impl Engine {
    /// The line that the files belong to is another one now.
    fn line_changed(&self) {
        self.save_index();
        self.rebuild_known();
        self.forget_scan();
        self.history_changed();
    }

    /// Makes a branch at a checkpoint. New checkpoints belong to it; the files stay as they are.
    pub fn create_branch(&self, name: &str, base: &str, description: &str) -> anyhow::Result<Branch> {
        let name = js::trim(name);
        ensure!(!name.is_empty(), "Branch name is required");
        ensure!(self.find(base).is_some(), "Checkpoint {base} not found");
        if let Some(message) = self.busy() {
            bail!(message);
        }
        let branch = {
            let mut state = self.state();
            if state.branches.iter().any(|branch| same_name(branch, name)) {
                bail!("Branch \"{name}\" already exists");
            }
            let main = state.ensure_default(base, |checkpoint| self.owns(checkpoint));
            let branch = Branch {
                id: id::new_branch_id(),
                name: name.into(),
                head_checkpoint_id: base.into(),
                base_checkpoint_id: base.into(),
                parent_branch_id: state.active_branch.clone().or_else(|| Some(state.branches[main].id.clone())),
                created_at: Time::now(),
                description: Some(js::trim(description)).filter(|text| !text.is_empty()).map(String::from),
            };
            state.branches.push(branch.clone());
            (state.active_branch, state.detached) = (Some(branch.id.clone()), None);
            branch
        };
        self.line_changed();
        let event = Event::success(Action::Branch).resource(&branch.id).detail("op", "create").detail("name", branch.name.as_str());
        self.audit(event.detail("baseCheckpointId", base).detail("parentBranchId", branch.parent_branch_id.as_deref()));
        LOG.info(format!("Created the branch {} at {base}", branch.name));
        Ok(branch)
    }

    /// MC-62: a branch at the checkpoint before a recipe is replayed, so that the user can go back and compare. Without one
    /// the replay goes on all the same.
    pub fn create_what_if_branch(&self, base: &str, recipe_id: &str, intent: Option<&str>) -> Option<Branch> {
        let name = what_if_name(&self.state().branches, recipe_id);
        let intent = intent.map(js::trim).filter(|intent| !intent.is_empty()).map(|intent| format!(": {}", js::truncate(intent, 80)));
        let created = self.create_branch(&name, base, &format!("Recipe replay{}", intent.unwrap_or_default()));
        created.inspect_err(|error| LOG.warn(format!("There is no what-if branch: {error:#}"))).ok()
    }

    /// Goes to the head of a branch: the files are rewritten, and what no checkpoint has is stashed before, if that is
    /// wanted. `auto_stash` overrides the setting (`switchBranch`).
    pub fn switch_branch(&self, branch_id: &str, auto_stash: Option<bool>) -> anyhow::Result<Checkout> {
        let Some(branch) = self.state().branch(branch_id).cloned() else {
            return Ok(Checkout::refused(Refusal::Missing, TEXTS.t("checkpoint.checkout.missingBranch")));
        };
        let detail = |event: Event| event.resource(branch_id).detail("op", "switch").detail("checkout", "hard").detail("name", branch.name.as_str());
        let note = TEXTS.t_with("checkpoint.checkout.stashMessage", &[("name", &branch.name)]);
        let gone = self.go_to(&branch.head_checkpoint_id, auto_stash, &note, detail, |state| {
            (state.active_branch, state.detached) = (Some(branch.id.clone()), None);
        })?;
        Ok(Checkout { branch_id: Some(branch.id), checkpoint_id: Some(branch.head_checkpoint_id), ..gone })
    }

    /// Goes to a checkpoint. When it is the head of a branch, that branch is checked out (`checkoutCheckpoint`).
    pub fn checkout(&self, checkpoint_id: &str, auto_stash: Option<bool>) -> anyhow::Result<Checkout> {
        if self.find(checkpoint_id).is_none() {
            return Ok(Checkout::refused(Refusal::Missing, TEXTS.t("checkpoint.checkout.missingCheckpoint")));
        }
        let (branch, previous) = {
            let state = self.state();
            // Several branches can start at one checkpoint. 2.x took the first one, and so left the current branch.
            let active = state.active().filter(|branch| branch.head_checkpoint_id == checkpoint_id);
            let branch = active.or_else(|| state.branches.iter().find(|branch| branch.head_checkpoint_id == checkpoint_id));
            (branch.map(|branch| branch.id.clone()), state.active_branch.clone())
        };
        if let Some(branch) = branch {
            return self.switch_branch(&branch, auto_stash);
        }
        let note = TEXTS.t_with("checkpoint.checkout.stashMessageDetached", &[("id", &js::truncate(checkpoint_id, 11))]);
        let detail = |event: Event| event.resource(checkpoint_id).detail("op", "detached");
        let gone = self.go_to(checkpoint_id, auto_stash, &note, detail, |state| {
            state.detached = Some(Detached { checkpoint_id: checkpoint_id.into(), previous_branch_id: previous.clone() });
        })?;
        Ok(Checkout { branch_id: previous, checkpoint_id: Some(checkpoint_id.into()), detached: gone.success(), ..gone })
    }

    /// Brings the files to a checkpoint, and then lets `arrive` say what is checked out.
    fn go_to(
        &self,
        target: &str,
        auto_stash: Option<bool>,
        note: &str,
        detail: impl Fn(Event) -> Event,
        arrive: impl FnOnce(&mut super::State),
    ) -> anyhow::Result<Checkout> {
        let refuse = |reason, message: String| {
            self.audit(detail(Event::failure(Action::Checkout, &message)));
            Ok(Checkout::refused(reason, message))
        };
        if let Some(message) = self.busy() {
            return refuse(Refusal::Busy, message);
        }
        let head = self.head().context("there is no checkpoint")?;
        // Like git, and unlike 2.x, a checkout of where the workspace is leaves the changes alone.
        if head == target {
            arrive(&mut self.state());
            self.line_changed();
            return Ok(Checkout::default());
        }
        // What a stash cannot hold would be gone. 2.x overwrote it.
        let lost = self.irreplaceable(&self.tree(target)?, &self.tree(&head)?);
        if !lost.is_empty() {
            return refuse(Refusal::Dirty, TEXTS.t_with("checkpoint.checkout.notCovered", &[("paths", &lost.join(", "))]));
        }
        let mut stash_id = None;
        if !self.unsaved()?.files.is_empty() {
            if !auto_stash.unwrap_or_else(|| auto_stash_on_checkout(&*self.shared.host)) {
                return refuse(Refusal::Dirty, TEXTS.t("checkpoint.checkout.refusedDirty"));
            }
            let stashed = self.push_stash(Some(note))?;
            if !stashed.success {
                return refuse(Refusal::StashFailed, stashed.message.unwrap_or_else(|| TEXTS.t("checkpoint.checkout.stashFailed")));
            }
            stash_id = stashed.stash_id;
        }

        let options = RestoreOptions { backup: false, back_to: Some(head), ..RestoreOptions::default() };
        let failure = match self.restore(target, &options) {
            Ok(restored) => match restored.failed.first() {
                None => {
                    arrive(&mut self.state());
                    self.line_changed();
                    let event = detail(Event::success(Action::Checkout)).detail("headCheckpointId", target);
                    self.audit(stash_id.as_deref().into_iter().fold(event, |event, id| event.detail("stashId", id)));
                    LOG.info(format!("Checked out {target}"));
                    return Ok(Checkout { stash_id, restored: restored.restored, removed: restored.removed, ..Checkout::default() });
                }
                Some(file) => file.error.clone(),
            },
            Err(error) => format!("{error:#}"),
        };
        // The files are at the old head again, so the changes can come back too. 2.x left them in the stash. With a journal
        // the way back is not finished: the next start does that, and would overwrite them.
        if let Some(id) = &stash_id
            && self.journal().is_none()
            && self.pop_stash(Some(id)).is_ok_and(|popped| popped.success)
        {
            stash_id = None;
        }
        let failure = if failure.is_empty() { TEXTS.t("checkpoint.checkout.restoreFailed") } else { failure };
        Ok(Checkout { stash_id, ..refuse(Refusal::RestoreFailed, failure)? })
    }

    /// Deletes a branch without checkpoints of its own. `false` when there is none.
    pub fn delete_branch(&self, branch_id: &str) -> anyhow::Result<bool> {
        let branch = {
            let mut state = self.state();
            let Some(at) = state.branches.iter().position(|branch| branch.id == branch_id) else { return Ok(false) };
            ensure!(state.active_branch.as_deref() != Some(branch_id), TEXTS.t("checkpoint.graph.cannotDeleteActive"));
            ensure!(default_branch(&state.branches).is_none_or(|main| main.id != branch_id), TEXTS.t("checkpoint.graph.cannotDeleteMain"));
            let branch = &state.branches[at];
            ensure!(branch.head_checkpoint_id == branch.base_checkpoint_id, TEXTS.t("checkpoint.graph.cannotDeleteWithHistory"));
            let branch = state.branches.remove(at);
            // A branch that started from it starts from its parent now.
            for child in state.branches.iter_mut().filter(|child| child.parent_branch_id.as_deref() == Some(branch_id)) {
                child.parent_branch_id.clone_from(&branch.parent_branch_id);
            }
            if let Some(detached) = state.detached.as_mut().filter(|detached| detached.previous_branch_id.as_deref() == Some(branch_id)) {
                detached.previous_branch_id = None;
            }
            state.removed.insert(branch_id.into());
            branch
        };
        self.save_index();
        self.audit(Event::success(Action::Branch).resource(branch_id).detail("op", "delete").detail("name", branch.name));
        self.history_changed();
        Ok(true)
    }

    pub fn rename_branch(&self, branch_id: &str, name: &str) -> anyhow::Result<()> {
        let name = js::trim(name);
        {
            let mut state = self.state();
            ensure!(state.branch(branch_id).is_some(), TEXTS.t("checkpoint.graph.branchMissing"));
            ensure!(!name.is_empty(), TEXTS.t("checkpoint.graph.branchNameRequired"));
            ensure!(!state.branches.iter().any(|branch| branch.id != branch_id && same_name(branch, name)), TEXTS.t("checkpoint.graph.branchExists"));
            // The default branch is found by its name.
            for branch in state.branches.iter_mut().filter(|branch| branch.id == branch_id) {
                branch.name = name.into();
            }
        }
        self.save_index();
        self.audit(Event::success(Action::Branch).resource(branch_id).detail("op", "rename").detail("name", name));
        self.history_changed();
        Ok(())
    }

    /// Merges the head of one branch into another one, which is checked out for it (`mergeBranches`).
    ///
    /// 2.x wrote the changes over the files of whatever branch was checked out.
    pub fn merge_branches(&self, source_id: &str, target_id: &str) -> anyhow::Result<ApplyResult> {
        let (source, target) = {
            let state = self.state();
            (state.branch(source_id).cloned(), state.branch(target_id).cloned())
        };
        let (Some(source), Some(target)) = (source, target) else { return Ok(refused(TEXTS.t("checkpoint.checkout.missingBranch"))) };
        if source.id == target.id {
            return Ok(ApplyResult { success: true, empty: Some(true), ..ApplyResult::default() });
        }
        if let Some(message) = self.busy() {
            return Ok(refused(message));
        }
        let (source_head, target_head) = (source.head_checkpoint_id.as_str(), target.head_checkpoint_id.as_str());
        let history = self.history();
        let Some(base_id) = common_ancestor(&history, source_head, target_head) else {
            return Ok(ApplyResult { conflicts: conflicts(&["*".to_owned()]), ..ApplyResult::default() });
        };
        let (base, theirs, ours) = (self.tree(base_id)?, self.tree(source_head)?, self.tree(target_head)?);
        let (mut merged, disputed) = merge_trees(&base, &theirs, &ours);
        let disputed = self.merge_contents(&mut merged, disputed)?;

        let is_current = {
            let state = self.state();
            state.detached.is_none() && state.active().is_some_and(|active| active.id == target.id)
        };
        let mut stash_id = None;
        if !is_current {
            let gone = self.switch_branch(&target.id, None)?;
            if !gone.success() {
                return Ok(ApplyResult { message: gone.message, stash_id: gone.stash_id, ..ApplyResult::default() });
            }
            stash_id = gone.stash_id;
        }

        let detail = |event: Event| event.detail("op", "merge").detail("sourceBranchId", source_id).detail("targetBranchId", target_id);
        let disputed_paths: Vec<String> = disputed.iter().map(|conflict| conflict.path.clone()).collect();
        let changed = changes(&ours, &merged);
        let written: HashSet<&str> = changed.iter().map(|(path, _)| path).chain(&disputed_paths).map(String::as_str).collect();
        let unsaved = self.overlapping(&written.into_iter().collect::<Vec<_>>(), &[&ours, &merged, &theirs]);
        if !unsaved.is_empty() {
            self.audit(detail(Event::failure(Action::Branch, format!("dirty: {}", unsaved.join(", "))).resource(target_id)));
            let refused = refused("Working tree has overlapping uncheckpointed changes");
            return Ok(ApplyResult { conflicts: conflicts(&unsaved), stash_id, ..refused });
        }
        if !disputed.is_empty() {
            let state = MergeState {
                operation: Operation::Merge,
                source_id: source.id.clone(),
                target_id: target.id.clone(),
                source_head_id: Some(source_head.into()),
                target_head_id: target_head.into(),
                target_branch_id: Some(target.id.clone()),
                lca_id: Some(base_id.into()),
                conflict_paths: Vec::new(),
                pre_merge_checkpoint_id: Some(target_head.into()),
                source_name: Some(source.name.clone()),
                target_name: Some(target.name.clone()),
                ours_label: Some(target.name.clone()),
                theirs_label: Some(source.name.clone()),
                tags: None,
                description: None,
                label: None,
                intent: None,
                auto_merged: None,
                auto_merged_paths: None,
                inventory: None,
                created_at: None,
            };
            self.begin_conflict(state, &ours, &merged, &disputed)?;
            let event = Event::failure(Action::Branch, format!("merge conflicts: {}", disputed_paths.join(", "))).resource(target_id);
            self.audit(detail(event).detail("conflictCount", disputed_paths.len()));
            self.history_changed();
            return Ok(ApplyResult { conflicts: conflicts(&disputed_paths), merge_in_progress: Some(true), stash_id, ..ApplyResult::default() });
        }
        if changed.is_empty() {
            return Ok(ApplyResult { success: true, empty: Some(true), stash_id, ..ApplyResult::default() });
        }
        let written = self.write_files(&changed)?;
        let info = Checkpoint {
            description: format!("Merge {} into {}", source.name, target.name),
            tags: Some(vec!["merge".into(), source.name.clone(), target.name.clone()]),
            parent_checkpoint_ids: Some(vec![target_head.into(), source_head.into()]),
            ..Checkpoint::default()
        };
        let files = snapshots(&ours, &merged, &HashMap::new());
        let (id, written) = self.commit_written(written, info, files, &merged, detail(Event::success(Action::Branch)))?;
        LOG.info(format!("Merged {} into {} as {id}", source.name, target.name));
        Ok(ApplyResult {
            success: true,
            checkpoint_id: Some(id),
            stash_id,
            restored_files: written.written,
            removed_files: written.removed,
            ..ApplyResult::default()
        })
    }

    pub fn branches(&self) -> Vec<Branch> {
        self.state().branches.clone()
    }

    /// The name of the default branch is what tells it from others, so tests and pages ask for it here.
    pub fn main_branch(&self) -> Option<Branch> {
        let state = self.state();
        state.branches.iter().find(|branch| branch.name == MAIN).or_else(|| default_branch(&state.branches)).cloned()
    }
}
