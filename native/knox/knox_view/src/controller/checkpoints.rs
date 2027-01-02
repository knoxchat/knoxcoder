// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the chat does with checkpoints, and how the checkpoint panel loads (`gui/controller/checkpoints.ts`). Its graph,
//! its dialogs and its other pages have their operations in the modules below.

mod dialogs;
mod graph;
mod pages;

use std::sync::Arc;

use anyhow::Result;
use knox_types::ChatRole;
use knox_types::protocol::events::CheckpointRestored;
use knox_types::protocol::host::*;
use knox_util::{clock, js};

use super::{Controller, LOG};
use crate::checkpoints::graph::{BranchFilter, GraphUi, LIMIT, PAGE};
use crate::checkpoints::graph_view::KeyResult;
use crate::checkpoints::list::{ListKey, Shell};
use crate::checkpoints::{Node, Tab};
use crate::chrome;
use crate::input::keys::{Key, KeyPress};
use crate::state::chat::RestoreNotice;
use crate::state::{CheckpointsState, HistoryItem, Route, State};

/// Files that the note to the model names.
const NOTED_FILES: usize = 20;

/// The newest request of each kind: the answer of an older one is dropped.
#[derive(Default)]
pub(super) struct Work {
    load: u64,
    /// The next page of the graph is being loaded.
    loads_more: bool,
    list: u64,
    dialog: u64,
    details: u64,
    details_diff: u64,
    analysis: u64,
}

/// What the model is told after a restore.
pub(super) fn restore_notice(restored: &CheckpointRestored) -> String {
    let id = if restored.checkpoint_id.is_empty() { "unknown" } else { &restored.checkpoint_id };
    let count = restored.restored_files.len();
    let files = match count {
        0 => "(see checkpoint details)".into(),
        _ => restored.restored_files[..count.min(NOTED_FILES)].join(", "),
    };
    let more = if count > NOTED_FILES { format!(" (+{} more)", count - NOTED_FILES) } else { String::new() };
    let memory = if restored.memory_rewound == Some(true) {
        let message = restored.memory_message.as_deref().unwrap_or_default();
        js::trim(&format!("Working memory was rewound to this checkpoint. {message}")).to_string()
    } else {
        format!(
            "Memory was not rewound. Use builtin_workspace_checkpoint action=restore checkpoint_id={id} rewind_memory=true if you also want working memory to match this disk state."
        )
    };
    let description = restored.description.as_ref().filter(|text| !text.is_empty()).map(|text| format!(" ({text})")).unwrap_or_default();
    format!(
        "## Workspace restore\nThe workspace was restored to checkpoint {id}{description}.\nRestored files: {files}{more}\n{memory}\nDo not assume later edits still exist. Re-read files before editing."
    )
}

impl Controller {
    /// Keeps the files as the newest reply left them. Without it the reply has no Restore button. The next message can go at once.
    pub(super) fn ensure_checkpoint(self: &Arc<Self>) {
        let reply = self.store.read(|state| {
            let last = |role| state.chat.history.iter().rposition(|item| item.role == role);
            // Not one of a turn before, whose files are gone.
            let index = last(ChatRole::Assistant).filter(|index| Some(*index) > last(ChatRole::User) && !chrome::turn_is_active(state))?;
            state.chat.history.get(index).filter(|item| item.checkpoint_id.is_none()).map(|item| (index, item.clone()))
        });
        let Some((index, reply)) = reply else { return };
        self.run(|this| async move {
            let id = match this.find_checkpoint(&reply, index).await {
                Ok(Some(id)) => id,
                Ok(None) => return,
                Err(error) => return LOG.debug(format!("No checkpoint: {error:#}")),
            };
            let saves = this.store.update(|state| {
                let is_here = state.chat.history.by_id(&reply.id).map(|item| item.checkpoint_id = Some(id)).is_some();
                // Another turn saves the chat when it ends.
                is_here && !chrome::turn_is_active(state)
            });
            if saves {
                this.save_current_session(true).await;
            }
        });
    }

    async fn find_checkpoint(&self, reply: &HistoryItem, index: usize) -> Result<Option<String>> {
        let is_set = |id: &String| !id.is_empty();
        if let Some(id) = self.ask(GetCheckpointForMessage { message_id: reply.id.clone() }).await?.checkpoint_id.filter(is_set) {
            return Ok(Some(id));
        }
        let stable_id = format!("assistant-{index}-{}", reply.id);
        if let Some(id) = self.ask(GetCheckpointForStableId { stable_id: stable_id.clone() }).await?.filter(is_set) {
            return Ok(Some(id));
        }
        let context = ConversationContext {
            message_content: js::truncate(&reply.content, 500).into(),
            role: "assistant".into(),
            timestamp: clock::now_iso(),
            index: index as u32,
        };
        let request = CreateCheckpointForMessage {
            message_id: reply.id.clone(),
            description: Some(format!("Assistant response at index {index}")),
            stable_id: Some(stable_id),
            conversation_context: Some(context),
        };
        Ok(self.ask(request).await?.filter(is_set))
    }

    /// Brings the files back to a checkpoint. The host asks first, and tells when it is done.
    pub fn restore_checkpoint(&self, id: &str, rewind_memory: bool) {
        self.post(RestoreCheckpoint { checkpoint_id: id.into(), rewind_memory: Some(rewind_memory), cleanup_extra_files: None });
    }

    /// The files changed under the chat: the next message says so to the model.
    pub(super) fn checkpoint_restored(self: &Arc<Self>, restored: &CheckpointRestored) {
        if restored.checkpoint_id.is_empty() && restored.session_id.is_none() {
            return;
        }
        let reloads = self.store.update(|state| {
            let current = &state.chat.session_id;
            let session_id = restored.session_id.clone().filter(|id| !id.is_empty()).unwrap_or_else(|| current.clone());
            let reloads = !session_id.is_empty() && session_id == *current && !state.is_dedicated();
            state.chat.restore_notice = (!session_id.is_empty()).then(|| RestoreNotice { session_id: session_id.clone(), content: restore_notice(restored) });
            reloads.then_some(session_id)
        });
        // A turn that restored the files itself goes on in the chat as it is.
        if let Some(id) = reloads.filter(|_| !self.is_turn_running()) {
            self.run(|this| async move { this.load_session(&id, false).await });
        }
    }

    /// Counts a request, and returns its number.
    fn count_checkpoint_request(&self, counter: fn(&mut Work) -> &mut u64) -> u64 {
        let mut work = self.work();
        let counter = counter(&mut work.checkpoints);
        *counter += 1;
        *counter
    }

    fn is_newest_load(&self, load: u64) -> bool {
        self.work().checkpoints.load == load
    }

    /// Changes the graph, and compares what the change opened.
    fn change_graph<T>(self: &Arc<Self>, change: impl FnOnce(&mut State) -> T) -> T {
        let (result, compared) = self.store.update(|state| {
            let result = change(state);
            (result, state.checkpoints.graph.settle())
        });
        if let Some(key) = compared {
            self.run(|this| async move { this.compare_open_checkpoint(key).await });
        }
        result
    }

    /// Reads the checkpoints again, where they are shown.
    pub async fn load_checkpoints(self: &Arc<Self>) {
        if self.store.read(|state| state.route != Route::CheckpointGraph) {
            return;
        }
        let load = self.count_checkpoint_request(|work| &mut work.load);
        if let Err(error) = self.read_checkpoints(load).await {
            LOG.warn(format!("No checkpoints: {error:#}"));
            if self.is_newest_load(load) {
                self.change_graph(|state| {
                    (state.checkpoints.shell, state.checkpoints.count) = (Shell::Failed, 0);
                    state.checkpoints.graph.clear();
                    state.lay_out_checkpoints();
                });
            }
        }
    }

    async fn read_checkpoints(self: &Arc<Self>, load: u64) -> Result<()> {
        if !self.store.read(|state| state.checkpoints.graph.has_ui) {
            let saved = self.ask(GetCheckpointGraphUiState {}).await.unwrap_or_else(|error| {
                LOG.debug(format!("The graph shows as it is set up at first: {error:#}"));
                None
            });
            self.store.update(|state| {
                let graph = &mut state.checkpoints.graph;
                (graph.ui, graph.has_ui) = (saved.map(GraphUi::from_saved).unwrap_or_default(), true);
            });
        }
        let shell = self.ask(GetCheckpointGraphShell {}).await?;
        if !self.is_newest_load(load) {
            return Ok(());
        }
        let is_ready = Shell::from(&shell) == Shell::Ready;
        self.change_graph(|state| {
            let checkpoints = &mut state.checkpoints;
            (checkpoints.shell, checkpoints.count) = (Shell::from(&shell), shell.checkpoint_count as usize);
            checkpoints.set_folders(shell.workspace_folders, shell.active_workspace_path);
            if !is_ready {
                checkpoints.graph.clear();
                state.lay_out_checkpoints();
            }
        });
        if is_ready {
            let limit = self.store.read(|state| state.checkpoints.graph.asked_limit());
            let answer = self.ask(self.graph_request(limit)).await?;
            if !self.is_newest_load(load) {
                return Ok(());
            }
            let is_empty = answer.nodes.is_empty();
            self.change_graph(|state| {
                state.checkpoints.graph.set_answer(answer, limit, false);
                state.lay_out_checkpoints();
            });
            if !is_empty {
                let changed = self.ask(CheckpointWorkingTree {}).await.unwrap_or_else(|error| {
                    LOG.debug(format!("The changed files are not known: {error:#}"));
                    Vec::new()
                });
                if !self.is_newest_load(load) {
                    return Ok(());
                }
                self.change_graph(|state| {
                    let graph = state.checkpoints.graph.graph.with_changes(changed);
                    state.set_checkpoint_graph(graph);
                });
            }
        }
        match self.store.read(|state| state.checkpoints.tab) {
            Tab::Checkpoints => self.load_checkpoint_list(false).await,
            Tab::Timeline => self.load_checkpoint_timeline(false).await,
            _ => {}
        }
        Ok(())
    }

    fn graph_request(&self, limit: usize) -> CheckpointGraphGet {
        self.store.read(|state| {
            let filter = &state.checkpoints.graph.ui.filter;
            CheckpointGraphGet {
                limit: Some(limit),
                branch_ids: if let BranchFilter::Only(ids) = filter { Some(ids.clone()) } else { None },
                active_branch_only: (*filter == BranchFilter::Active).then_some(true),
            }
        })
    }

    /// Adds a page of older checkpoints to the graph.
    pub async fn load_more_checkpoints(self: &Arc<Self>) {
        let limit = self.store.read(|state| {
            let graph = &state.checkpoints.graph;
            graph.has_more.then(|| (graph.asked_limit() + PAGE).min(LIMIT)).filter(|limit| *limit > graph.asked_limit())
        });
        let Some(limit) = limit else { return };
        let load = {
            let mut work = self.work();
            if std::mem::replace(&mut work.checkpoints.loads_more, true) {
                return;
            }
            work.checkpoints.load
        };
        let answer = self.ask(self.graph_request(limit)).await;
        self.work().checkpoints.loads_more = false;
        if !self.is_newest_load(load) {
            return;
        }
        match answer {
            Ok(answer) => self.change_graph(|state| {
                state.checkpoints.graph.set_answer(answer, limit, true);
                state.lay_out_checkpoints();
            }),
            Err(error) => {
                LOG.warn(format!("No more checkpoints: {error:#}"));
                self.store.update(|state| state.checkpoints.graph.has_load_error = true);
            }
        }
    }

    /// The chat shows another session.
    pub(super) async fn chat_session_changed(self: &Arc<Self>, id: &str) {
        self.store.update_if(|state| id != std::mem::replace(&mut state.checkpoints.chat_session_id, id.into()));
        self.load_checkpoints().await;
    }

    pub fn set_checkpoint_tab(self: &Arc<Self>, tab: Tab) {
        self.store.update(|state| state.checkpoints.tab = tab);
        self.run(|this| async move {
            match tab {
                Tab::Graph => {}
                Tab::Checkpoints => this.load_checkpoint_list(false).await,
                Tab::Timeline => this.load_checkpoint_timeline(true).await,
                Tab::Analysis => this.load_checkpoint_analyses().await,
                Tab::Share => this.load_shared_bundles(true).await,
                Tab::Configuration => this.load_checkpoint_config().await,
                Tab::Dashboard => this.load_checkpoint_dashboard().await,
            }
        });
    }

    /// The checkpoints of another folder of the workspace.
    pub async fn set_checkpoint_folder(self: &Arc<Self>, path: &str) {
        if path.is_empty() || self.store.read(|state| state.checkpoints.active_folder.as_deref() == Some(path)) {
            return;
        }
        match self.ask(SetActiveCheckpointWorkspace { workspace_path: path.into() }).await {
            Ok(answer) if answer.success => {
                self.store.update(|state| (state.checkpoints.active_folder, state.checkpoints.graph.limit) = (Some(path.into()), None));
                self.load_checkpoints().await;
            }
            Ok(answer) => LOG.warn(format!("The folder stays: {}", answer.message.unwrap_or_default())),
            Err(error) => LOG.warn(format!("The folder stays: {error:#}")),
        }
    }

    /// A key anywhere in the checkpoint panel. `is_typing`: a text field has the keyboard. Returns whether the key is used.
    pub fn checkpoint_key_down(self: &Arc<Self>, press: KeyPress, is_typing: bool) -> bool {
        let tab = self.store.read(|state| state.checkpoints.tab);
        if tab == Tab::Graph {
            let result = self.change_graph(|state| state.checkpoints.graph.key_down(press, is_typing));
            match result {
                KeyResult::Ignored => {}
                KeyResult::Done => return true,
                KeyResult::Reload => {
                    self.run(|this| async move { this.load_checkpoints().await });
                    return true;
                }
                KeyResult::LoadHead => {
                    self.run(|this| async move { this.load_checkpoint_head().await });
                    return true;
                }
            }
        }
        if press.key == Key::Escape && self.store.update(|state| state.checkpoints.escape()) {
            return true;
        }
        if is_typing || self.store.read(|state| state.checkpoints.has_dialog()) {
            return false;
        }
        match tab {
            Tab::Checkpoints => match self.store.update(|state| state.checkpoints.list.key_down(press)) {
                ListKey::Ignored => false,
                ListKey::Done => true,
                ListKey::Search => {
                    self.store.update(|state| state.checkpoints.search_focus += 1);
                    true
                }
                ListKey::Restore(id) => {
                    self.run(|this| async move { this.open_restore_preview(&id, false).await });
                    true
                }
            },
            Tab::Timeline if press.key == Key::Char('/') && !press.meta => {
                self.store.update(|state| state.checkpoints.search_focus += 1);
                true
            }
            _ => false,
        }
    }
}

impl CheckpointsState {
    fn set_folders(&mut self, folders: Option<Vec<WorkspaceFolder>>, active: Option<String>) {
        let folders = folders.unwrap_or_default().into_iter().filter(|folder| !folder.path.is_empty());
        let named = |folder: WorkspaceFolder| WorkspaceFolder { name: if folder.name.is_empty() { folder.path.clone() } else { folder.name }, ..folder };
        self.folders = folders.map(named).collect();
        self.active_folder = active.filter(|path| !path.is_empty()).or(self.active_folder.take());
    }

    /// Closes what is on top. A restore that runs keeps its dialog.
    fn escape(&mut self) -> bool {
        if self.restore.is_some() || self.compare.is_some() {
            self.close_dialog();
            return true;
        }
        if std::mem::take(&mut self.list.asks_delete) || (self.tab == Tab::Timeline && self.timeline.escape(&mut self.pick)) {
            return true;
        }
        self.details.take().is_some()
    }

    fn has_dialog(&self) -> bool {
        self.restore.is_some() || self.compare.is_some() || self.details.is_some() || self.list.asks_delete
    }

    fn close_dialog(&mut self) {
        if self.restore.as_ref().is_none_or(|dialog| !dialog.is_restoring) {
            (self.restore, self.compare, self.pick) = (None, None, None);
        }
    }

    /// Shows at once that a checkpoint was pinned; the next load brings it again.
    fn set_pinned(&mut self, id: &str, is_pinned: bool) {
        Arc::make_mut(&mut self.graph.graph).set_pinned(id, is_pinned);
        let rows = |nodes: &mut Vec<Node>| nodes.iter_mut().filter(|node| node.id == id).for_each(|node| node.is_pinned = is_pinned);
        [&mut self.list.items, Arc::make_mut(&mut self.list.nodes)].into_iter().for_each(rows);
        [&mut self.timeline.own_nodes, Arc::make_mut(&mut self.timeline.nodes)].into_iter().for_each(rows);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notices() {
        let restored = |change: fn(&mut CheckpointRestored)| {
            let mut restored = CheckpointRestored { checkpoint_id: "cp-1".into(), restored_files: vec!["a.ts".into()], ..Default::default() };
            change(&mut restored);
            restore_notice(&restored)
        };
        let plain = restored(|it| it.description = Some("before edit".into()));
        assert!(
            plain.starts_with(
                "## Workspace restore\nThe workspace was restored to checkpoint cp-1 (before edit).\nRestored files: a.ts\nMemory was not rewound. "
            )
        );
        assert!(plain.contains("action=restore checkpoint_id=cp-1 rewind_memory=true"));
        let rewound = restored(|it| (it.memory_rewound, it.memory_message) = (Some(true), Some("Two notes went.".into())));
        assert!(rewound.contains("\nWorking memory was rewound to this checkpoint. Two notes went.\n"));
        assert!(restored(|it| it.restored_files.clear()).contains("Restored files: (see checkpoint details)\n"));
        let many = restored(|it| it.restored_files = (0..23).map(|file| format!("{file}.ts")).collect());
        assert!(many.contains(", 19.ts (+3 more)\n"));
    }
}
