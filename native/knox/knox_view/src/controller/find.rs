// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The search in the chat.

use super::Controller;
use crate::find;
use crate::state::chat::Find;

impl Controller {
    /// The matches of the search in the chat after `change`. A new query or option goes to the newest match.
    pub fn update_find(&self, change: impl FnOnce(&mut Find)) {
        self.store.update(|state| {
            let before = state.chat.find.clone();
            change(&mut state.chat.find);
            let find = &state.chat.find;
            let matches = if state.chat.is_streaming || !find.open { Vec::new() } else { find::matches(&state.chat.history, find) };
            let is_new =
                find.query != before.query || find.case_sensitive != before.case_sensitive || find.regex != before.regex || (find.open && !before.open);
            let last = matches.len().saturating_sub(1);
            let current = match is_new {
                true if find.query.chars().count() > 1 => last,
                true => 0,
                false => find.current.min(last),
            };
            let find = &mut state.chat.find;
            (find.total, find.matches, find.current) = (matches.len(), matches, current);
        });
    }

    /// Opens the search, or goes back to its field.
    pub fn open_find(&self) {
        self.update_find(|find| (find.open, find.asked) = (true, find.asked + 1));
    }

    /// Goes to the next or the previous match, around the end.
    pub fn step_find(&self, forward: bool) {
        if self.store.read(|state| state.chat.find.matches.is_empty()) {
            return self.update_find(|_| {});
        }
        self.store.update(|state| {
            let find = &mut state.chat.find;
            let count = find.matches.len();
            find.current = (find.current + if forward { 1 } else { count - 1 }) % count;
        });
    }
}
