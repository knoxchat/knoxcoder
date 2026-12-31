// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Department: its pages, its settings, and what the chat needs to know of it. What they show is in [`crate::org`].

use std::collections::HashSet;
use std::sync::Arc;

use super::State;
use crate::org::OrgTab;
use crate::org::board::{Board, Lane};
use crate::org::detail::{Change, Detail, PatchFile, RoundDiff};
use crate::org::ledger::Ledger;
use crate::org::settings::{OrgSettings, Page};
use crate::text::Text;

#[derive(Clone, Debug, Default)]
pub struct OrgState {
    /// The next message goes to the Department's intake, not to the model (ORG-045).
    pub department_mode: bool,
    pub is_loading: bool,
    /// Loaded in the chat too: it says whether there is a Department, and how much waits in its inbox.
    pub board: Option<Arc<Board>>,
    pub tab: OrgTab,
    /// The epic whose tickets show. `None` for all.
    pub epic: Option<String>,
    /// The board of that epic.
    pub lanes: Arc<Vec<Lane>>,
    /// The ticket or the artifact that is open beside the page.
    pub selected: Option<String>,
    pub is_detail_loading: bool,
    pub detail: Option<Arc<Detail>>,
    /// Files of the patch that the user opened or closed.
    pub(crate) toggled_files: HashSet<String>,
    pub round_diff: Option<RoundDiff>,
    /// `None` until its tab was open.
    pub ledger: Option<Arc<Ledger>>,
    /// An action runs. The buttons of all others wait.
    pub is_busy: bool,
    /// Why the core refused the last action, for `orgActionRefused`.
    pub action_error: Option<String>,
    pub settings: OrgSettings,
}

impl OrgState {
    pub(crate) fn set_board(&mut self, board: Board) {
        // Turned off while the mode was on: the composer does not offer it any more.
        self.department_mode &= board.is_on();
        self.lanes = Arc::new(board.lanes(self.epic.as_deref()));
        self.board = Some(Arc::new(board));
    }

    pub(crate) fn show_epic(&mut self, epic: Option<String>) {
        self.epic = epic;
        self.lanes = self.board.as_ref().map(|board| Arc::new(board.lanes(self.epic.as_deref()))).unwrap_or_default();
    }

    /// Shows an artifact, or none, in place of the one that is open.
    pub(crate) fn select(&mut self, id: Option<String>) {
        self.is_detail_loading = id.is_some();
        // The details of the last one would stand below the id of this one, with buttons that act on the last one.
        if self.selected != id {
            self.toggled_files.clear();
            (self.selected, self.detail) = (id, None);
        }
        (self.round_diff, self.action_error) = (None, None);
    }

    /// In place of the details while there are none.
    pub fn detail_message(&self) -> Text {
        Text::key(if self.is_detail_loading { "orgLoading" } else { "orgNotFound" })
    }

    pub fn is_file_open(&self, change: &Change, file: &PatchFile) -> bool {
        change.opens_files() != self.toggled_files.contains(&file.path)
    }
}

impl State {
    /// Settings, Department. It is made anew on every call, so call it once per change.
    pub fn org_settings_page(&self) -> Page {
        let models: Vec<String> = self.models.models.iter().map(|model| model.title.clone()).collect();
        self.org.settings.page(self.org.board.as_deref(), &models, self.org.is_busy, self.org.action_error.as_deref())
    }
}
