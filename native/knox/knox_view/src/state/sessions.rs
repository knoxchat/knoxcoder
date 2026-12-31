// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The session tabs above the chat and the list of saved sessions.

use std::collections::HashSet;
use std::sync::LazyLock;

use indexmap::{IndexMap, IndexSet};
use knox_util::js;
use regex::Regex;
use serde::{Deserialize, Serialize};

#[serde_with::skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTab {
    pub id: String,
    pub title: String,
    pub session_id: Option<String>,
}

impl SessionTab {
    fn holds(&self, session_id: &str) -> bool {
        self.session_id.as_deref() == Some(session_id)
    }

    /// The tab shows no saved session yet.
    fn is_vacant(&self) -> bool {
        self.session_id.as_ref().is_none_or(String::is_empty)
    }
}

static NUMBERED_CHAT: LazyLock<Regex> = LazyLock::new(|| js::regex(r"(?i)^(?:Chat|对话)\s+\d+$"));

/// `Chat 12`, `New Chat` or nothing: not the title of a conversation.
pub fn is_placeholder_title(title: &str) -> bool {
    let title = js::trim(title);
    title.is_empty() || title == "New Chat" || title == "新建对话" || NUMBERED_CHAT.is_match(title)
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Tabs {
    pub tabs: Vec<SessionTab>,
    #[serde(rename = "activeTabId")]
    pub active: String,
}

/// What a closed tab leaves to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AfterClose {
    Nothing,
    NewSession,
    Load(String),
}

impl Tabs {
    /// The tabs worth keeping: untitled ones of sessions that no longer exist go.
    pub fn pruned(&self, current_session: &str, saved: &HashSet<&str>) -> Self {
        let keeps = |tab: &&SessionTab| {
            tab.id == self.active
                || (!current_session.is_empty() && tab.holds(current_session))
                || tab.session_id.as_deref().is_some_and(|id| saved.contains(id))
                || !is_placeholder_title(&tab.title)
        };
        let tabs: Vec<_> = self.tabs.iter().filter(keeps).cloned().collect();
        let active =
            if tabs.iter().any(|tab| tab.id == self.active) { self.active.clone() } else { tabs.first().map(|tab| tab.id.clone()).unwrap_or_default() };
        Self { tabs, active }
    }

    pub fn has(&self, session_id: &str) -> bool {
        self.tabs.iter().any(|tab| tab.holds(session_id))
    }

    fn assign(&mut self, index: usize, session_id: &str, title: &str) {
        let tab = &mut self.tabs[index];
        tab.session_id = Some(session_id.into());
        if !title.is_empty() {
            tab.title = title.into();
        }
        self.active = tab.id.clone();
    }

    /// Makes the tab of `session_id` the active one: its own, else one that shows nothing worth keeping, else a new one
    /// with the id `new_id`. An empty `title` keeps the tab's.
    pub fn sync(&mut self, session_id: &str, title: &str, new_id: String) {
        if session_id.is_empty() {
            return;
        }
        let position = |matches: &dyn Fn(&SessionTab) -> bool| self.tabs.iter().position(matches);
        let active = position(&|tab| tab.id == self.active).or_else(|| position(&SessionTab::is_vacant)).or(self.tabs.len().checked_sub(1));
        let or = |fallback: &str| if title.is_empty() { fallback.to_string() } else { title.to_string() };
        let Some(active) = active else {
            self.tabs.push(SessionTab { id: new_id.clone(), title: or("Chat 1"), session_id: Some(session_id.into()) });
            self.active = new_id;
            return;
        };
        if self.tabs[active].holds(session_id) {
            return self.assign(active, session_id, title);
        }
        if let Some(existing) = position(&|tab| tab.holds(session_id)) {
            self.assign(existing, session_id, title);
            self.tabs.retain(|tab| !tab.is_vacant());
            return;
        }
        let vacant = position(&|tab| tab.is_vacant() || is_placeholder_title(&tab.title));
        if self.tabs[active].is_vacant() {
            self.assign(active, session_id, title);
        } else if let Some(vacant) = vacant.filter(|_| is_placeholder_title(title)) {
            self.assign(vacant, session_id, title);
        } else if is_placeholder_title(&self.tabs[active].title) {
            self.assign(active, session_id, title);
        } else {
            self.tabs.push(SessionTab { id: new_id.clone(), title: or("Chat"), session_id: Some(session_id.into()) });
            self.active = new_id;
        }
    }

    pub fn close(&mut self, id: &str) -> AfterClose {
        self.tabs.retain(|tab| tab.id != id);
        if id != self.active {
            return AfterClose::Nothing;
        }
        let Some(last) = self.tabs.last() else {
            self.active.clear();
            return AfterClose::NewSession;
        };
        self.active = last.id.clone();
        last.session_id.clone().filter(|id| !id.is_empty()).map_or(AfterClose::NewSession, AfterClose::Load)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HistorySession {
    pub id: String,
    pub title: String,
    /// When it was created, as saved.
    pub date: String,
    pub workspace_directory: String,
}

#[derive(Clone, Debug, Default)]
pub struct SessionsState {
    /// Newest first.
    pub list: Vec<HistorySession>,
    pub query: String,
    /// Newest pin first (K-043).
    pub pinned: Vec<String>,
    /// The text around a match, by session (K-043).
    pub content_hits: IndexMap<String, String>,
    pub selected: IndexSet<String>,
    /// The row that Shift selects from.
    pub selection_anchor: Option<String>,
    pub selection_mode: bool,
    pub confirm_delete: bool,
    pub tabs: Tabs,
}

impl SessionsState {
    pub fn pruned_tabs(&self, current_session: &str) -> Tabs {
        self.tabs.pruned(current_session, &self.list.iter().map(|session| session.id.as_str()).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(id: &str, title: &str, session_id: &str) -> SessionTab {
        SessionTab { id: id.into(), title: title.into(), session_id: Some(session_id.into()).filter(|id: &String| !id.is_empty()) }
    }

    fn ids(tabs: &Tabs) -> Vec<&str> {
        tabs.tabs.iter().map(|tab| tab.id.as_str()).collect()
    }

    #[test]
    fn sessions_take_and_leave_tabs() {
        let mut tabs = Tabs::default();
        tabs.sync("sess-1", "Hello", "tab-1".into());
        tabs.sync("sess-1", "Hello world", "tab-x".into());
        assert_eq!(tabs, Tabs { tabs: vec![tab("tab-1", "Hello world", "sess-1")], active: "tab-1".into() });
        tabs.sync("sess-2", "Chat 2", "tab-2".into());
        assert_eq!((ids(&tabs), tabs.active.as_str()), (vec!["tab-1", "tab-2"], "tab-2"));
        let mut back = tabs.clone();
        back.sync("sess-1", "Hello world", "tab-3".into());
        assert_eq!((ids(&back), back.active.as_str()), (vec!["tab-1", "tab-2"], "tab-1"));
        assert_eq!(back.close("tab-2"), AfterClose::Nothing);
        assert_eq!((tabs.close("tab-2"), tabs.active.as_str()), (AfterClose::Load("sess-1".into()), "tab-1"));
        assert_eq!((tabs.close("tab-1"), tabs.active.as_str()), (AfterClose::NewSession, ""));
        // A chat that was never named gives its tab to the next.
        let mut empty = Tabs::default();
        empty.sync("a", "Chat 1", "tab-1".into());
        empty.sync("b", "Chat 2", "tab-2".into());
        assert_eq!(empty.tabs, [tab("tab-1", "Chat 2", "b")]);
    }

    #[test]
    fn untitled_tabs_go() {
        for (title, expected) in [("Chat 12", true), ("对话 3", true), ("New Chat", true), (" ", true), ("Use rust to create a snake game", false)] {
            assert_eq!(is_placeholder_title(title), expected, "{title}");
        }
        let tabs = Tabs { tabs: vec![tab("a", "Chat 1", "s1"), tab("b", "Chat 2", "s2"), tab("c", "Use rust", "s3")], active: "c".into() };
        assert_eq!(ids(&tabs.pruned("", &HashSet::new())), ["c"]);
        assert_eq!(ids(&tabs.pruned("s2", &HashSet::from(["s1"]))), ["a", "b", "c"]);
    }
}
