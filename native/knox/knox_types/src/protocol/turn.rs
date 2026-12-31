// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Running a chat turn, and recipes (`protocol/nativeAgent.ts`, and the `knox/*` requests of `protocol/ideWebview.ts`).

use super::requests;
use crate::checkpoint::data;
use crate::{ChatHistoryItem, ChatMessage, PermissionMode, Tool, ToolCallDelta, ToolSetting};
use indexmap::IndexMap;
use serde_json::Value;

data! {
    /// A settled or pending call, for doom-loop detection.
    pub struct DoomLoopCall { pub name: String, pub args: Option<Value>, pub output: Option<String>, pub ok: Option<bool> }
    pub struct DoomLoopHit { pub kind: String, pub tool_name: Option<String>, pub count: u32 }

    pub struct AgentRequest {
        pub messages: Vec<ChatMessage>,
        pub tools: Vec<Tool>,
        /// K-021: reachable through `builtin_tool_search`, not in `tools`.
        pub deferred_tools: Option<Vec<Tool>>,
        pub max_steps: Option<u32>,
        /// The step budget is spent, so there are no tools.
        pub at_max_steps: bool,
        /// The settled calls already loop, so there are no tools.
        pub doom_loop: Option<DoomLoopHit>,
    }

    pub struct ToolPolicyDecision {
        /// Denied by config or rules, in every mode.
        pub hard_deny: bool,
        /// Runs without asking.
        pub auto_approved: bool,
        pub reason: Option<String>,
    }

    /// A rule `- always: …` in a file of a project, which counts once the user agreed to it.
    pub struct ProjectRule {
        /// The URI of the workspace folder.
        pub folder: String,
        /// The file and the pattern as they are.
        pub file: String,
        pub pattern: String,
        /// The name of the project, and the file with the rule, for people: what cannot be seen is written out.
        pub project: String,
        pub shown: String,
    }

    pub struct RecipeRef { pub id: String, pub title: String, pub uses: u32, pub reverts: u32, pub score: f64, pub skill_eligible: Option<bool> }
    pub struct RecipeMatchSummary { pub id: String, pub title: String, pub score: f64, pub replayable: bool }
    /// `filled`: the value came from the message, extras or a default.
    pub struct RecipeSlotPrompt { pub name: String, pub kind: String, pub value: Option<String>, pub examples: Option<Vec<String>>, pub filled: bool }
    pub struct RecipeFilePrompt { pub path: String, pub action: String, pub extra: Option<bool> }
    pub struct PlannedRecipe { pub id: String, pub title: String, pub paths: Vec<String> }
    /// Disjoint recipes to run one after the other.
    pub struct RecipePlan { pub recipes: Vec<PlannedRecipe>, pub why: String }
    /// `status`: applied, refused, drifted, failed_verify or failed_apply.
    pub struct RecipeReplaySummary { pub status: String, pub applied_paths: Vec<String>, pub reason: Option<String> }

    /// The recipe decision of a turn (MC-24). `mode`: exact, adapt, suggest or generate.
    pub struct RecipeDecision {
        pub mode: String,
        pub why: String,
        pub needs_confirmation: bool,
        /// The checkpoint before a replay that applied files (MC-30).
        pub undo_checkpoint_id: Option<String>,
        /// What a replay would change (MC-35).
        pub preview: Option<String>,
        pub replay: Option<RecipeReplaySummary>,
        pub recipe: Option<RecipeRef>,
        pub matches: Option<Vec<RecipeMatchSummary>>,
        pub slots: Option<Vec<RecipeSlotPrompt>>,
        pub files: Option<Vec<RecipeFilePrompt>>,
        /// Always shown first.
        pub compose: Option<RecipePlan>,
        pub what_if_branch: Option<String>,
    }

    pub struct StartedTurn {
        pub memory_build_timeout_ms: u64,
        pub recipe_decision: Option<RecipeDecision>,
        /// A worked example for the prompt, redacted and capped.
        pub recipe_hint: Option<String>,
    }

    pub struct TurnTool { pub name: String, pub status: String, pub args: Option<Value> }

    /// The last attempt to turn a turn into a recipe (MC-70). `reason` is a skip reason such as `no_oracle`.
    pub struct RecipeCaptureOutcome {
        pub captured: bool,
        pub created: Option<bool>,
        pub recipe_id: Option<String>,
        pub title: Option<String>,
        pub status: Option<String>,
        pub reason: Option<String>,
        pub at: String,
    }
    pub struct RecipeMatchOutcome { pub mode: String, pub why: String, pub title: Option<String>, pub score: Option<f64>, pub replayable: bool, pub at: String }

    pub struct RecipePreview {
        pub recipe_id: String,
        pub allowed: bool,
        pub refusal: Option<String>,
        pub drifted: bool,
        pub conflicts: Vec<String>,
        pub files: u32,
        pub added: u32,
        pub removed: u32,
        /// Summary lines, then diffs.
        pub text: String,
        pub entries: Option<Vec<RecipeFilePrompt>>,
    }

    pub struct RecipeReplayOutput {
        pub status: String,
        pub recipe_id: String,
        pub checkpoint_id: Option<String>,
        pub restored: bool,
        pub reason: Option<String>,
        pub applied_paths: Vec<String>,
        /// For the model, when the replay did not land.
        pub failure_context: Option<String>,
        pub what_if_branch: Option<String>,
    }

    pub struct RecipeSlotView { pub name: String, pub kind: String, pub examples: Option<Vec<String>> }
    pub struct RecipePreconditionView { pub kind: String, pub value: String }
    pub struct RecipeStepView { pub kind: String, pub path: Option<String>, pub command: Option<String> }

    /// A row of the Recipes tab. `status`: candidate, verified, quarantined or retired. `scope`: project or global.
    pub struct RecipeListItem {
        pub id: String,
        pub title: String,
        pub status: String,
        pub scope: String,
        pub uses: u32,
        pub ok: u32,
        pub reverted: u32,
        pub failed_verify: u32,
        pub files: u32,
        pub oracle_kind: Option<String>,
        pub oracle_command: Option<String>,
        /// The checkpoints that hold the recipe's bytes.
        pub source_checkpoint_ids: Vec<String>,
        pub last_replayed_at: Option<String>,
        pub updated_at: String,
        /// Enough clean replays to offer "Promote to skill" (MC-42).
        pub skill_eligible: Option<bool>,
        pub intent_text: Option<String>,
        pub intent_fingerprint: Option<String>,
        pub family_id: Option<String>,
        pub slots: Option<Vec<RecipeSlotView>>,
        pub slot_values: Option<IndexMap<String, String>>,
        pub preconditions: Option<Vec<RecipePreconditionView>>,
        pub steps: Option<Vec<RecipeStepView>>,
        pub memory_id: Option<i64>,
        pub source_session_id: Option<String>,
        pub pinned: Option<bool>,
        pub notes: Option<String>,
        pub capture_count: Option<u32>,
    }
    pub struct RecipeList {
        pub recipes: Vec<RecipeListItem>,
        pub last_capture: Option<RecipeCaptureOutcome>,
        /// Newest last, capped.
        pub last_captures: Option<Vec<RecipeCaptureOutcome>>,
        pub last_match: Option<RecipeMatchOutcome>,
    }

    /// `auto_replay`: off, ask, exact or adapt.
    pub struct RecipeSettings { pub enabled: bool, pub auto_replay: String, pub self_improve: bool }
    pub struct MemoryBrainSettings { pub enabled: bool, pub workspace_enabled: bool }
    pub struct OkReason { pub ok: bool, pub reason: Option<String> }
    pub struct PromotedSkill { pub ok: bool, pub path: Option<String>, pub reason: Option<String> }

    pub struct HydratedAssistant {
        /// Without DSML and XML tool markup.
        pub content: String,
        /// The streamed calls, else those parsed from the text.
        pub tool_calls: Vec<ToolCallDelta>,
    }

    pub struct TurnCompletionOptions { pub reasoning_effort: Option<String>, pub web_search: Option<bool> }
    pub struct ChatTurnOutcome { pub stopped_reason: String, pub steps: u32, pub summary: String }
}

requests! {
    /// Requests about turns and recipes.
    TURN:
    /// One model request, with the prompt, the tool catalog and the loop guards.
    "knox/buildAgentRequest" => BuildAgentRequest {
        history: Vec<ChatHistoryItem>, session_id: String, injected_context: Option<String>, include_tools: bool, tool_settings: Option<IndexMap<String, ToolSetting>>,
        excluded_groups: Option<Vec<String>>, drop_search_web: Option<bool>, defer_tools: Option<bool>, tool_loop_steps: Option<u32>, turn_tool_calls: Option<Vec<DoomLoopCall>>,
        skip_turn_context: Option<bool>, plan_mode: Option<bool>,
    } -> AgentRequest;
    "knox/evaluateToolPolicy" => EvaluateToolPolicy {
        tool_name: String, args: Option<Value>, permission_mode: PermissionMode, tool_settings: Option<IndexMap<String, ToolSetting>>, session_allowlist: Option<Vec<String>>,
    } -> ToolPolicyDecision;
    /// The rule of the project that would let a call through which now asks, for the question of that call. A window hears of each rule
    /// once, and never in Auto.
    "knox/projectRuleFor" => ProjectRuleFor { call: EvaluateToolPolicy } -> Option<ProjectRule>;
    /// What the user said about it.
    "knox/answerProjectRule" => AnswerProjectRule { rule: ProjectRule, allow: bool } -> bool;
    "knox/startTurn" => StartTurn { session_id: String, title: String, user_message: String, permission_mode: Option<PermissionMode> } -> StartedTurn;
    "knox/finishTurn" => FinishTurn {
        session_id: String, title: String, user_message: String, assistant_message: String, turn_tools: Vec<TurnTool>, allow_command_recipes: Option<bool>,
    } -> Option<RecipeCaptureOutcome>;
    /// Runs a whole turn on the agent loop (K-010). Progress comes as [`super::events::UiEvent::ChatTurn`] with the same `run_id`.
    "knox/runChatTurn" => RunChatTurn {
        history: Vec<ChatHistoryItem>, session_id: String, injected_context: Option<String>, include_tools: bool, tool_settings: Option<IndexMap<String, ToolSetting>>,
        excluded_groups: Option<Vec<String>>, drop_search_web: Option<bool>, model_title: String, view_read_model_title: Option<String>, real_time_search_model_title: Option<String>,
        permission_mode: Option<PermissionMode>, session_allowlist: Option<Vec<String>>, completion_options: Option<TurnCompletionOptions>,
        /// The user message that started the turn: groups checkpoints and soul events.
        turn_id: Option<String>,
        /// This call's own id, so a cancelled turn's events cannot leak into the next one.
        run_id: Option<String>, turn_tool_calls: Option<Vec<DoomLoopCall>>, prior_steps: Option<u32>, skip_turn_context: Option<bool>, plan_mode: Option<bool>,
    } -> ChatTurnOutcome;
    "knox/cancelChatTurn" => CancelChatTurn { session_id: String } -> bool;
    /// Permission, tool settings or plan mode changed while a turn runs.
    "knox/updateTurnPermissions" => UpdateTurnPermissions {
        session_id: String, permission_mode: Option<PermissionMode>, tool_settings: Option<IndexMap<String, ToolSetting>>, session_allowlist: Option<Vec<String>>, plan_mode: Option<bool>,
    } -> bool;
    "knox/hydrateAssistant" => HydrateAssistant { content: String, tool_calls: Option<Vec<ToolCallDelta>> } -> HydratedAssistant;

    "knox/recipePreview" => RecipePreviewGet { recipe_id: String, slot_values: Option<IndexMap<String, String>> } -> Option<RecipePreview>;
    "knox/recipeSettings" => RecipeSettingsGet -> RecipeSettings;
    "knox/recipeSettingsSet" => RecipeSettingsSet { enabled: Option<bool>, auto_replay: Option<String>, self_improve: Option<bool> } -> RecipeSettings;
    "knox/memoryBrainSettings" => MemoryBrainSettingsGet -> MemoryBrainSettings;
    "knox/memoryBrainSettingsSet" => MemoryBrainSettingsSet { enabled: Option<bool>, workspace_enabled: Option<bool> } -> MemoryBrainSettings;
    "knox/orgSettings" => OrgSettingsGet -> super::org::OrgHostSettings;
    "knox/orgSettingsSet" => OrgSettingsSet { enabled: Option<bool>, preset: Option<String>, git_hosted: Option<bool>, recipe_replay: Option<bool>, verify_command: Option<String> } -> super::org::OrgHostSettings;
    "knox/recipeList" => RecipeListGet -> RecipeList;
    "knox/recipeSetStatus" => RecipeSetStatus { recipe_id: String, status: String } -> OkReason;
    /// `consent` is required to make a recipe global.
    "knox/recipePatch" => RecipePatch {
        recipe_id: String, title: Option<String>, notes: Option<String>, pinned: Option<bool>, slots: Option<Vec<RecipeSlotView>>, user_preconditions: Option<Vec<RecipePreconditionView>>,
        scope: Option<String>, consent: Option<bool>,
    } -> OkReason;
    "knox/recipePromoteSkill" => RecipePromoteSkill { recipe_id: String, scope: String } -> PromotedSkill;
    /// Applies a verified recipe without a model call, after the user approved the preview (MC-30).
    "knox/recipeReplay" => RecipeReplay {
        recipe_id: String, slot_values: Option<IndexMap<String, String>>, include_paths: Option<Vec<String>>, approved_extra_paths: Option<Vec<String>>, compose_ids: Option<Vec<String>>,
    } -> Option<RecipeReplayOutput>;
    "knox/recipeSave" => RecipeSave { intent: Option<String>, checkpoint_id: Option<String>, paths: Option<Vec<String>>, user_accepted: Option<bool>, session_id: Option<String> } -> RecipeCaptureOutcome;
    "knox/recipeRefuse" => RecipeRefuse { session_id: Option<String> } -> RecipeCaptureOutcome;

    /// Memory for the prompt, with a time limit (the host's side of `brain/buildContext`).
    "memory/buildContext" => MemoryBuildContext { message: String, max_tokens: Option<u32>, session_id: Option<String>, goal: Option<String>, memory_mode: Option<String> } -> super::core::BuiltContext;
    "memory/autoStore" => MemoryAutoStore { task_description: String, files_modified: Vec<String>, session_summary: Option<String> } -> super::Success;
    "memory/postTurn" => MemoryPostTurn {
        session_id: String, user_message: String, assistant_message: String, tool_summary: Option<String>, title: Option<String>, workspace_dir: Option<String>,
    } -> PostTurnStored;
    "setAgentMode" => SetAgentMode { active: bool, session_id: Option<String> } -> AgentModeState;
}

data! {
    pub struct PostTurnStored { pub success: bool, pub stored: Option<u32> }
    pub struct AgentModeState { pub success: bool, pub active: bool }
}
