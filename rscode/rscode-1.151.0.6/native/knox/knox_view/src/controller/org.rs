// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the chat does with the Department (`gui/controller/org.ts`). Its view and its settings add their operations here.

use std::sync::Arc;

use knox_types::protocol::core::{OrgBoard, OrgRun};
use knox_types::protocol::org::{OrgBoardSnapshot, OrgRunResult};

use super::{Controller, message};
use crate::state::Route;

impl Controller {
    pub async fn load_org_board(&self) {
        let board = self.ask(OrgBoard {}).await;
        let board = board.unwrap_or_else(|error| OrgBoardSnapshot { enabled: true, error: Some(message(&error)), ..OrgBoardSnapshot::default() });
        self.store.update(|state| {
            // Turned off while the mode was on: the composer does not offer it any more.
            state.org.department_mode &= board.enabled;
            state.org.board = Some(board);
        });
    }

    /// The Department's store changed. A chat that knows it as off reads it again too: turning it on sends this (ORG-170).
    pub(super) fn org_updated(self: &Arc<Self>) {
        if self.store.read(|state| state.route == Route::Department || state.org.board.is_some()) {
            self.run(|this| async move { this.load_org_board().await });
        }
    }

    pub(super) async fn load_org_settings(&self) {
        self.load_org_board().await;
    }

    pub fn toggle_department_mode(&self) {
        self.store.update(|state| state.org.department_mode = !state.org.department_mode);
    }

    /// Gives a message to the Department (ORG-045), whose epic then runs in the background. `false`: the message is small
    /// enough for a plain turn.
    pub(super) async fn route_to_department(self: &Arc<Self>, text: &str) -> bool {
        let request = self.store.read(|state| OrgRun {
            message: text.into(),
            permission_mode: Some(state.chat.permission_mode),
            tool_settings: Some(state.tools.settings.clone()),
        });
        let reply = match self.ask(request).await {
            Ok(OrgRunResult::FastPath { .. }) => return false,
            Ok(OrgRunResult::Started { level, .. }) => {
                self.run(|this| async move { this.load_org_board().await });
                self.text_with("orgEpicRunning", &[("level", &level)])
            }
            Ok(OrgRunResult::Error { error }) => self.text_with("orgEpicFailed", &[("reason", &error)]),
            Err(error) => self.text_with("orgEpicFailed", &[("reason", &message(&error))]),
        };
        self.store.update(|state| state.chat.history.trailing_reply().map(|item| item.content = reply));
        true
    }
}
