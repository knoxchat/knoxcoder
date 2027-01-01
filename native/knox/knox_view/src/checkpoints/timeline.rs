// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The timeline (`checkpoints/timeline.ts`): checkpoints by day, the newest first.

use std::collections::HashSet;
use std::sync::Arc;

use knox_util::{clock, js};

use super::graph::{Branch, LaneColor};
use super::{Kind, Node};
use crate::session_list::local;
use crate::text::Text;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TimelineRow {
    /// The day of the time.
    Day(Option<i64>),
    Item {
        /// Its place in [`TimelineView::nodes`].
        node: usize,
        /// Of its branch.
        color: LaneColor,
        /// The last one of the day: no line goes on below it.
        is_last: bool,
    },
}

/// The dialog that makes a branch from a checkpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchForm {
    pub(crate) base: String,
    pub name: String,
}

#[derive(Clone, Debug, Default)]
pub struct TimelineView {
    /// What the host answered, or what the graph has while that is nothing.
    pub nodes: Arc<Vec<Node>>,
    pub branches: Arc<Vec<Branch>>,
    pub(crate) own_nodes: Vec<Node>,
    pub(crate) own_branches: Vec<Branch>,
    pub rows: Arc<Vec<TimelineRow>>,
    /// The checkpoints that show.
    pub count: usize,
    pub is_loading: bool,
    pub query: String,
    pub kind: Option<Kind>,
    pub shows_branches: bool,
    expanded: HashSet<String>,
    /// Asks before this checkpoint is deleted.
    pub deleting: Option<String>,
    pub branching: Option<BranchForm>,
}

impl TimelineView {
    pub(crate) fn lay_out(&mut self, graph: &[Node], branches: &[Branch]) {
        self.nodes = Arc::new(if self.own_nodes.is_empty() { graph.to_vec() } else { self.own_nodes.clone() });
        self.branches = Arc::new(if self.own_branches.is_empty() { branches.to_vec() } else { self.own_branches.clone() });
        self.filter();
    }

    /// Finds the rows again, after the search or the kind changed.
    pub(crate) fn filter(&mut self) {
        let term = self.query.to_lowercase();
        let holds = |text: &str| text.to_lowercase().contains(&term);
        let is_shown = |node: &Node| {
            self.kind.is_none_or(|kind| kind == node.kind)
                && (term.is_empty() || holds(&node.description) || holds(&node.id) || node.tags.iter().any(|tag| holds(tag)))
        };
        let mut shown: Vec<(usize, &Node)> = self.nodes.iter().enumerate().filter(|(_, node)| is_shown(node)).collect();
        shown.sort_by_key(|(_, node)| std::cmp::Reverse(node.time));
        let mut rows = Vec::with_capacity(shown.len());
        let day = |node: &Node| node.time.and_then(local).map(|time| time.date());
        for group in shown.chunk_by(|(_, a), (_, b)| day(a) == day(b)) {
            rows.push(TimelineRow::Day(group[0].1.time));
            let items = group.iter().enumerate();
            rows.extend(items.map(|(place, (index, node))| TimelineRow::Item { node: *index, color: self.color(node), is_last: place + 1 == group.len() }));
        }
        self.count = shown.len();
        self.rows = Arc::new(rows);
    }

    pub fn branch(&self, node: &Node) -> Option<&Branch> {
        self.branches.iter().find(|branch| node.branch_id.as_ref() == Some(&branch.id))
    }

    fn color(&self, node: &Node) -> LaneColor {
        self.branch(node).or(self.branches.first()).map_or(LaneColor::Theme(0), |branch| branch.color)
    }

    /// On the button that shows the branches. There is none without branches.
    pub fn branch_label(&self) -> Option<Text> {
        let active = self.branches.iter().find(|branch| branch.is_active);
        let name = active.map_or(Text::key("checkpointTimeline.noActiveBranch"), |branch| Text::Plain(branch.name.clone()));
        (!self.branches.is_empty()).then_some(name)
    }

    /// The checkpoint that is marked: the selected one, the head, or the first.
    pub fn current<'a>(&'a self, selected: Option<&'a str>, head: Option<&'a str>) -> Option<&'a str> {
        let active = || self.branches.iter().find(|branch| branch.is_active && !branch.head_id.is_empty()).map(|branch| branch.head_id.as_str());
        selected.or(head).or_else(active).or_else(|| self.nodes.first().map(|node| node.id.as_str()))
    }

    pub fn is_expanded(&self, id: &str) -> bool {
        self.expanded.contains(id)
    }

    pub(crate) fn toggle(&mut self, id: &str) {
        if !self.expanded.remove(id) {
            self.expanded.insert(id.into());
        }
    }

    /// The name of the new branch and its base, once there is a name.
    pub(crate) fn take_branch(&mut self) -> Option<(String, String)> {
        let form = self.branching.take_if(|form| !js::trim(&form.name).is_empty())?;
        Some((js::trim(&form.name).into(), form.base))
    }

    /// Escape closes a dialog, or else ends the comparison and the search. Returns whether it did anything.
    pub(crate) fn escape(&mut self, pick: &mut Option<String>) -> bool {
        if self.deleting.take().is_some() || self.branching.take().is_some() {
            return true;
        }
        let had_query = !std::mem::take(&mut self.query).is_empty();
        if had_query {
            self.filter();
        }
        pick.take().is_some() || had_query
    }
}

impl Node {
    pub fn timeline_age(&self) -> Text {
        self.short_age(clock::now_ms(), false)
    }

    /// The timeline names a checkpoint without a description by its id.
    pub fn timeline_title(&self) -> &str {
        if self.description.is_empty() { &self.short_id } else { &self.description }
    }
}

#[cfg(test)]
mod tests {
    use knox_types::protocol::host::TimelineBranch;

    use super::*;
    use crate::session_list::when_local;
    use crate::text::assert_translated;

    fn node(id: &str, created: &str, kind: Kind) -> Node {
        Node { kind, branch_id: Some("b2".into()), ..Node::new(id.into(), format!("About {id}"), js::iso_string(when_local(created))) }
    }

    fn view() -> TimelineView {
        let mut merge = node("merge", "2026-01-05T09:00:00", Kind::Merge);
        merge.tags = vec!["Release".into()];
        let branch = |id: &str, name: &str, is_active, color: &str| {
            Branch::from(TimelineBranch { id: id.into(), name: name.into(), is_active, color: color.into(), ..Default::default() })
        };
        let mut view = TimelineView {
            own_nodes: vec![node("old", "2026-01-04T10:00:00", Kind::Auto), merge, node("new", "2026-01-05T10:00:00", Kind::Auto)],
            own_branches: vec![branch("b1", "main", true, ""), branch("b2", "what-if/x", false, "#123456")],
            ..TimelineView::default()
        };
        view.lay_out(&[], &[]);
        view
    }

    #[test]
    fn days_and_lines() {
        let mut view = view();
        let show = |view: &TimelineView| {
            let row = |row: &TimelineRow| match row {
                TimelineRow::Day(time) => Text::Day(time.unwrap()).show(knox_util::i18n::Language::English),
                TimelineRow::Item { node, is_last, .. } => format!("{}{}", view.nodes[*node].id, if *is_last { "" } else { " |" }),
            };
            view.rows.iter().map(row).collect::<Vec<_>>()
        };
        assert_eq!(show(&view), ["Jan 5, 2026", "new |", "merge", "Jan 4, 2026", "old"]);
        assert!(matches!(view.rows[1], TimelineRow::Item { color: LaneColor::Custom(0x123456), .. }));
        view.query = "release".into();
        view.filter();
        assert_eq!((show(&view).len(), view.count), (2, 1));
        (view.query, view.kind) = (String::new(), Some(Kind::Auto));
        view.filter();
        assert_eq!(show(&view), ["Jan 5, 2026", "new", "Jan 4, 2026", "old"]);
        view.query = "RELEASE".into();
        view.filter();
        assert!(view.rows.is_empty());
    }

    #[test]
    fn the_marked_checkpoint_and_branch() {
        let mut view = view();
        assert_eq!((view.current(Some("x"), Some("h")), view.current(None, Some("h")), view.current(None, None)), (Some("x"), Some("h"), Some("old")));
        assert_eq!(view.branch_label(), Some(Text::Plain("main".into())));
        (view.own_nodes, view.own_branches) = Default::default();
        view.lay_out(&[node("graph", "2026-01-04T10:00:00", Kind::Ai)], &[]);
        assert_eq!((view.count, view.branch_label()), (1, None));
        assert!(matches!(view.rows[1], TimelineRow::Item { color: LaneColor::Theme(0), is_last: true, .. }));
        assert_translated(["checkpointTimeline.noActiveBranch"]);
    }

    #[test]
    fn dialogs_and_escape() {
        let mut view = view();
        view.branching = Some(BranchForm { base: "new".into(), name: "  ".into() });
        assert_eq!(view.take_branch(), None);
        assert!(view.branching.is_some(), "it waits for a name");
        view.branching = Some(BranchForm { base: "new".into(), name: " mine ".into() });
        assert_eq!(view.take_branch(), Some(("mine".into(), "new".into())));
        (view.deleting, view.query) = (Some("new".into()), "merge".into());
        let mut pick = Some("old".to_string());
        assert!(view.escape(&mut pick) && view.deleting.is_none() && pick.is_some());
        assert!(view.escape(&mut pick) && pick.is_none() && view.query.is_empty() && view.count == 3);
        assert!(!view.escape(&mut pick));
        view.toggle("new");
        assert!(view.is_expanded("new"));
        view.toggle("new");
        assert!(!view.is_expanded("new"));
    }
}
