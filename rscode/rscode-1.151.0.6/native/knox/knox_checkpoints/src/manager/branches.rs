// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The commands for branches, with their lists and messages (`autoCheckpointBranches.ts`, `autoCheckpointCommands.ts`).

use super::CheckpointManager;
use crate::TEXTS;
use crate::engine::LOG;
use crate::host::{Choice, Level};
use crate::model::Branch;
use knox_util::js;

/// What to do with a branch that the user chooses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BranchAction {
    Switch,
    /// Into the current branch.
    Merge,
    Delete,
}

impl CheckpointManager {
    /// The branches of the active folder.
    pub fn branches(&self) -> Vec<Branch> {
        self.active().map(|folder| folder.engine.branches()).unwrap_or_default()
    }

    pub fn current_branch(&self) -> Option<Branch> {
        self.active()?.engine.state().active().cloned()
    }

    fn report(&self, error: &anyhow::Error) {
        LOG.debug(format!("A branch command failed: {error:#}"));
        self.shared.host.notify(Level::Error, &format!("{error:#}"));
    }

    /// Starts a branch where the undo stack is, or at the newest checkpoint. No file changes.
    pub async fn create_branch(&self, name: &str, description: &str) -> Option<Branch> {
        let (name, description) = (js::trim(name).to_owned(), description.to_owned());
        let create = move |engine: &crate::engine::Engine| {
            let steps = engine.undo_stack();
            let current = usize::try_from(steps.current_index).ok().and_then(|index| steps.stack.get(index).cloned());
            let newest = || engine.history().into_iter().max_by_key(|checkpoint| checkpoint.created).map(|checkpoint| checkpoint.id);
            let Some(base) = current.or_else(newest) else { return Ok(None) };
            engine.create_branch(&name, &base, &description).map(Some)
        };
        match self.change_active("branch", create).await {
            Ok(Some(branch)) => {
                self.shared.host.notify(Level::Info, &TEXTS.t_with("checkpoint.auto.createdBranch", &[("name", &branch.name)]));
                Some(branch)
            }
            Ok(None) => {
                self.shared.host.notify(Level::Warning, &TEXTS.t("checkpoint.auto.noBranch"));
                None
            }
            Err(error) => {
                self.report(&error);
                None
            }
        }
    }

    /// Starts a branch to try something out, for a recipe that is replayed (`createWhatIfBranch`).
    pub async fn create_what_if_branch(&self, base_id: &str, recipe_id: &str, intent: Option<&str>) -> anyhow::Result<Option<Branch>> {
        let (recipe_id, intent) = (recipe_id.to_owned(), intent.map(String::from));
        self.change_at(base_id, "branch", move |engine, base| Ok(engine.create_what_if_branch(base, &recipe_id, intent.as_deref()))).await
    }

    /// Does something with a branch and tells the user how it went.
    pub async fn act_on_branch(&self, action: BranchAction, branch_id: &str) -> bool {
        let host = &self.shared.host;
        let name = self.branches().into_iter().find(|branch| branch.id == branch_id).map_or_else(|| branch_id.to_owned(), |branch| branch.name);
        let current = self.current_branch().map(|branch| branch.id);
        let id = branch_id.to_owned();
        let done = match action {
            BranchAction::Switch => {
                self.change_active("checkout", move |engine| engine.switch_branch(&id, None)).await.map(|checkout| match checkout.success() {
                    true => Ok(TEXTS.t_with("checkpoint.auto.checkedOutBranch", &[("name", &name)])),
                    false => Err(checkout.message.filter(|text| !text.is_empty()).unwrap_or_else(|| TEXTS.t("checkpoint.auto.branchNotFound"))),
                })
            }
            BranchAction::Merge => {
                let Some(target) = current else {
                    host.notify(Level::Error, &TEXTS.t("checkpoint.auto.noCurrentBranchToMerge"));
                    return false;
                };
                self.change_active("merge", move |engine| engine.merge_branches(&id, &target)).await.map(|merge| {
                    if merge.success {
                        return Ok(TEXTS.t_with("checkpoint.auto.mergedBranch", &[("name", &name)]));
                    }
                    let paths: Vec<&str> = merge.conflicts.iter().map(|conflict| conflict.path.as_str()).collect();
                    let conflicts = TEXTS.t_with("checkpoint.auto.mergeConflicts", &[("count", &paths.len()), ("paths", &paths.join(", "))]);
                    Err(merge.message.unwrap_or(conflicts))
                })
            }
            BranchAction::Delete if current.as_deref() == Some(branch_id) => Ok(Err(TEXTS.t("checkpoint.auto.cannotDeleteCurrent"))),
            BranchAction::Delete => self.change_active("branch", move |engine| engine.delete_branch(&id)).await.map(|deleted| match deleted {
                true => Ok(TEXTS.t("checkpoint.auto.deletedBranch")),
                false => Err(TEXTS.t("checkpoint.auto.branchNotFound")),
            }),
        };
        match done {
            Ok(Ok(text)) => host.notify(Level::Info, &text),
            Ok(Err(text)) => {
                host.notify(Level::Warning, &text);
                return false;
            }
            Err(error) => {
                self.report(&error);
                return false;
            }
        }
        true
    }

    /// Lets the user choose the branch for a command.
    pub async fn choose_branch(&self, action: BranchAction) {
        let host = &self.shared.host;
        let current = self.current_branch().map(|branch| branch.id);
        let mut branches = self.branches();
        if action != BranchAction::Switch {
            branches.retain(|branch| Some(&branch.id) != current.as_ref());
        }
        if branches.is_empty() {
            host.notify(Level::Info, &TEXTS.t("checkpoint.auto.noBranches"));
            return;
        }
        let choices = branches.iter().map(|branch| {
            let is_current = Some(&branch.id) == current.as_ref();
            let (mark, description) = if is_current { ("$(arrow-right) ", "(current)") } else { ("", js::truncate(&branch.head_checkpoint_id, 8)) };
            Choice { label: format!("{mark}{}", branch.name), description: description.into(), detail: String::new() }
        });
        let placeholder = match action {
            BranchAction::Switch => "checkpoint.auto.selectBranch",
            BranchAction::Merge => "checkpoint.auto.selectMergeSource",
            BranchAction::Delete => "checkpoint.auto.selectDeleteBranch",
        };
        if let Some(branch) = host.choose(&TEXTS.t(placeholder), choices.collect()).await.and_then(|index| branches.get(index)) {
            self.act_on_branch(action, &branch.id).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Window;

    #[tokio::test]
    async fn the_commands_make_switch_merge_and_delete_branches() {
        let window = Window::open(&["a"], &[("a/x.ts", "1")]).await;
        let (manager, host) = (&window.manager, &window.host);
        manager.choose_branch(BranchAction::Switch).await;
        assert_eq!(manager.create_branch("side", "").await, None);
        assert_eq!(host.take_shown(), ["No branches available", "No checkpoint to branch from"]);

        let first = window.checkpoint("1").await;
        let side = manager.create_branch(" side ", "").await.unwrap();
        assert_eq!((side.name.as_str(), side.base_checkpoint_id.as_str()), ("side", first.as_str()));
        assert_eq!(manager.current_branch().unwrap().id, side.id);
        assert_eq!(manager.create_branch("side", "").await, None, "the name is taken");
        assert!(!manager.act_on_branch(BranchAction::Delete, &side.id).await);
        let shown = host.take_shown();
        assert_eq!((shown.len(), shown[0].as_str(), shown[2].as_str()), (3, "Created branch: side", "Cannot delete current branch"));

        window.write("a/y.ts", "side");
        window.checkpoint("on side").await;
        // The rows are main and side.
        host.answers.lock().unwrap().push_back(0);
        manager.choose_branch(BranchAction::Switch).await;
        let shown = host.take_shown();
        assert_eq!(shown[1..], ["$(arrow-right) side", "Switched to main and restored its head."]);
        assert_eq!(window.read("a/y.ts"), "-");

        host.answers.lock().unwrap().push_back(0);
        manager.choose_branch(BranchAction::Merge).await;
        assert_eq!(host.take_shown(), ["side", "Merged branch: side"]);
        assert_eq!(window.read("a/y.ts"), "side");

        host.answers.lock().unwrap().push_back(0);
        manager.choose_branch(BranchAction::Delete).await;
        assert_eq!(host.take_shown(), ["side", "Cannot delete a branch that has checkpoints after the fork."]);
        assert!(!manager.act_on_branch(BranchAction::Switch, "nowhere").await);

        let what_if = manager.create_what_if_branch(&first, "r1", Some("try")).await.unwrap().unwrap();
        assert_eq!(what_if.base_checkpoint_id, first);
    }

    #[tokio::test]
    async fn conflicts_of_a_merge_are_named() {
        let window = Window::open(&["a"], &[("a/x.ts", "1")]).await;
        let manager = &window.manager;
        window.checkpoint("1").await;
        let main = manager.current_branch().unwrap();
        let side = manager.create_branch("side", "").await.unwrap();
        window.write("a/x.ts", "side");
        window.checkpoint("side").await;
        assert!(manager.act_on_branch(BranchAction::Switch, &main.id).await);
        window.write("a/x.ts", "main");
        window.checkpoint("main").await;
        window.host.take_shown();
        assert!(!manager.act_on_branch(BranchAction::Merge, &side.id).await);
        assert_eq!(window.host.take_shown(), ["Merge blocked: 1 conflict(s) (x.ts). Resolve those files before merging."]);
    }
}
