// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The checkpoint panel: what a checkpoint is in the graph, the list and the timeline (`common/knoxGuiCheckpoints.ts`).

pub mod analysis;
pub mod config;
pub mod dashboard;
pub mod details;
pub mod diff;
pub mod diff_view;
pub mod graph;
pub mod graph_menu;
pub mod graph_view;
pub mod lanes;
pub mod list;
pub mod restore;
pub mod share;
pub mod timeline;
pub mod tree;

use indexmap::IndexMap;
use knox_types::protocol::host::{CheckpointRow, FileChangeCounts, GraphNode, TimelineCheckpoint};
use knox_util::js;

use crate::input::keys::Key;
use crate::session_list::parse_time;
use crate::text::Text;
pub use crate::text::Tone;

/// The row of the files that differ from the head. It is not a checkpoint.
pub const WORKING_TREE: &str = "__working_tree__";
const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
const SHORT_ID: usize = 10;
/// Ids in the list and the timeline.
const BADGE_ID: usize = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Kind {
    #[default]
    Manual,
    Auto,
    Ai,
    Merge,
    BranchPoint,
}

impl Kind {
    pub const ALL: [Self; 5] = [Self::Manual, Self::Auto, Self::Ai, Self::Merge, Self::BranchPoint];

    fn parse(kind: &str) -> Self {
        match kind {
            "auto" => Self::Auto,
            "ai" => Self::Ai,
            "merge" => Self::Merge,
            "branch-point" => Self::BranchPoint,
            _ => Self::Manual,
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Self::Manual => "checkpointGraph.kindManual",
            Self::Auto => "checkpointGraph.kindAuto",
            Self::Ai => "checkpointGraph.kindAi",
            Self::Merge => "checkpointGraph.kindMerge",
            Self::BranchPoint => "checkpointGraph.kindBranch",
        }
    }
}

/// The message that a checkpoint was made for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub role: String,
    pub content: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Node {
    pub id: String,
    pub short_id: String,
    /// Empty for the working tree: see [`Node::title`].
    pub description: String,
    pub created: String,
    /// `created` in milliseconds, unless it is damaged.
    pub time: Option<i64>,
    pub kind: Kind,
    pub branch_id: Option<String>,
    pub parents: Vec<String>,
    pub tags: Vec<String>,
    pub is_pinned: bool,
    pub session_id: Option<String>,
    pub message: Option<Message>,
    pub file_changes: FileChangeCounts,
    pub changed_paths: Vec<String>,
    /// New path → old path of the renamed files (CP-40).
    pub renamed_from: IndexMap<String, String>,
    /// It holds only what changed since its parent.
    pub is_incremental: bool,
}

fn short(id: &str) -> String {
    js::truncate(id, SHORT_ID).into()
}

fn set(text: Option<String>) -> Option<String> {
    text.filter(|text| !text.is_empty())
}

impl Node {
    pub fn is_working_tree(&self) -> bool {
        self.id == WORKING_TREE
    }

    pub fn title(&self) -> Text {
        if self.is_working_tree() { Text::key("checkpointGraph.workingTree") } else { Text::Plain(self.description.clone()) }
    }

    fn new(id: String, description: String, created: String) -> Self {
        Self { short_id: short(&id), id, description, time: parse_time(&created), created, ..Self::default() }
    }

    pub(crate) fn working_tree(head: &str, paths: Vec<String>, now: i64) -> Self {
        Self {
            short_id: String::new(),
            parents: vec![head.into()],
            file_changes: FileChangeCounts { modified: paths.len() as u32, ..Default::default() },
            changed_paths: paths,
            ..Self::new(WORKING_TREE.into(), String::new(), js::iso_string(now))
        }
    }
}

impl Node {
    pub fn badge_id(&self) -> &str {
        js::truncate(&self.id, BADGE_ID)
    }

    /// Files that were added, changed or deleted.
    pub fn file_count(&self) -> u32 {
        self.file_changes.added + self.file_changes.modified + self.file_changes.deleted
    }

    /// How long ago it was made, in the list and the timeline; the day after a week. The list also says "yesterday".
    pub(crate) fn short_age(&self, now: i64, says_yesterday: bool) -> Text {
        let Some(time) = self.time else { return Text::key("justNow") };
        let ago = |key, count: i64| Text::with(key, &[("count", &count)]);
        match now - time {
            ..MINUTE => Text::key("justNow"),
            elapsed @ ..HOUR => ago("minutesAgo", elapsed / MINUTE),
            elapsed @ ..DAY => ago("hoursAgo", elapsed / HOUR),
            elapsed if says_yesterday && elapsed / DAY == 1 => Text::key("yesterday"),
            elapsed if elapsed / DAY < 7 => ago("daysAgo", elapsed / DAY),
            _ => Text::Day(time),
        }
    }
}

impl From<GraphNode> for Node {
    fn from(node: GraphNode) -> Self {
        let renamed = node.renamed_from.unwrap_or_default().into_iter();
        Self {
            short_id: short(if node.short_id.is_empty() { &node.id } else { &node.short_id }),
            kind: Kind::parse(&node.kind),
            branch_id: set(node.branch_id),
            parents: node.parents,
            tags: node.tags,
            is_pinned: node.pinned,
            session_id: set(node.session_id),
            file_changes: node.file_changes,
            changed_paths: node.changed_paths,
            renamed_from: renamed.filter(|(path, from)| !js::trim(path).is_empty() && !js::trim(from).is_empty()).collect(),
            ..Self::new(node.id, node.description, node.created)
        }
    }
}

impl From<CheckpointRow> for Node {
    fn from(row: CheckpointRow) -> Self {
        let stats = row.file_stats;
        Self {
            // The list does not say who made a checkpoint.
            kind: Kind::Auto,
            tags: row.tags,
            is_pinned: row.pinned,
            session_id: set(row.session_id),
            message: row.conversation_context.map(|context| Message { role: context.role, content: context.message_content }),
            file_changes: FileChangeCounts { added: stats.created, modified: stats.modified, deleted: stats.deleted },
            changed_paths: row.changed_paths,
            ..Self::new(row.id, row.description, row.date_created)
        }
    }
}

impl From<TimelineCheckpoint> for Node {
    fn from(node: TimelineCheckpoint) -> Self {
        let message = node.metadata.and_then(|own| Some(Message { content: set(own.message_content)?, role: own.role.unwrap_or_default() }));
        Self {
            kind: Kind::parse(&node.kind),
            branch_id: set(node.branch_id),
            parents: set(node.parent_id).into_iter().collect(),
            tags: node.tags,
            message,
            file_changes: node.file_changes.unwrap_or_default(),
            is_incremental: node.is_incremental,
            ..Self::new(node.id, node.description, node.created)
        }
    }
}

/// The pages of the panel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Tab {
    #[default]
    Graph,
    Checkpoints,
    Timeline,
    Analysis,
    Share,
    Configuration,
    Dashboard,
}

impl Tab {
    pub const ALL: [Self; 7] = [Self::Graph, Self::Checkpoints, Self::Timeline, Self::Analysis, Self::Share, Self::Configuration, Self::Dashboard];

    pub fn label_key(self) -> &'static str {
        match self {
            Self::Graph => "checkpointGraph.tab",
            Self::Checkpoints => "checkpoints",
            Self::Timeline => "checkpointTimeline.tab",
            Self::Analysis => "checkpointAnalysis.tab",
            Self::Share => "checkpointShare.tab",
            Self::Configuration => "configuration",
            Self::Dashboard => "checkpointDashboard.tab",
        }
    }

    /// The page that an arrow, Home or End goes to in the row of tabs.
    pub fn after(self, key: Key) -> Option<Self> {
        key.next_tab(self as usize, Self::ALL.len()).map(|next| Self::ALL[next])
    }

    /// The name of its Lucide icon.
    pub fn icon(self) -> &'static str {
        match self {
            Self::Graph => "git-branch",
            Self::Checkpoints => "rotate-ccw",
            Self::Timeline => "history",
            Self::Analysis => "info",
            Self::Share => "share-2",
            Self::Configuration => "settings",
            Self::Dashboard => "bar-chart-3",
        }
    }
}

#[cfg(test)]
mod tests {
    use knox_util::i18n::Language;

    use super::*;
    use crate::text::assert_translated;

    #[test]
    fn tabs() {
        assert_translated(Tab::ALL.map(Tab::label_key).into_iter().chain(Kind::ALL.map(Kind::label_key)));
        assert_eq!(
            [Key::Right, Key::Left, Key::Home, Key::End].map(|key| Tab::Graph.after(key).unwrap()),
            [Tab::Checkpoints, Tab::Dashboard, Tab::Graph, Tab::Dashboard]
        );
        assert_eq!((Tab::Dashboard.after(Key::Right), Tab::Share.after(Key::Enter)), (Some(Tab::Graph), None));
    }

    #[test]
    fn ages() {
        let node = Node { time: Some(0), ..Node::default() };
        let show = |now, says_yesterday| match node.short_age(now, says_yesterday) {
            Text::Key(key, args) => args.first().map_or(key.to_string(), |(_, count)| format!("{key} {}", count.show(Language::English))),
            other => format!("{other:?}"),
        };
        for (now, expected) in [
            (-5, "justNow"),
            (59_999, "justNow"),
            (HOUR - 1, "minutesAgo 59"),
            (DAY - 1, "hoursAgo 23"),
            (DAY, "yesterday"),
            (6 * DAY, "daysAgo 6"),
            (7 * DAY, "Day(0)"),
        ] {
            assert_eq!(show(now, true), expected);
        }
        assert_eq!(show(DAY, false), "daysAgo 1");
        assert_eq!(Node::default().short_age(0, true), Text::key("justNow"));
        assert_translated(["justNow", "minutesAgo", "hoursAgo", "yesterday", "daysAgo"]);
    }
}
