// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! When a message can be sent (`knoxGuiInput/submit.ts`).

use knox_types::ToolStatus;
use knox_util::js;

use super::Doc;
use crate::chrome::turn_is_active;
use crate::state::{ChatMode, State};
use crate::tools::names::is_ask_user;

/// Whether a message takes the open file along. Alt sends it the other way than configured.
pub fn uses_active_file(default_context: &[String], alt: bool) -> bool {
    default_context.iter().any(|name| name == "activeFile" || name == "currentFile") != alt
}

/// A tool waits for permission, so a message has to wait too. A question to the user does not count.
pub fn is_blocked_by_tool(state: &State) -> bool {
    let calls = || state.chat.history.iter().rev().flat_map(|item| &item.tool_calls);
    !state.chat.is_streaming && calls().find(|call| call.status == ToolStatus::Generated).is_some_and(|call| !is_ask_user(&call.name))
}

fn has_nowhere_to_go(state: &State, resubmitting: bool) -> bool {
    let busy = !resubmitting && (turn_is_active(state) || is_blocked_by_tool(state));
    busy || (state.chat.mode == ChatMode::Edit && state.edit.code.is_empty())
}

/// `resubmitting`: an earlier message was edited, which stops the turn that runs.
pub fn can_submit(state: &State, doc: &Doc, has_images: bool, resubmitting: bool) -> bool {
    !has_nowhere_to_go(state, resubmitting) && (has_images || !js::trim(&doc.to_text()).is_empty())
}

/// An empty message leaves Send enabled; pressing it does nothing.
pub fn is_send_disabled(state: &State) -> bool {
    has_nowhere_to_go(state, false)
}

#[cfg(test)]
mod tests {
    use knox_types::ChatRole;

    use super::*;
    use crate::state::{HistoryItem, ToolCall};

    #[test]
    fn alt_inverts_the_configured_file() {
        let configured = ["activeFile".to_string()];
        assert_eq!([uses_active_file(&configured, false), uses_active_file(&configured, true)], [true, false]);
        assert_eq!([uses_active_file(&[], false), uses_active_file(&["docs".into()], true)], [false, true]);
        assert!(uses_active_file(&["currentFile".into()], false));
    }

    #[test]
    fn a_waiting_permission_blocks_and_a_question_does_not() {
        let mut state = State::default();
        let hello = Doc::from_text("hello");
        assert!(can_submit(&state, &hello, false, false) && !can_submit(&state, &Doc::from_text(" \n"), false, false));
        assert!(can_submit(&state, &Doc::default(), true, false) && !is_send_disabled(&state));
        for (name, blocks) in [("builtin_ask_user", false), ("builtin_edit_file", true)] {
            let call = ToolCall::new("t", name, "{}", ToolStatus::Generated);
            state.chat.history.set(vec![HistoryItem { tool_calls: vec![call], ..HistoryItem::new(ChatRole::Assistant, "") }]);
            assert_eq!((is_blocked_by_tool(&state), is_send_disabled(&state)), (blocks, blocks));
            assert!(can_submit(&state, &hello, false, true));
        }
        state.chat.is_streaming = true;
        assert!(!is_blocked_by_tool(&state) && is_send_disabled(&state));
    }

    #[test]
    fn edit_mode_needs_code() {
        let mut state = State::default();
        state.chat.mode = ChatMode::Edit;
        assert!(!can_submit(&state, &Doc::from_text("x"), false, false) && !can_submit(&state, &Doc::from_text("x"), false, true));
        state.edit.code.push(Default::default());
        assert!(can_submit(&state, &Doc::from_text("x"), false, false));
    }
}
