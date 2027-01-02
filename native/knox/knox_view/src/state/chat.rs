// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The open chat and its turn.

use indexmap::IndexMap;
use knox_types::PermissionMode;
use knox_types::protocol::core::InjectedMemory;
use knox_types::protocol::events::{ApplyState, CompactionApplied};

use super::{ChatMode, History, ToolCall};
use crate::context_meter::ContextUsage;
use crate::queue::QueuedMessage;
use crate::stream_error::StreamError;

/// Why the session started in its permission mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PermissionReason {
    /// The user chose it in this folder.
    Saved,
    /// `knoxchat.permissionDefault` says so.
    Setting,
    #[default]
    Default,
}

/// The stream failed for now and the loop tries again (K-010).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamRetry {
    pub attempt: u32,
    pub max_attempts: u32,
    pub using_fallback: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AutonomousStatus {
    #[default]
    Idle,
    Running,
    Completed,
    Cancelled,
}

/// The `/autonomous` loop.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Autonomous {
    pub iteration: u32,
    pub max: Option<u32>,
    pub status: AutonomousStatus,
    pub goal: Option<String>,
}

/// A symbol of a file that the chat mentions, so that its name in a reply opens it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    pub kind: String,
    pub filepath: String,
    pub content: String,
    /// 0-based lines.
    pub start_line: u32,
    pub end_line: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Find {
    pub open: bool,
    /// How often the user asked for it. Each time the field gets the focus, with its text selected.
    pub asked: u32,
    pub query: String,
    pub case_sensitive: bool,
    pub regex: bool,
    /// Index into `matches`.
    pub current: usize,
    pub total: usize,
    /// The messages with a match, one entry per match.
    pub matches: Vec<usize>,
}

/// What the next turn tells the model about a restored checkpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestoreNotice {
    pub session_id: String,
    pub content: String,
}

#[derive(Clone, Debug)]
pub struct ChatState {
    pub session_id: String,
    pub title: String,
    pub history: History,
    pub is_streaming: bool,
    pub is_loading: bool,
    pub mode: ChatMode,
    pub permission_mode: PermissionMode,
    /// `None` until it is known.
    pub permission_reason: Option<PermissionReason>,
    /// The agent only reads and plans until the user presses Execute.
    pub plan_mode: bool,
    /// This turn came from Execute, so a recipe may be made of commands alone.
    pub execute_plan_turn: bool,
    pub is_gathering_context: bool,
    /// The message that is being edited.
    pub editing_user: Option<usize>,
    pub stream_error: Option<StreamError>,
    pub stream_retry: Option<StreamRetry>,
    pub tool_loop_steps: u32,
    /// Calls of subagents that wait for the user. They are not in the history.
    pub child_calls: Vec<ToolCall>,
    /// The last prompt's size, for the meter in the composer (K-012).
    pub context_usage: Option<ContextUsage>,
    pub compaction: Option<CompactionApplied>,
    pub autonomous: Option<Autonomous>,
    pub injected_memories: Vec<InjectedMemory>,
    /// Typed while a turn runs (K-042).
    pub queue: Vec<QueuedMessage>,
    pub restore_notice: Option<RestoreNotice>,
    pub apply_states: Vec<ApplyState>,
    /// By the uri of the file.
    pub file_symbols: IndexMap<String, Vec<Symbol>>,
    /// The transcript follows the stream.
    pub auto_scroll: bool,
    pub starters_expanded: bool,
    pub agent_meter_open: bool,
    /// The notices of a first run (K-005).
    pub permission_notice_dismissed: bool,
    pub memory_notice_dismissed: bool,
    /// The dialog about 300 sent messages is open.
    pub milestone_open: bool,
    /// The loaded session is so large that drawing it may be slow.
    pub is_large: bool,
    pub find: Find,
}

impl Default for ChatState {
    fn default() -> Self {
        Self {
            session_id: String::new(),
            title: String::new(),
            history: History::default(),
            is_streaming: false,
            is_loading: false,
            mode: ChatMode::default(),
            permission_mode: PermissionMode::default(),
            permission_reason: None,
            plan_mode: false,
            execute_plan_turn: false,
            is_gathering_context: false,
            editing_user: None,
            stream_error: None,
            stream_retry: None,
            tool_loop_steps: 0,
            child_calls: Vec::new(),
            context_usage: None,
            compaction: None,
            autonomous: None,
            injected_memories: Vec::new(),
            queue: Vec::new(),
            restore_notice: None,
            apply_states: Vec::new(),
            file_symbols: IndexMap::new(),
            auto_scroll: true,
            starters_expanded: false,
            agent_meter_open: false,
            permission_notice_dismissed: false,
            memory_notice_dismissed: false,
            milestone_open: false,
            is_large: false,
            find: Find::default(),
        }
    }
}

impl ChatState {
    /// An empty session. Its mode, the user's choices and the queue stay.
    pub fn reset(&mut self, session_id: String) {
        self.session_id = session_id;
        self.title.clear();
        self.history.set(Vec::new());
        self.clear_turn();
        self.plan_mode = false;
        self.editing_user = None;
        (self.find.open, self.find.current, self.find.total) = (false, 0, 0);
        self.find.query.clear();
        self.find.matches.clear();
    }

    /// Forgets what belongs to the turns of the session before.
    pub fn clear_turn(&mut self) {
        (self.is_streaming, self.is_gathering_context, self.execute_plan_turn, self.is_large) = (false, false, false, false);
        (self.stream_error, self.compaction, self.autonomous) = (None, None, None);
        self.tool_loop_steps = 0;
        self.injected_memories.clear();
        self.apply_states.clear();
        self.file_symbols.clear();
        self.auto_scroll = true;
    }

    pub fn is_autonomous_running(&self) -> bool {
        self.autonomous.as_ref().is_some_and(|it| it.status == AutonomousStatus::Running)
    }
}
