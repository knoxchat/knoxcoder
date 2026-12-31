// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the core and the host push to the UI (`protocol/webview.ts`, `ToWebviewFromIdeProtocol`, `core/agent/chatTurn.ts`).
//!
//! Theme, colour and focus messages of the webview are gone: the UI is part of the workbench and reads them itself.

use super::core::{ProfileList, SerializedProfile};
use super::jobs::JobUpdate;
use super::oauth::{KnoxOAuthStatus, OpenRouterOAuthStatus};
use super::org::OrgUpdate;
use crate::checkpoint::data;
use crate::{AssistantMessage, ChatMessage, ContextItem, PromptLog, RangeInFileWithContents, SessionMetadata, ToolCallError};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StoppedReason {
    Completed,
    MaxSteps,
    Aborted,
    Error,
    DoomLoop,
}

impl StoppedReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::MaxSteps => "max_steps",
            Self::Aborted => "aborted",
            Self::Error => "error",
            Self::DoomLoop => "doom_loop",
        }
    }
}

/// `AgentLoopToolCall`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LoopToolCall {
    pub id: Option<String>,
    pub name: String,
    pub args: Map<String, Value>,
    pub raw_arguments: Option<String>,
    /// The model's arguments were not valid JSON and could not be repaired.
    pub args_error: Option<Box<ToolCallError>>,
}

/// `AgentLoopToolResult`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LoopToolResult {
    pub call: LoopToolCall,
    pub output: Vec<ContextItem>,
    pub ok: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LoopStep {
    pub assistant: AssistantMessage,
    pub tool_calls: Vec<LoopToolCall>,
    pub results: Vec<LoopToolResult>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StreamRetry {
    /// 1-based number of the attempt about to run.
    pub attempt: u32,
    pub max_attempts: u32,
    pub delay_ms: u64,
    pub error: String,
    pub using_fallback: bool,
    /// The failed attempt already showed something.
    pub discarded_partial: bool,
}

/// A reply without tool calls was held. The UI saves it with the reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Hold {
    /// The last oracle is still red.
    Oracle { errors: u32 },
    /// The task plan is still open.
    Plan { remaining: u32 },
}

#[derive(Clone, Debug, PartialEq)]
pub enum ChatTurnEvent {
    Chunk(ChatMessage),
    /// Discard this round's partial output and expect a restart.
    Retry(StreamRetry),
    /// A round finished streaming; its tool calls follow.
    Assistant {
        assistant: AssistantMessage,
        tool_calls: Vec<LoopToolCall>,
    },
    /// Show the permission card. `awaits_user`: the turn ends here and the answer starts the next one (ask_user).
    ToolAsk {
        call_id: String,
        name: String,
        args: Map<String, Value>,
        awaits_user: bool,
    },
    ToolStart {
        call_id: String,
        name: String,
        args: Map<String, Value>,
    },
    ToolEnd {
        call_id: String,
        name: String,
        ok: bool,
        output: Vec<ContextItem>,
        error: Option<String>,
    },
    /// Every result of a round is in: a safe point to save the session.
    Step(Box<LoopStep>),
    PromptLog(Box<PromptLog>),
    Done {
        stopped_reason: StoppedReason,
        steps: u32,
        summary: String,
    },
    Hold(Hold),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum EditStatus {
    #[default]
    #[serde(rename = "not-started")]
    NotStarted,
    #[serde(rename = "streaming")]
    Streaming,
    #[serde(rename = "accepting")]
    Accepting,
    #[serde(rename = "accepting:full-diff")]
    AcceptingFullDiff,
    #[serde(rename = "done")]
    Done,
}

data! {
    /// `status`: streaming, done or closed.
    pub struct ApplyState {
        pub stream_id: String,
        pub status: Option<String>,
        pub num_diffs: Option<u32>,
        pub filepath: Option<String>,
        pub file_content: Option<String>,
    }

    /// `summarization_method`: heuristic, llm or none.
    pub struct CompactionApplied {
        pub tokens_saved: u64,
        pub original_message_count: u32,
        pub compacted_message_count: u32,
        pub summarized: bool,
        pub deduplicated: bool,
        pub summarization_method: String,
        pub summary_text: Option<String>,
    }

    pub struct CheckpointRestored {
        pub checkpoint_id: String,
        pub description: Option<String>,
        pub restored_files: Vec<String>,
        pub session_id: Option<String>,
        pub memory_rewound: Option<bool>,
        pub memory_message: Option<String>,
    }
}

/// What an `/autonomous` run tells the UI, in order. The last one is `Completed` or `Cancelled`, however it ends.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum AutonomousEvent {
    /// `max_iterations` 0: no limit was set, here and below.
    Started {
        goal: String,
        max_iterations: u32,
    },
    Iteration {
        iteration: u32,
        max_iterations: u32,
    },
    /// The call waits for `brain/resolveAutonomousTool`. A `ToolEnd` takes the question back when it was not allowed.
    ToolAsk {
        call_id: String,
        name: String,
        args: Map<String, Value>,
    },
    ToolStart {
        call_id: String,
        name: String,
        args: Map<String, Value>,
    },
    ToolEnd {
        call_id: String,
        name: String,
        ok: bool,
        output: Vec<ContextItem>,
    },
    Assistant {
        content: String,
    },
    Completed {
        iterations: u32,
        final_result: String,
    },
    Cancelled {
        iteration: u32,
    },
}

impl AutonomousEvent {
    /// As the UI gets it. `timestamp` is ISO.
    pub fn into_ui(self, session_id: &str, timestamp: String) -> UiEvent {
        let (mut kind, mut data) = (String::new(), Map::new());
        if let Ok(Value::Object(mut event)) = serde_json::to_value(self) {
            if let Some(Value::String(name)) = event.remove("kind") {
                kind = format!("autonomous:{name}");
            }
            if let Some(Value::Object(fields)) = event.remove("data") {
                data = fields;
            }
        }
        data.insert("session_id".into(), session_id.into());
        UiEvent::MemoryEvent { kind, timestamp, data }
    }
}

/// Every push to the UI. Views subscribe to the variants they show.
#[derive(Clone, Debug, PartialEq)]
pub enum UiEvent {
    ConfigUpdate(Box<SerializedProfile>),
    ProfilesChanged(ProfileList),
    /// `None` = every provider.
    RefreshSubmenuItems {
        providers: Option<Vec<String>>,
    },
    FilesClosed {
        uris: Vec<String>,
    },
    AddContextItem {
        history_index: usize,
        item: ContextItem,
    },
    ChatTurn {
        session_id: String,
        run_id: Option<String>,
        event: ChatTurnEvent,
    },
    /// Output so far of a tool that is still running.
    PartialOutput {
        tool_call_id: String,
        context_items: Vec<ContextItem>,
    },
    CompactionApplied(CompactionApplied),
    JobUpdate(Box<JobUpdate>),
    OrgUpdate(OrgUpdate),
    KnoxOAuth(KnoxOAuthStatus),
    OpenRouterOAuth(OpenRouterOAuthStatus),
    /// Progress of an autonomous loop ([`AutonomousEvent`]).
    MemoryEvent {
        kind: String,
        timestamp: String,
        data: Map<String, Value>,
    },

    NewSession {
        prompt: Option<String>,
    },
    FocusSession {
        session_id: Option<String>,
    },
    /// History deleted the chat's session: start a new one and do not save the old one again.
    ReplaceDeletedSession,
    /// A view saved, renamed or deleted sessions; the others show this list.
    HistorySessionsUpdated {
        sessions: Vec<SessionMetadata>,
    },
    /// Focus the composer. `clear` starts a new session when the current one has messages.
    FocusInput {
        clear: bool,
    },
    /// Submit `input` as the user.
    UserInput {
        input: String,
    },
    HighlightedCode {
        range: RangeInFileWithContents,
        prompt: Option<String>,
        should_run: bool,
    },
    AddImage {
        image_url: String,
        name: String,
    },
    AddModel,
    AddApiKey,
    Navigate {
        path: String,
        toggle: bool,
    },
    /// Apply the last code block of the chat.
    ApplyCodeFromChat,
    ApplyState(ApplyState),
    EditCode(RangeInFileWithContents),
    EditStatus {
        status: EditStatus,
        file_after_edit: Option<String>,
    },
    ExitEdit,
    FocusEdit {
        clear: bool,
    },

    GitStateChanged,
    /// The agent mode of the host changed; the UI may turn Agent on, never off.
    AgentModeChanged {
        active: bool,
    },
    CheckpointsChanged,
    SelectCheckpoint {
        checkpoint_id: String,
    },
    /// Files changed under the agent, so the chat gets a note.
    CheckpointRestored(CheckpointRestored),
    MemoryChanged,
    LanguageChanged {
        language: String,
    },
    ActiveSessionChanged {
        session_id: Option<String>,
    },
}

/// Where the core and the host send events.
pub trait UiSink: Send + Sync {
    fn send(&self, event: UiEvent);
}

impl<F: Fn(UiEvent) + Send + Sync> UiSink for F {
    fn send(&self, event: UiEvent) {
        self(event);
    }
}
