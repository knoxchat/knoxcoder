// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The list of checkpoints (`checkpoints/list.ts`, `common/knoxGuiCheckpoints/list.ts`): days, search, selection, keys.

use std::sync::Arc;

use indexmap::IndexSet;
use knox_types::protocol::host::CheckpointGraphShell;
use knox_util::{clock, js};

use super::graph_view::GraphAction;
use super::{DAY, Node};
use crate::input::keys::{Key, KeyPress};
use crate::session_list::matches_text;
use crate::text::Text;

/// Checkpoints that a page of the list adds.
pub(crate) const PAGE: usize = 50;
/// Of a message on its card.
const PREVIEW: usize = 100;

/// Whether the folder has checkpoints at all.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Shell {
    #[default]
    Loading,
    NoWorkspace,
    NotInitialized,
    Empty,
    Ready,
    Failed,
}

impl From<&CheckpointGraphShell> for Shell {
    fn from(shell: &CheckpointGraphShell) -> Self {
        match shell.state.as_str() {
            "loading" => Self::Loading,
            "no-workspace" => Self::NoWorkspace,
            "not-initialized" => Self::NotInitialized,
            "empty" => Self::Empty,
            "ready" if shell.checkpoint_count == 0 => Self::Empty,
            "ready" => Self::Ready,
            _ => Self::Failed,
        }
    }
}

impl Shell {
    pub fn message(self, count: usize) -> Text {
        let key = match self {
            Self::Loading => "checkpointGraph.loading",
            Self::NoWorkspace => "checkpointGraph.noWorkspace",
            Self::NotInitialized => "checkpointGraph.notInitialized",
            Self::Empty => "checkpointGraph.empty",
            Self::Ready => "checkpointGraph.ready",
            Self::Failed => "checkpointGraph.failed",
        };
        Text::with(key, &[("count", &count)])
    }

    /// The button below the message.
    pub fn action(self) -> Option<GraphAction> {
        match self {
            Self::NoWorkspace => Some(GraphAction::OpenFolder),
            Self::NotInitialized | Self::Failed => Some(GraphAction::RetryInit),
            Self::Empty => Some(GraphAction::CreateCheckpoint),
            Self::Loading | Self::Ready => None,
        }
    }
}

impl Node {
    /// `query` is trimmed.
    pub(crate) fn matches(&self, query: &str) -> bool {
        let needle = query.to_lowercase();
        let holds = |text: &str| text.to_lowercase().contains(&needle);
        let session = self.session_id.as_deref().unwrap_or_default();
        self.id.to_lowercase().starts_with(&needle)
            || [&self.description, session].into_iter().chain(self.tags.iter().chain(&self.changed_paths).map(String::as_str)).any(holds)
            || matches_text(&self.description, query)
            || matches_text(&self.id, query)
            || matches_text(&self.tags.join(" "), query)
            || matches_text(session, query)
            || matches_text(&self.changed_paths.join(" "), query)
    }

    /// The start of the message on the card.
    pub fn message_preview(&self) -> Option<String> {
        let content = &self.message.as_ref()?.content;
        let start = js::truncate(content, PREVIEW);
        Some(if start.len() < content.len() { format!("{start}...") } else { start.into() })
    }

    pub fn list_age(&self) -> Text {
        self.short_age(clock::now_ms(), true)
    }
}

/// The older checkpoint of a comparison is the left one.
pub(crate) fn older_first(pair: [(String, Option<i64>); 2]) -> [String; 2] {
    let is_ordered = matches!((pair[0].1, pair[1].1), (Some(left), Some(right)) if left <= right);
    let is_unknown = pair[0].1.is_none() || pair[1].1.is_none();
    let [left, right] = pair.map(|(id, _)| id);
    if is_ordered || is_unknown { [left, right] } else { [right, left] }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Today,
    ThisWeek,
    ThisMonth,
    Earlier,
}

impl Section {
    fn of(time: Option<i64>, now: i64) -> Self {
        match time.map_or(i64::MAX, |time| now - time) {
            ..DAY => Self::Today,
            elapsed if elapsed < 7 * DAY => Self::ThisWeek,
            elapsed if elapsed < 30 * DAY => Self::ThisMonth,
            _ => Self::Earlier,
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Self::Today => "today",
            Self::ThisWeek => "thisWeek",
            Self::ThisMonth => "thisMonth",
            Self::Earlier => "earlierCheckpoints",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListRow {
    Head {
        section: Section,
        count: usize,
    },
    /// A card, by its place in [`ListView::nodes`].
    Card(usize),
}

impl ListRow {
    /// `7 items`, beside the name of the section.
    pub fn count_label(count: usize) -> Text {
        Text::with(if count == 1 { "itemCount" } else { "itemsCount" }, &[("count", &count)])
    }
}

/// What a key asks the controller for, after the view changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ListKey {
    Ignored,
    Done,
    Restore(String),
    /// The keyboard goes to the search field.
    Search,
}

#[derive(Clone, Debug, Default)]
pub struct ListView {
    /// What the host listed. While that is nothing, the checkpoints of the graph.
    pub nodes: Arc<Vec<Node>>,
    pub rows: Arc<Vec<ListRow>>,
    /// The cards of `rows`, from the top.
    shown: Vec<usize>,
    pub(crate) items: Vec<Node>,
    /// All that the host could list.
    pub(crate) total: usize,
    pub has_more: bool,
    pub(crate) is_loading: bool,
    pub is_loading_more: bool,
    /// Those of other sessions too. At first the list has the open session's.
    pub shows_all_sessions: bool,
    pub query: String,
    /// Cards have boxes.
    pub is_selecting: bool,
    pub(crate) selected: IndexSet<String>,
    /// Where a selection with Shift starts.
    anchor: Option<String>,
    pub focused: Option<String>,
    /// Asks before the selected checkpoints are deleted.
    pub asks_delete: bool,
    /// Its id was copied just now.
    pub copied: Option<String>,
}

impl ListView {
    /// Finds the rows again, after `items`, the graph, the search or the session changed.
    pub(crate) fn lay_out(&mut self, graph: &[Node], session: &str) {
        self.nodes = Arc::new(if self.items.is_empty() { graph.to_vec() } else { self.items.clone() });
        self.filter(session);
    }

    /// Finds the rows again, after the search or the session changed.
    pub(crate) fn filter(&mut self, session: &str) {
        let (query, now) = (js::trim(&self.query), clock::now_ms());
        let is_shown = |node: &Node| {
            (self.shows_all_sessions || session.is_empty() || node.session_id.as_deref() == Some(session)) && (query.is_empty() || node.matches(query))
        };
        let mut rows = Vec::new();
        let mut head: Option<(usize, Section)> = None;
        self.shown.clear();
        for (index, node) in self.nodes.iter().enumerate().filter(|(_, node)| is_shown(node)) {
            let section = Section::of(node.time, now);
            let at = match head {
                Some((at, last)) if last == section => at,
                _ => {
                    rows.push(ListRow::Head { section, count: 0 });
                    rows.len() - 1
                }
            };
            head = Some((at, section));
            if let ListRow::Head { count, .. } = &mut rows[at] {
                *count += 1;
            }
            rows.push(ListRow::Card(index));
            self.shown.push(index);
        }
        self.rows = Arc::new(rows);
    }

    /// Nothing shows yet but the spinner.
    pub fn shows_loading(&self) -> bool {
        self.is_loading && self.nodes.is_empty()
    }

    pub fn count_label(&self) -> Text {
        let total = if self.total > 0 { self.total } else { self.nodes.len() };
        Text::with("showingCheckpoints", &[("shown", &self.shown.len()), ("total", &total)])
    }

    pub fn selected_count(&self) -> usize {
        self.selected.len()
    }

    pub fn is_selected(&self, id: &str) -> bool {
        self.selected.contains(id)
    }

    /// The question before the selected checkpoints are deleted: `[how many, what, that it is final]`.
    pub fn delete_question(&self) -> [Text; 3] {
        let count = self.selected.len();
        let noun = if count == 1 { "checkpoint" } else { "checkpointsPlural" };
        [Text::with("deleteConfirmation", &[("count", &count)]), Text::key(noun), Text::key("cannotBeUndone")]
    }

    fn ids(&self) -> Vec<&str> {
        self.shown.iter().map(|index| self.nodes[*index].id.as_str()).collect()
    }

    fn select_range(&mut self, from: &str, to: &str) {
        let ids = self.ids();
        let place = |id: &str| ids.iter().position(|own| *own == id);
        let range = match (place(from), place(to)) {
            (Some(from), Some(to)) => from.min(to)..from.max(to) + 1,
            (Some(only), None) | (None, Some(only)) => only..only + 1,
            (None, None) => 0..0,
        };
        self.selected = ids[range].iter().map(ToString::to_string).collect();
    }

    /// A card was clicked. Returns false when it is only shown, not selected.
    pub(crate) fn click(&mut self, id: &str, shift: bool) -> bool {
        if !self.is_selecting && !shift {
            self.focused = Some(id.into());
            return false;
        }
        if !self.is_selecting {
            self.is_selecting = true;
            self.anchor = self.anchor.take().or_else(|| self.focused.clone());
        }
        self.focused = Some(id.into());
        match self.anchor.clone().filter(|_| shift) {
            Some(anchor) => self.select_range(&anchor, id),
            None => {
                self.anchor = Some(id.into());
                if !self.selected.shift_remove(id) {
                    self.selected.insert(id.into());
                }
            }
        }
        true
    }

    pub(crate) fn select_all(&mut self) {
        self.selected = self.ids().into_iter().map(String::from).collect();
    }

    pub(crate) fn set_selecting(&mut self, is_selecting: bool) {
        self.is_selecting = is_selecting;
        if !is_selecting {
            self.selected.clear();
        }
    }

    /// Asks before one checkpoint is deleted.
    pub(crate) fn ask_delete(&mut self, id: &str) {
        self.selected = IndexSet::from([id.to_string()]);
        (self.is_selecting, self.asks_delete) = (true, true);
    }

    /// The user confirmed: the selection is over.
    pub(crate) fn take_deleted(&mut self) -> Vec<String> {
        (self.is_selecting, self.asks_delete) = (false, false);
        std::mem::take(&mut self.selected).into_iter().collect()
    }

    /// While no text field has the keyboard and no dialog is open.
    pub(crate) fn key_down(&mut self, press: KeyPress) -> ListKey {
        match press.key {
            Key::Up | Key::Down => {
                let is_down = press.key == Key::Down;
                let ids = self.ids();
                let current = self.focused.as_ref().and_then(|id| ids.iter().position(|own| own == id));
                let next = match current {
                    Some(row) if is_down => (row + 1).min(ids.len() - 1),
                    Some(row) => row.saturating_sub(1),
                    None if is_down => 0,
                    None => ids.len().saturating_sub(1),
                };
                let Some(next) = ids.get(next).map(ToString::to_string) else { return ListKey::Done };
                let previous = current.map(|row| ids[row].to_string());
                self.focused = Some(next.clone());
                if press.shift {
                    self.is_selecting = true;
                    let anchor = self.anchor.take().or(previous).unwrap_or_else(|| next.clone());
                    self.select_range(&anchor, &next);
                    self.anchor = Some(anchor);
                }
            }
            Key::Delete | Key::Backspace => {
                if self.selected.is_empty() {
                    let Some(focused) = self.focused.clone() else { return ListKey::Ignored };
                    self.selected.insert(focused);
                    self.is_selecting = true;
                }
                self.asks_delete = true;
            }
            Key::Enter => return self.focused.clone().map_or(ListKey::Ignored, ListKey::Restore),
            Key::Escape => {
                self.set_selecting(false);
                self.focused = None;
            }
            Key::Char('/') if !press.meta => return ListKey::Search,
            _ => return ListKey::Ignored,
        }
        ListKey::Done
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::assert_translated;

    const KEY: KeyPress = KeyPress { key: Key::Down, shift: false, alt: false, meta: false };

    fn node(id: &str, days: i64) -> Node {
        Node {
            description: format!("Edit {id}"),
            time: Some(clock::now_ms() - days * DAY),
            session_id: Some("s1".into()),
            ..Node { id: id.into(), ..Node::default() }
        }
    }

    fn list(nodes: &[Node]) -> ListView {
        let mut list = ListView { items: nodes.to_vec(), shows_all_sessions: true, ..ListView::default() };
        list.lay_out(&[], "s1");
        list
    }

    #[test]
    fn shells() {
        let shell = |state: &str, count| Shell::from(&CheckpointGraphShell { state: state.into(), checkpoint_count: count, ..Default::default() });
        assert_eq!(
            [shell("ready", 0), shell("ready", 2), shell("no-workspace", 0), shell("?", 1)],
            [Shell::Empty, Shell::Ready, Shell::NoWorkspace, Shell::Failed]
        );
        let all = [Shell::Loading, Shell::NoWorkspace, Shell::NotInitialized, Shell::Empty, Shell::Ready, Shell::Failed];
        for shell in all {
            let Text::Key(key, _) = shell.message(3) else { panic!("{shell:?}") };
            assert_translated([key].into_iter().chain(shell.action().map(GraphAction::label_key)));
        }
        let actions = all.map(Shell::action);
        assert_eq!(
            actions,
            [None, Some(GraphAction::OpenFolder), Some(GraphAction::RetryInit), Some(GraphAction::CreateCheckpoint), None, Some(GraphAction::RetryInit)]
        );
    }

    #[test]
    fn what_a_search_finds() {
        let node = Node {
            description: "Refactor parser".into(),
            tags: vec!["release".into()],
            session_id: Some("session-9".into()),
            changed_paths: vec!["src/lexer.ts".into()],
            ..Node { id: "cp-abc123".into(), ..Node::default() }
        };
        for (query, expected) in
            [("parser", true), ("refactr", true), ("rfactr", false), ("CP-AB", true), ("eleas", true), ("ssion-9", true), ("lexer", true), ("nothing", false)]
        {
            assert_eq!(node.matches(query), expected, "{query}");
        }
    }

    #[test]
    fn sections_and_counts() {
        let list = list(&[node("a", 0), node("b", 0), node("c", 3), node("d", 20), node("e", 60), Node { time: None, ..node("f", 0) }]);
        let heads: Vec<_> =
            list.rows.iter().filter_map(|row| if let ListRow::Head { section, count } = row { Some((*section, *count)) } else { None }).collect();
        assert_eq!(heads, [(Section::Today, 2), (Section::ThisWeek, 1), (Section::ThisMonth, 1), (Section::Earlier, 2)]);
        assert_eq!(list.rows.len(), 10);
        assert_translated([Section::Today, Section::ThisWeek, Section::ThisMonth, Section::Earlier].map(Section::label_key));
        assert_translated(["itemCount", "itemsCount", "showingCheckpoints", "checkpointsPlural", "deleteConfirmation", "cannotBeUndone"]);
        assert_eq!(list.count_label(), Text::with("showingCheckpoints", &[("shown", &6), ("total", &6)]));
    }

    #[test]
    fn the_graph_fills_an_empty_list() {
        let mut list = ListView::default();
        let other = Node { session_id: Some("s2".into()), ..node("b", 0) };
        list.lay_out(&[node("a", 0), other], "s1");
        assert_eq!(list.ids(), ["a"]);
        list.filter("");
        assert_eq!(list.ids(), ["a", "b"], "no session is open");
        list.query = " edit b ".into();
        list.filter("");
        assert_eq!(list.ids(), ["a", "b"], "one word is enough");
        list.query = "cp".into();
        list.filter("");
        assert!(list.rows.is_empty() && !list.shows_loading());
    }

    #[test]
    fn clicks_select_cards() {
        let mut list = list(&["a", "b", "c", "d"].map(|id| node(id, 0)));
        assert!(!list.click("b", false) && list.selected.is_empty());
        assert!(list.click("d", true), "from the card that was shown");
        assert_eq!(list.selected.iter().collect::<Vec<_>>(), ["b", "c", "d"]);
        list.click("c", false);
        assert_eq!(list.selected.iter().collect::<Vec<_>>(), ["b", "d"]);
        list.set_selecting(false);
        list.set_selecting(true);
        list.select_all();
        assert_eq!(list.selected_count(), 4);
        list.ask_delete("a");
        assert_eq!((list.asks_delete, list.delete_question()[1].clone()), (true, Text::key("checkpoint")));
        assert_eq!((list.take_deleted(), list.is_selecting, list.asks_delete), (vec!["a".to_string()], false, false));
    }

    #[test]
    fn keys() {
        let mut list = list(&["a", "b", "c"].map(|id| node(id, 0)));
        let press = |list: &mut ListView, key, shift| list.key_down(KeyPress { key, shift, ..KEY });
        assert_eq!(press(&mut list, Key::Delete, false), ListKey::Ignored);
        assert_eq!(press(&mut list, Key::Enter, false), ListKey::Ignored);
        press(&mut list, Key::Up, false);
        assert_eq!(list.focused.as_deref(), Some("c"));
        press(&mut list, Key::Up, true);
        press(&mut list, Key::Up, true);
        press(&mut list, Key::Up, true);
        assert_eq!((list.focused.as_deref(), list.selected_count()), (Some("a"), 3));
        press(&mut list, Key::Down, true);
        assert_eq!(list.selected.iter().collect::<Vec<_>>(), ["b", "c"]);
        assert_eq!(press(&mut list, Key::Enter, false), ListKey::Restore("b".into()));
        assert_eq!(press(&mut list, Key::Char('/'), false), ListKey::Search);
        press(&mut list, Key::Escape, false);
        assert_eq!((list.is_selecting, list.selected_count(), &list.focused), (false, 0, &None));
        press(&mut list, Key::Down, false);
        press(&mut list, Key::Backspace, false);
        assert_eq!((list.asks_delete, list.take_deleted()), (true, vec!["a".to_string()]));
    }

    #[test]
    fn the_older_one_is_on_the_left() {
        let pair = |left, right| older_first([("l".into(), left), ("r".into(), right)]);
        assert_eq!(pair(Some(1), Some(2)), ["l", "r"]);
        assert_eq!(pair(Some(2), Some(1)), ["r", "l"]);
        assert_eq!(pair(None, Some(1)), ["l", "r"]);
    }

    #[test]
    fn previews() {
        let node = |content: &str| Node { message: Some(super::super::Message { role: "user".into(), content: content.into() }), ..Node::default() };
        assert_eq!(node("short").message_preview().unwrap(), "short");
        assert_eq!(node(&"é".repeat(101)).message_preview().unwrap(), format!("{}...", "é".repeat(100)));
    }
}
