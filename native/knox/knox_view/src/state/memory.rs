// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The memory: what the chat needs to know of it, and the Memory page. [`crate::memory`] turns it into what is shown.

use std::sync::Arc;

use indexmap::IndexSet;
use knox_types::protocol::brain::*;
use knox_types::protocol::core::InjectedMemory;
use knox_types::protocol::turn::MemoryBrainSettings;
use knox_util::js;

use crate::memory::browse::{MemoryFilter, MemoryForm};
use crate::memory::sessions::Match;
use crate::memory::settings::Config;
use crate::text::Text;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryTab {
    Overview,
    Memories,
    Sessions,
    Graph,
    Recipes,
    Settings,
}

impl MemoryTab {
    pub const ALL: [Self; 6] = [Self::Overview, Self::Memories, Self::Sessions, Self::Graph, Self::Recipes, Self::Settings];

    /// As the host keeps it.
    pub fn id(self) -> &'static str {
        match self {
            Self::Overview => "overview",
            Self::Memories => "memories",
            Self::Sessions => "sessions",
            Self::Graph => "graph",
            Self::Recipes => "recipes",
            Self::Settings => "settings",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tab| tab.id() == id)
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Self::Overview => "memoryOverview",
            Self::Memories => "memoryBrowser",
            Self::Sessions => "memorySessionHistoryTab",
            Self::Graph => "memoryGraph",
            Self::Recipes => "memoryRecipes",
            Self::Settings => "memorySettings",
        }
    }

    /// A Lucide icon.
    pub fn icon(self) -> &'static str {
        match self {
            Self::Overview => "brain",
            Self::Memories => "database",
            Self::Sessions => "message-square",
            Self::Graph => "graph-nodes",
            Self::Recipes => "zap",
            Self::Settings => "settings",
        }
    }
}

#[derive(Clone, Debug)]
pub struct MemoryState {
    /// `memory_mode` of the memory's configuration.
    pub mode: String,
    /// The memories that the last prompt got.
    pub last_inject: Vec<InjectedMemory>,
    /// Unset until the tab of the last time was read. The page is empty before, so that no other tab flashes up (NP-24).
    pub tab: Option<MemoryTab>,
    /// The page loads all of its tabs.
    pub is_loading: bool,
    /// What became of the last action, above the tabs.
    pub notice: Option<Text>,
    pub overview: OverviewState,
    pub browser: BrowserState,
    /// The memory that the user writes: in the Memories tab, or with Remember in the chat.
    pub form: Option<MemoryForm>,
    pub sessions: MemorySessionsState,
    pub graph: GraphState,
    pub settings: MemorySettingsState,
}

impl Default for MemoryState {
    fn default() -> Self {
        Self {
            mode: "summarized".into(),
            last_inject: Vec::new(),
            tab: None,
            is_loading: false,
            notice: None,
            overview: OverviewState::default(),
            browser: BrowserState::default(),
            form: None,
            sessions: MemorySessionsState::default(),
            graph: GraphState::default(),
            settings: MemorySettingsState::default(),
        }
    }
}

/// Each answer is unset when it could not be read.
#[derive(Clone, Debug, Default)]
pub struct OverviewState {
    pub dashboard: Option<BrainDashboard>,
    pub context: Option<EffectiveContext>,
    pub trend: Option<MetricsTrend>,
    pub cycle: Option<MemoryCycle>,
    pub reviews: Vec<ReviewDue>,
    pub retention: Option<RetentionStats>,
    pub is_loading: bool,
    pub is_consolidating: bool,
}

/// The question before memories are deleted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Deletion {
    pub ids: Vec<i64>,
    /// The selection, and not the row's own button.
    pub is_bulk: bool,
}

impl Deletion {
    /// Below the title `memoryConfirmDelete`.
    pub fn lines(&self) -> [Text; 2] {
        let what = if self.is_bulk { Text::with("memoryConfirmBulkDelete", &[("count", &self.ids.len())]) } else { Text::key("memoryConfirmDeleteSingle") };
        [what, Text::key("cannotBeUndone")]
    }
}

/// How much of what is shown is selected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selected {
    None,
    Some,
    All,
}

#[derive(Clone, Debug, Default)]
pub struct BrowserState {
    /// Shared, because each change of the state copies it.
    pub memories: Arc<Vec<MemoryRow>>,
    /// The search that `memories` answer.
    pub searched: String,
    pub filter: MemoryFilter,
    pub has_more: bool,
    pub is_loading: bool,
    pub is_loading_more: bool,
    /// The user's change is on its way. No other one starts, and no dialog closes.
    pub is_busy: bool,
    pub error: Option<Text>,
    pub notice: Option<Text>,
    /// Unset outside of the selection mode.
    pub selection: Option<IndexSet<i64>>,
    /// Where a click with Shift begins its range.
    pub last_clicked: Option<i64>,
    pub expanded: Option<i64>,
    pub deleting: Option<Deletion>,
}

impl BrowserState {
    /// The rows in the order of the list. The core searches more than titles and texts: its answer to this very search
    /// stays as it is, and rows from before are filtered until it comes.
    pub fn visible(&self) -> Vec<&MemoryRow> {
        let is_answered = js::trim(&self.filter.query) == self.searched;
        let filter = if is_answered { &MemoryFilter { query: String::new(), ..self.filter.clone() } } else { &self.filter };
        filter.apply(&self.memories)
    }

    pub fn is_selected(&self, id: i64) -> bool {
        self.selection.as_ref().is_some_and(|selection| selection.contains(&id))
    }

    pub fn selected(&self) -> Selected {
        let visible = self.visible();
        match visible.iter().filter(|row| self.is_selected(row.id)).count() {
            0 => Selected::None,
            count if count == visible.len() => Selected::All,
            _ => Selected::Some,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct MemorySessionsState {
    pub list: Vec<MemorySession>,
    /// Filters the list, and searches what was said from [`crate::memory::sessions::MIN_SEARCH`] characters on.
    pub query: String,
    pub matches: Vec<Match>,
    pub is_searching: bool,
    pub selected: Option<String>,
    /// Of the selected session.
    pub history: Option<SessionHistory>,
    pub is_loading: bool,
    pub is_loading_history: bool,
    pub error: Option<Text>,
}

#[derive(Clone, Debug, Default)]
pub struct GraphState {
    pub entities: Vec<MemoryEntity>,
    pub query: String,
    /// Only entities of this type.
    pub kind: Option<String>,
    /// How many match, also those that are not loaded.
    pub total: usize,
    pub has_more: bool,
    pub stats: Option<MemoryGraphStats>,
    pub explored: Option<GraphExploration>,
    /// The entity whose neighbours are on their way.
    pub exploring: Option<i64>,
    pub is_loading: bool,
    pub is_loading_more: bool,
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Maintenance {
    Optimize,
    Consolidate,
    Heal,
    /// Deletes what has expired.
    Purge,
}

impl Maintenance {
    /// Of those that ask first: the question below `memoryConfirmAction`, and the button's label.
    pub fn question(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::Consolidate => Some(("memoryConsolidateWarning", "memoryConsolidateNow")),
            Self::Purge => Some(("memoryPurgeWarning", "memoryPurgeExpired")),
            Self::Optimize | Self::Heal => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryTask {
    Maintenance(Maintenance),
    Export,
    Import,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskResult {
    pub is_error: bool,
    pub text: String,
}

#[derive(Clone, Debug)]
pub struct MemorySettingsState {
    /// Unset until it was read.
    pub config: Option<Config>,
    pub is_loading: bool,
    pub brain: MemoryBrainSettings,
    /// The setting that was saved just now.
    pub saved: Option<String>,
    /// One at a time.
    pub running: Option<MemoryTask>,
    /// Waits for the answer to its question.
    pub asking: Option<Maintenance>,
    pub result: Option<TaskResult>,
    pub expert_open: bool,
    pub export_password: String,
    pub import_password: String,
}

impl Default for MemorySettingsState {
    fn default() -> Self {
        Self {
            config: None,
            is_loading: false,
            brain: MemoryBrainSettings { enabled: true, workspace_enabled: true },
            saved: None,
            running: None,
            asking: None,
            result: None,
            expert_open: false,
            export_password: String::new(),
            import_password: String::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn browser(query: &str, searched: &str) -> BrowserState {
        let row = |id, title: &str| MemoryRow { id, title: title.into(), ..Default::default() };
        let filter = MemoryFilter { query: query.into(), ..Default::default() };
        BrowserState { memories: vec![row(1, "Tabs"), row(2, "Spaces")].into(), searched: searched.into(), filter, ..Default::default() }
    }

    #[test]
    fn the_answer_of_a_search_is_shown_as_it_is() {
        let ids = |browser: BrowserState| browser.visible().iter().map(|row| row.id).collect::<Vec<_>>();
        assert_eq!(ids(browser(" tab", "")), [1], "until the core answers");
        assert_eq!(ids(browser(" indentation ", "indentation")), [1, 2]);
    }

    #[test]
    fn select_all_counts_what_is_shown() {
        let mut browser = browser("", "");
        assert_eq!(browser.selected(), Selected::None);
        browser.selection = Some(IndexSet::from([1]));
        assert_eq!(browser.selected(), Selected::Some);
        browser.filter.query = "tab".into();
        assert_eq!(browser.selected(), Selected::All);
        browser.filter.query = "nothing".into();
        assert_eq!(browser.selected(), Selected::None);
    }

    #[test]
    fn tabs_and_questions_have_texts() {
        for tab in MemoryTab::ALL {
            assert_eq!(MemoryTab::from_id(tab.id()), Some(tab));
        }
        assert_eq!(MemoryTab::from_id("stats"), None);
        let questions = [Maintenance::Consolidate, Maintenance::Purge].into_iter().filter_map(Maintenance::question).flat_map(|(line, label)| [line, label]);
        crate::text::assert_translated(
            MemoryTab::ALL.map(MemoryTab::label_key).into_iter().chain(questions).chain(["memoryConfirmAction", "memoryConfirmDelete"]),
        );
        let line = |deletion: Deletion| deletion.lines()[0].show(knox_util::i18n::Language::English);
        assert!(line(Deletion { ids: vec![1, 2], is_bulk: true }).contains('2'));
        assert_ne!(line(Deletion { ids: vec![1], is_bulk: true }), line(Deletion { ids: vec![1], is_bulk: false }));
    }
}
