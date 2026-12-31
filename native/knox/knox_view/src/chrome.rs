// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which parts of a view show, and the labels of its keys.

use knox_types::{PermissionMode, ToolSetting, ToolStatus};

use crate::edit::is_single_range;
use crate::panels::jobs;
use crate::state::{ChatMode, Overlay, Route, State, ToolCall};
use crate::tools::names::is_ask_user;
use crate::tools::permission::{builds, resolved_setting};

/// Opens Settings, a view of its own.
pub const OPEN_SETTINGS_COMMAND: &str = "workbench.action.knox.openSettings";

pub const OVERLAY_FADE_MS: u64 = 300;
pub const FIND_DEBOUNCE_MS: u64 = 300;
pub const FIND_RESIZE_DEBOUNCE_MS: u64 = 200;

/// The parts of the composer from top to bottom.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComposerSlot {
    PendingTool,
    Overlay,
    AgentMeter,
    Panels,
    Editor,
    /// What goes with the message.
    ContextPeek,
    AcceptRejectAll,
}

pub const COMPOSER_SLOTS: [ComposerSlot; 7] = [
    ComposerSlot::PendingTool,
    ComposerSlot::Overlay,
    ComposerSlot::AgentMeter,
    ComposerSlot::Panels,
    ComposerSlot::Editor,
    ComposerSlot::ContextPeek,
    ComposerSlot::AcceptRejectAll,
];

/// The number on the button of the jobs.
pub fn running_jobs(state: &State) -> usize {
    jobs::running(&jobs::visible(state))
}

/// The model writes this call, or it runs or waits for permission. A question to the user is none of these.
pub fn is_in_flight(call: &ToolCall) -> bool {
    match call.status {
        ToolStatus::Calling | ToolStatus::Generating => true,
        ToolStatus::Generated => !is_ask_user(&call.name),
        ToolStatus::Done | ToolStatus::Canceled | ToolStatus::Errored => false,
    }
}

/// The agent still works: Stop shows and messages are queued. `is_streaming` alone is not enough, because thinking and
/// tools go on after it.
pub fn turn_is_active(state: &State) -> bool {
    let chat = &state.chat;
    chat.is_streaming
        || chat.is_gathering_context
        || state.edit.status == knox_types::protocol::events::EditStatus::Streaming
        || chat.is_autonomous_running()
        || chat.history.iter().any(|item| item.thinking_active || item.tool_calls.iter().any(is_in_flight))
}

/// Edit mode has one message; the composer goes once it was sent.
pub fn shows_composer(state: &State) -> bool {
    !state.is_dedicated() && state.route == Route::Chat && !(state.chat.mode == ChatMode::Edit && !state.chat.history.is_empty())
}

/// A single tab says nothing, so there is no bar for it.
pub fn shows_session_tabs(state: &State) -> bool {
    let is_page = matches!(state.route, Route::History | Route::Memory | Route::CheckpointGraph | Route::Config | Route::Department);
    !state.is_dedicated() && !is_page && state.settings.show_session_tabs && state.sessions.pruned_tabs(&state.chat.session_id).tabs.len() > 1
}

pub fn shows_fatal_banner(state: &State) -> bool {
    state.settings.is_fatal() && state.route != Route::ConfigError
}

/// The text key of Send. In Edit mode a finished diff can be asked for again.
pub fn send_key(state: &State) -> &'static str {
    match state.chat.mode {
        ChatMode::Agent => "send",
        ChatMode::Edit if state.chat.apply_states.iter().any(|apply| apply.status.as_deref() == Some("done")) => "retry",
        ChatMode::Edit => "edit",
    }
}

/// While the agent works, only Tools stays, for the call that waits.
pub fn shows_overlay(state: &State) -> bool {
    let waits = || state.chat.history.iter().flat_map(|item| &item.tool_calls).any(|call| call.status == ToolStatus::Generated);
    state.overlay.is_some_and(|overlay| !state.chat.is_streaming || (overlay == Overlay::Tools && waits()))
}

pub fn shows_agent_meter(state: &State) -> bool {
    state.chat.mode == ChatMode::Agent || state.chat.is_gathering_context
}

/// Deny, Always and Approve show for `call`.
pub fn asks_permission(state: &State, call: &ToolCall) -> bool {
    if call.status != ToolStatus::Generated || is_ask_user(&call.name) {
        return false;
    }
    let runs = || {
        state.tools.session_allowlist.contains(&call.name)
            || resolved_setting(&call.name, &state.tools.settings, state.chat.permission_mode) == ToolSetting::AllowedWithoutPermission
    };
    // The agent asks about some builds only, and says so.
    let is_unasked_build = builds(&call.name) && !state.tools.settings.contains_key(&call.name);
    call.awaiting_approval || !(is_unasked_build || runs())
}

/// Where the diffs that wait are accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PendingDiffs {
    None,
    /// Accept and Reject below the composer, for one selection in Edit mode.
    Composer,
    /// A button that opens the batch diff, for several files.
    BatchDiff,
}

pub fn pending_diffs(state: &State, has_pending: bool) -> PendingDiffs {
    match (has_pending, is_single_range(state.chat.mode, &state.edit.code)) {
        (false, _) => PendingDiffs::None,
        (true, true) => PendingDiffs::Composer,
        (true, false) => PendingDiffs::BatchDiff,
    }
}

/// Accept and Reject on the reply of Edit mode.
pub fn shows_edit_actions(state: &State, has_pending: bool) -> bool {
    state.chat.mode == ChatMode::Edit && !state.chat.is_streaming && has_pending
}

pub fn relative_font_size(font_size: f64, delta: f64) -> f64 {
    (font_size + delta).max(1.)
}

pub fn meta_key(is_mac: bool) -> &'static str {
    if is_mac { "⌘" } else { "Ctrl" }
}

pub fn alt_key(is_mac: bool) -> &'static str {
    if is_mac { "⌥" } else { "Alt" }
}

/// The keys of each combination of `shortcut`, for example `cmd k, shift uparrow`, as the platform names them.
pub fn shortcut_keys(shortcut: &str, is_mac: bool) -> Vec<Vec<String>> {
    let label = |key: &str| {
        let lower = key.to_lowercase();
        match lower.as_str() {
            "meta" | "⌘" | "ctrl" | "cmd" | "^" | "cmd/ctrl" => meta_key(is_mac).into(),
            "alt" | "option" | "opt" | "⌥" => alt_key(is_mac).into(),
            "uparrow" => "UpArrow ↑".into(),
            "downarrow" => "DownArrow ↓".into(),
            "leftarrow" => "LeftArrow ←".into(),
            "rightarrow" => "RightArrow →".into(),
            "enter" => "Enter ⏎".into(),
            "backspace" | "delete" | "⌫" => if is_mac { "Delete ⌫" } else { "Backspace ⌫" }.into(),
            _ => {
                let mut rest = lower.chars();
                rest.next().map_or_else(String::new, |first| first.to_uppercase().chain(rest).collect())
            }
        }
    };
    let combos = shortcut.split(',').map(|combo| combo.split_whitespace().filter(|key| *key != "+").map(label).collect::<Vec<_>>());
    combos.filter(|combo| !combo.is_empty()).collect()
}

/// The text keys of Reject and Accept.
pub fn accept_reject_keys(is_single_range: bool) -> (&'static str, &'static str) {
    if is_single_range { ("reject", "accept") } else { ("rejectAllChanges", "acceptAllChanges") }
}

/// The same for a bar that is `width` pixels wide.
pub fn accept_reject_keys_for_width(width: f64) -> (&'static str, &'static str) {
    match width {
        ..330. => ("reject", "accept"),
        330. ..460. => ("rejectAll", "acceptAll"),
        _ => ("rejectAllChanges", "acceptAllChanges"),
    }
}

/// The keys of Accept, else of Reject.
pub fn accept_reject_shortcut(is_mac: bool, accept: bool) -> String {
    format!("{}⇧{}", meta_key(is_mac), if accept { '⏎' } else { '⌫' })
}

/// A chat taller than this always has a scrollbar.
pub fn shows_chat_scrollbar(state: &State, height: f64) -> bool {
    state.settings.show_chat_scrollbar || height > 5000.
}

/// Counts the messages sent, for a dialog that shows once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SendCounter {
    pub count: u32,
    pub shown: bool,
}

impl SendCounter {
    pub const COUNT_KEY: &str = "mainTextEntryCounter";
    pub const SHOWN_KEY: &str = "mainTextEntryDialogShown";
    const DIALOG_AT: u32 = 300;

    pub fn from_storage(count: Option<&str>, shown: Option<&str>) -> Self {
        let digits = |text: &str| text.trim_start().chars().take_while(char::is_ascii_digit).collect::<String>().parse().ok();
        Self { count: count.and_then(digits).unwrap_or(0), shown: shown == Some("true") }
    }

    /// Counts one message. `true` = show the dialog now.
    pub fn sent(&mut self) -> bool {
        if self.shown || self.count >= Self::DIALOG_AT {
            self.shown = true;
            return false;
        }
        self.count += 1;
        self.shown = self.count == Self::DIALOG_AT;
        self.shown
    }
}

pub fn permission_mode_key(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::AcceptEdits => "permissionModeEdits",
        PermissionMode::FullAuto => "permissionModeAuto",
    }
}

pub fn permission_mode_hint_key(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::AcceptEdits => "permissionModeEditsHint",
        PermissionMode::FullAuto => "permissionModeAutoHint",
    }
}

pub fn next_permission_mode(mode: PermissionMode) -> PermissionMode {
    match mode {
        PermissionMode::AcceptEdits => PermissionMode::FullAuto,
        PermissionMode::FullAuto => PermissionMode::AcceptEdits,
    }
}

#[cfg(test)]
mod tests {
    use knox_types::ChatRole;
    use knox_types::protocol::events::ApplyState;

    use super::*;
    use crate::state::chat::{Autonomous, AutonomousStatus};
    use crate::state::{CodeToEdit, HistoryItem, SessionTab};

    fn with_call(name: &str, status: ToolStatus) -> State {
        let mut state = State::default();
        let call = ToolCall::new("t", name, "{}", status);
        state.chat.history.push(HistoryItem { tool_calls: vec![call], ..HistoryItem::new(ChatRole::Assistant, "") });
        state
    }

    #[test]
    fn a_turn_is_active_while_anything_goes_on() {
        assert!(!turn_is_active(&State::default()));
        let changes: [fn(&mut State); 5] = [
            |state| state.chat.is_streaming = true,
            |state| state.chat.is_gathering_context = true,
            |state| state.edit.status = knox_types::protocol::events::EditStatus::Streaming,
            |state| state.chat.autonomous = Some(Autonomous { status: AutonomousStatus::Running, ..Autonomous::default() }),
            |state| state.chat.history.push(HistoryItem { thinking_active: true, ..HistoryItem::reply() }),
        ];
        for change in changes {
            let mut state = State::default();
            change(&mut state);
            assert!(turn_is_active(&state));
        }
        for (name, status, active) in [
            ("x", ToolStatus::Calling, true),
            ("builtin_run_terminal_command", ToolStatus::Generated, true),
            ("builtin_ask_user", ToolStatus::Generated, false),
            ("x", ToolStatus::Done, false),
        ] {
            assert_eq!(turn_is_active(&with_call(name, status)), active);
        }
    }

    #[test]
    fn the_composer_goes_after_an_edit_was_sent() {
        let mut state = State::default();
        state.chat.mode = ChatMode::Edit;
        assert!(shows_composer(&state));
        state.chat.history.push(HistoryItem::reply());
        assert!(!shows_composer(&state));
        state.chat.mode = ChatMode::Agent;
        assert!(shows_composer(&state));
        state.lock(Route::Config);
        assert!(!shows_composer(&state));
    }

    #[test]
    fn tabs_show_when_there_are_two() {
        let mut state = State::default();
        let tab = |id: &str, title: &str| SessionTab { id: id.into(), title: title.into(), session_id: Some(id.into()) };
        state.sessions.tabs.tabs = vec![tab("a", "Fix it"), tab("b", "Chat 2")];
        state.sessions.tabs.active = "a".into();
        state.settings.show_session_tabs = true;
        assert!(!shows_session_tabs(&state), "an untitled leftover does not count");
        state.sessions.tabs.tabs[1].title = "Another".into();
        assert!(shows_session_tabs(&state));
        state.route = Route::History;
        assert!(!shows_session_tabs(&state));
        state.lock(Route::Chat);
        assert!(!shows_session_tabs(&state));
    }

    #[test]
    fn overlays_and_the_meter_while_streaming() {
        let mut state = with_call("builtin_edit_file", ToolStatus::Generated);
        assert!(!shows_overlay(&state) && shows_agent_meter(&state));
        state.overlay = Some(Overlay::Models);
        assert!(shows_overlay(&state));
        state.chat.is_streaming = true;
        assert!(!shows_overlay(&state));
        state.overlay = Some(Overlay::Tools);
        assert!(shows_overlay(&state));
        state.chat.mode = ChatMode::Edit;
        assert!(!shows_agent_meter(&state));
        state.chat.is_gathering_context = true;
        assert!(shows_agent_meter(&state));
    }

    #[test]
    fn permission_cards() {
        let mut state = State::default();
        let edit = ToolCall::new("t", "builtin_edit_file", "{}", ToolStatus::Generated);
        let shell = ToolCall { name: "builtin_run_terminal_command".into(), ..edit.clone() };
        assert!(!asks_permission(&state, &edit) && !asks_permission(&state, &shell));
        assert!(asks_permission(&state, &ToolCall { awaiting_approval: true, ..shell.clone() }));
        state.chat.permission_mode = PermissionMode::AcceptEdits;
        assert!(asks_permission(&state, &shell));
        // Most builds do not ask, and the agent says which do.
        let build = ToolCall { name: "builtin_build".into(), ..edit.clone() };
        assert!(!asks_permission(&state, &build) && asks_permission(&state, &ToolCall { awaiting_approval: true, ..build.clone() }));
        state.tools.settings.insert(build.name.clone(), ToolSetting::AllowedWithPermission);
        assert!(asks_permission(&state, &build));
        state.tools.session_allowlist.push(shell.name.clone());
        assert!(!asks_permission(&state, &shell));
        state.chat.permission_mode = PermissionMode::FullAuto;
        for name in ["builtin_edit_file", "builtin_ask_user"] {
            state.tools.settings.insert(name.into(), ToolSetting::AllowedWithPermission);
        }
        assert!(asks_permission(&state, &edit));
        assert!(!asks_permission(&state, &ToolCall { status: ToolStatus::Calling, ..edit.clone() }));
        assert!(!asks_permission(&state, &ToolCall { name: "builtin_ask_user".into(), ..edit }));
    }

    #[test]
    fn diffs_that_wait() {
        let mut state = State::default();
        assert_eq!([true, false].map(|has| pending_diffs(&state, has)), [PendingDiffs::BatchDiff, PendingDiffs::None]);
        assert!(!shows_edit_actions(&state, true));
        assert_eq!(send_key(&state), "send");
        state.chat.mode = ChatMode::Edit;
        assert!(shows_edit_actions(&state, true));
        assert_eq!(pending_diffs(&state, true), PendingDiffs::BatchDiff);
        state.edit.code.push(CodeToEdit { range: Some(Default::default()), ..CodeToEdit::default() });
        assert_eq!(pending_diffs(&state, true), PendingDiffs::Composer);
        assert_eq!(send_key(&state), "edit");
        state.chat.apply_states.push(ApplyState { status: Some("done".into()), ..ApplyState::default() });
        assert_eq!(send_key(&state), "retry");
        assert_eq!([200., 330., 460.].map(accept_reject_keys_for_width).map(|keys| keys.0), ["reject", "rejectAll", "rejectAllChanges"]);
        assert_eq!([true, false].map(accept_reject_keys).map(|keys| keys.1), ["accept", "acceptAllChanges"]);
    }

    #[test]
    fn keys_have_the_names_of_the_platform() {
        assert_eq!(shortcut_keys("shift + cmd/ctrl + p", true), [["Shift", "⌘", "P"]]);
        assert_eq!(shortcut_keys("meta backspace, alt uparrow,", false), [["Ctrl", "Backspace ⌫"], ["Alt", "UpArrow ↑"]]);
        assert_eq!([accept_reject_shortcut(true, true), accept_reject_shortcut(false, false)], ["⌘⇧⏎", "Ctrl⇧⌫"]);
    }

    #[test]
    fn the_dialog_shows_once() {
        let mut counter = SendCounter::from_storage(Some("298"), None);
        assert_eq!([counter.sent(), counter.sent(), counter.sent()], [false, true, false]);
        assert_eq!(counter, SendCounter { count: 300, shown: true });
        assert_eq!(SendCounter::from_storage(Some("x"), Some("true")), SendCounter { count: 0, shown: true });
    }

    #[test]
    fn permission_modes_take_turns() {
        assert_eq!(PermissionMode::default(), PermissionMode::FullAuto);
        assert_eq!(next_permission_mode(PermissionMode::FullAuto), PermissionMode::AcceptEdits);
        assert_eq!(next_permission_mode(PermissionMode::AcceptEdits), PermissionMode::FullAuto);
    }
}
