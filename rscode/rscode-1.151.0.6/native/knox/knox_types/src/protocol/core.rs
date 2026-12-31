// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the UI and the editor ask the core (`protocol/core.ts`). A `Value` in a brain message is a shape the Memory page
//! renders field by field; `knox_brain` owns those types.

use super::jobs::{JobAction, JobsResponse};
use super::requests;
use super::{Success, org::*};
use crate::checkpoint::{data, snake_data};
use crate::config::*;
use crate::{
    ChatMessage, CompletionOptions, ContextItem, ContextSubmenuItem, IdeSettings, PermissionMode, RangeInFile, Session, SessionMetadata, ToolCall, ToolSetting,
};
use indexmap::IndexMap;
use serde_json::{Map, Value};

data! {
    pub struct SessionSearchHit { pub session_id: String, pub snippet: String }
    pub struct ProfileDescription { pub id: String, pub title: String, pub errors: Option<Vec<ConfigValidationError>>, pub uri: Option<String> }
    pub struct ProfileList { pub profiles: Option<Vec<ProfileDescription>>, pub selected_profile_id: Option<String> }
    pub struct SerializedProfile { pub result: Option<ConfigResult<UiKnoxConfig>>, pub profile_id: Option<String> }
    pub struct NewId { pub id: i64 }
    pub struct Items { pub items: Vec<Value> }
    pub struct Removed { pub removed: u32 }
    pub struct ResultText { pub result: String }
    pub struct ResultValue { pub result: Value }
    pub struct UpdateCounts { pub updated: u32, pub failed: u32 }
    pub struct DeleteCounts { pub deleted: u32, pub failed: u32, pub errors: Vec<String> }
    pub struct ArchiveCounts { pub archived: u32, pub failed: u32 }

    /// One memory the prompt got, with why it was chosen.
    pub struct InjectedMemory {
        pub id: Option<i64>,
        pub kind: String,
        pub title: String,
        pub reason: String,
        pub category: Option<String>,
        pub score: Option<f64>,
        pub pinned: Option<bool>,
        pub fts5: Option<f64>,
        pub trigram: Option<f64>,
        pub graph: Option<f64>,
        pub recency: Option<f64>,
        pub importance: Option<f64>,
        #[serde(rename = "topic_id")]
        pub topic_id: Option<i64>,
        #[serde(rename = "task_id")]
        pub task_id: Option<String>,
        #[serde(rename = "gate_passed")]
        pub gate_passed: Option<bool>,
        pub evidence: Option<Vec<String>>,
    }

    pub struct BuiltContext { pub context: Option<String>, pub items: Option<Vec<InjectedMemory>>, pub timed_out: Option<bool> }

    pub struct AuditLog { pub entries: Vec<AuditEntry> }

    pub struct BrainDashboard { pub stats: Value, pub health: Value, pub graph_stats: Value, pub sessions: Vec<Value>, pub health_score: Value, pub consolidation: Value }
    pub struct EntityList { pub entities: Vec<Value>, pub total: u32 }
    /// `backup`: the file with what was there.
    pub struct WipedBrain { pub backup: Option<String> }
    pub struct ExportedBrain { pub data: String, pub file_path: Option<String>, pub encrypted: Option<bool> }

    pub struct PipelineResult { pub phases: Vec<Value>, pub context: Option<String>, pub items: Option<Vec<InjectedMemory>>, pub extracted: Option<Value> }
    pub struct RoutedTask { pub difficulty: String, pub score: f64, pub model_id: String, pub w: Option<u64>, pub w_out: Option<u64> }
    pub struct SessionAsContext { pub ok: bool, pub pinned: u32, pub working_memory: u32 }

    pub struct TokensPerDay { pub day: String, pub prompt_tokens: u64, pub generated_tokens: u64 }
    pub struct TokensPerModel { pub model: String, pub prompt_tokens: u64, pub generated_tokens: u64 }
    /// Costs are `None` when the model has no known price.
    pub struct TokensPerModelWithCost {
        pub model: String,
        pub prompt_tokens: u64,
        pub generated_tokens: u64,
        pub prompt_cost: Option<f64>,
        pub completion_cost: Option<f64>,
        pub total_cost: Option<f64>,
        pub pricing_known: bool,
    }

    pub struct TerminalSuggestion { pub command: String, pub error_pattern: String, pub suggested_fix: String, pub confidence: f64, pub timestamp: i64 }
    pub struct ToolOutput { pub context_items: Vec<ContextItem> }
    /// `action`: allow, ask or deny. `source`: jev or heuristic.
    pub struct ToolGate { pub action: String, pub reason: String, pub source: String }

    pub struct WorktreeState { pub enabled: bool, pub branch: Option<String>, pub path: Option<String>, pub files: Vec<String> }
    pub struct WorktreeResponse { pub ok: bool, pub error: Option<String>, pub state: Option<WorktreeState> }

    /// `kind`: create, modify or delete.
    pub struct StagedFile { pub file_uri: String, pub kind: String, pub added: u32, pub removed: u32 }
    pub struct FailedStagedFile { pub file_uri: String, pub error: String }
    pub struct ReviewResponse {
        pub ok: bool,
        pub error: Option<String>,
        pub enabled: bool,
        pub files: Vec<StagedFile>,
        pub diff: Option<String>,
        /// Text before and after for the diff editor; `None` = the file is absent on that side.
        pub before: Option<String>,
        pub after: Option<String>,
        pub applied: Option<Vec<String>>,
        pub failed: Option<Vec<FailedStagedFile>>,
    }

    pub struct HookEntry {
        pub at: i64,
        pub event: String,
        pub tool_name: Option<String>,
        pub command: String,
        pub outcome: String,
        pub duration_ms: u64,
        pub detail: Option<String>,
    }
    pub struct HooksStatus { pub events: Vec<String>, pub entries: Vec<HookEntry> }
}

snake_data! {
    pub struct AuditEntry {
        pub id: i64,
        pub action: String,
        pub target_type: String,
        pub target_id: Option<Value>,
        pub details: Value,
        pub created_at: String,
    }
    pub struct LlmSummary { pub summary: String, pub llm_used: bool }
    pub struct LlmImportance { pub score: f64, pub reason: String, pub llm_used: bool }
    pub struct AutonomousOutcome { pub success: bool, pub iterations: u32, pub final_result: String, pub cancelled: bool, pub checkpoints_created: u32 }
    pub struct AutonomousStatus {
        pub session_id: String,
        pub goal: String,
        pub iteration: u32,
        pub max_iterations: u32,
        pub running: bool,
        pub last_result: Option<String>,
        pub checkpoints_created: u32,
        pub started_at: String,
    }
}

requests! {
    /// Every request the core answers.
    CORE:
    "ping" => Ping { text: String } -> String;
    "abort" => Abort { message_id: Option<String> } -> ();

    "history/list" => HistoryList { offset: Option<usize>, limit: Option<usize>, workspace_directory: Option<String> } -> Vec<SessionMetadata>;
    "history/search" => HistorySearch { query: String, workspace_directory: Option<String>, limit: Option<usize> } -> Vec<SessionSearchHit>;
    "history/delete" => HistoryDelete { id: String } -> ();
    "history/load" => HistoryLoad { id: String } -> Session;
    "history/save" => HistorySave { session: Session } -> ();
    "devdata/log" => DevdataLog { name: String, data: Map<String, Value> } -> ();

    "config/addModel" => ConfigAddModel { model: ModelDescription, role: Option<String> } -> String;
    "config/newPromptFile" => ConfigNewPromptFile -> ();
    "config/ideSettingsUpdate" => ConfigIdeSettingsUpdate { settings: IdeSettings } -> ();
    "config/getSerializedProfileInfo" => ConfigGetSerializedProfileInfo -> SerializedProfile;
    "config/deleteModel" => ConfigDeleteModel { title: String } -> ();
    "config/addPrompt" => ConfigAddPrompt { name: String, description: String, prompt: String } -> ();
    "config/reload" => ConfigReload -> ConfigResult<UiKnoxConfig>;
    "config/listProfiles" => ConfigListProfiles -> ProfileList;
    "config/refreshProfiles" => ConfigRefreshProfiles -> ();
    "config/openProfile" => ConfigOpenProfile { profile_id: Option<String> } -> ();
    /// `SharedConfigSchema`, a partial update; the merged value comes back.
    "config/updateSharedConfig" => ConfigUpdateSharedConfig { values: Map<String, Value> } -> Map<String, Value>;
    "config/updateSelectedModel" => ConfigUpdateSelectedModel { profile_id: String, role: Option<ModelRole>, title: Option<String> } -> IndexMap<ModelRole, Option<String>>;
    "didChangeSelectedProfile" => DidChangeSelectedProfile { id: Option<String> } -> ();
    "ui/getReasoningEffortPrefs" => GetReasoningEffortPrefs -> ReasoningEffortPrefs;
    "ui/updateReasoningEffortPrefs" => UpdateReasoningEffortPrefs { last_effort: Option<String>, by_model: Option<IndexMap<String, String>> } -> ReasoningEffortPrefs;

    "context/getContextItems" => GetContextItems { name: String, query: String, full_input: String, selected_code: Vec<RangeInFile>, selected_model_title: String } -> Vec<ContextItem>;
    /// Symbols by file URI.
    "context/getSymbolsForFiles" => GetSymbolsForFiles { uris: Vec<String> } -> IndexMap<String, Vec<Value>>;
    "context/getAutoContext" => GetAutoContext { message: String, existing_context_paths: Vec<String>, model_name: Option<String> } -> Vec<ContextItem>;
    "context/loadSubmenuItems" => LoadSubmenuItems { title: String } -> Vec<ContextSubmenuItem>;
    "context/searchFiles" => SearchFiles { query: String, limit: Option<usize> } -> Vec<ContextSubmenuItem>;

    "memory/create" => MemoryCreate { category: String, title: String, content: String, source: String, keywords: Option<String>, relevance_score: Option<f64>, ttl_days: Option<f64> } -> NewId;
    "memory/search" => MemorySearch { query: String, category: Option<String>, limit: Option<usize> } -> Items;
    "memory/delete" => MemoryDelete { id: i64 } -> Success;
    "memory/list" => MemoryList -> Items;
    "memory/cleanup" => MemoryCleanup -> Removed;

    "brain/dispatch" => BrainDispatch { action: String, args: Map<String, Value> } -> ResultText;
    "brain/trackSession" => BrainTrackSession { session_id: String, title: String, workspace_dir: String } -> ();
    "brain/recordMessage" => BrainRecordMessage { session_id: String, role: String, content: String, kind: Option<String>, token_count: Option<u32>, importance: Option<f64>, metadata: Option<Map<String, Value>> } -> NewId;
    "brain/recordSoulEvent" => BrainRecordSoulEvent {
        session_id: String, kind: String, tool_name: Option<String>, files: Option<Vec<String>>, workspace_checkpoint_id: Option<String>,
        memory_checkpoint_id: Option<i64>, ok: bool, policy: Option<PolicyAction>, summary: String, recipe_id: Option<String>, metadata: Option<Map<String, Value>>,
    } -> NewId;
    "brain/getLastSoulEvent" => BrainGetLastSoulEvent { session_id: String } -> Option<Value>;
    "brain/autoStore" => BrainAutoStore { task_description: String, files_modified: Vec<String>, session_summary: Option<String>, session_id: Option<String> } -> Success;
    /// `memory_mode`: full, summarized or selective.
    "brain/buildContext" => BrainBuildContext { message: String, session_id: Option<String>, max_tokens: Option<u32>, goal: Option<String>, memory_mode: Option<String> } -> BuiltContext;
    "brain/pinMemory" => BrainPinMemory { id: i64 } -> Success;
    "brain/unpinMemory" => BrainUnpinMemory { id: i64 } -> Success;
    "brain/mismatchMemory" => BrainMismatchMemory { id: i64, session_id: Option<String> } -> Success;
    "brain/getAuditLog" => BrainGetAuditLog { action: Option<String>, limit: Option<usize>, since: Option<String> } -> AuditLog;
    "brain/pinMemories" => BrainPinMemories { ids: Vec<i64> } -> UpdateCounts;
    "brain/unpinMemories" => BrainUnpinMemories { ids: Vec<i64> } -> UpdateCounts;
    "brain/deleteMemories" => BrainDeleteMemories { ids: Vec<i64> } -> DeleteCounts;
    "brain/store" => BrainStoreMemory { category: String, title: String, content: String, keywords: Option<String>, importance: Option<f64>, session_id: Option<String>, ttl_days: Option<f64> } -> NewId;
    "brain/updateMemory" => BrainUpdateMemory { id: i64, category: String, title: String, content: String, keywords: Option<String> } -> Success;
    "brain/recall" => BrainRecall { query: String, category: Option<String>, session_id: Option<String>, limit: Option<usize>, include_episodic: Option<bool> } -> ResultValue;
    "brain/stats" => BrainStats -> Value;
    "brain/dashboard" => BrainDashboardGet -> BrainDashboard;
    "brain/consolidate" => BrainConsolidate -> ResultValue;
    "brain/graphStats" => BrainGraphStats -> Value;
    "brain/searchEntities" => BrainSearchEntities { query: String, entity_type: Option<String>, limit: Option<usize> } -> Vec<Value>;
    "brain/listEntities" => BrainListEntities { query: Option<String>, entity_type: Option<String>, limit: Option<usize>, offset: Option<usize> } -> EntityList;
    "brain/exploreGraph" => BrainExploreGraph { entity_id: i64, depth: Option<u32> } -> ResultValue;
    "brain/getConfig" => BrainGetConfig -> Value;
    "brain/updateConfig" => BrainUpdateConfig { key: String, value: String } -> Success;
    "brain/optimize" => BrainOptimize -> String;
    "brain/heal" => BrainHeal { action: Option<String> } -> Vec<Value>;
    "brain/export" => BrainExport { password: Option<String> } -> ExportedBrain;
    "brain/wipe" => BrainWipe -> WipedBrain;
    "brain/import" => BrainImport { file_path: Option<String>, data: Option<String>, password: Option<String> } -> ResultText;
    "brain/deleteMemory" => BrainDeleteMemory { id: i64 } -> Success;
    "brain/archiveMemory" => BrainArchiveMemory { id: i64 } -> Success;
    "brain/archiveMemories" => BrainArchiveMemories { ids: Vec<i64> } -> ArchiveCounts;
    "brain/searchMemories" => BrainSearchMemories { query: Option<String>, category: Option<String>, tier: Option<String>, pinned: Option<bool>, limit: Option<usize>, offset: Option<usize> } -> Vec<Value>;
    "brain/listSessions" => BrainListSessions { limit: Option<usize>, workspace_directory: Option<String> } -> Vec<Value>;
    "brain/summarizeSession" => BrainSummarizeSession { session_id: String } -> String;
    "brain/searchBacklogs" => BrainSearchBacklogs {
        query: String, limit: Option<usize>, session_ids: Option<Vec<String>>, session_id: Option<String>, workspace_dir: Option<String>, date_from: Option<String>,
        date_to: Option<String>, roles: Option<Vec<String>>, include_semantic: Option<bool>, include_episodic: Option<bool>,
    } -> ResultValue;
    "brain/llmExtractEntities" => BrainLlmExtractEntities { text: String, session_id: Option<String> } -> ResultValue;
    "brain/llmSummarizeSession" => BrainLlmSummarizeSession { session_id: String, detail_level: Option<String> } -> LlmSummary;
    "brain/llmEvaluateImportance" => BrainLlmEvaluateImportance { content: String, role: Option<String>, context: Option<String> } -> LlmImportance;
    "brain/llmPostActionMemory" => BrainLlmPostActionMemory { action_description: String, action_result: String, session_id: Option<String> } -> ResultValue;
    "brain/createCheckpoint" => BrainCreateCheckpoint { label: String } -> Value;
    "brain/listCheckpoints" => BrainListCheckpoints { limit: Option<usize> } -> Vec<Value>;
    "brain/rollbackCheckpoint" => BrainRollbackCheckpoint { checkpoint_id: i64 } -> ResultText;
    "brain/deleteCheckpoint" => BrainDeleteCheckpoint { checkpoint_id: i64 } -> Success;
    /// `mode`: pre_turn or post_turn.
    "brain/runPipeline" => BrainRunPipeline { mode: String, message: Option<String>, session_id: Option<String>, role: Option<String>, goal: Option<String>, max_tokens: Option<u32>, turn_content: Option<String> } -> PipelineResult;
    "brain/getEffectiveContext" => BrainGetEffectiveContext -> Value;
    "brain/getPhaseStatus" => BrainGetPhaseStatus -> Value;
    "brain/getReviewDue" => BrainGetReviewDue { limit: Option<usize> } -> Value;
    "brain/getEbbinghausStats" => BrainGetEbbinghausStats -> Value;
    "brain/routeTask" => BrainRouteTask { message: String, tool_count: Option<u32>, code_block_count: Option<u32> } -> RoutedTask;
    "brain/runAutonomousLoop" => BrainRunAutonomousLoop {
        session_id: String, goal: String, max_iterations: Option<u32>, model_title: Option<String>, permission_mode: Option<PermissionMode>,
        tool_settings: Option<IndexMap<String, ToolSetting>>, session_allowlist: Option<Vec<String>>,
    } -> AutonomousOutcome;
    "brain/resolveAutonomousTool" => BrainResolveAutonomousTool { session_id: String, call_id: String, allow: bool, always: Option<bool> } -> bool;
    "brain/cancelAutonomousLoop" => BrainCancelAutonomousLoop { session_id: String } -> bool;
    "brain/getAutonomousLoopStatus" => BrainGetAutonomousLoopStatus { session_id: String } -> Option<AutonomousStatus>;
    "brain/useSessionAsContext" => BrainUseSessionAsContext { session_id: String } -> SessionAsContext;
    "brain/getSessionHistory" => BrainGetSessionHistory { session_id: String, episodic_limit: Option<usize>, semantic_limit: Option<usize> } -> Value;
    "brain/getMetricsTrend" => BrainGetMetricsTrend { hours: Option<f64> } -> Value;

    "llm/complete" => LlmComplete { prompt: String, completion_options: CompletionOptions, title: String } -> String;
    "llm/listModels" => LlmListModels { title: String } -> Option<Vec<String>>;
    "chatDescriber/describe" => DescribeChat { selected_model_title: String, text: String } -> Option<String>;
    "stats/getTokensPerDay" => GetTokensPerDay -> Vec<TokensPerDay>;
    "stats/getTokensPerModel" => GetTokensPerModel -> Vec<TokensPerModel>;
    "stats/getTokensPerModelWithCost" => GetTokensPerModelWithCost -> Vec<TokensPerModelWithCost>;
    "terminal/getSuggestions" => TerminalGetSuggestions -> Vec<TerminalSuggestion>;
    "terminal/applySuggestion" => TerminalApplySuggestion { command: String, suggested_fix: String } -> Success;

    "files/changed" => FilesChanged { uris: Vec<String> } -> ();
    "files/opened" => FilesOpened { uris: Vec<String> } -> ();
    "files/created" => FilesCreated { uris: Vec<String> } -> ();
    "files/deleted" => FilesDeleted { uris: Vec<String> } -> ();
    "files/closed" => FilesClosed { uris: Vec<String> } -> ();
    "didChangeActiveTextEditor" => DidChangeActiveTextEditor { filepath: String } -> ();

    /// `preferred_model`: chat, viewRead or realTimeSearch.
    "tools/call" => ToolsCall {
        tool_call: ToolCall, selected_model_title: String, view_read_model_title: Option<String>, real_time_search_model_title: Option<String>,
        preferred_model: Option<String>, session_id: Option<String>, turn_id: Option<String>,
    } -> ToolOutput;
    "tools/cancel" => ToolsCancel { session_id: Option<String>, tool_call_id: Option<String> } -> ();
    /// Always allows: Jev does not decide tool calls.
    "jev/gateTool" => JevGateTool { tool_name: String, args: Option<Value>, permission_mode: Option<PermissionMode> } -> ToolGate;
    /// `action`: enter, apply, discard or status.
    "agent/worktree" => AgentWorktree { action: String, session_id: Option<String> } -> WorktreeResponse;
    /// `action`: enable, disable, status, diff, apply or discard (K-026).
    "agent/review" => AgentReview { action: String, session_id: Option<String>, file_uris: Option<Vec<String>> } -> ReviewResponse;
    "agent/jobs" => AgentJobs { action: JobAction, job_id: Option<String>, task: Option<String>, permission_mode: Option<PermissionMode> } -> JobsResponse;
    /// `action`: status, clear or test (K-023).
    "agent/hooks" => AgentHooks { action: String, limit: Option<usize>, event: Option<String> } -> HooksStatus;
    "clipboardCache/add" => ClipboardCacheAdd { content: String } -> ();

    "org/board" => OrgBoard -> OrgBoardSnapshot;
    "org/artifact" => OrgArtifact { id: String } -> Option<OrgArtifactDetail>;
    "org/events" => OrgEvents { after_seq: Option<u64>, limit: Option<usize> } -> OrgEventsResult;
    "org/ledger" => OrgLedger -> OrgLedgerSummary;
    "org/action" => OrgAction { action: OrgCeoAction } -> OrgActionResult;
    "org/run" => OrgRun { message: String, permission_mode: Option<PermissionMode>, tool_settings: Option<IndexMap<String, ToolSetting>> } -> OrgRunResult;
    "org/auditExport" => OrgAuditExport { from: Option<i64>, to: Option<i64> } -> OrgAuditExportResult;
    "org/ticketDiff" => OrgTicketDiffGet { ticket_id: String, from: u32, to: u32 } -> OrgTicketDiff;
    "org/whyFile" => OrgWhyFileGet { path: String } -> OrgWhyFileResult;
    "org/treeRestored" => OrgTreeRestored -> OrgTreeRestoredResult;
    "org/redBuild" => OrgRedBuild { command: String, output: String, exit_code: Option<i32>, category: Option<String> } -> OrgRedBuildResult;
    "org/roadmap" => OrgRoadmap { goal: String, weeks: Option<u32>, budget_tokens: Option<u64> } -> OrgRoadmapResult;
    "org/spec" => OrgSpec { prd: String, permission_mode: Option<PermissionMode>, tool_settings: Option<IndexMap<String, ToolSetting>> } -> OrgSpecResult;
    "org/config" => OrgConfig -> OrgConfigSnapshot;
    "org/configSet" => OrgConfigSet { hash: String, ops: Vec<OrgConfigOp> } -> OrgConfigResult;
    "org/charterCustomize" => OrgCharterCustomize { name: String } -> OrgCharterResult;
    "org/insights" => OrgInsightsGet -> Option<OrgInsights>;
}

/// `streamDiffLines`: an inline edit, answered with a stream of [`crate::DiffLine`]s.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StreamDiffLines {
    pub prefix: String,
    pub highlighted: String,
    pub suffix: String,
    pub input: String,
    pub language: Option<String>,
    pub model_title: Option<String>,
}

/// `llm/streamChat`: answered with a [`crate::ChatStream`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StreamChat {
    pub messages: Vec<ChatMessage>,
    pub completion_options: CompletionOptions,
    pub title: String,
    /// `legacySlashCommandData`: this command answers in place of the model.
    pub slash_command: Option<SlashCommandCall>,
}

/// A slash command that code runs, with the message it was typed in.
#[derive(Clone, Debug, PartialEq)]
pub struct SlashCommandCall {
    pub command: SlashCommandDescription,
    /// The whole message, slash included.
    pub input: String,
    pub context_items: Vec<ContextItem>,
    pub history_index: usize,
    pub selected_code: Vec<RangeInFile>,
}
