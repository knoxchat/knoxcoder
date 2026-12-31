// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The page of the checkpoint graph (`checkpointGraph.ts`): the open checkpoint, comparing, searching, keys and scrolling.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

use knox_types::protocol::host::{BisectInProgress, CheckpointGraph, MergeInProgress};
use knox_util::i18n::Language;
use knox_util::js;

use super::graph::{Branch, DETAILS_HEIGHT, Expand, Graph, GraphUi, PAGE, ROW_HEIGHT, reveal, reveal_found, row_top, visible_rows};
use super::graph_menu::{Menu, Prompt};
use super::tree::Tree;
use super::{Node, WORKING_TREE};
use crate::input::keys::{Key, KeyPress};
use crate::text::Text;

/// Ids in the labels of what is in progress.
const CHIP_ID: usize = 11;
/// Files in conflict that the label names.
const CHIP_PATHS: usize = 3;
/// How near the end the next page loads.
const LOAD_MORE: f32 = 48.0;

/// The other side of the open checkpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Compare {
    Checkpoint(String),
    Workspace,
}

/// The files that differ from the other side.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Compared {
    /// Nothing is compared.
    #[default]
    None,
    Loading,
    Paths(Vec<String>),
    Failed,
}

/// The open checkpoint and what it is compared with.
pub(crate) type CompareKey = (String, Compare);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MergeKind {
    Merge,
    CherryPick,
    Revert,
}

/// A merge that waits for conflicts to be solved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Merge {
    pub kind: MergeKind,
    source: Option<String>,
    target: Option<String>,
    pub conflicts: Vec<String>,
}

impl Merge {
    fn new(merge: MergeInProgress) -> Option<Self> {
        let kind = match merge.operation.as_str() {
            "merge" => MergeKind::Merge,
            "cherry_pick" => MergeKind::CherryPick,
            "revert" => MergeKind::Revert,
            _ => return None,
        };
        let set = |name: Option<String>| name.filter(|name| !name.is_empty());
        Some(Self { kind, source: set(merge.source_name), target: set(merge.target_name), conflicts: merge.conflict_paths })
    }

    pub fn label(&self) -> Text {
        let name = |name: &Option<String>, default: &str| name.clone().unwrap_or_else(|| default.into());
        match self.kind {
            MergeKind::Merge => Text::with("checkpointGraph.merging", &[("source", &name(&self.source, "source")), ("target", &name(&self.target, "target"))]),
            MergeKind::CherryPick => Text::with("checkpointGraph.mergingCherryPick", &[("name", &name(&self.source, "checkpoint"))]),
            MergeKind::Revert => Text::with("checkpointGraph.mergingRevert", &[("name", &name(&self.source, "checkpoint"))]),
        }
    }

    /// The first files in conflict.
    pub fn conflicts_label(&self) -> String {
        self.conflicts.iter().take(CHIP_PATHS).cloned().collect::<Vec<_>>().join(", ")
    }
}

/// A search for the checkpoint that broke something.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bisect {
    current: String,
    remaining: u32,
    /// Found. Only Reset is left to do.
    first_bad: Option<String>,
}

impl Bisect {
    fn new(bisect: BisectInProgress) -> Self {
        Self { current: bisect.current_id.unwrap_or_default(), remaining: bisect.remaining, first_bad: bisect.first_bad_id.filter(|id| !id.is_empty()) }
    }

    pub fn is_found(&self) -> bool {
        self.first_bad.is_some()
    }

    pub fn label(&self) -> Text {
        match &self.first_bad {
            Some(id) => Text::with("checkpointGraph.bisectFound", &[("id", &js::truncate(id, CHIP_ID))]),
            None => Text::with("checkpointGraph.bisecting", &[("id", &js::truncate(&self.current, CHIP_ID)), ("remaining", &self.remaining)]),
        }
    }
}

/// What is under way in the folder, beside the graph itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub stashes: u32,
    detached_from: Option<String>,
    pub merge: Option<Merge>,
    pub bisect: Option<Bisect>,
}

impl Progress {
    pub fn detached_label(&self) -> Option<Text> {
        self.detached_from.as_ref().map(|id| Text::with("checkpointGraph.detached", &[("id", &js::truncate(id, CHIP_ID))]))
    }

    pub fn stash_label(&self) -> Option<Text> {
        (self.stashes > 0).then(|| Text::with("checkpointGraph.stashed", &[("count", &self.stashes)]))
    }
}

/// A button that the host works for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GraphAction {
    OpenFolder,
    RetryInit,
    CreateCheckpoint,
    StashPop,
    MergeContinue,
    MergeAbort,
    BisectGood,
    BisectBad,
    BisectSkip,
    BisectReset,
}

impl GraphAction {
    pub fn label_key(self) -> &'static str {
        match self {
            Self::OpenFolder => "checkpointGraph.openFolder",
            Self::RetryInit => "checkpointGraph.retry",
            Self::CreateCheckpoint => "checkpointGraph.create",
            Self::StashPop => "checkpointGraph.stashPop",
            Self::MergeContinue => "checkpointGraph.mergeContinue",
            Self::MergeAbort => "checkpointGraph.mergeAbort",
            Self::BisectGood => "checkpointGraph.bisectGood",
            Self::BisectBad => "checkpointGraph.bisectBad",
            Self::BisectSkip => "checkpointGraph.bisectSkip",
            Self::BisectReset => "checkpointGraph.bisectReset",
        }
    }

    /// Its name in `runCheckpointGraphAction`.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::OpenFolder => "openFolder",
            Self::RetryInit => "retryInit",
            Self::CreateCheckpoint => "createCheckpoint",
            Self::StashPop => "stashPop",
            Self::MergeContinue => "mergeContinue",
            Self::MergeAbort => "mergeAbort",
            Self::BisectGood => "bisectGood",
            Self::BisectBad => "bisectBad",
            Self::BisectSkip => "bisectSkip",
            Self::BisectReset => "bisectReset",
        }
    }
}

/// Searching in the graph.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Find {
    pub is_open: bool,
    pub query: String,
    /// Going to a hit opens it.
    pub opens_details: bool,
    index: usize,
    /// The rows.
    hits: Vec<usize>,
}

impl Find {
    fn hit(&self) -> Option<usize> {
        self.hits.get(self.index.min(self.hits.len().saturating_sub(1))).copied()
    }

    /// `3 of 7`, or 0 of 0.
    pub fn count_label(&self) -> Text {
        let count = self.hits.len();
        Text::with("checkpointGraph.findCount", &[("index", &(self.index + 1).min(count)), ("count", &count)])
    }
}

/// The files in the details, as a list or a tree.
#[derive(Clone, Debug, Default)]
pub struct Files {
    pub paths: Arc<Vec<String>>,
    pub tree: Arc<Tree>,
    /// The entries of `tree` that are not in a closed folder.
    pub rows: Arc<Vec<usize>>,
}

/// How a row of the graph looks.
#[derive(Clone, Debug)]
pub struct Row<'a> {
    pub node: &'a Node,
    pub top: f32,
    pub branches: Vec<&'a Branch>,
    pub is_head: bool,
    pub is_muted: bool,
    /// The search is at this row.
    pub is_found: bool,
    pub is_open: bool,
}

/// What a key asks the controller for, after the view changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeyResult {
    /// It is not a key of the graph.
    Ignored,
    Done,
    Reload,
    LoadHead,
}

#[derive(Clone, Debug, Default)]
pub struct GraphView {
    pub graph: Arc<Graph>,
    pub ui: GraphUi,
    /// `ui` came from the host already.
    pub(crate) has_ui: bool,
    pub progress: Progress,
    /// The checkpoints that were asked for.
    pub(crate) limit: Option<usize>,
    pub has_more: bool,
    /// [`Text`] of the end of the list, when the next page did not load.
    pub has_load_error: bool,
    /// A button of the page works.
    pub is_busy: bool,
    /// The checkpoint with its details.
    pub open: Option<String>,
    pub compare: Option<Compare>,
    /// The next row that is clicked is compared.
    pub is_picking_compared: bool,
    pub compared: Compared,
    compared_key: Option<CompareKey>,
    pub files: Files,
    closed_folders: HashSet<String>,
    pub menu: Option<Menu>,
    pub prompt: Option<Prompt>,
    /// The name that is entered in `prompt`.
    pub prompt_value: String,
    pub find: Find,
    pub is_settings_open: bool,
    pub is_branch_list_open: bool,
    /// Where the page scrolled to. The drawing code reports it, and goes to `scroll_to`.
    pub(crate) scroll_top: f32,
    pub viewport: f32,
    pub scroll_to: Option<f32>,
    /// The head shows as soon as it is loaded.
    goes_to_head: bool,
    /// What was scrolled to already: the open row, and the hit with it.
    revealed: Option<(String, usize)>,
    revealed_hit: Option<(usize, Option<usize>)>,
}

impl GraphView {
    pub(crate) fn asked_limit(&self) -> usize {
        self.limit.unwrap_or(PAGE)
    }

    /// Takes over what the host answered. `is_more` adds a page: what the answer leaves out stays.
    pub(crate) fn set_answer(&mut self, answer: CheckpointGraph, limit: usize, is_more: bool) {
        let old = is_more.then(|| std::mem::take(&mut self.progress)).unwrap_or_default();
        let detached = answer.detached_from.map(|from| from.checkpoint_id).filter(|id| !id.is_empty());
        self.progress = Progress {
            stashes: answer.stash_count.unwrap_or(old.stashes),
            detached_from: detached.or(old.detached_from),
            merge: answer.merge_in_progress.and_then(Merge::new).or(old.merge),
            bisect: answer.bisect_in_progress.map(Bisect::new).or(old.bisect),
        };
        let head = answer.head_checkpoint_id.or_else(|| self.graph.head.clone().filter(|_| is_more));
        let changed = self.graph.nodes().first().filter(|node| node.is_working_tree()).map(|node| node.changed_paths.clone()).unwrap_or_default();
        let nodes: Vec<Node> = answer.nodes.into_iter().map(Node::from).collect();
        let changed = if nodes.is_empty() { Vec::new() } else { changed };
        let branches = answer.branches.into_iter().map(Branch::from).collect();
        self.set_graph(Graph::new(nodes, branches, head, changed));
        (self.has_more, self.has_load_error, self.limit) = (answer.has_more == Some(true), false, Some(limit));
    }

    pub(crate) fn set_graph(&mut self, graph: Graph) {
        self.graph = Arc::new(graph);
        self.find.hits = self.graph.find(&self.find.query);
    }

    pub(crate) fn clear(&mut self) {
        self.set_graph(Graph::default());
        self.progress = Progress::default();
    }

    pub(crate) fn set_query(&mut self, query: &str) {
        self.find.query = query.into();
        self.find.index = 0;
        self.find.hits = self.graph.find(query);
    }

    /// Goes to the next hit or the one before, around the end.
    pub(crate) fn step_find(&mut self, is_back: bool) {
        let count = self.find.hits.len();
        let Some(step) = count.checked_sub(1) else { return };
        self.find.index = (self.find.index.min(step) + if is_back { step } else { 1 }) % count;
        if let Some(row) = self.find.hit().filter(|_| self.find.opens_details) {
            self.open = self.graph.nodes().get(row).map(|node| node.id.clone());
        }
    }

    fn open_row(&self) -> Option<usize> {
        self.open.as_ref().and_then(|id| self.graph.row_of(id))
    }

    pub fn open_node(&self) -> Option<&Node> {
        self.open.as_ref().and_then(|id| self.graph.node(id))
    }

    /// The details below the open row, unless they show beside the graph.
    pub fn expand(&self) -> Option<Expand> {
        self.open_row().filter(|_| !self.ui.is_docked).map(|row| Expand { row, height: DETAILS_HEIGHT })
    }

    /// The rows to draw.
    pub fn visible_rows(&self) -> Range<usize> {
        visible_rows(self.graph.nodes().len(), self.scroll_top, self.viewport, self.expand())
    }

    pub fn row(&self, row: usize) -> Option<Row<'_>> {
        let node = self.graph.nodes().get(row)?;
        Some(Row {
            node,
            top: row_top(row, self.expand()),
            branches: self.graph.branches_at(row).collect(),
            is_head: self.graph.is_head(row),
            is_muted: self.ui.mutes && self.graph.is_aside(row),
            is_found: self.find.hit() == Some(row),
            is_open: self.open.as_ref() == Some(&node.id),
        })
    }

    /// What shows beside the pointer on a vertex.
    pub fn hover(&self, row: usize, language: Language) -> [String; 3] {
        let none = || Text::key("checkpointGraph.hoverNone").show(language);
        let list = |names: Vec<&str>| if names.is_empty() { none() } else { names.join(", ") };
        let branches = list(self.graph.branches_at(row).map(|branch| branch.name.as_str()).collect());
        let tags = list(self.graph.nodes().get(row).into_iter().flat_map(|node| &node.tags).map(String::as_str).collect());
        let is_head = self.graph.is_head(row);
        let first = if is_head { Text::with("checkpointGraph.hoverCurrent", &[("branch", &branches)]) } else { Text::key("checkpointGraph.hoverOther") };
        let others = [Text::with("checkpointGraph.hoverBranches", &[("names", &branches)]), Text::with("checkpointGraph.hoverTags", &[("tags", &tags)])];
        let [branches, tags] = others.map(|text| text.show(language));
        [first.show(language), branches, tags]
    }

    /// Says what is compared, or asks to choose it.
    pub fn compare_label(&self, language: Language) -> Option<String> {
        match (&self.compare, self.open_node()) {
            (Some(compare), Some(open)) => {
                let short = |node: &Node| if node.is_working_tree() { node.title().show(language) } else { node.short_id.clone() };
                let other = match compare {
                    Compare::Workspace => Text::key("checkpointGraph.workspace").show(language),
                    Compare::Checkpoint(id) => self.graph.node(id).map_or_else(|| id.clone(), short),
                };
                Some(format!("{} ↔ {other}", short(open)))
            }
            _ => self.is_picking_compared.then(|| Text::key("checkpointGraph.comparePick").show(language)),
        }
    }

    /// The working tree is never compared: it differs from the head already.
    fn compare_key(&self) -> Option<CompareKey> {
        let open = self.open.as_ref().filter(|open| *open != WORKING_TREE)?;
        Some((open.clone(), self.compare.clone()?))
    }

    /// A row was clicked, with Control or Command when `is_added`.
    pub(crate) fn click(&mut self, id: &str, is_added: bool) {
        let other = self.open.as_ref().is_some_and(|open| open != id) && id != WORKING_TREE;
        let is_compared = if is_added { other && self.open.as_deref() != Some(WORKING_TREE) } else { other && self.is_picking_compared };
        if is_compared {
            self.compare = Some(Compare::Checkpoint(id.into()));
            self.is_picking_compared = false;
        } else if !is_added {
            let was_compared = self.compare.take().is_some();
            let closes = !was_compared && self.open.as_deref() == Some(id);
            self.open = (!closes).then(|| id.into());
            self.is_picking_compared &= !was_compared;
        }
    }

    pub(crate) fn clear_compare(&mut self) {
        self.compare = None;
        self.is_picking_compared = false;
    }

    pub(crate) fn set_compared(&mut self, key: &CompareKey, compared: Compared) {
        if self.compared_key.as_ref() == Some(key) {
            self.compared = compared;
        }
    }

    pub(crate) fn toggle_folder(&mut self, path: &str) {
        if !self.closed_folders.remove(path) {
            self.closed_folders.insert(path.into());
        }
        self.files.rows = Arc::new(self.files.tree.visible(|path| !self.closed_folders.contains(path)));
    }

    /// Where the page is now. Says whether the next page of checkpoints should load.
    pub(crate) fn scrolled(&mut self, top: f32, viewport: f32) -> bool {
        (self.scroll_top, self.viewport, self.scroll_to) = (top, viewport, None);
        self.has_more && top + viewport >= self.graph.height(self.expand()) - LOAD_MORE
    }

    fn scroll_to(&mut self, top: Option<f32>) {
        if let Some(top) = top {
            (self.scroll_top, self.scroll_to) = (top, Some(top));
        }
    }

    /// Brings together what depends on the change before: a checkpoint that is gone closes, and what opened or was found
    /// scrolls into view once. Returns what to compare now.
    pub(crate) fn settle(&mut self) -> Option<CompareKey> {
        if self.open_row().is_none() {
            self.open = None;
        }
        let expand = self.expand();
        if self.goes_to_head
            && let Some(row) = self.graph.head.as_ref().and_then(|head| self.graph.row_of(head))
        {
            self.goes_to_head = false;
            let middle = self.viewport.max(ROW_HEIGHT * 8.0) / 2.0 - ROW_HEIGHT / 2.0;
            self.scroll_to(Some((row_top(row, expand) - middle).max(0.0)));
        }
        let open = self.open.clone().zip(expand.map(|expand| expand.row));
        if self.revealed != open {
            if let Some(expand) = expand {
                let top = row_top(expand.row, Some(expand));
                self.scroll_to(reveal(top, top + ROW_HEIGHT + expand.height, self.scroll_top, self.viewport));
            }
            self.revealed = open;
        }
        let hit = self.find.hit().map(|row| (row, expand.map(|expand| expand.row)));
        if self.revealed_hit != hit {
            if let Some((row, _)) = hit {
                self.scroll_to(reveal_found(row_top(row, expand), self.scroll_top, self.viewport));
            }
            self.revealed_hit = hit;
        }
        let key = self.compare_key();
        let is_new = self.compared_key != key;
        if is_new {
            self.compared = if key.is_some() { Compared::Loading } else { Compared::None };
            self.compared_key = key.clone();
        }
        self.settle_files();
        key.filter(|_| is_new)
    }

    fn settle_files(&mut self) {
        let paths: &[String] = match &self.compared {
            Compared::None => self.open_node().map_or(&[], |node| &node.changed_paths),
            Compared::Paths(paths) => paths,
            Compared::Loading | Compared::Failed => &[],
        };
        if *paths != **self.files.paths {
            let tree = Tree::new(paths);
            let rows = tree.visible(|path| !self.closed_folders.contains(path));
            self.files = Files { paths: Arc::new(paths.to_vec()), tree: Arc::new(tree), rows: Arc::new(rows) };
        }
    }

    /// `is_typing`: the key goes to a text field too.
    pub(crate) fn key_down(&mut self, press: KeyPress, is_typing: bool) -> KeyResult {
        match press.key {
            Key::Char('f' | 'F') if press.meta && !press.shift => self.find.is_open = true,
            Key::Char('r' | 'R') if press.meta => return KeyResult::Reload,
            Key::Char('h' | 'H') if press.meta => {
                self.goes_to_head = true;
                return KeyResult::LoadHead;
            }
            Key::Escape => return self.escape(),
            Key::Up | Key::Down if !is_typing => {
                let Some(row) = self.open_row() else { return KeyResult::Ignored };
                let is_down = press.key == Key::Down;
                let next = match (press.meta, is_down) {
                    (true, _) => self.graph.neighbor(row, is_down),
                    (false, true) => Some(row + 1),
                    (false, false) => row.checked_sub(1),
                };
                if let Some(node) = next.and_then(|row| self.graph.nodes().get(row)) {
                    self.open = Some(node.id.clone());
                }
            }
            _ => return KeyResult::Ignored,
        }
        KeyResult::Done
    }

    /// Closes what is on top.
    fn escape(&mut self) -> KeyResult {
        if std::mem::take(&mut self.is_settings_open) || self.prompt.take().is_some() || self.menu.take().is_some() {
            return KeyResult::Done;
        }
        if self.open.take().is_some() || std::mem::take(&mut self.find.is_open) { KeyResult::Done } else { KeyResult::Ignored }
    }
}

#[cfg(test)]
mod tests {
    use knox_types::protocol::host::{DetachedHead, GraphBranch, GraphNode};

    use super::*;

    /// `count` checkpoints in a line, `n0` the newest and the head.
    fn view(count: usize) -> GraphView {
        let mut view = GraphView::default();
        view.set_answer(answer(count), PAGE, false);
        view.scrolled(0.0, 200.0);
        view
    }

    fn answer(count: usize) -> CheckpointGraph {
        let node = |row: usize| GraphNode {
            id: format!("n{row}"),
            description: format!("Step {row}"),
            parents: if row + 1 < count { vec![format!("n{}", row + 1)] } else { Vec::new() },
            changed_paths: vec!["src/a.ts".into(), "b.ts".into()],
            ..GraphNode::default()
        };
        let main = GraphBranch { id: "m".into(), name: "main".into(), head_checkpoint_id: "n0".into(), is_active: true, ..GraphBranch::default() };
        CheckpointGraph { nodes: (0..count).map(node).collect(), branches: vec![main], ..CheckpointGraph::default() }
    }

    fn press(key: Key, meta: bool) -> KeyPress {
        KeyPress { key, shift: false, alt: false, meta }
    }

    #[test]
    fn clicking_opens_closes_and_compares() {
        let mut view = view(4);
        view.set_graph(view.graph.with_changes(vec!["dirty.ts".into()]));
        view.click("n1", false);
        assert_eq!(view.open.as_deref(), Some("n1"));
        view.click("n1", true);
        view.click(WORKING_TREE, true);
        assert_eq!(view.compare, None);
        view.click("n2", true);
        assert_eq!((view.compare.clone(), view.open.as_deref()), (Some(Compare::Checkpoint("n2".into())), Some("n1")));
        assert_eq!(view.settle(), Some(("n1".into(), Compare::Checkpoint("n2".into()))));
        assert_eq!((view.settle(), &view.compared, view.files.paths.len()), (None, &Compared::Loading, 0));
        assert_eq!(view.compare_label(Language::English).as_deref(), Some("n1 ↔ n2"));
        view.set_compared(&("n1".into(), Compare::Workspace), Compared::Failed);
        assert_eq!(view.compared, Compared::Loading, "the answer is for another comparison");
        view.set_compared(&("n1".into(), Compare::Checkpoint("n2".into())), Compared::Paths(vec!["c.ts".into()]));
        view.settle();
        assert_eq!(**view.files.paths, ["c.ts"]);
        view.click("n1", false);
        assert_eq!((view.compare.take(), view.open.as_deref()), (None, Some("n1")), "a click only ends the comparison");
        view.click("n1", false);
        assert_eq!(view.open, None);
        view.is_picking_compared = true;
        view.click("n3", false);
        assert_eq!((view.open.as_deref(), view.is_picking_compared), (Some("n3"), true));
        assert_eq!(view.compare_label(Language::English), Some(Text::key("checkpointGraph.comparePick").show(Language::English)));
        view.click("n2", false);
        assert_eq!((view.compare.clone(), view.is_picking_compared), (Some(Compare::Checkpoint("n2".into())), false));
        view.open = Some(WORKING_TREE.into());
        assert_eq!(view.settle(), None);
        assert_eq!(**view.files.paths, ["dirty.ts"], "the working tree shows its own files");
    }

    #[test]
    fn keys() {
        let mut view = view(4);
        assert_eq!(view.key_down(press(Key::Down, false), false), KeyResult::Ignored, "nothing is open");
        view.open = Some("n1".into());
        assert_eq!(view.key_down(press(Key::Down, false), true), KeyResult::Ignored);
        for (key, meta, open) in [(Key::Down, false, "n2"), (Key::Up, true, "n1"), (Key::Up, false, "n0"), (Key::Up, false, "n0"), (Key::Down, true, "n1")] {
            assert_eq!(view.key_down(press(key, meta), false), KeyResult::Done);
            assert_eq!(view.open.as_deref(), Some(open));
        }
        assert_eq!(view.key_down(press(Key::Char('r'), true), true), KeyResult::Reload);
        assert_eq!(view.key_down(press(Key::Char('r'), false), true), KeyResult::Ignored);
        assert_eq!(view.key_down(press(Key::Char('f'), true), false), KeyResult::Done);
        (view.is_settings_open, view.prompt) = (true, Some(Prompt::Delete { id: "n1".into() }));
        view.menu = Some(Menu { x: 0.0, y: 0.0, target: crate::checkpoints::graph_menu::MenuTarget::Columns });
        let state = |view: &GraphView| [view.is_settings_open, view.prompt.is_some(), view.menu.is_some(), view.open.is_some(), view.find.is_open];
        for closed in 1..=5 {
            assert_eq!(view.key_down(press(Key::Escape, false), false), KeyResult::Done);
            assert_eq!(state(&view), std::array::from_fn(|index| index >= closed));
        }
        assert_eq!(view.key_down(press(Key::Escape, false), false), KeyResult::Ignored);
    }

    /// K-17: what opens or is found scrolls into view, once.
    #[test]
    fn scrolling() {
        let mut view = view(40);
        view.open = Some("n20".into());
        view.settle();
        assert_eq!(view.scroll_to, Some(20.0 * 28.0 + 28.0 + 240.0 - 200.0));
        view.scrolled(0.0, 200.0);
        view.settle();
        assert_eq!(view.scroll_to, None, "the user scrolled away");
        view.open = None;
        view.set_query("step 35");
        view.settle();
        assert_eq!(view.scroll_to, Some(35.0 * 28.0));
        assert_eq!(view.key_down(press(Key::Char('h'), true), false), KeyResult::LoadHead);
        view.settle();
        assert_eq!((view.scroll_to, view.open.as_deref()), (Some(0.0), None));
        view.ui.is_docked = true;
        view.open = Some("n30".into());
        view.settle();
        assert_eq!((view.expand(), view.scroll_to), (None, Some(0.0)));
        assert!(!view.scrolled(40.0 * 28.0, 200.0));
        view.has_more = true;
        assert!(!view.scrolled(0.0, 200.0) && view.scrolled(40.0 * 28.0 - 248.0, 200.0));
        assert_eq!(view.visible_rows(), 23..40);
    }

    #[test]
    fn finding() {
        let mut view = view(12);
        view.set_query("step 1");
        assert_eq!(
            view.find.count_label().show(Language::English),
            Text::with("checkpointGraph.findCount", &[("index", &1), ("count", &3)]).show(Language::English)
        );
        assert!(view.row(1).unwrap().is_found);
        view.step_find(true);
        assert!(view.row(11).unwrap().is_found && view.open.is_none());
        view.find.opens_details = true;
        view.step_find(false);
        assert_eq!(view.open.as_deref(), Some("n1"));
        view.set_answer(answer(3), PAGE, false);
        assert_eq!(view.find.hits, [1]);
        view.set_query("nothing");
        view.step_find(false);
        assert_eq!(view.find.count_label(), Text::with("checkpointGraph.findCount", &[("index", &0), ("count", &0)]));
    }

    #[test]
    fn folders_of_the_details() {
        let mut view = view(2);
        view.open = Some("n0".into());
        view.settle();
        assert_eq!(**view.files.rows, [0, 1, 2]);
        view.toggle_folder("src");
        assert_eq!(**view.files.rows, [0, 2]);
        view.open = None;
        view.settle();
        assert!(view.files.paths.is_empty());
        view.open = Some("n1".into());
        view.settle();
        assert_eq!(**view.files.rows, [0, 2], "the folder stays closed");
        view.toggle_folder("src");
        assert_eq!(**view.files.rows, [0, 1, 2]);
    }

    #[test]
    fn what_is_in_progress() {
        let show = |text: Text| text.show(Language::English);
        let merge = |operation: &str, source: &str| {
            Merge::new(MergeInProgress {
                operation: operation.into(),
                source_name: Some(source.into()),
                conflict_paths: ["a", "b", "c", "d"].map(String::from).into(),
                ..Default::default()
            })
        };
        let labels = [merge("merge", "feature"), merge("cherry_pick", ""), merge("revert", "cp-1")].map(|merge| show(merge.unwrap().label()));
        assert!(labels[0].contains("feature") && labels[0].contains("target") && labels[1].contains("checkpoint") && labels[2].contains("cp-1"), "{labels:?}");
        assert_eq!((merge("rebase", ""), merge("merge", "").unwrap().conflicts_label()), (None, "a, b, c".into()));
        let going = Bisect::new(BisectInProgress { current_id: Some("cp-1234567890".into()), remaining: 3, first_bad_id: None });
        assert!(show(going.label()).contains("cp-12345678") && show(going.label()).contains('3') && !going.is_found());
        let found = Bisect::new(BisectInProgress { first_bad_id: Some("cp-bad".into()), ..Default::default() });
        assert!(show(found.label()).contains("cp-bad") && found.is_found());

        let mut view = view(2);
        let detached = DetachedHead { checkpoint_id: "n1".into(), previous_branch_id: None };
        view.set_answer(
            CheckpointGraph { stash_count: Some(2), detached_from: Some(detached), head_checkpoint_id: Some("n1".into()), ..answer(2) },
            PAGE,
            false,
        );
        assert!(view.progress.detached_label().is_some() && show(view.progress.stash_label().unwrap()).contains('2'));
        view.set_answer(answer(3), PAGE * 2, true);
        assert!(view.progress.detached_label().is_some() && view.graph.head.as_deref() == Some("n1"), "another page does not repeat them");
        view.set_answer(answer(3), PAGE, false);
        assert_eq!((view.progress.clone(), view.graph.head.as_deref()), (Progress::default(), Some("n0")));
    }

    #[test]
    fn hovering() {
        let view = view(2);
        let [first, branches, tags] = view.hover(0, Language::English);
        assert!(first.contains("main") && branches.contains("main") && !tags.contains("{{"), "{first} {branches} {tags}");
        assert!(!view.hover(1, Language::English)[1].contains("main"));
    }
}
