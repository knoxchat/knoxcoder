// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Checkpoints for tools, the agent and the Department (the checkpoint methods of `VsCodeIde.ts`).

use crate::TEXTS;
use crate::engine::Engine;
use crate::engine::create::AgentOptions;
use crate::engine::diff::summarize;
use crate::engine::file_history::FileVersion;
use crate::engine::worktree::Worktree;
use crate::manager::{CheckpointManager, DirectRestore};
use crate::store::stash::Entry;
use anyhow::bail;
use async_trait::async_trait;
use knox_types::checkpoint::*;
use knox_types::ide::{CheckpointCipher, WorkspaceCheckpoints};
use knox_util::js;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

type Result<T> = anyhow::Result<T>;

const LISTED: usize = 15;
const MOST_LISTED: usize = 50;

fn outcome(success: bool, problem: &str) -> CheckpointOutcome {
    CheckpointOutcome { success, message: (!success).then(|| problem.into()) }
}

fn count(length: usize) -> u32 {
    u32::try_from(length).unwrap_or(u32::MAX)
}

fn given(text: Option<&str>) -> Option<String> {
    text.map(String::from)
}

#[async_trait]
impl WorkspaceCheckpoints for CheckpointManager {
    async fn before_risky_tool(&self, _tool_name: &str, session_id: Option<&str>, turn_id: Option<&str>) -> Result<Option<String>> {
        Ok(Self::before_risky_tool(self, session_id, turn_id).await)
    }

    async fn ensure_turn_checkpoint(&self, session_id: &str, turn_id: &str, tool_name: &str) -> Result<Option<String>> {
        Self::ensure_turn_checkpoint(self, session_id, turn_id, tool_name).await
    }

    async fn capture_before(&self, tool_name: &str, args: &Value) -> Result<Option<String>> {
        self.capture_tool(tool_name, args).await
    }

    async fn record_after(&self, tool_name: &str, args: &Value, before_id: Option<&str>, commit: bool) -> Result<()> {
        self.record_tool(tool_name, args, before_id, commit).await
    }

    async fn set_label(&self, checkpoint_id: &str, label: &str) -> Result<bool> {
        Self::set_label(self, checkpoint_id, Some(label.into())).await
    }

    async fn list(&self, limit: Option<usize>) -> Result<Vec<CheckpointSummary>> {
        self.ready().await;
        let Some(folder) = self.active() else { return Ok(Vec::new()) };
        let mut history = folder.engine.history();
        history.sort_by_key(|checkpoint| std::cmp::Reverse(checkpoint.created));
        history.truncate(limit.map_or(LISTED, |limit| limit.clamp(1, MOST_LISTED)));
        let branches: HashMap<String, String> = folder.engine.state().branches.iter().map(|branch| (branch.id.clone(), branch.name.clone())).collect();
        let summary = |checkpoint: crate::model::Checkpoint| CheckpointSummary {
            file_count: u32::try_from(checkpoint.listed_file_count()).ok(),
            created: checkpoint.created.to_string(),
            branch: checkpoint.branch_id.filter(|id| !id.is_empty()).map(|id| branches.get(&id).cloned().unwrap_or(id)),
            label: Some(checkpoint.label.filter(|label| !label.is_empty()).unwrap_or_else(|| checkpoint.description.clone())),
            session_id: checkpoint.session_id.or_else(|| checkpoint.conversation_context?.session_id),
            id: checkpoint.id,
            description: checkpoint.description,
        };
        Ok(history.into_iter().map(summary).collect())
    }

    async fn create(&self, description: Option<&str>, session_id: Option<&str>) -> Result<Option<String>> {
        self.create_for_agent(AgentOptions { description: given(description), session_id: given(session_id), ..AgentOptions::default() }).await
    }

    async fn delete(&self, checkpoint_id: &str) -> Result<CheckpointOutcome> {
        let deleted = Self::delete(self, checkpoint_id).await.unwrap_or_else(|error| {
            crate::engine::LOG.error(format!("Cannot delete {checkpoint_id}: {error:#}"));
            false
        });
        Ok(outcome(deleted, "Checkpoint not found or could not be deleted"))
    }

    async fn pin(&self, checkpoint_id: &str, pinned: bool) -> Result<CheckpointOutcome> {
        let changed = self.set_pinned(checkpoint_id, pinned).await.unwrap_or_else(|error| {
            crate::engine::LOG.error(format!("Cannot pin {checkpoint_id}: {error:#}"));
            false
        });
        Ok(outcome(changed, "Checkpoint not found or pin state could not be updated"))
    }

    async fn restore(&self, request: RestoreRequest) -> Result<RestoreResult> {
        let options = DirectRestore { rewind_memory: request.rewind_memory, ..DirectRestore::default() };
        Ok(self.restore_direct(&request.checkpoint_id, options).await)
    }

    async fn preview_restore(&self, checkpoint_id: &str) -> Result<Option<RestorePreview>> {
        Self::preview_restore(self, checkpoint_id).await
    }

    async fn diff(&self, request: DiffRequest) -> Result<Option<CheckpointDiffSummary>> {
        let diff = if request.compare_to_workspace {
            self.diff_with_workspace(&request.checkpoint_id).await?
        } else {
            Self::diff(self, &request.checkpoint_id, request.compare_to_checkpoint_id).await?
        };
        // Counting the lines of large files takes a while.
        Ok(match diff {
            Some(diff) => Some(tokio::task::spawn_blocking(move || summarize(diff)).await?),
            None => None,
        })
    }

    async fn create_branch(&self, request: CreateBranchRequest) -> Result<BranchResult> {
        let refused = |message: String| BranchResult { message: Some(message), ..BranchResult::default() };
        let name = js::trim(&request.name).to_owned();
        if name.is_empty() {
            return Ok(refused("Branch name is required".into()));
        }
        self.ready().await;
        let given = request.checkpoint_id.as_deref().map(js::trim).filter(|id| !id.is_empty()).map(String::from);
        let newest = || self.active()?.engine.history().into_iter().max_by_key(|checkpoint| checkpoint.created).map(|checkpoint| checkpoint.id);
        let Some(base) = given.or_else(newest) else {
            return Ok(refused("No checkpoint to branch from. Create a checkpoint first.".into()));
        };
        let description = request.description.unwrap_or_default();
        let created = self.change_at(&base, "branch", move |engine, base| engine.create_branch(&name, base, &description)).await;
        Ok(match created {
            Ok(branch) => BranchResult {
                success: true,
                branch_id: Some(branch.id),
                name: Some(branch.name),
                head_checkpoint_id: Some(branch.head_checkpoint_id),
                ..BranchResult::default()
            },
            Err(error) => refused(format!("{error:#}")),
        })
    }

    async fn switch_branch(&self, branch_id: Option<&str>, name: Option<&str>) -> Result<BranchResult> {
        self.ready().await;
        let given = |text: Option<&str>| text.map(js::trim).filter(|text| !text.is_empty()).map(String::from);
        let (id, name) = (given(branch_id), given(name));
        let branches = self.active().map(|folder| folder.engine.branches()).unwrap_or_default();
        let found = branches.into_iter().find(|branch| match (&id, &name) {
            (Some(id), _) => branch.id == *id,
            (None, Some(name)) => branch.name == *name,
            (None, None) => false,
        });
        let Some(branch) = found else {
            return Ok(BranchResult { message: Some("Checkpoint branch not found".into()), ..BranchResult::default() });
        };
        let id = branch.id.clone();
        let gone = self.change_active("checkout", move |engine| engine.switch_branch(&id, None)).await?;
        Ok(BranchResult {
            success: gone.success(),
            branch_id: gone.branch_id.or(Some(branch.id)),
            name: Some(branch.name),
            head_checkpoint_id: gone.checkpoint_id.or(Some(branch.head_checkpoint_id)),
            stashed: Some(gone.stash_id.is_some()),
            stash_id: gone.stash_id,
            message: gone.message,
        })
    }

    async fn checkout(&self, checkpoint_id: &str) -> Result<CheckoutResult> {
        let gone = self.change_at(checkpoint_id, "checkout", |engine, id| engine.checkout(id, None)).await?;
        Ok(CheckoutResult {
            success: gone.success(),
            detached: Some(gone.detached),
            checkpoint_id: gone.checkpoint_id.or_else(|| Some(checkpoint_id.into())),
            stashed: Some(gone.stash_id.is_some()),
            stash_id: gone.stash_id,
            message: gone.message,
        })
    }

    async fn cherry_pick(&self, checkpoint_id: &str) -> Result<ApplyResult> {
        self.change_at(checkpoint_id, "cherry-pick", Engine::cherry_pick).await
    }

    async fn revert(&self, checkpoint_id: &str) -> Result<ApplyResult> {
        self.change_at(checkpoint_id, "revert", |engine, id| engine.revert(id, None)).await
    }

    async fn continue_merge(&self) -> Result<ApplyResult> {
        self.change_active("merge", Engine::continue_merge).await
    }

    async fn abort_merge(&self) -> Result<CheckpointOutcome> {
        self.change_active("merge", Engine::abort_merge).await
    }

    async fn stash(&self, message: Option<&str>) -> Result<StashResult> {
        let message = given(message);
        self.change_active("stash", move |engine| engine.push_stash(message.as_deref())).await
    }

    async fn stashes(&self) -> Result<Vec<StashSummary>> {
        let summary = |entry: Entry| StashSummary {
            file_count: count(entry.file_snapshots.len()),
            id: entry.id,
            message: entry.message,
            created: entry.created_at.to_string(),
        };
        self.read_active(move |engine| Ok(engine.stashes().into_iter().map(summary).collect())).await
    }

    async fn pop_stash(&self, stash_id: Option<&str>) -> Result<ApplyResult> {
        let id = given(stash_id);
        self.change_active("stash", move |engine| engine.pop_stash(id.as_deref())).await
    }

    async fn file_history(&self, path: &str, follow: bool) -> Result<Vec<FileHistoryEntry>> {
        self.ready().await;
        let Some((folder, path)) = self.locate(path) else { return Ok(Vec::new()) };
        let entry = |version: FileVersion| FileHistoryEntry {
            checkpoint_id: version.checkpoint_id,
            description: version.description,
            created: version.created.to_string(),
            relative_path: version.path,
            deleted: version.file.is_none(),
            hash: version.file.and_then(|file| file.hash),
        };
        folder.read(move |engine| engine.file_history(&path, follow).into_iter().map(entry).collect()).await
    }

    async fn blame(&self, path: &str, at_checkpoint_id: Option<&str>) -> Result<BlameResult> {
        self.ready().await;
        let Some((folder, path)) = self.locate(path) else { bail!(TEXTS.t("checkpoint.config.noWorkspace")) };
        let at = given(at_checkpoint_id);
        folder.read(move |engine| engine.blame(&path, at.as_deref())).await?
    }

    async fn start_bisect(&self, bad_id: &str, good_id: Option<&str>) -> Result<BisectResult> {
        let good = given(good_id);
        self.change_at(bad_id, "bisect", move |engine, bad| engine.start_bisect(bad, good.as_deref())).await
    }

    async fn mark_bisect(&self, verdict: BisectVerdict) -> Result<BisectResult> {
        self.change_active("bisect", move |engine| engine.mark_bisect(verdict)).await
    }

    async fn run_bisect(&self, command: &str) -> Result<BisectResult> {
        Self::run_bisect(self, command).await
    }

    async fn reset_bisect(&self) -> Result<CheckpointOutcome> {
        self.change_active("bisect", Engine::reset_bisect).await
    }

    async fn export_patch(&self, checkpoint_id: &str) -> Result<PatchExport> {
        self.read_at(checkpoint_id, Engine::export_patch).await
    }

    async fn apply_patch(&self, patch: &str) -> Result<ApplyResult> {
        let patch = patch.to_owned();
        self.change_active("patch", move |engine| engine.apply_patch(&patch)).await
    }

    async fn materialize_worktree(&self, checkpoint_id: &str) -> Result<WorktreeResult> {
        self.change_at(checkpoint_id, "worktree", |engine, id| engine.materialize(id, None)).await
    }

    async fn worktrees(&self) -> Result<Vec<WorktreeSummary>> {
        let summary = |worktree: Worktree| WorktreeSummary {
            id: worktree.id,
            path: worktree.path,
            checkpoint_id: worktree.checkpoint_id,
            created_at: worktree.created_at,
            file_count: count(worktree.file_count),
        };
        self.read_active(move |engine| Ok(engine.worktrees().into_iter().map(summary).collect())).await
    }

    async fn remove_worktree(&self, worktree_id: &str) -> Result<CheckpointOutcome> {
        let id = worktree_id.to_owned();
        self.change_active("worktree", move |engine| engine.remove_worktree(&id)).await
    }

    async fn create_landing(&self, request: LandingCheckpointRequest) -> Result<LandingCheckpointResult> {
        Self::create_landing(self, request).await
    }

    async fn restore_landing(&self, root: &str, checkpoint_id: &str, paths: &[String]) -> Result<CheckpointOutcome> {
        let restored = Self::restore_landing(self, root, checkpoint_id, paths).await?;
        let failed: Vec<String> = restored.failed.iter().map(|file| format!("{}: {}", file.path, file.error)).collect();
        Ok(CheckpointOutcome { success: restored.success, message: (!failed.is_empty()).then(|| failed.join("; ")) })
    }

    async fn put_blobs(&self, root: &str, contents: &[String]) -> Result<()> {
        Self::put_blobs(self, root, contents).await
    }

    async fn read_blob(&self, root: &str, hash: &str) -> Result<Option<Vec<u8>>> {
        Self::read_blob(self, root, hash).await
    }

    async fn cipher(&self) -> Result<Option<Arc<dyn CheckpointCipher>>> {
        Self::cipher(self).await
    }
}

#[cfg(test)]
mod tests;
