// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Chat messages, context items and sessions (`core/index.d.ts`).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatRole {
    User,
    Assistant,
    Thinking,
    System,
    Tool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ImageUrl {
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum MessagePart {
    Text {
        text: String,
    },
    #[serde(rename_all = "camelCase")]
    ImageUrl {
        image_url: ImageUrl,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MessageContent {
    Text(String),
    Parts(Vec<MessagePart>),
}

impl Default for MessageContent {
    fn default() -> Self {
        Self::Text(String::new())
    }
}

impl From<String> for MessageContent {
    fn from(text: String) -> Self {
        Self::Text(text)
    }
}

impl From<&str> for MessageContent {
    fn from(text: &str) -> Self {
        Self::Text(text.to_string())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FunctionCall {
    pub name: String,
    pub arguments: String,
}

/// The `type: "function"` tag OpenAI-shaped objects carry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FunctionTag {
    #[default]
    #[serde(rename = "function")]
    Function,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    #[serde(rename = "type", default)]
    pub kind: FunctionTag,
    pub function: FunctionCall,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FunctionCallDelta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ToolCallDelta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<FunctionTag>,
    /// OpenAI parallel tool-call index (0-based).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function: Option<FunctionCallDelta>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistantMessage {
    #[serde(default)]
    pub content: MessageContent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCallDelta>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    /// Knox-MS execution metadata (`KnoxMsMeta`), kept as sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub knox_ms_meta: Option<Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThinkingMessage {
    #[serde(default)]
    pub content: MessageContent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redacted_thinking: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCallDelta>>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolResultMessage {
    pub content: String,
    pub tool_call_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "lowercase")]
pub enum ChatMessage {
    User { content: MessageContent },
    Assistant(AssistantMessage),
    Thinking(ThinkingMessage),
    System { content: String },
    Tool(ToolResultMessage),
}

impl ChatMessage {
    pub fn user(content: impl Into<MessageContent>) -> Self {
        Self::User { content: content.into() }
    }

    pub fn assistant(content: impl Into<MessageContent>) -> Self {
        Self::Assistant(AssistantMessage { content: content.into(), ..Default::default() })
    }

    pub fn system(content: impl Into<String>) -> Self {
        Self::System { content: content.into() }
    }

    pub fn tool(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self::Tool(ToolResultMessage { content: content.into(), tool_call_id: tool_call_id.into() })
    }

    pub fn role(&self) -> ChatRole {
        match self {
            Self::User { .. } => ChatRole::User,
            Self::Assistant(_) => ChatRole::Assistant,
            Self::Thinking(_) => ChatRole::Thinking,
            Self::System { .. } => ChatRole::System,
            Self::Tool(_) => ChatRole::Tool,
        }
    }

    pub fn tool_calls(&self) -> &[ToolCallDelta] {
        match self {
            Self::Assistant(AssistantMessage { tool_calls: Some(calls), .. }) | Self::Thinking(ThinkingMessage { tool_calls: Some(calls), .. }) => calls,
            _ => &[],
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextItemId {
    pub provider_title: String,
    pub item_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ContextItemUriType {
    File,
    Url,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextItemUri {
    #[serde(rename = "type")]
    pub kind: ContextItemUriType,
    pub value: String,
}

/// `ContextItem` and `ContextItemWithId`: `id` is set on items the user or a provider attached to a message.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ContextItem {
    pub content: String,
    pub name: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editing: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editable: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uri: Option<ContextItemUri>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<ContextItemId>,
}

impl ContextItem {
    pub fn new(name: impl Into<String>, description: impl Into<String>, content: impl Into<String>) -> Self {
        Self { name: name.into(), description: description.into(), content: content.into(), ..Default::default() }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextSubmenuItem {
    pub id: String,
    pub title: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptUsage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion_tokens: Option<u64>,
    /// Prompt tokens served from the provider's cache (K-030).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<u64>,
    /// Prompt tokens written to the provider's cache (K-030).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptLog {
    pub model_title: String,
    pub completion_options: crate::CompletionOptions,
    pub prompt: String,
    pub completion: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<PromptUsage>,
    /// Harness-judgment answers (routing, guardrails, citations), as `knox_llm` wrote them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jev: Option<Value>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageMode {
    Chat,
    Edit,
    #[default]
    Agent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolStatus {
    Generating,
    Generated,
    Calling,
    Done,
    Canceled,
    /// The UI writes this for a tool that failed.
    Errored,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallState {
    pub tool_call_id: String,
    pub tool_call: ToolCall,
    pub status: ToolStatus,
    #[serde(default)]
    pub parsed_args: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<Vec<ContextItem>>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reasoning {
    pub active: bool,
    pub text: String,
    pub start_at: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_at: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputModifiers {
    pub no_context: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatHistoryItem {
    pub message: ChatMessage,
    #[serde(default)]
    pub context_items: Vec<ContextItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editor_state: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modifiers: Option<InputModifiers>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_logs: Option<Vec<PromptLog>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_state: Option<ToolCallState>,
    /// All tool calls of this assistant turn (parallel reads). `tool_call_state` is the primary or pending one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_states: Option<Vec<ToolCallState>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_gathering_context: Option<bool>,
    /// Prior file contents by path; `null` means the file did not exist (undo deletes it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<indexmap::IndexMap<String, Option<String>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_before_checkpoint: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<Reasoning>,
    /// Fields of a newer or older KnoxCoder: kept, so saving a session never drops them.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl ChatHistoryItem {
    pub fn new(message: ChatMessage) -> Self {
        Self {
            message,
            context_items: Vec::new(),
            editor_state: None,
            modifiers: None,
            prompt_logs: None,
            tool_call_state: None,
            tool_call_states: None,
            is_gathering_context: None,
            checkpoint: None,
            is_before_checkpoint: None,
            reasoning: None,
            extra: Map::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub session_id: String,
    pub title: String,
    pub workspace_directory: String,
    pub history: Vec<ChatHistoryItem>,
    /// On-disk schema version of the session file (absent = 0, before 2.0 stable).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_version: Option<u32>,
    /// Set by `history/load` when the history was slimmed for the UI. Not written to disk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gui_hydrate_slimmed: Option<bool>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionMetadata {
    pub session_id: String,
    pub title: String,
    pub date_created: String,
    #[serde(default)]
    pub workspace_directory: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiffLineType {
    New,
    Old,
    Same,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffLine {
    #[serde(rename = "type")]
    pub kind: DiffLineType,
    pub line: String,
}
