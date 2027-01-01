// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the user does in the checkpoint graph (`widget/checkpointGraph.ts`).

use std::sync::Arc;

use knox_types::ToastType;
use knox_types::checkpoint::CheckpointConflict;
use knox_types::protocol::host::*;
use knox_types::protocol::{Request, SuccessMessage};
use knox_util::js;

use super::super::{Controller, LOG, message};
use crate::checkpoints::graph::{BranchFilter, Column, GraphUi, LIMIT};
use crate::checkpoints::graph_menu::{Menu, MenuAction, MenuTarget, Prompt};
use crate::checkpoints::graph_view::{Compare, CompareKey, Compared, GraphAction, GraphView};
use crate::checkpoints::{Tab, WORKING_TREE};

/// Why something was not done: what the host says, or the files in conflict.
enum Reasons {
    Message(String),
    Conflicts(Vec<String>),
}

fn reasons(success: bool, message: Option<String>, conflicts: Vec<CheckpointConflict>) -> Option<Reasons> {
    if success {
        return None;
    }
    match message.map(|message| js::trim(&message).to_string()).filter(|message| !message.is_empty()) {
        Some(message) => Some(Reasons::Message(message)),
        None => in_conflict(conflicts),
    }
}

fn in_conflict(conflicts: Vec<CheckpointConflict>) -> Option<Reasons> {
    let paths: Vec<_> = conflicts.into_iter().map(|conflict| conflict.path).filter(|path| !path.is_empty()).collect();
    (!paths.is_empty()).then_some(Reasons::Conflicts(paths))
}

impl Controller {
    /// Runs an action of the host, one at a time, and reads the graph again.
    pub async fn run_graph_action(self: &Arc<Self>, action: GraphAction) {
        if self.store.update(|state| std::mem::replace(&mut state.checkpoints.graph.is_busy, true)) {
            return;
        }
        if let Err(error) = self.ask(RunCheckpointGraphAction { action: action.name().into() }).await {
            LOG.warn(format!("{}: {error:#}", action.name()));
        }
        self.load_checkpoints().await;
        self.store.update(|state| state.checkpoints.graph.is_busy = false);
    }

    /// Changes the checkpoints, and tells under `title` why it did not work. A request that failed is not sent again: it
    /// may have done a part of its work.
    async fn change_checkpoints<R: Request>(self: &Arc<Self>, title: &'static str, request: R, reasons: impl FnOnce(R::Response) -> Option<Reasons>) {
        let reasons = self.ask(request).await.map_or_else(
            |error| {
                LOG.warn(format!("{}: {error:#}", R::NAME));
                Some(Reasons::Message(message(&error)))
            },
            reasons,
        );
        if let Some(reasons) = reasons {
            let (title, lines) = match reasons {
                Reasons::Message(message) => (title, message.lines().map(String::from).collect()),
                Reasons::Conflicts(paths) => ("checkpointGraph.conflictsTitle", paths),
            };
            if self.store.read(|state| state.checkpoints.tab == Tab::Graph) {
                self.store.update(|state| state.checkpoints.graph.prompt = Some(Prompt::Notice { title, lines }));
            } else {
                self.toast(ToastType::Error, lines.join("\n"));
            }
        }
        self.load_checkpoints().await;
    }

    pub async fn switch_checkpoint_branch(self: &Arc<Self>, id: &str) {
        let request = SwitchCheckpointBranch { branch_id: id.into() };
        self.change_checkpoints("checkpointGraph.menu.switchBranch", request, |answer| reasons(answer.success, answer.message, Vec::new())).await;
    }

    pub(super) async fn create_checkpoint_branch(self: &Arc<Self>, name: String, base: String) {
        let request = CreateCheckpointBranch { name, base_checkpoint_id: base, description: None };
        self.change_checkpoints("checkpointGraph.createBranchTitle", request, |answer| reasons(answer.success, answer.message, Vec::new())).await;
    }

    /// The user confirmed it already.
    pub(super) async fn delete_checkpoints(self: &Arc<Self>, ids: Vec<String>) {
        if ids.is_empty() {
            return;
        }
        if let Err(error) = self.ask(DeleteCheckpoints { checkpoint_ids: ids }).await {
            LOG.warn(format!("The checkpoints were not deleted: {error:#}"));
        }
        self.load_checkpoints().await;
    }

    pub async fn pin_checkpoint(self: &Arc<Self>, id: &str, is_pinned: bool) {
        match self.ask(PinCheckpoint { checkpoint_id: id.into(), pinned: is_pinned }).await {
            Ok(_) => self.store.update(|state| state.checkpoints.set_pinned(id, is_pinned)),
            Err(error) => LOG.warn(format!("The checkpoint was not pinned: {error:#}")),
        }
        self.load_checkpoints().await;
    }

    /// The files that differ from the other side.
    pub(super) async fn compare_open_checkpoint(self: &Arc<Self>, key: CompareKey) {
        let (id, compare) = key.clone();
        let request = ComputeCheckpointDiff {
            checkpoint_id: id,
            compare_to_workspace: (compare == Compare::Workspace).then_some(true),
            compare_to_checkpoint_id: if let Compare::Checkpoint(other) = compare { Some(other) } else { None },
        };
        let compared = match self.ask(request).await {
            Ok(ComputedDiff { diff: Some(diff), .. }) => {
                Compared::Paths(diff.files.into_iter().map(|file| file.relative_path).filter(|path| !path.is_empty()).collect())
            }
            Ok(ComputedDiff { success: true, diff: None }) => Compared::Paths(Vec::new()),
            Ok(_) => Compared::Failed,
            Err(error) => {
                LOG.warn(format!("The checkpoints were not compared: {error:#}"));
                Compared::Failed
            }
        };
        self.change_graph(|state| state.checkpoints.graph.set_compared(&key, compared));
    }

    /// Loads older checkpoints until the head is one of them.
    pub(super) async fn load_checkpoint_head(self: &Arc<Self>) {
        loop {
            let limit = self.store.read(|state| {
                let graph = &state.checkpoints.graph;
                let is_missing = graph.graph.head.as_ref().is_some_and(|head| graph.graph.row_of(head).is_none());
                (is_missing && graph.has_more && graph.asked_limit() < LIMIT).then(|| graph.asked_limit())
            });
            let Some(limit) = limit else { return };
            self.load_more_checkpoints().await;
            if self.store.read(|state| state.checkpoints.graph.asked_limit() == limit) {
                return;
            }
        }
    }

    /// Changes something in the page of the graph that the host need not know: its search, a value that is typed, what is
    /// open.
    fn change_graph_page(self: &Arc<Self>, change: impl FnOnce(&mut GraphView)) {
        self.change_graph(|state| change(&mut state.checkpoints.graph));
    }

    /// A row was clicked, with Control or Command when `is_added`: it opens, or it is compared with the open one.
    pub fn click_graph_row(self: &Arc<Self>, id: &str, is_added: bool) {
        self.change_graph_page(|graph| graph.click(id, is_added));
    }

    pub fn close_graph_details(self: &Arc<Self>) {
        self.change_graph_page(|graph| graph.open = None);
    }

    pub fn clear_graph_compare(self: &Arc<Self>) {
        self.change_graph_page(GraphView::clear_compare);
    }

    pub fn open_graph_menu(self: &Arc<Self>, x: f32, y: f32, target: MenuTarget) {
        self.change_graph_page(|graph| graph.menu = Some(Menu { x, y, target }));
    }

    pub fn close_graph_menu(self: &Arc<Self>) {
        self.change_graph_page(|graph| graph.menu = None);
    }

    pub fn open_graph_find(self: &Arc<Self>) {
        self.change_graph_page(|graph| graph.find.is_open = true);
    }

    pub fn close_graph_find(self: &Arc<Self>) {
        self.change_graph_page(|graph| graph.find.is_open = false);
    }

    pub fn find_in_graph(self: &Arc<Self>, query: &str) {
        self.change_graph_page(|graph| graph.set_query(query));
    }

    pub fn step_graph_find(self: &Arc<Self>, is_back: bool) {
        self.change_graph_page(|graph| graph.step_find(is_back));
    }

    pub fn set_find_opens_details(self: &Arc<Self>, opens_details: bool) {
        self.change_graph_page(|graph| graph.find.opens_details = opens_details);
    }

    pub fn toggle_graph_settings(self: &Arc<Self>) {
        self.change_graph_page(|graph| graph.is_settings_open = !graph.is_settings_open);
    }

    pub fn toggle_branch_list(self: &Arc<Self>) {
        self.change_graph_page(|graph| graph.is_branch_list_open = !graph.is_branch_list_open);
    }

    pub fn toggle_graph_folder(self: &Arc<Self>, path: &str) {
        self.change_graph_page(|graph| graph.toggle_folder(path));
    }

    /// The page scrolled, or its height is known now. Near its end the next page of checkpoints loads.
    pub fn graph_scrolled(self: &Arc<Self>, top: f32, viewport: f32) {
        if self.change_graph(|state| state.checkpoints.graph.scrolled(top, viewport)) {
            self.run(|this| async move { this.load_more_checkpoints().await });
        }
    }

    /// While the user drags the edge of a column. [`Self::save_graph_ui`] ends it.
    pub fn resize_graph_column(self: &Arc<Self>, column: Column, width: f32) {
        self.change_graph_page(|graph| graph.ui.set_width(column, width));
    }

    pub fn save_graph_ui(&self) {
        self.post(SaveCheckpointGraphUiState { state: self.store.read(|state| state.checkpoints.graph.ui.to_saved()) });
    }

    /// The settings of the graph: where the details are, dates, colours, and what is dimmed.
    pub fn change_graph_ui(self: &Arc<Self>, change: impl FnOnce(&mut GraphUi)) {
        self.change_graph_page(|graph| change(&mut graph.ui));
        self.save_graph_ui();
    }

    pub async fn filter_graph_branches(self: &Arc<Self>, filter: BranchFilter) {
        self.change_graph_ui(|ui| ui.filter = filter);
        self.store.update(|state| state.checkpoints.graph.limit = None);
        self.load_checkpoints().await;
    }

    /// A box in the list of branches.
    pub async fn tick_graph_branch(self: &Arc<Self>, id: &str, is_ticked: bool) {
        let filter = self.store.read(|state| state.checkpoints.graph.ui.filter.tick(id, is_ticked));
        self.filter_graph_branches(filter).await;
    }

    /// Opens the settings page of the editor for the checkpoints.
    pub fn open_checkpoint_settings(&self) {
        self.post(RunCheckpointGraphAction { action: "showConfiguration".into() });
    }

    /// Opens the diff of a file of the details: with the other side of the comparison, or with the checkpoint before.
    pub fn open_graph_file(&self, id: &str, path: &str) {
        let request = self.store.read(|state| {
            let graph = &state.checkpoints.graph;
            let (id, compare) = if id == WORKING_TREE { (graph.graph.head.clone()?, Some(&Compare::Workspace)) } else { (id.into(), graph.compare.as_ref()) };
            Some(OpenCheckpointFileDiff {
                checkpoint_id: id,
                relative_path: path.into(),
                compare_to_checkpoint_id: compare.and_then(|compare| if let Compare::Checkpoint(id) = compare { Some(id.clone()) } else { None }),
                compare_to_workspace: Some(compare == Some(&Compare::Workspace)),
            })
        });
        if let Some(request) = request {
            self.post(request);
        }
    }

    /// A row of a menu was chosen.
    pub async fn run_graph_menu(self: &Arc<Self>, action: MenuAction) {
        let switched = |answer: SwitchedBranch| reasons(answer.success, answer.message, Vec::new());
        let picked = |answer: PickedCheckpoint| reasons(answer.success, answer.message, answer.conflicts);
        self.close_graph_menu();
        match action {
            MenuAction::CreateCheckpoint => self.run_graph_action(GraphAction::CreateCheckpoint).await,
            MenuAction::Checkout(id) => self.change_checkpoints("checkpointGraph.menu.checkout", CheckoutCheckpoint { checkpoint_id: id }, switched).await,
            MenuAction::CherryPick(id) => self.change_checkpoints("checkpointGraph.menu.cherryPick", CherryPickCheckpoint { checkpoint_id: id }, picked).await,
            MenuAction::Revert(id) => self.change_checkpoints("checkpointGraph.menu.revert", RevertCheckpoint { checkpoint_id: id }, picked).await,
            MenuAction::Restore { id, rewinds_memory } => self.open_restore_preview(&id, rewinds_memory).await,
            MenuAction::Pin { id, is_pinned } => self.pin_checkpoint(&id, is_pinned).await,
            MenuAction::SwitchBranch(id) => self.switch_checkpoint_branch(&id).await,
            MenuAction::DeleteBranch(id) => {
                self.change_checkpoints("checkpointGraph.deleteBranchTitle", DeleteCheckpointBranch { branch_id: id }, plain_reasons).await
            }
            MenuAction::Filter(filter) => self.filter_graph_branches(filter).await,
            MenuAction::ToggleColumn(column) => self.change_graph_ui(|ui| {
                if ui.is_hidden(column) {
                    ui.hidden_columns.retain(|hidden| *hidden != column);
                } else {
                    ui.hidden_columns.push(column);
                }
            }),
            MenuAction::CompareWithWorkspace(id) => self.change_graph_page(|graph| (graph.open, graph.compare) = (Some(id), Some(Compare::Workspace))),
            MenuAction::PickCompared(id) => self.change_graph_page(|graph| (graph.open, graph.is_picking_compared) = (Some(id), true)),
            MenuAction::Ask(prompt) => self.change_graph_page(|graph| {
                graph.prompt_value = if let Prompt::RenameBranch { name, .. } = &prompt { name.clone() } else { String::new() };
                graph.prompt = Some(prompt);
            }),
            MenuAction::Copy(text) => self.copy_text(&text),
            MenuAction::ExportCheckpoint(id) => self.post(ExportCheckpoint { checkpoint_id: id }),
            MenuAction::ExportPatch(id) => self.post(ExportPatch { checkpoint_id: id }),
            MenuAction::OpenWorktree(id) => self.post(MaterializeWorktree { checkpoint_id: id }),
            MenuAction::OpenDiff { id, path } => self.open_graph_file(&id, &path),
            MenuAction::OpenDiffWithWorkspace { id, path } => {
                self.post(OpenCheckpointFileDiff { checkpoint_id: id, relative_path: path, compare_to_checkpoint_id: None, compare_to_workspace: Some(true) })
            }
            MenuAction::OpenAtRevision { id, path } => self.post(OpenCheckpointFileAtRevision { checkpoint_id: id, relative_path: path }),
            MenuAction::OpenFile(path) => self.post(OpenCheckpointWorkingFile { relative_path: path }),
            MenuAction::CopyPath { path, is_absolute } => self.post(CopyCheckpointFilePath { relative_path: path, absolute: is_absolute }),
        }
    }

    pub fn set_prompt_value(self: &Arc<Self>, value: &str) {
        self.change_graph_page(|graph| graph.prompt_value = value.into());
    }

    pub fn close_graph_prompt(self: &Arc<Self>) {
        self.change_graph_page(|graph| graph.prompt = None);
    }

    /// The user confirmed the question. A name that is missing cancels it.
    pub async fn confirm_graph_prompt(self: &Arc<Self>) {
        let (prompt, value) = self.store.update(|state| {
            let graph = &mut state.checkpoints.graph;
            (graph.prompt.take(), js::trim(&std::mem::take(&mut graph.prompt_value)).to_string())
        });
        let Some(prompt) = prompt.filter(|prompt| !prompt.has_input() || !value.is_empty()) else { return };
        let title = prompt.title_key();
        match prompt {
            Prompt::Notice { .. } => {}
            Prompt::Delete { id } => {
                self.change_graph_page(|graph| _ = graph.open.take_if(|open| *open == id));
                self.delete_checkpoints(vec![id]).await;
            }
            Prompt::CreateBranch { base } => self.create_checkpoint_branch(value, base).await,
            Prompt::Merge { source, target } => {
                let request = MergeCheckpointBranches { source_branch_id: source, target_branch_id: target };
                self.change_checkpoints(title, request, |answer| in_conflict(answer.conflicts).or_else(|| reasons(answer.success, answer.message, Vec::new())))
                    .await;
            }
            Prompt::ResetFile { id, path } => self.post(RestoreCheckpointFiles { checkpoint_id: id, relative_paths: vec![path] }),
            Prompt::ResetWorkingTree { id } => self.restore_checkpoint(&id, false),
            Prompt::RenameBranch { id, .. } => self.change_checkpoints(title, RenameCheckpointBranch { branch_id: id, name: value }, plain_reasons).await,
            Prompt::AddTag { id } => self.change_checkpoints(title, SetCheckpointTag { checkpoint_id: id, tag: value, present: true }, plain_reasons).await,
            Prompt::DeleteTag { id, tag } => self.change_checkpoints(title, SetCheckpointTag { checkpoint_id: id, tag, present: false }, plain_reasons).await,
        }
    }
}

fn plain_reasons(answer: SuccessMessage) -> Option<Reasons> {
    reasons(answer.success, answer.message, Vec::new())
}
