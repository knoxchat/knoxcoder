// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Department (`gui/controller/org.ts`, ORG-041 to ORG-047), and what the chat does with it. Its views never move a
//! ticket: the core runs every action through its guards, and its refusal shows. The settings are in the module below.

mod settings;

use std::sync::Arc;

use knox_types::protocol::core::*;
use knox_types::protocol::org::{OrgCeoAction, OrgLedgerSummary, OrgRunResult, OrgTicketDiff};
use serde_json::json;

use super::{Controller, LOG, message};
use crate::org::board::Board;
use crate::org::detail::{Detail, RoundDiff, Rounds};
use crate::org::inbox::Press;
use crate::org::ledger::Ledger;
use crate::org::{OPEN_DEPARTMENT, OrgTab};
use crate::state::{Route, SettingsTab, State};

pub(super) use settings::Work;

/// The core gave no reason.
const REFUSED: &str = "refused";

impl State {
    fn shows_org_settings(&self) -> bool {
        self.route == Route::Config && self.settings.tab == SettingsTab::Department
    }
}

impl Controller {
    /// Loads the board, and says so on the page: at the start, and from "Try again".
    pub async fn load_org_board(&self) {
        self.store.update(|state| state.org.is_loading = true);
        self.reload_org_board().await;
    }

    pub(super) async fn reload_org_board(&self) {
        let board = match self.ask(OrgBoard {}).await {
            Ok(board) => Board::from(board),
            Err(error) => Board::failed(message(&error)),
        };
        self.store.update(|state| {
            state.org.is_loading = false;
            state.org.set_board(board);
        });
    }

    async fn load_org_ledger(&self) {
        let ledger = self.ask(OrgLedger {}).await.unwrap_or_else(|error| {
            LOG.warn(format!("The ledger could not be loaded: {error:#}"));
            OrgLedgerSummary::default()
        });
        self.store.update(|state| state.org.ledger = Some(Arc::new(Ledger::from(ledger))));
    }

    /// Loads what shows, behind what shows (`org/update`, and the button of the page).
    pub async fn refresh_org(&self) {
        let (selected, shows_ledger) =
            self.store.read(|state| (state.org.selected.clone(), state.route == Route::Department && state.org.tab == OrgTab::Ledger));
        self.reload_org_board().await;
        if let Some(id) = selected {
            match self.ask(OrgArtifact { id: id.clone() }).await {
                Ok(detail) => self.show_org_detail(&id, detail.map(Detail::new)),
                Err(error) => LOG.warn(format!("{id} still shows its last state: {error:#}")),
            }
        }
        if shows_ledger {
            self.load_org_ledger().await;
        }
    }

    /// The Department's store changed.
    pub(super) fn org_updated(self: &Arc<Self>) {
        if self.store.read(State::shows_org_settings) {
            self.run(|this| async move { this.refresh_org_settings().await });
        } else if self.store.read(|state| state.route == Route::Department || state.org.board.is_some()) {
            // A chat that knows it as off reads it again too: turning it on sends this (ORG-170).
            self.run(|this| async move { this.refresh_org().await });
        }
    }

    pub fn set_org_tab(self: &Arc<Self>, tab: OrgTab) {
        self.store.update(|state| state.org.tab = tab);
        if tab == OrgTab::Ledger {
            self.run(|this| async move { this.load_org_ledger().await });
        }
    }

    /// Shows the tickets of one epic, or of all.
    pub fn filter_org_epic(&self, epic: Option<&str>) {
        self.store.update(|state| state.org.show_epic(epic.filter(|epic| !epic.is_empty()).map(Into::into)));
    }

    /// Opens a ticket or another artifact beside the page.
    pub fn open_org_artifact(self: &Arc<Self>, id: &str) {
        let id = id.to_string();
        self.store.update(|state| state.org.select(Some(id.clone())));
        self.run(|this| async move {
            let detail = this.ask(OrgArtifact { id: id.clone() }).await.unwrap_or_else(|error| {
                LOG.warn(format!("{id} could not be loaded: {error:#}"));
                None
            });
            this.show_org_detail(&id, detail.map(Detail::new));
        });
    }

    /// The user may have opened another one meanwhile.
    fn show_org_detail(&self, id: &str, detail: Option<Arc<Detail>>) {
        self.store.update_if(|state| {
            let is_open = state.org.selected.as_deref() == Some(id);
            if is_open {
                (state.org.detail, state.org.is_detail_loading) = (detail, false);
            }
            is_open
        });
    }

    pub fn close_org_artifact(&self) {
        self.store.update(|state| state.org.select(None));
    }

    pub fn toggle_org_file(&self, path: &str) {
        self.store.update(|state| {
            let files = &mut state.org.toggled_files;
            if !files.remove(path) {
                files.insert(path.into());
            }
        });
    }

    /// Two rounds of a ticket side by side (ORG-194).
    pub fn show_org_rounds(self: &Arc<Self>, ticket_id: &str, rounds: Rounds) {
        let ticket_id = ticket_id.to_string();
        self.store.update(|state| state.org.round_diff = Some(RoundDiff::new(&ticket_id, rounds)));
        self.run(|this| async move {
            let request = OrgTicketDiffGet { ticket_id: ticket_id.clone(), from: rounds.from, to: rounds.to };
            let answer = this.ask(request).await.unwrap_or_else(|error| OrgTicketDiff { error: Some(message(&error)), ..OrgTicketDiff::default() });
            this.store.update_if(|state| {
                let open = state.org.round_diff.as_mut().filter(|open| open.ticket_id == ticket_id && open.rounds == rounds);
                open.map(|open| open.show(answer)).is_some()
            });
        });
    }

    pub fn press_org_button(self: &Arc<Self>, press: Press) {
        match press {
            Press::Act(action) => _ = self.run(|this| async move { _ = this.run_org_action(action).await }),
            Press::Open(id) => self.open_org_artifact(&id),
        }
    }

    /// One action of the user, who is the CEO. `false` when the core refused it, or while another one runs: a text that
    /// was typed for it stays then.
    pub async fn run_org_action(&self, action: OrgCeoAction) -> bool {
        let mut is_free = false;
        self.store.update_if(|state| {
            is_free = !state.org.is_busy;
            if is_free {
                (state.org.is_busy, state.org.action_error) = (true, None);
            }
            is_free
        });
        if !is_free {
            return false;
        }
        let (is_done, error) = match self.ask(OrgAction { action }).await {
            // An answer may count and still have no effect: the error says why. 2.x did not show it.
            Ok(result) if result.ok => (true, result.error),
            Ok(result) => (false, Some(result.error.unwrap_or_else(|| REFUSED.into()))),
            Err(error) => (false, Some(message(&error))),
        };
        self.store.update(|state| (state.org.is_busy, state.org.action_error) = (false, error));
        self.refresh_org().await;
        is_done
    }

    /// Shows a ticket that the chat names: in this view when it is the Department, or else in its editor.
    pub fn open_department_ticket(self: &Arc<Self>, id: &str) {
        if self.store.read(|state| state.route == Route::Department) {
            return self.open_org_artifact(id);
        }
        let id = json!(id);
        self.run(|this| async move {
            if let Err(error) = this.host.execute_command(OPEN_DEPARTMENT, vec![id]).await {
                LOG.warn(format!("{OPEN_DEPARTMENT}: {error:#}"));
            }
        });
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
                self.run(|this| async move { this.reload_org_board().await });
                self.text_with("orgEpicRunning", &[("level", &level)])
            }
            Ok(OrgRunResult::Error { error }) => self.text_with("orgEpicFailed", &[("reason", &error)]),
            Err(error) => self.text_with("orgEpicFailed", &[("reason", &message(&error))]),
        };
        self.store.update(|state| state.chat.history.trailing_reply().map(|item| item.content = reply));
        true
    }
}
