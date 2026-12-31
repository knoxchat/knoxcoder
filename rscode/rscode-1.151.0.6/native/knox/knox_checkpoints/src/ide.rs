// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Checkpoints for tools, the agent and the Department (the checkpoint methods of `VsCodeIde.ts`).

use crate::engine::create::AgentOptions;
use crate::engine::diff::summarize;
use crate::manager::{CheckpointManager, DirectRestore};
use anyhow::bail;
use async_trait::async_trait;
use knox_types::checkpoint::*;
use knox_types::ide::{CheckpointCipher, WorkspaceCheckpoints};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

type Result<T> = anyhow::Result<T>;

const LISTED: usize = 15;
const MOST_LISTED: usize = 50;

fn outcome(success: bool, problem: &str) -> CheckpointOutcome {
    CheckpointOutcome { success, message: (!success).then(|| problem.into()) }
}

fn given(text: Option<&str>) -> Option<String> {
    text.map(String::from)
}

#[async_trait]
impl WorkspaceCheckpoints for CheckpointManager {
    async fn before_risky_tool(&self, _tool_name: &str, _session_id: Option<&str>, _turn_id: Option<&str>) -> Result<Option<String>> {
        bail!("automatic checkpoints are not ported yet")
    }

    async fn ensure_turn_checkpoint(&self, session_id: &str, turn_id: &str, tool_name: &str) -> Result<Option<String>> {
        Self::ensure_turn_checkpoint(self, session_id, turn_id, tool_name).await
    }

    async fn capture_before(&self, _tool_name: &str, _args: &Value) -> Result<Option<String>> {
        bail!("undo of single tools is not ported yet")
    }

    async fn record_after(&self, _tool_name: &str, _args: &Value, _before_id: Option<&str>, _commit: bool) -> Result<()> {
        bail!("undo of single tools is not ported yet")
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

    async fn create_branch(&self, _request: CreateBranchRequest) -> Result<BranchResult> {
        bail!("checkpoint branches are not ported yet")
    }

    async fn switch_branch(&self, _branch_id: Option<&str>, _name: Option<&str>) -> Result<BranchResult> {
        bail!("checkpoint branches are not ported yet")
    }

    async fn checkout(&self, _checkpoint_id: &str) -> Result<CheckoutResult> {
        bail!("checkpoint branches are not ported yet")
    }

    async fn cherry_pick(&self, _checkpoint_id: &str) -> Result<ApplyResult> {
        bail!("cherry-pick is not ported yet")
    }

    async fn revert(&self, _checkpoint_id: &str) -> Result<ApplyResult> {
        bail!("cherry-pick is not ported yet")
    }

    async fn continue_merge(&self) -> Result<ApplyResult> {
        bail!("merging is not ported yet")
    }

    async fn abort_merge(&self) -> Result<CheckpointOutcome> {
        bail!("merging is not ported yet")
    }

    async fn stash(&self, _message: Option<&str>) -> Result<StashResult> {
        bail!("the stash is not ported yet")
    }

    async fn stashes(&self) -> Result<Vec<StashSummary>> {
        bail!("the stash is not ported yet")
    }

    async fn pop_stash(&self, _stash_id: Option<&str>) -> Result<ApplyResult> {
        bail!("the stash is not ported yet")
    }

    async fn file_history(&self, _path: &str, _follow: bool) -> Result<Vec<FileHistoryEntry>> {
        bail!("the file history is not ported yet")
    }

    async fn blame(&self, _path: &str, _at_checkpoint_id: Option<&str>) -> Result<BlameResult> {
        bail!("blame is not ported yet")
    }

    async fn start_bisect(&self, _bad_id: &str, _good_id: Option<&str>) -> Result<BisectResult> {
        bail!("bisect is not ported yet")
    }

    async fn mark_bisect(&self, _verdict: BisectVerdict) -> Result<BisectResult> {
        bail!("bisect is not ported yet")
    }

    async fn run_bisect(&self, _command: &str) -> Result<BisectResult> {
        bail!("bisect is not ported yet")
    }

    async fn reset_bisect(&self) -> Result<CheckpointOutcome> {
        bail!("bisect is not ported yet")
    }

    async fn export_patch(&self, _checkpoint_id: &str) -> Result<PatchExport> {
        bail!("patches are not ported yet")
    }

    async fn apply_patch(&self, _patch: &str) -> Result<ApplyResult> {
        bail!("patches are not ported yet")
    }

    async fn materialize_worktree(&self, _checkpoint_id: &str) -> Result<WorktreeResult> {
        bail!("worktrees are not ported yet")
    }

    async fn worktrees(&self) -> Result<Vec<WorktreeSummary>> {
        bail!("worktrees are not ported yet")
    }

    async fn remove_worktree(&self, _worktree_id: &str) -> Result<CheckpointOutcome> {
        bail!("worktrees are not ported yet")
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
