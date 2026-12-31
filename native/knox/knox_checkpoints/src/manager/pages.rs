// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the chat, the checkpoint list and the graph ask for, one method for each request of `knox_types::protocol::host`
//! (`graphMessages.ts`, `graphShell.ts`, the chat integration of `commands.ts`).
//!
//! Everything that goes wrong is in the answer. The pages hear of changes through [`crate::events::Event`].

use super::{CheckpointManager, DirectRestore, SessionKind};
use crate::TEXTS;
use crate::engine::branch::predecessor;
use crate::engine::branches::Checkout;
use crate::engine::create::CreateOptions;
use crate::engine::diff::Diff;
use crate::engine::{Engine, LOG};
use crate::model::{Branch, Checkpoint, FileSnapshot};
use crate::settings;
use chrono::Local;
use knox_types::checkpoint::{ApplyResult, WorktreeResult};
use knox_types::protocol::SuccessMessage;
use knox_types::protocol::host::*;
use knox_util::js;
use serde_json::Value;
use std::path::Path;

const TAG_LENGTH: usize = 80;

/// The answers to the pages.
#[derive(Clone, Copy)]
pub struct Pages<'a>(pub(super) &'a CheckpointManager);

pub(super) fn text(error: &anyhow::Error) -> String {
    format!("{error:#}")
}

pub(super) fn small(count: usize) -> u32 {
    u32::try_from(count).unwrap_or(u32::MAX)
}

fn done(result: anyhow::Result<()>) -> SuccessMessage {
    SuccessMessage { success: result.is_ok(), message: result.err().map(|error| text(&error)) }
}

fn refused(message: String) -> SuccessMessage {
    SuccessMessage { success: false, message: Some(message) }
}

/// The value, or the default after a line in the log.
fn or_default<T: Default>(result: anyhow::Result<T>, what: &str) -> T {
    result.unwrap_or_else(|error| {
        LOG.error(format!("Cannot {what}: {error:#}"));
        T::default()
    })
}

/// A checkpoint with its files (`getCheckpointDetails`).
fn details(engine: &Engine, id: &str) -> anyhow::Result<CheckpointContent> {
    let manifest = engine.load(id)?;
    let info = &manifest.info;
    let texts = engine.texts(&manifest.file_snapshots)?;
    let snapshot = |(file, content): (&FileSnapshot, Option<String>)| CheckpointSnapshot {
        relative_path: file.relative_path.clone(),
        content,
        encoding: Some(file.encoding.clone()),
        size: Some(file.size),
        last_modified: Some(file.last_modified.to_string()),
        hash: file.hash.clone(),
        deleted: file.is_deleted().then_some(true),
        change_type: file.change_type.map(|change| change.as_str().into()),
        renamed_from: file.renamed_from.clone(),
        copied_from: file.copied_from.clone(),
    };
    Ok(CheckpointContent {
        id: info.id.clone(),
        description: info.description.clone(),
        created: info.created.to_string(),
        workspace_path: info.workspace_path.clone(),
        message_id: info.message_id.clone(),
        conversation_context: info.conversation_context.as_ref().map(Into::into),
        file_snapshots: manifest.file_snapshots.iter().zip(texts).map(snapshot).collect(),
    })
}

fn content_diff(diff: Diff) -> ContentDiff {
    let file = |file: crate::engine::diff::FileDiff| ContentDiffFile {
        relative_path: file.path,
        status: file.status.as_str().into(),
        old_path: file.old_path,
        old_content: file.old_content,
        new_content: file.new_content,
        old_encoding: file.old_encoding,
        new_encoding: file.new_encoding,
    };
    ContentDiff { old_checkpoint: diff.old_checkpoint, new_checkpoint: diff.new_checkpoint, files: diff.files.into_iter().map(file).collect() }
}

fn page_branch(branch: Branch) -> CheckpointBranch {
    CheckpointBranch {
        id: branch.id,
        name: branch.name,
        head_checkpoint_id: branch.head_checkpoint_id,
        base_checkpoint_id: branch.base_checkpoint_id,
        parent_branch_id: branch.parent_branch_id,
        created_at: branch.created_at.to_string(),
        description: branch.description,
    }
}

fn switched(result: anyhow::Result<Checkout>) -> SwitchedBranch {
    match result {
        Ok(gone) => SwitchedBranch {
            success: gone.success(),
            message: gone.message,
            detached: Some(gone.detached),
            stashed: Some(gone.stash_id.is_some()),
            stash_id: gone.stash_id,
        },
        Err(error) => SwitchedBranch { message: Some(text(&error)), ..SwitchedBranch::default() },
    }
}

fn picked(result: anyhow::Result<ApplyResult>) -> PickedCheckpoint {
    match result {
        Ok(result) => PickedCheckpoint {
            success: result.success,
            empty: result.empty,
            checkpoint_id: result.checkpoint_id,
            conflicts: result.conflicts,
            message: result.message,
        },
        Err(error) => PickedCheckpoint { message: Some(text(&error)), ..PickedCheckpoint::default() },
    }
}

impl CheckpointManager {
    pub fn pages(&self) -> Pages<'_> {
        Pages(self)
    }
}

impl Pages<'_> {
    fn folders(&self) -> (Vec<WorkspaceFolder>, Option<String>) {
        let folder = |path: String| {
            let name = Path::new(&path).file_name().map_or_else(|| path.clone(), |name| name.to_string_lossy().into_owned());
            WorkspaceFolder { path, name }
        };
        let folders = self.0.folders().iter().map(|open| folder(open.engine.root.clone())).collect();
        (folders, self.0.active().map(|open| open.engine.root.clone()))
    }

    /// What the graph shows before it has rows. An engine that did not start in an empty window is still "open a folder".
    pub fn graph_shell(&self) -> CheckpointGraphShell {
        let (workspace_folders, active_workspace_path) = self.folders();
        let (state, count) = match self.0.active() {
            _ if self.0.shared.host.workspace_folders().is_empty() => ("no-workspace", 0),
            None => ("not-initialized", 0),
            Some(folder) => match folder.engine.listable_count() {
                0 => ("empty", 0),
                count => ("ready", count),
            },
        };
        CheckpointGraphShell { state: state.into(), checkpoint_count: small(count), workspace_folders: Some(workspace_folders), active_workspace_path }
    }

    pub async fn graph(&self, query: CheckpointGraphGet) -> CheckpointGraph {
        or_default(self.0.read_active(move |engine| Ok(engine.graph(&query))).await, "show the checkpoint graph")
    }

    pub async fn timeline(&self, limit: Option<usize>) -> CheckpointTimeline {
        or_default(self.0.read_active(move |engine| Ok(engine.timeline(limit))).await, "show the checkpoint timeline")
    }

    pub async fn list(&self, query: ListCheckpoints) -> CheckpointPage {
        self.0.ready().await;
        let page = match self.0.active() {
            Some(folder) => {
                let page = folder.read(move |engine| crate::engine::list::page(&engine.history(), &query)).await;
                or_default(page, "list the checkpoints")
            }
            None => CheckpointPage::default(),
        };
        let (workspace_folders, active_workspace_path) = self.folders();
        CheckpointPage { workspace_folders: Some(workspace_folders), active_workspace_path, ..page }
    }

    pub async fn details(&self, id: &str) -> CheckpointDetails {
        let details = self.0.read_at(id, details).await;
        CheckpointDetails { success: details.is_ok(), details: or_default(details.map(Some), "show the checkpoint") }
    }

    /// The checkpoint before on the same line; in 2.x it was the one before in time, also on another branch.
    pub async fn previous(&self, id: &str) -> CheckpointDetails {
        let previous = |engine: &Engine, id: &str| {
            let history = engine.history();
            let before = history.iter().find(|checkpoint| checkpoint.id == id).and_then(|checkpoint| predecessor(&history, checkpoint));
            before.map(|checkpoint| details(engine, &checkpoint.id)).transpose()
        };
        let details = or_default(self.0.read_at(id, previous).await, "show the checkpoint before");
        CheckpointDetails { success: details.is_some(), details }
    }

    /// The files that are not as in the checked-out checkpoint.
    pub async fn working_tree(&self) -> Vec<String> {
        let changed = |engine: &Engine| {
            let diff = engine.head().map(|head| engine.diff_with_workspace(&head)).transpose()?.flatten();
            Ok(diff.into_iter().flat_map(|diff| diff.files).map(|file| file.path).collect())
        };
        or_default(self.0.read_active(changed).await, "compare the workspace")
    }

    pub async fn diff(&self, request: ComputeCheckpointDiff) -> ComputedDiff {
        let id = &request.checkpoint_id;
        let diff = if request.compare_to_workspace == Some(true) {
            self.0.diff_with_workspace(id).await
        } else {
            self.0.diff(id, request.compare_to_checkpoint_id).await
        };
        let diff = or_default(diff, "compare the checkpoints").map(content_diff);
        ComputedDiff { success: diff.is_some(), diff }
    }

    pub async fn preview_restore(&self, id: &str) -> PreviewedRestore {
        match self.0.preview_restore(id).await {
            Ok(preview) => PreviewedRestore { success: preview.is_some(), preview, message: None },
            Err(error) => PreviewedRestore { message: Some(text(&error)), ..PreviewedRestore::default() },
        }
    }

    pub async fn restore(&self, request: RestoreCheckpoint) -> RestoredWithMemory {
        let options = DirectRestore {
            rewind_memory: request.rewind_memory == Some(true),
            keep_extra: request.cleanup_extra_files == Some(false),
            ..DirectRestore::default()
        };
        let restored = self.0.restore_direct(&request.checkpoint_id, options).await;
        RestoredWithMemory {
            success: restored.success,
            message: restored.message,
            memory_rewound: restored.memory_rewound,
            memory_message: restored.memory_message,
        }
    }

    pub async fn restore_files(&self, request: RestoreCheckpointFiles) -> RestoredFiles {
        let result = self.0.restore_files(&request.checkpoint_id, &request.relative_paths).await.unwrap_or_else(|error| {
            LOG.error(format!("Cannot restore files of {}: {error:#}", request.checkpoint_id));
            crate::engine::restore::FilesRestored::failed(&request.relative_paths.join(", "), text(&error))
        });
        self.0.tell_restored_files(&result);
        RestoredFiles { success: result.success, restored_files: result.restored, failed_files: result.failed }
    }

    pub async fn pin(&self, request: PinCheckpoint) -> SuccessMessage {
        SuccessMessage { success: or_default(self.0.set_pinned(&request.checkpoint_id, request.pinned).await, "pin the checkpoint"), message: None }
    }

    pub async fn set_tag(&self, request: SetCheckpointTag) -> SuccessMessage {
        let tag = js::trim(&request.tag);
        if tag.is_empty() {
            return refused(TEXTS.t("checkpoint.graph.tagEmpty"));
        }
        if js::len(tag) > TAG_LENGTH {
            return refused(TEXTS.t("checkpoint.graph.tagTooLong"));
        }
        match self.0.set_tag(&request.checkpoint_id, tag, request.present).await {
            Ok(true) => SuccessMessage { success: true, message: None },
            Ok(false) => refused(TEXTS.t("checkpoint.graph.tagMissing")),
            Err(error) => refused(text(&error)),
        }
    }

    /// Deletes checkpoints one after another; one that fails does not stop the others.
    pub async fn delete(&self, ids: &[String]) -> DeletedCheckpoints {
        let mut results = Vec::new();
        let mut success = true;
        for id in ids {
            let deleted = or_default(self.0.delete(id).await, "delete the checkpoint");
            success &= deleted;
            results.push(DeletedCheckpoint { checkpoint_id: id.clone(), success: deleted });
        }
        DeletedCheckpoints { success, results: Some(results) }
    }

    pub async fn create_branch(&self, request: CreateCheckpointBranch) -> CreatedBranch {
        let (name, description) = (request.name, request.description.unwrap_or_default());
        let created = self.0.change_at(&request.base_checkpoint_id, "branch", move |engine, base| engine.create_branch(&name, base, &description));
        match created.await {
            Ok(branch) => CreatedBranch { success: true, branch: Some(page_branch(branch)), message: None },
            Err(error) => CreatedBranch { message: Some(text(&error)), ..CreatedBranch::default() },
        }
    }

    pub async fn rename_branch(&self, request: RenameCheckpointBranch) -> SuccessMessage {
        done(self.0.change_active("branch", move |engine| engine.rename_branch(&request.branch_id, &request.name)).await)
    }

    pub async fn delete_branch(&self, id: &str) -> SuccessMessage {
        let id = id.to_owned();
        match self.0.change_active("branch", move |engine| engine.delete_branch(&id)).await {
            Ok(success) => SuccessMessage { success, message: None },
            Err(error) => refused(text(&error)),
        }
    }

    pub async fn switch_branch(&self, id: &str) -> SwitchedBranch {
        let id = id.to_owned();
        switched(self.0.change_active("checkout", move |engine| engine.switch_branch(&id, None)).await)
    }

    pub async fn merge_branches(&self, request: MergeCheckpointBranches) -> MergedBranches {
        let merge = move |engine: &Engine| engine.merge_branches(&request.source_branch_id, &request.target_branch_id);
        match self.0.change_active("merge", merge).await {
            Ok(result) => MergedBranches {
                success: result.success,
                merge_in_progress: Some(result.merge_in_progress == Some(true)),
                message: (!result.success).then(|| result.message.filter(|text| !text.is_empty()).unwrap_or_else(|| TEXTS.t("checkpoint.graph.mergeFailed"))),
                conflicts: result.conflicts,
            },
            Err(error) => MergedBranches { message: Some(text(&error)), ..MergedBranches::default() },
        }
    }

    pub async fn checkout(&self, id: &str) -> SwitchedBranch {
        switched(self.0.change_at(id, "checkout", |engine, id| engine.checkout(id, None)).await)
    }

    pub async fn cherry_pick(&self, id: &str) -> PickedCheckpoint {
        picked(self.0.change_at(id, "cherry-pick", Engine::cherry_pick).await)
    }

    pub async fn revert(&self, id: &str) -> PickedCheckpoint {
        picked(self.0.change_at(id, "revert", |engine, id| engine.revert(id, None)).await)
    }

    /// Writes the files of a checkpoint to a folder and shows it.
    pub async fn materialize_worktree(&self, id: &str) -> WorktreeResult {
        let written = self.0.change_at(id, "worktree", |engine, id| engine.materialize(id, None)).await;
        let result = written.unwrap_or_else(|error| WorktreeResult { message: Some(text(&error)), ..WorktreeResult::default() });
        if let Some(path) = result.path.as_deref().filter(|_| result.success) {
            self.0.shared.host.reveal(Path::new(path));
        }
        result
    }

    pub fn activate(&self, root: &str) -> SuccessMessage {
        SuccessMessage { success: self.0.activate(root), message: None }
    }

    /// The numbers of the last days. The recipes of the project and of all projects come from the app.
    pub async fn dashboard(&self, days: Option<f64>) -> Option<PerformanceDashboard> {
        let mut dashboard = or_default(self.0.read_active(move |engine| engine.dashboard(days)).await.map(Some), "show the checkpoint dashboard")?;
        if let Some(metrics) = &mut dashboard.recipe_metrics
            && let Some((project, global)) = self.0.shared.host.recipe_counts().await
        {
            (metrics.project_count, metrics.global_count) = (Some(small(project)), Some(small(global)));
        }
        Some(dashboard)
    }

    pub async fn analyze(&self, id: &str) -> AnalyzedCheckpoint {
        match self.0.read_at(id, Engine::analyze).await {
            Ok(analysis) => AnalyzedCheckpoint { success: analysis.is_some(), analysis, message: None },
            Err(error) => AnalyzedCheckpoint { message: Some(text(&error)), ..AnalyzedCheckpoint::default() },
        }
    }

    pub async fn suggest_groups(&self, limit: Option<usize>) -> SuggestedGroups {
        let groups = self.0.read_active(move |engine| Ok(engine.suggest_groups(limit))).await;
        SuggestedGroups { success: groups.is_ok(), groups: or_default(groups, "suggest groups of checkpoints") }
    }

    pub fn config(&self) -> CheckpointConfigResponse {
        let shared = &self.0.shared;
        let config = serde_json::from_value(settings::page_config(&*shared.host, shared.config_file()).into()).unwrap_or_default();
        CheckpointConfigResponse { status: "success".into(), config: Some(config) }
    }

    /// Saves the settings page. The new settings count at once.
    pub async fn save_config(&self, config: &CheckpointConfig) -> CheckpointConfigResponse {
        let shared = self.0.shared.clone();
        let saved = match serde_json::to_value(config) {
            Ok(Value::Object(config)) => settings::save_page_config(&*shared.host, shared.config_file(), &config).await,
            _ => Err(anyhow::anyhow!("the settings are not an object")),
        };
        let applied = match saved {
            Ok(()) => tokio::task::spawn_blocking(move || shared.reload_settings()).await.map_err(anyhow::Error::from),
            Err(error) => Err(error),
        };
        let success = applied.is_ok();
        or_default(applied, "save the checkpoint settings");
        CheckpointConfigResponse { status: if success { "success" } else { "error" }.into(), config: None }
    }

    fn find(&self, get: impl Fn(&Engine) -> Option<String>) -> Option<String> {
        self.0.active().iter().chain(&self.0.folders()).find_map(|folder| get(&folder.engine))
    }

    pub fn checkpoint_for_message(&self, message_id: &str) -> CreatedCheckpoint {
        let checkpoint_id = self.find(|engine| engine.state().messages.get(message_id).cloned());
        CreatedCheckpoint { success: checkpoint_id.is_some(), checkpoint_id }
    }

    pub fn checkpoint_for_stable_id(&self, stable_id: &str) -> Option<String> {
        self.find(|engine| engine.state().stable_ids.get(stable_id).cloned())
    }

    /// The checkpoint after an answer of the agent (`afterAgentResponse`), when the user wants them and something changed.
    pub async fn create_for_message(&self, request: CreateCheckpointForMessage) -> Option<String> {
        self.0.ready().await;
        if !self.0.is_ready() || !settings::ai_checkpoints(&*self.0.shared.host) {
            return None;
        }
        let create = async {
            if !self.0.has_changes().await? {
                return Ok(None);
            }
            self.0.use_session(SessionKind::Chat).await?;
            let description = request.description.filter(|text| !text.is_empty());
            let description = description.unwrap_or_else(|| format!("Agent response - {}", Local::now().format("%-I:%M:%S %p")));
            // As in 2.x the conversation is not saved: a checkpoint of the user's message would not be in the list.
            self.0.create_for_message(&request.message_id, Some(description), request.stable_id, None, None).await
        };
        or_default(create.await, "make a checkpoint after the answer")
    }

    /// The checkpoint that the user made with a description (`createManualCheckpoint` of the chat integration).
    pub async fn create_manual(&self, description: &str) -> anyhow::Result<Option<String>> {
        self.0.ready().await;
        if !self.0.is_ready() {
            return Ok(None);
        }
        self.0.use_session(SessionKind::Manual).await?;
        self.0.create(CreateOptions { description: Some(format!("Manual: {description}")), tags: vec!["manual".into()], ..CreateOptions::default() }).await
    }

    /// The checkpoints of the active folder, the newest first.
    pub(super) fn history(&self) -> Vec<Checkpoint> {
        let mut history = self.0.active().map(|folder| folder.engine.history()).unwrap_or_default();
        history.sort_by_key(|checkpoint| std::cmp::Reverse(checkpoint.created));
        history
    }
}
