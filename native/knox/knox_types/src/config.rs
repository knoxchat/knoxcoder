// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Model, completion and agent settings, as `config.yaml`, `sharedConfig.json` and the UI exchange them
//! (`core/index.d.ts`, `pkg/config-yaml`). Loading and merging them is `knox_config`.

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Derives and serde attributes of a plain settings struct: camelCase, every field optional and left out when unset.
macro_rules! settings {
    ($($(#[$meta:meta])* pub struct $name:ident { $($(#[$field_meta:meta])* pub $field:ident: $ty:ty),* $(,)? })*) => {$(
        $(#[$meta])*
        #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
        #[serde(rename_all = "camelCase")]
        pub struct $name { $($(#[$field_meta])* #[serde(default, skip_serializing_if = "Option::is_none")] pub $field: Option<$ty>),* }
    )*};
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ModelRole {
    Chat,
    Edit,
    Apply,
    Summarize,
    ViewRead,
    RealTimeSearch,
}

impl ModelRole {
    pub const ALL: [Self; 6] = [Self::Chat, Self::Edit, Self::Apply, Self::Summarize, Self::ViewRead, Self::RealTimeSearch];
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientCertificate {
    pub cert: String,
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passphrase: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum OneOrMany {
    One(String),
    Many(Vec<String>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentProfile {
    Default,
    Systems,
    Rust,
    Auto,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VerifyMode {
    Diagnostics,
    Command,
    Off,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PolicyAction {
    Allow,
    Ask,
    Deny,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyRule {
    pub pattern: String,
    pub action: PolicyAction,
}

/// The composer's permission bar. A saved legacy `default` (Ask) reads as `FullAuto` (`normalizePermissionMode`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PermissionMode {
    AcceptEdits,
    #[default]
    FullAuto,
}

impl PermissionMode {
    pub fn parse(raw: Option<&str>) -> Self {
        if raw == Some("acceptEdits") { Self::AcceptEdits } else { Self::FullAuto }
    }
}

impl<'de> Deserialize<'de> for PermissionMode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self::parse(Value::deserialize(deserializer)?.as_str()))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ToolSetting {
    AllowedWithPermission,
    #[default]
    AllowedWithoutPermission,
    Disabled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionPermission {
    pub mode: PermissionMode,
    /// `saved`, `setting` or `default`.
    pub reason: String,
}

/// `Prediction`: `{ type: "content", content }`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Prediction {
    #[serde(rename = "type")]
    pub kind: String,
    pub content: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolChoiceFunction {
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolChoice {
    #[serde(rename = "type")]
    pub kind: crate::FunctionTag,
    pub function: ToolChoiceFunction,
}

settings! {
    pub struct RequestOptions {
        pub timeout: f64,
        pub verify_ssl: bool,
        pub ca_bundle_path: OneOrMany,
        pub proxy: String,
        pub headers: IndexMap<String, String>,
        pub extra_body_properties: Map<String, Value>,
        pub no_proxy: Vec<String>,
        pub client_certificate: ClientCertificate,
    }

    pub struct CacheBehavior {
        pub cache_system_message: bool,
        pub cache_conversation: bool,
    }

    pub struct ModelCapability {
        pub upload_image: bool,
        pub tools: bool,
        /// The model can produce reasoning or thinking traces.
        pub reasoning: bool,
        /// The model has provider-native web search.
        pub web_search: bool,
        pub image_output: bool,
    }

    /// `BaseCompletionOptions`, `CompletionOptions` and `LLMFullCompletionOptions`: one shape, `model` and `log` set
    /// where TypeScript's wider types had them.
    pub struct CompletionOptions {
        pub model: String,
        pub log: bool,
        pub temperature: f64,
        pub top_p: f64,
        pub top_k: f64,
        pub min_p: f64,
        pub presence_penalty: f64,
        pub frequency_penalty: f64,
        pub mirostat: f64,
        pub stop: Vec<String>,
        pub max_tokens: u64,
        pub num_threads: u32,
        pub use_mmap: bool,
        pub keep_alive: f64,
        pub raw: bool,
        pub stream: bool,
        pub prediction: Prediction,
        pub tools: Vec<crate::Tool>,
        pub tool_choice: ToolChoice,
        pub reasoning: bool,
        pub reasoning_budget_tokens: u64,
        pub reasoning_effort: String,
        pub web_search: bool,
    }

    pub struct UiConfig {
        /// `top` or `bottom`.
        pub code_block_toolbar_position: String,
        pub font_size: f64,
        pub display_raw_markdown: bool,
        pub show_chat_scrollbar: bool,
        pub code_wrap: bool,
        pub show_session_tabs: bool,
    }

    pub struct ContextMenuConfig {
        pub comment: String,
        pub docstring: String,
        pub fix: String,
        pub optimize: String,
        pub fix_grammar: String,
    }

    pub struct ExperimentalModelRoles {
        pub repo_map_file_selection: String,
        pub inline_edit: String,
        pub apply_code_block: String,
        pub chat: String,
        pub summarize: String,
        pub view_read: String,
        pub real_time_search: String,
    }

    pub struct AgentPolicy {
        pub paths: Vec<PolicyRule>,
        pub commands: Vec<PolicyRule>,
        pub external_directory: PolicyAction,
        pub sandbox_destructive: bool,
        /// Allow rules of the project that the user agreed to. They answer the question that a tool asks by default, and nothing stricter.
        pub project_paths: Vec<String>,
        pub project_commands: Vec<String>,
        /// The user's own command that checks an edit. A build tool may run it.
        pub verify_command: String,
    }

    /// Harness judgments (Decisions models). Off by default; a failure falls back to the heuristics.
    pub struct JevConfig {
        pub enabled: bool,
        pub model: String,
        pub api_key: String,
        pub timeout_ms: u64,
        pub fail_open: bool,
        pub base_url: String,
    }

    pub struct ExperimentalConfig {
        pub context_menu_prompts: ContextMenuConfig,
        pub model_roles: ExperimentalModelRoles,
        pub default_context: Vec<ContextProviderWithParams>,
        pub prompt_path: String,
        pub quick_actions: Vec<QuickActionConfig>,
        /// Compaction may call the summarize-role model; heuristic compaction on a timeout or failure.
        pub use_llm_summarization: bool,
        pub agent_profile: AgentProfile,
        /// The profile before workspace resolution, so Jev can confirm `auto` when the hints disagree.
        pub agent_profile_setting: AgentProfile,
        /// Tool rounds per user turn before a text-only summary; 0 = unlimited.
        pub agent_max_steps: u32,
        /// Identical calls before a summary turn; 0 = off. Default 3.
        pub agent_doom_loop_threshold: u32,
        pub agent_view_subdirectory_max_files: u32,
        pub agent_verify_mode: VerifyMode,
        pub agent_verify_command: String,
        pub agent_verify_max_iterations: u32,
        pub agent_jobs_log_dir: String,
        pub agent_jobs_await_timeout_ms: u64,
        pub agent_policy: AgentPolicy,
        /// The always / ask / never blocks of AGENTS.md and .knoxrules.
        pub agent_policy_from_rules: AgentPolicy,
        pub jev: JevConfig,
        /// `auto` or `edits` (`knoxchat.permissionDefault`).
        pub permission_default: String,
        pub session_permission: SessionPermission,
    }

    pub struct SkillsConfig {
        pub paths: Vec<String>,
        pub urls: Vec<String>,
        /// Do not load skills from `.claude`, `.agents` and `.opencode`.
        pub disable_external_skills: bool,
        /// Remote skill name to the sha256 of its SKILL.md.
        pub pins: IndexMap<String, String>,
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextProviderWithParams {
    pub name: String,
    #[serde(default)]
    pub params: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuickActionConfig {
    pub title: String,
    pub prompt: String,
    #[serde(default)]
    pub send_to_chat: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ContextProviderType {
    Normal,
    Query,
    Submenu,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextProviderDescription {
    pub title: String,
    pub display_title: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub render_inline_as: Option<String>,
    #[serde(rename = "type")]
    pub kind: ContextProviderType,
    /// `core` or `integration` (key-gated, opt-in).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlashCommandDescription {
    pub name: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelDescription {
    pub title: String,
    pub provider: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_location: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_base: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_length: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_stop_words: Option<u32>,
    /// `anthropic` or `none`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion_options: Option<CompletionOptions>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_options: Option<RequestOptions>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_templates: Option<IndexMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_behavior: Option<CacheBehavior>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<ModelCapability>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supported_parameters: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_modalities: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_modalities: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roles: Option<Vec<ModelRole>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<Map<String, Value>>,
}

/// `BrowserSerializedKnoxConfig`: the loaded config as the UI sees it, with models as descriptions.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UiKnoxConfig {
    pub models: Vec<ModelDescription>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completion_options: Option<CompletionOptions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_options: Option<RequestOptions>,
    pub slash_commands: Vec<SlashCommandDescription>,
    pub context_providers: Vec<ContextProviderDescription>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disable_session_titles: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ui: Option<UiConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub experimental: Option<ExperimentalConfig>,
    pub tools: Vec<crate::Tool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rules: Option<Vec<String>>,
    pub models_by_role: IndexMap<ModelRole, Vec<ModelDescription>>,
    pub selected_model_by_role: IndexMap<ModelRole, Option<ModelDescription>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigValidationError {
    pub fatal: bool,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigResult<T> {
    pub config: Option<T>,
    pub errors: Option<Vec<ConfigValidationError>>,
    pub config_load_interrupted: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReasoningEffortPrefs {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_effort: Option<String>,
    pub by_model: IndexMap<String, String>,
}
