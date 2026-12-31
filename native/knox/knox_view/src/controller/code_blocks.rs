// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The buttons of the code blocks in the chat, and what the user opens and closes there.

use std::sync::Arc;

use knox_types::protocol::host::{AcceptDiff, ApplyToFile, InsertAtCursor, RejectDiff};
use knox_types::{TerminalOptions, ToastType};

use super::Controller;
use crate::code_block::terminal_command;

impl Controller {
    /// Writes the code of a block into its file, or into the open one, as a diff that waits for the user.
    pub fn apply_code(&self, stream_id: String, text: String, filepath: Option<String>) {
        let title = self.store.read(|state| state.models.selected.clone()).unwrap_or_default();
        self.post(ApplyToFile { text, stream_id, cur_selected_model_title: title, filepath });
    }

    pub fn accept_apply(&self, stream_id: String, filepath: String) {
        self.post(AcceptDiff { filepath, stream_id: Some(stream_id) });
    }

    pub fn reject_apply(&self, stream_id: String, filepath: String) {
        self.post(RejectDiff { filepath, stream_id: Some(stream_id) });
    }

    pub fn insert_at_cursor(&self, text: String) {
        self.post(InsertAtCursor { text });
    }

    /// Runs a block in the terminal of the editor.
    pub fn run_code(self: &Arc<Self>, code: &str) {
        let command = terminal_command(code).to_owned();
        self.run(|this| async move {
            if let Err(error) = this.host.ide().run_command(&command, TerminalOptions::default()).await {
                this.toast(ToastType::Error, format!("{error:#}"));
            }
        });
    }

    /// Opens or closes the thoughts of a message.
    pub fn set_thinking_collapsed(&self, message: &str, is_collapsed: bool) {
        self.store.update(|state| {
            if let Some(item) = state.chat.history.by_id(message) {
                item.thinking_collapsed = Some(is_collapsed);
            }
        });
    }

    /// Opens or closes the card of a call.
    pub fn set_call_collapsed(&self, call: &str, is_collapsed: bool) {
        self.store.update(|state| {
            if let Some(call) = state.chat.history.tool_mut(call) {
                call.collapsed = Some(is_collapsed);
            }
        });
    }

    /// The reply stays without the error that ended it.
    pub fn clear_message_error(&self, message: &str) {
        self.store.update(|state| {
            if let Some(item) = state.chat.history.by_id(message) {
                item.error = None;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::testing::*;

    #[tokio::test(start_paused = true)]
    async fn the_buttons_of_a_block() {
        let window = Window::new("file:///w");
        let view = window.chat().await;
        view.apply_code("a-0".into(), "const a = 1;".into(), Some("src/a.ts".into()));
        view.accept_apply("a-0".into(), "file:///w/src/a.ts".into());
        view.reject_apply("a-1".into(), "file:///w/src/b.ts".into());
        view.insert_at_cursor("one".into());
        settle().await;
        let apply = json!({ "text": "const a = 1;", "streamId": "a-0", "curSelectedModelTitle": "", "filepath": "src/a.ts" });
        assert_eq!(window.sent("applyToFile"), [apply]);
        assert_eq!(window.sent("acceptDiff"), [json!({ "filepath": "file:///w/src/a.ts", "streamId": "a-0" })]);
        assert_eq!(window.sent("rejectDiff"), [json!({ "filepath": "file:///w/src/b.ts", "streamId": "a-1" })]);
        assert_eq!(window.sent("insertAtCursor"), [json!({ "text": "one" })]);
    }

    #[tokio::test(start_paused = true)]
    async fn what_the_user_opens_stays_so() {
        let window = Window::new("file:///w");
        let view = window.chat().await;
        let mut message = calling(&[("c", "read_file", "{}")]);
        message.id = "a".into();
        message.error = Some("overloaded".into());
        view.show("s", "", vec![user("u", "hi"), message]);
        view.set_thinking_collapsed("a", false);
        view.set_call_collapsed("c", true);
        view.clear_message_error("a");
        view.set_call_collapsed("gone", true);
        view.chat(|chat| {
            assert_eq!((chat.history[1].thinking_collapsed, chat.history[1].error.as_deref()), (Some(false), None));
            assert_eq!(chat.history.tool("c").and_then(|call| call.collapsed), Some(true));
        });
    }
}
