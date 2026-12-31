// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The checkpoint panel. What its pages and dialogs do is in [`crate::checkpoints`].

use std::sync::Arc;

use knox_types::protocol::host::WorkspaceFolder;

use super::{Route, State};
use crate::checkpoints::analysis::AnalysisView;
use crate::checkpoints::config::ConfigForm;
use crate::checkpoints::dashboard::{Dashboard, DashboardTab};
use crate::checkpoints::details::{CatalogEntry, CompareTarget, DetailsDialog, TREE_WIDTH};
use crate::checkpoints::diff_view::{DiffLook, DiffPlace, DiffView};
use crate::checkpoints::graph::Graph;
use crate::checkpoints::graph_view::GraphView;
use crate::checkpoints::list::{ListView, Shell};
use crate::checkpoints::restore::{CompareDialog, RestoreDialog};
use crate::checkpoints::share::ShareView;
use crate::checkpoints::timeline::TimelineView;
use crate::checkpoints::{Node, Tab};
use crate::text::Text;

/// The file tree in the details of a checkpoint, as the user left it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FileTree {
    pub is_open: bool,
    pub width: f64,
}

impl Default for FileTree {
    fn default() -> Self {
        Self { is_open: true, width: TREE_WIDTH }
    }
}

#[derive(Clone, Debug, Default)]
pub struct CheckpointsState {
    /// The chat's session, that the Checkpoint Graph shows. Empty when there is none.
    pub chat_session_id: String,
    /// The checkpoint that the host asked to show, or whose card was clicked.
    pub selected: Option<String>,
    pub tab: Tab,
    pub shell: Shell,
    pub(crate) count: usize,
    /// More than one can be chosen from.
    pub folders: Vec<WorkspaceFolder>,
    pub active_folder: Option<String>,
    pub graph: GraphView,
    pub list: ListView,
    pub timeline: TimelineView,
    /// Counts how often the keyboard should go to the search field of the list or the timeline.
    pub search_focus: u64,
    /// All checkpoints that can be compared, as far as they are known.
    pub(crate) catalog: Vec<CatalogEntry>,
    /// The first checkpoint of a comparison. The second one is asked for.
    pub pick: Option<String>,
    pub restore: Option<RestoreDialog>,
    pub compare: Option<CompareDialog>,
    pub details: Option<DetailsDialog>,
    pub file_tree: FileTree,
    pub diff_look: DiffLook,
    /// The checkpoint that is restored right now, and a moment longer.
    pub restoring: Option<String>,
    pub analysis: AnalysisView,
    pub share: ShareView,
    pub config: ConfigForm,
    pub is_dashboard_loading: bool,
    /// `None` when there is no data.
    pub dashboard: Option<Arc<Dashboard>>,
    pub dashboard_tab: DashboardTab,
}

impl CheckpointsState {
    /// In place of the graph while there is none.
    pub fn shell_message(&self) -> Text {
        self.shell.message(self.count)
    }

    pub(crate) fn node(&self, id: &str) -> Option<&Node> {
        let listed = || self.list.items.iter().chain(self.timeline.nodes.iter()).find(|node| node.id == id);
        self.graph.graph.checkpoints().iter().find(|node| node.id == id).or_else(listed)
    }

    /// Its description, or its id when it is not known here.
    pub(crate) fn name(&self, id: &str) -> String {
        self.node(id).map(|node| node.description.clone()).filter(|name| !name.is_empty()).unwrap_or_else(|| id.into())
    }

    /// What the checkpoint of the details can be compared with.
    pub fn compare_choices(&self) -> Vec<(CompareTarget, Text)> {
        let Some(details) = &self.details else { return Vec::new() };
        let known = if !self.catalog.is_empty() {
            self.catalog.clone()
        } else if !self.list.items.is_empty() {
            self.list.items.iter().map(CatalogEntry::from).collect()
        } else {
            self.graph.graph.checkpoints().iter().map(CatalogEntry::from).collect()
        };
        CompareTarget::choices(&details.id, known)
    }

    /// The restore of this checkpoint is being prepared: its buttons wait.
    pub fn prepares_restore(&self, id: &str) -> bool {
        self.restore.as_ref().is_some_and(|dialog| dialog.id == id && dialog.is_loading)
    }

    pub(crate) fn diff(&mut self, place: DiffPlace) -> Option<&mut DiffView> {
        match place {
            DiffPlace::Restore => self.restore.as_mut()?.diff.as_mut(),
            DiffPlace::Compare => self.compare.as_mut()?.diff.as_mut(),
            DiffPlace::Details => self.details.as_mut()?.diff.as_mut(),
        }
    }
}

impl State {
    /// The session whose checkpoints are listed: the Checkpoint Graph follows the chat next to it.
    pub(crate) fn checkpoint_session(&self) -> &str {
        if self.locked_route == Some(Route::CheckpointGraph) { &self.checkpoints.chat_session_id } else { &self.chat.session_id }
    }

    /// Shows other checkpoints in the graph, and in the pages that fall back to it.
    pub(crate) fn set_checkpoint_graph(&mut self, graph: Graph) {
        self.checkpoints.graph.set_graph(graph);
        self.lay_out_checkpoints();
    }

    /// The list and the timeline show the graph's checkpoints while they have none of their own.
    pub(crate) fn lay_out_checkpoints(&mut self) {
        let session = self.checkpoint_session().to_string();
        let checkpoints = &mut self.checkpoints;
        let graph = checkpoints.graph.graph.clone();
        checkpoints.list.lay_out(graph.checkpoints(), &session);
        checkpoints.timeline.lay_out(graph.checkpoints(), &graph.branches);
    }

    pub(crate) fn filter_checkpoints(&mut self) {
        let session = self.checkpoint_session().to_string();
        self.checkpoints.list.filter(&session);
    }
}
