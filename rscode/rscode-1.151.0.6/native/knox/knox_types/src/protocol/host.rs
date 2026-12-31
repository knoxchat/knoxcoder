// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the UI asks the editor host (`protocol/ideWebview.ts`): files and diffs, sign-in, and the checkpoint pages.
//! `Ide` methods the webview reached over messages are plain calls now, so they are not repeated here.

use super::oauth::{KnoxOAuthStatus, OpenRouterOAuthStatus};
use super::{SuccessMessage, requests};
use crate::checkpoint::{CheckpointConflict, CheckpointRef, FailedFile, RestorePreview, WorktreeResult, data};
use crate::{MessageContent, RangeInFileWithContents};
use indexmap::IndexMap;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

data! {
    pub struct BatchResult { pub total_files: u32, pub success_files: u32, pub failed_files: Vec<String> }
    pub struct PendingFile { pub filepath: String, pub num_diffs: u32, pub selected: bool }

    pub struct ConversationContext { pub message_content: String, pub role: String, pub timestamp: String, pub index: u32 }
    pub struct RestoredWithMemory { pub success: bool, pub message: Option<String>, pub memory_rewound: Option<bool>, pub memory_message: Option<String> }
    pub struct CreatedCheckpoint { pub success: bool, pub checkpoint_id: Option<String> }
    /// `cancelled`: the user closed the save dialog.
    pub struct Exported { pub success: bool, pub cancelled: Option<bool>, pub path: Option<String>, pub message: Option<String> }

    pub struct WorkspaceFolder { pub path: String, pub name: String }
    /// `state`: no-workspace, not-initialized, empty or ready.
    pub struct CheckpointGraphShell {
        pub state: String,
        pub checkpoint_count: u32,
        pub workspace_folders: Option<Vec<WorkspaceFolder>>,
        pub active_workspace_path: Option<String>,
    }
    pub struct GraphColumnWidths { pub date: Option<f32>, pub kind: Option<f32>, pub id: Option<f32> }
    /// Column, filter and view choices of the Checkpoint Graph, kept per window.
    pub struct CheckpointGraphUiState {
        pub hidden_columns: Option<Vec<String>>,
        pub column_widths: Option<GraphColumnWidths>,
        pub mute: Option<bool>,
        pub details_location: Option<String>,
        pub date_style: Option<String>,
        pub branch_ids: Option<Vec<String>>,
        pub active_branch_only: Option<bool>,
        pub lane_colors: Option<Vec<String>>,
        pub file_view: Option<String>,
    }
    pub struct MemoryViewUiState { pub active_tab_id: Option<String> }

    pub struct FileChangeCounts { pub added: u32, pub modified: u32, pub deleted: u32 }
    /// `kind`: manual, auto, ai, merge or branch-point.
    pub struct GraphNode {
        pub id: String,
        /// The label when there is one.
        pub description: String,
        pub label: Option<String>,
        /// What the user asked for, when it was recorded (MC-61).
        pub intent: Option<String>,
        pub created: String,
        pub kind: String,
        pub branch_id: Option<String>,
        pub parents: Vec<String>,
        pub tags: Vec<String>,
        pub file_changes: FileChangeCounts,
        /// Relative, capped as in list search.
        pub changed_paths: Vec<String>,
        /// New path → old path of the renamed files (CP-40).
        pub renamed_from: Option<IndexMap<String, String>>,
        pub session_id: Option<String>,
        pub short_id: String,
        pub pinned: bool,
    }
    pub struct GraphBranch { pub id: String, pub name: String, pub head_checkpoint_id: String, pub base_checkpoint_id: String, pub color: String, pub is_active: bool }
    pub struct DetachedHead { pub checkpoint_id: String, pub previous_branch_id: Option<String> }
    /// `operation`: merge, cherry_pick or revert.
    pub struct MergeInProgress { pub operation: String, pub source_name: Option<String>, pub target_name: Option<String>, pub conflict_paths: Vec<String> }
    pub struct BisectInProgress { pub current_id: Option<String>, pub remaining: u32, pub first_bad_id: Option<String> }
    pub struct CheckpointGraph {
        pub nodes: Vec<GraphNode>,
        pub branches: Vec<GraphBranch>,
        pub head_checkpoint_id: Option<String>,
        pub has_more: Option<bool>,
        pub stash_count: Option<u32>,
        pub detached_from: Option<DetachedHead>,
        pub merge_in_progress: Option<MergeInProgress>,
        pub bisect_in_progress: Option<BisectInProgress>,
    }

    pub struct CompareCatalogEntry { pub id: String, pub description: String, pub date_created: String }
    pub struct CheckpointFileStats { pub total: u32, pub created: u32, pub deleted: u32, pub modified: u32 }
    /// A checkpoint in the list. `session_id` is the chat's session, also when only its conversation context has it.
    pub struct CheckpointRow {
        pub id: String,
        pub description: String,
        pub date_created: String,
        pub workspace_path: Option<String>,
        pub message_id: Option<String>,
        pub session_id: Option<String>,
        pub conversation_context: Option<ConversationContext>,
        pub pinned: bool,
        pub tags: Vec<String>,
        /// Relative, the first ones only.
        pub changed_paths: Vec<String>,
        pub file_stats: CheckpointFileStats,
    }
    pub struct CheckpointPage {
        pub checkpoints: Vec<CheckpointRow>,
        pub total: u32,
        pub offset: u32,
        pub limit: u32,
        pub has_more: bool,
        pub compare_catalog: Vec<CompareCatalogEntry>,
        pub active_workspace_path: Option<String>,
        pub workspace_folders: Option<Vec<WorkspaceFolder>>,
    }
    pub struct CheckpointSnapshot {
        pub relative_path: String,
        pub content: Option<String>,
        /// utf8, utf16le, utf16be, or base64 for binary files.
        pub encoding: Option<String>,
        pub size: Option<u64>,
        pub last_modified: Option<String>,
        pub hash: Option<String>,
        pub deleted: Option<bool>,
        /// created, modified or deleted.
        pub change_type: Option<String>,
        pub renamed_from: Option<String>,
        pub copied_from: Option<String>,
    }
    /// A checkpoint with its files.
    pub struct CheckpointContent {
        pub id: String,
        pub description: String,
        pub created: String,
        pub workspace_path: Option<String>,
        pub message_id: Option<String>,
        pub conversation_context: Option<ConversationContext>,
        pub file_snapshots: Vec<CheckpointSnapshot>,
    }
    pub struct CheckpointDetails { pub success: bool, pub details: Option<CheckpointContent> }

    pub struct ContentDiffFile {
        pub relative_path: String,
        pub status: String,
        /// Where a renamed or copied file comes from (CP-40).
        pub old_path: Option<String>,
        pub old_content: Option<String>,
        pub new_content: Option<String>,
        pub old_encoding: Option<String>,
        pub new_encoding: Option<String>,
    }
    pub struct ContentDiff { pub old_checkpoint: Option<CheckpointRef>, pub new_checkpoint: CheckpointRef, pub files: Vec<ContentDiffFile> }
    pub struct ComputedDiff { pub success: bool, pub diff: Option<ContentDiff> }
    pub struct PreviewedRestore { pub success: bool, pub preview: Option<RestorePreview>, pub message: Option<String> }
    pub struct RestoredFiles { pub success: bool, pub restored_files: Vec<String>, pub failed_files: Vec<FailedFile> }
    pub struct DeletedCheckpoint { pub checkpoint_id: String, pub success: bool }
    pub struct DeletedCheckpoints { pub success: bool, pub results: Option<Vec<DeletedCheckpoint>> }
    /// `status`: success or error.
    pub struct CheckpointConfigResponse { pub status: String, pub config: Option<CheckpointConfig> }

    pub struct StoragePoint { pub timestamp: String, pub total_bytes: u64, pub checkpoint_data_bytes: u64, pub blob_count: u64, pub checkpoint_count: u64 }
    pub struct CreationBucket { pub bucket: String, pub count: u32 }
    pub struct RestorationEvent {
        pub timestamp: String,
        pub checkpoint_id: String,
        pub success: bool,
        pub duration_ms: f64,
        pub files_restored: u32,
        pub files_failed: u32,
        pub error: Option<String>,
    }
    pub struct RecipeMetrics {
        pub attempts: u32,
        pub applied: u32,
        pub failed_verify: u32,
        pub reverted: u32,
        pub llm_calls_avoided: u32,
        pub tokens_saved: u64,
        pub wrong_apply_rate: f64,
        pub slot_replays: Option<u32>,
        pub near_misses: Option<u32>,
        pub skips: Option<u32>,
        pub skip_reasons: Option<IndexMap<String, u32>>,
        pub project_count: Option<u32>,
        pub global_count: Option<u32>,
    }
    pub struct AiSessionMetrics {
        pub session_id: String,
        pub started_at: String,
        pub ended_at: Option<String>,
        pub files_changed: u32,
        pub lines_added: Option<u32>,
        pub lines_deleted: Option<u32>,
        pub checkpoints_created: u32,
        pub rollbacks: Option<u32>,
        pub duration_seconds: f64,
    }
    pub struct PerformanceSummary {
        pub total_checkpoints_created: u32,
        pub total_restorations: u32,
        pub restoration_success_rate: f64,
        pub avg_creation_time_ms: f64,
        pub avg_restoration_time_ms: f64,
        pub total_ai_sessions: u32,
        pub avg_changes_per_session: f64,
        pub total_rollbacks: u32,
    }
    pub struct PerformanceDashboard {
        pub current_storage: StoragePoint,
        pub storage_history: Vec<StoragePoint>,
        pub creation_frequency: Vec<CreationBucket>,
        pub restoration_events: Vec<RestorationEvent>,
        pub recipe_metrics: Option<RecipeMetrics>,
        pub ai_session_metrics: Vec<AiSessionMetrics>,
        pub summary: PerformanceSummary,
    }

    pub struct SharedBundle {
        pub id: String,
        pub description: String,
        pub shared_at: String,
        pub checkpoint_count: u32,
        pub checkpoint_ids: Vec<String>,
        pub file_path: String,
        pub shared_by: String,
        pub machine_id: String,
        pub hmac_sha256: Option<String>,
        pub hmac_key_id: Option<String>,
        pub exists: bool,
    }
    pub struct AuditRecord {
        pub id: String,
        pub timestamp: String,
        pub user_id: String,
        pub machine_id: String,
        pub action: String,
        pub resource_type: String,
        pub resource_id: String,
        pub outcome: String,
        pub details: String,
    }
    pub struct SharedBundles { pub success: bool, pub bundles: Vec<SharedBundle>, pub audit_records: Vec<AuditRecord> }
    pub struct SharedResult { pub success: bool, pub cancelled: Option<bool>, pub bundle: Option<SharedBundle>, pub message: Option<String> }
    pub struct ImportedBundle { pub success: bool, pub imported_count: Option<u32>, pub cancelled: Option<bool>, pub message: Option<String> }

    pub struct TimelineMetadata { pub message_content: Option<String>, pub role: Option<String> }
    pub struct TimelineCheckpoint {
        pub id: String,
        pub description: String,
        pub created: String,
        #[serde(rename = "type")]
        pub kind: String,
        pub branch_id: Option<String>,
        pub parent_id: Option<String>,
        pub tags: Vec<String>,
        pub file_changes: Option<FileChangeCounts>,
        pub metadata: Option<TimelineMetadata>,
        pub is_incremental: bool,
    }
    pub struct TimelineBranch { pub id: String, pub name: String, pub color: String, pub base_checkpoint_id: String, pub checkpoints: Vec<String>, pub is_active: bool }
    pub struct CheckpointTimeline { pub success: bool, pub checkpoints: Vec<TimelineCheckpoint>, pub branches: Vec<TimelineBranch>, pub active_branch_id: Option<String> }

    pub struct CheckpointBranch {
        pub id: String,
        pub name: String,
        pub head_checkpoint_id: String,
        pub base_checkpoint_id: String,
        pub parent_branch_id: Option<String>,
        pub created_at: String,
        pub description: Option<String>,
    }
    pub struct CreatedBranch { pub success: bool, pub branch: Option<CheckpointBranch>, pub message: Option<String> }
    pub struct MergedBranches { pub success: bool, pub conflicts: Vec<CheckpointConflict>, pub merge_in_progress: Option<bool>, pub message: Option<String> }
    pub struct SwitchedBranch { pub success: bool, pub message: Option<String>, pub detached: Option<bool>, pub stash_id: Option<String>, pub stashed: Option<bool> }
    pub struct PickedCheckpoint { pub success: bool, pub empty: Option<bool>, pub checkpoint_id: Option<String>, pub conflicts: Vec<CheckpointConflict>, pub message: Option<String> }

    pub struct RiskFactor { pub category: String, pub description: String, pub weight: f64, pub affected_files: Vec<String> }
    /// `level`: Low, Medium, High or Critical.
    pub struct RiskAssessment { pub level: String, pub score: f64, pub factors: Vec<RiskFactor>, pub recommendations: Vec<String> }
    pub struct AffectedFeature { pub name: String, pub impact_level: String, pub changed_files: Vec<String> }
    /// `scope`: Isolated, Module, CrossModule or SystemWide.
    pub struct ImpactAnalysis {
        pub affected_features: Vec<AffectedFeature>,
        pub affected_layers: Vec<String>,
        pub scope: String,
        pub unique_directories: u32,
        pub test_files_changed: bool,
        pub lines_added: u32,
        pub lines_deleted: u32,
    }
    /// `kind`: session, time or path.
    pub struct GroupingSuggestion { pub id: String, pub kind: String, pub group_name: String, pub rationale: String, pub confidence: f64, pub checkpoint_ids: Vec<String> }
    pub struct AnalysisCounts { pub changed: u32, pub created: u32, pub deleted: u32, pub modified: u32, pub binary: u32, pub config: u32, pub lockfile: u32, pub tests: u32 }
    pub struct CheckpointAnalysis {
        pub checkpoint_id: String,
        pub generated_description: String,
        pub risk_assessment: RiskAssessment,
        pub impact_analysis: ImpactAnalysis,
        pub grouping_suggestion: Option<GroupingSuggestion>,
        pub counts: AnalysisCounts,
    }
    pub struct AnalyzedCheckpoint { pub success: bool, pub analysis: Option<CheckpointAnalysis>, pub message: Option<String> }
    pub struct SuggestedGroups { pub success: bool, pub groups: Vec<GroupingSuggestion> }
}

/// The settings page of the checkpoints. The host merges a file that people edit, so a field of the wrong type has its
/// default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckpointConfig {
    pub max_checkpoints: i64,
    pub retention_days: i64,
    pub max_storage_bytes: i64,
    pub max_files_per_checkpoint: i64,
    pub max_file_size_bytes: i64,
    pub capture_binary_files: bool,
    pub enable_compression: bool,
    pub encrypt_at_rest: bool,
    pub enable_auto_checkpoints: bool,
    pub tracked_extensions: Vec<String>,
    pub auto_cleanup: bool,
    pub cleanup_interval_hours: i64,
    pub auto_enabled: bool,
    pub auto_min_interval_ms: i64,
    pub auto_file_change_threshold: i64,
    pub auto_show_notifications: bool,
}

impl CheckpointConfig {
    pub const TRACKED_EXTENSIONS: [&str; 23] = [
        "js", "jsx", "ts", "tsx", "py", "java", "cpp", "c", "cs", "go", "rs", "php", "rb", "swift", "kt", "html", "css", "scss", "json", "yaml", "yml", "md",
        "txt",
    ];
}

impl Default for CheckpointConfig {
    fn default() -> Self {
        Self {
            max_checkpoints: 1000,
            retention_days: 7,
            max_storage_bytes: 1_000_000_000,
            max_files_per_checkpoint: 10_000,
            max_file_size_bytes: 5_242_880,
            capture_binary_files: true,
            enable_compression: true,
            encrypt_at_rest: false,
            enable_auto_checkpoints: true,
            tracked_extensions: Self::TRACKED_EXTENSIONS.map(String::from).into(),
            auto_cleanup: true,
            cleanup_interval_hours: 24,
            auto_enabled: true,
            auto_min_interval_ms: 60_000,
            auto_file_change_threshold: 5,
            auto_show_notifications: false,
        }
    }
}

impl<'de> Deserialize<'de> for CheckpointConfig {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let config = match Value::deserialize(deserializer)? {
            Value::Object(config) => config,
            _ => Map::new(),
        };
        let number = |key: &str, default: i64| match config.get(key) {
            Some(Value::Number(number)) => number.as_i64().or_else(|| number.as_f64().map(|number| number as i64)).unwrap_or(default),
            Some(Value::String(text)) => text.trim().parse().unwrap_or(default),
            _ => default,
        };
        let flag = |key: &str, default: bool| config.get(key).and_then(Value::as_bool).unwrap_or(default);
        let extensions = config.get("trackedExtensions").and_then(Value::as_array);
        let extensions = extensions.map(|extensions| extensions.iter().filter_map(Value::as_str).map(String::from).collect());
        let default = Self::default();
        Ok(Self {
            max_checkpoints: number("maxCheckpoints", default.max_checkpoints),
            retention_days: number("retentionDays", default.retention_days),
            max_storage_bytes: number("maxStorageBytes", default.max_storage_bytes),
            max_files_per_checkpoint: number("maxFilesPerCheckpoint", default.max_files_per_checkpoint),
            max_file_size_bytes: number("maxFileSizeBytes", default.max_file_size_bytes),
            capture_binary_files: flag("captureBinaryFiles", default.capture_binary_files),
            enable_compression: flag("enableCompression", default.enable_compression),
            encrypt_at_rest: flag("encryptAtRest", default.encrypt_at_rest),
            enable_auto_checkpoints: flag("enableAutoCheckpoints", default.enable_auto_checkpoints),
            tracked_extensions: extensions.unwrap_or(default.tracked_extensions),
            auto_cleanup: flag("autoCleanup", default.auto_cleanup),
            cleanup_interval_hours: number("cleanupIntervalHours", default.cleanup_interval_hours),
            auto_enabled: flag("autoEnabled", default.auto_enabled),
            auto_min_interval_ms: number("autoMinIntervalMs", default.auto_min_interval_ms),
            auto_file_change_threshold: number("autoFileChangeThreshold", default.auto_file_change_threshold),
            auto_show_notifications: flag("autoShowNotifications", default.auto_show_notifications),
        })
    }
}

requests! {
    /// Every request the editor host answers.
    HOST:
    "knoxchat/listModels" => KnoxListModels -> Vec<Value>;
    "openrouter/listModels" => OpenRouterListModels -> Vec<Value>;
    "knoxchat/oauth/status" => KnoxOAuthStatusGet -> KnoxOAuthStatus;
    "knoxchat/oauth/start" => KnoxOAuthStart -> ();
    "knoxchat/oauth/cancel" => KnoxOAuthCancel -> ();
    "knoxchat/oauth/signOut" => KnoxOAuthSignOut -> ();
    "openrouter/oauth/status" => OpenRouterOAuthStatusGet -> OpenRouterOAuthStatus;
    "openrouter/oauth/start" => OpenRouterOAuthStart -> ();
    "openrouter/oauth/cancel" => OpenRouterOAuthCancel -> ();
    "openrouter/oauth/signOut" => OpenRouterOAuthSignOut -> ();

    "applyToFile" => ApplyToFile { text: String, stream_id: String, cur_selected_model_title: String, filepath: Option<String> } -> ();
    /// `prev_file_content` `None` deletes the file.
    "overwriteFile" => OverwriteFile { filepath: String, prev_file_content: Option<String> } -> ();
    "insertAtCursor" => InsertAtCursor { text: String } -> ();
    "acceptDiff" => AcceptDiff { filepath: String, stream_id: Option<String> } -> ();
    "rejectDiff" => RejectDiff { filepath: String, stream_id: Option<String> } -> ();
    "batch/acceptAll" => BatchAcceptAll -> BatchResult;
    "batch/rejectAll" => BatchRejectAll -> BatchResult;
    "batch/acceptSelected" => BatchAcceptSelected { file_uris: Vec<String> } -> BatchResult;
    "batch/rejectSelected" => BatchRejectSelected { file_uris: Vec<String> } -> BatchResult;
    "batch/getPendingFiles" => BatchGetPendingFiles -> Vec<PendingFile>;
    "edit/sendPrompt" => EditSendPrompt { prompt: MessageContent, range: RangeInFileWithContents, selected_model_title: String } -> ();
    "edit/exit" => EditExit { should_focus_editor: bool } -> ();
    "openGitChange" => OpenGitChange { uri: String, staged: bool } -> ();
    "showStagedDiff" => ShowStagedDiff { file_uri: String, before: Option<String>, after: Option<String> } -> ();
    /// `en` or `zh`.
    "setGuiLanguage" => SetGuiLanguage { language: String } -> ();
    "setActiveChatSession" => SetActiveChatSession { session_id: Option<String> } -> ();

    "getCheckpointForMessage" => GetCheckpointForMessage { message_id: String } -> CreatedCheckpoint;
    "getCheckpointForStableId" => GetCheckpointForStableId { stable_id: String } -> Option<String>;
    "createCheckpointForMessage" => CreateCheckpointForMessage {
        message_id: String, description: Option<String>, stable_id: Option<String>, conversation_context: Option<ConversationContext>,
    } -> Option<String>;
    "restoreCheckpoint" => RestoreCheckpoint { checkpoint_id: String, rewind_memory: Option<bool>, cleanup_extra_files: Option<bool> } -> RestoredWithMemory;
    "restoreCheckpointFiles" => RestoreCheckpointFiles { checkpoint_id: String, relative_paths: Vec<String> } -> RestoredFiles;
    "previewRestore" => PreviewRestore { checkpoint_id: String } -> PreviewedRestore;
    /// Contents of both sides. `compare_to_checkpoint_id` unset = the checkpoint before.
    "computeCheckpointDiff" => ComputeCheckpointDiff { checkpoint_id: String, compare_to_checkpoint_id: Option<String>, compare_to_workspace: Option<bool> } -> ComputedDiff;

    "getCheckpointGraphShell" => GetCheckpointGraphShell -> CheckpointGraphShell;
    /// `action`: openFolder, createCheckpoint, retryInit, showConfiguration, stashPop, mergeContinue, mergeAbort, bisectGood, bisectBad, bisectSkip or bisectReset.
    "runCheckpointGraphAction" => RunCheckpointGraphAction { action: String } -> bool;
    "getCheckpointGraphUiState" => GetCheckpointGraphUiState -> Option<CheckpointGraphUiState>;
    "saveCheckpointGraphUiState" => SaveCheckpointGraphUiState { state: CheckpointGraphUiState } -> ();
    "getMemoryViewUiState" => GetMemoryViewUiState -> Option<MemoryViewUiState>;
    "saveMemoryViewUiState" => SaveMemoryViewUiState { state: MemoryViewUiState } -> ();
    /// `branch_ids` unset = every branch; empty = none.
    "checkpointGraph" => CheckpointGraphGet { limit: Option<usize>, branch_ids: Option<Vec<String>>, active_branch_only: Option<bool> } -> CheckpointGraph;
    "listCheckpoints" => ListCheckpoints { query: Option<String>, offset: Option<usize>, limit: Option<usize>, session_id: Option<String>, this_session_only: Option<bool> } -> CheckpointPage;
    "getCheckpointDetails" => GetCheckpointDetails { checkpoint_id: String } -> CheckpointDetails;
    "getPreviousCheckpoint" => GetPreviousCheckpoint { checkpoint_id: String } -> CheckpointDetails;
    "openCheckpointFileDiff" => OpenCheckpointFileDiff { checkpoint_id: String, relative_path: String, compare_to_checkpoint_id: Option<String>, compare_to_workspace: Option<bool> } -> ();
    "openCheckpointFileAtRevision" => OpenCheckpointFileAtRevision { checkpoint_id: String, relative_path: String } -> ();
    "openCheckpointWorkingFile" => OpenCheckpointWorkingFile { relative_path: String } -> ();
    "copyCheckpointFilePath" => CopyCheckpointFilePath { relative_path: String, absolute: bool } -> ();
    /// Paths that differ from the active head.
    "checkpointWorkingTree" => CheckpointWorkingTree -> Vec<String>;
    "deleteCheckpoints" => DeleteCheckpoints { checkpoint_ids: Vec<String> } -> DeletedCheckpoints;
    "pinCheckpoint" => PinCheckpoint { checkpoint_id: String, pinned: bool } -> SuccessMessage;
    "setCheckpointTag" => SetCheckpointTag { checkpoint_id: String, tag: String, present: bool } -> SuccessMessage;
    "renameCheckpointBranch" => RenameCheckpointBranch { branch_id: String, name: String } -> SuccessMessage;
    "mergeCheckpointBranches" => MergeCheckpointBranches { source_branch_id: String, target_branch_id: String } -> MergedBranches;
    "deleteCheckpointBranch" => DeleteCheckpointBranch { branch_id: String } -> SuccessMessage;
    "createCheckpointBranch" => CreateCheckpointBranch { name: String, base_checkpoint_id: String, description: Option<String> } -> CreatedBranch;
    "switchCheckpointBranch" => SwitchCheckpointBranch { branch_id: String } -> SwitchedBranch;
    "checkoutCheckpoint" => CheckoutCheckpoint { checkpoint_id: String } -> SwitchedBranch;
    "cherryPickCheckpoint" => CherryPickCheckpoint { checkpoint_id: String } -> PickedCheckpoint;
    "revertCheckpoint" => RevertCheckpoint { checkpoint_id: String } -> PickedCheckpoint;
    "materializeWorktree" => MaterializeWorktree { checkpoint_id: String } -> WorktreeResult;
    "exportCheckpoint" => ExportCheckpoint { checkpoint_id: String } -> Exported;
    "exportPatch" => ExportPatch { checkpoint_id: String } -> Exported;
    "setActiveCheckpointWorkspace" => SetActiveCheckpointWorkspace { workspace_path: String } -> SuccessMessage;
    "getCheckpointConfig" => GetCheckpointConfig -> CheckpointConfigResponse;
    "saveCheckpointConfig" => SaveCheckpointConfig { config: CheckpointConfig } -> CheckpointConfigResponse;
    "getPerformanceDashboard" => GetPerformanceDashboard { history_days: Option<f64> } -> Option<PerformanceDashboard>;
    "getSharedCheckpointBundles" => GetSharedCheckpointBundles { limit: Option<usize> } -> SharedBundles;
    "shareCheckpoints" => ShareCheckpoints { checkpoint_ids: Option<Vec<String>>, description: Option<String>, file_path: Option<String> } -> SharedResult;
    "importSharedBundle" => ImportSharedBundle { file_path: String, merge: Option<bool>, remap_ids: Option<bool> } -> ImportedBundle;
    "revealSharedBundle" => RevealSharedBundle { file_path: String } -> SuccessMessage;
    "getCheckpointTimeline" => GetCheckpointTimeline { limit: Option<usize> } -> CheckpointTimeline;
    "analyzeCheckpoint" => AnalyzeCheckpoint { checkpoint_id: String } -> AnalyzedCheckpoint;
    "suggestCheckpointGroups" => SuggestCheckpointGroups { limit: Option<usize> } -> SuggestedGroups;

    "startAISession" => StartAiSession { session_id: String, files_to_work: Option<Vec<String>> } -> bool;
    "stopAISession" => StopAiSession { description: Option<String> } -> CreatedCheckpoint;
    "trackAIFiles" => TrackAiFiles { file_paths: Vec<String> } -> bool;
    "createAICheckpoint" => CreateAiCheckpoint { description: Option<String> } -> CreatedCheckpoint;
    "enterChatMode" => EnterChatMode -> bool;
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_checkpoint_config_that_people_edited() {
        let edited = json!({ "maxCheckpoints": "250", "retentionDays": null, "maxFileSizeBytes": 2048.7, "encryptAtRest": "yes", "autoCleanup": false,
            "trackedExtensions": ["rs", 5], "own": 1 });
        let config: CheckpointConfig = serde_json::from_value(edited).unwrap();
        let expected = CheckpointConfig {
            max_checkpoints: 250,
            max_file_size_bytes: 2048,
            auto_cleanup: false,
            tracked_extensions: vec!["rs".into()],
            ..CheckpointConfig::default()
        };
        assert_eq!(config, expected);
        assert_eq!(serde_json::from_value::<CheckpointConfig>(json!("broken")).unwrap(), CheckpointConfig::default());
        let saved = serde_json::to_value(&expected).unwrap();
        assert_eq!((&saved["maxCheckpoints"], &saved["autoMinIntervalMs"]), (&json!(250), &json!(60_000)));
        assert_eq!(serde_json::from_value::<CheckpointConfig>(saved).unwrap(), expected);
    }

    #[test]
    fn checkpoint_answers_of_the_host() {
        let page: CheckpointPage =
            serde_json::from_value(json!({ "checkpoints": [{ "id": "cp-1", "description": "One", "dateCreated": "2026-01-01T00:00:00.000Z",
            "messageId": "m1", "sessionId": "s1", "pinned": true, "tags": ["a"], "changedPaths": ["x.ts"], "conversationContext":
            { "role": "assistant", "messageContent": "Hi", "timestamp": "2026-01-01T00:00:00.000Z", "index": 3, "sessionId": "s1" },
            "fileStats": { "total": 3, "created": 1, "deleted": 0, "modified": 2 } }], "total": 1 }))
            .unwrap();
        let row = &page.checkpoints[0];
        assert_eq!((row.id.as_str(), row.pinned, row.file_stats.modified), ("cp-1", true, 2));
        assert_eq!(row.conversation_context.as_ref().unwrap().index, 3);
        let details: CheckpointDetails = serde_json::from_value(json!({ "success": true, "details": { "id": "cp-1", "created": "2026-01-01T00:00:00.000Z",
            "fileSnapshots": [{ "relativePath": "a.png", "content": "AAAA", "encoding": "base64", "size": 3, "deleted": true }] } }))
        .unwrap();
        assert_eq!(details.details.unwrap().file_snapshots[0].deleted, Some(true));
    }
}
