// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The dialogs of the checkpoint panel: restoring with a preview, comparing, and the details of one checkpoint.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use knox_types::protocol::host::*;
use knox_util::js;

use super::super::{Controller, LOG, Timer, message};
use crate::checkpoints::details::{CompareTarget, Details, DetailsDialog, DetailsTab, saved_tree_width, tree_width};
use crate::checkpoints::diff::CheckpointDiff;
use crate::checkpoints::diff_view::{DiffLook, DiffPlace, DiffView, compare_lines};
use crate::checkpoints::restore::{CompareDialog, RestoreDialog, failure};
use crate::host::Scope;
use crate::text::Text;

/// The buttons say that they restore for a moment longer.
const RESTORED_DELAY: Duration = Duration::from_millis(1500);
pub(super) const COPIED_DELAY: Duration = Duration::from_secs(3);
const TREE_OPEN_KEY: &str = "knox.gui.checkpointFileTreeExpanded";
const TREE_WIDTH_KEY: &str = "knox.gui.checkpointFileTreeWidth";

impl Controller {
    /// Shows what a restore would change. Nothing is restored before the user confirms it there (KN-375).
    pub async fn open_restore_preview(self: &Arc<Self>, id: &str, rewinds_memory: bool) {
        let dialog = self.count_checkpoint_request(|work| &mut work.dialog);
        let is_restoring = self.store.update(|state| {
            let checkpoints = &mut state.checkpoints;
            if checkpoints.restore.as_ref().is_some_and(|dialog| dialog.is_restoring) {
                return true;
            }
            let description = checkpoints.node(id).map(|node| node.description.clone()).unwrap_or_default();
            (checkpoints.restore, checkpoints.compare) = (Some(RestoreDialog::new(id, description, rewinds_memory)), None);
            false
        });
        if is_restoring {
            return;
        }
        let answer = self.ask(PreviewRestore { checkpoint_id: id.into() }).await;
        if self.work().checkpoints.dialog != dialog {
            return;
        }
        let failed = Text::key("restorePreviewFailed");
        self.store.update(|state| {
            let Some(dialog) = &mut state.checkpoints.restore else { return };
            match answer {
                Ok(PreviewedRestore { success: true, preview: Some(preview), .. }) => dialog.show(preview.into()),
                Ok(answer) => dialog.fail(answer.message.filter(|message| !js::trim(message).is_empty()).map_or(failed, Text::Plain)),
                Err(error) => {
                    LOG.warn(format!("No preview of the restore: {error:#}"));
                    dialog.fail(failed);
                }
            }
        });
    }

    fn change_restore(&self, change: impl FnOnce(&mut RestoreDialog)) {
        self.store.update(|state| state.checkpoints.restore.as_mut().map(change));
    }

    pub fn select_restored_file(&self, path: &str, is_selected: bool) {
        self.change_restore(|dialog| dialog.select(path, is_selected));
    }

    pub fn select_all_restored_files(&self, is_selected: bool) {
        self.change_restore(|dialog| dialog.select_all(is_selected));
    }

    /// "Restore all" also removes files that the checkpoint does not have.
    pub fn set_restore_removes_extras(&self, removes_extras: bool) {
        self.change_restore(|dialog| dialog.removes_extras = removes_extras);
    }

    pub fn set_restore_rewinds_memory(&self, rewinds_memory: bool) {
        self.change_restore(|dialog| dialog.rewinds_memory = rewinds_memory);
    }

    /// Closes the preview or the comparison. A restore that runs keeps its dialog.
    pub fn close_checkpoint_dialog(&self) {
        self.store.update(|state| state.checkpoints.close_dialog());
    }

    pub async fn restore_selected_files(self: &Arc<Self>) {
        let request = self.store.read(|state| {
            let dialog = state.checkpoints.restore.as_ref().filter(|dialog| dialog.can_restore_selected())?;
            Some(RestoreCheckpointFiles { checkpoint_id: dialog.id.clone(), relative_paths: dialog.paths() })
        });
        if let Some(request) = request.filter(|request| !request.relative_paths.is_empty()) {
            let answer = self.ask(request);
            self.finish_restore(async { answer.await.map(|answer| (!answer.success).then(|| failure(None, &answer.failed_files))) }).await;
        }
    }

    pub async fn restore_all_files(self: &Arc<Self>) {
        let request = self.store.read(|state| {
            let dialog = state.checkpoints.restore.as_ref().filter(|dialog| dialog.can_restore_all())?;
            Some(RestoreCheckpoint {
                checkpoint_id: dialog.id.clone(),
                rewind_memory: Some(dialog.rewinds_memory),
                cleanup_extra_files: Some(dialog.cleans_up()),
            })
        });
        if let Some(request) = request {
            let answer = self.ask(request);
            self.finish_restore(async { answer.await.map(|answer| (!answer.success).then(|| failure(answer.message.as_deref(), &[]))) }).await;
        }
    }

    /// Waits for a restore. The dialog closes when it worked, and else says why it did not.
    async fn finish_restore(self: &Arc<Self>, restore: impl Future<Output = Result<Option<Text>>>) {
        self.stop_timer(Timer::CheckpointRestored);
        self.store.update(|state| {
            let checkpoints = &mut state.checkpoints;
            checkpoints.restoring = checkpoints.restore.as_ref().map(|dialog| dialog.id.clone());
            if let Some(dialog) = &mut checkpoints.restore {
                (dialog.is_restoring, dialog.error) = (true, None);
            }
        });
        let error = restore.await.unwrap_or_else(|error| {
            LOG.warn(format!("The checkpoint was not restored: {error:#}"));
            Some(failure(Some(&message(&error)), &[]))
        });
        let is_restored = error.is_none();
        self.store.update(|state| {
            let checkpoints = &mut state.checkpoints;
            if is_restored {
                (checkpoints.restore, checkpoints.pick) = (None, None);
            } else if let Some(dialog) = &mut checkpoints.restore {
                dialog.error = error;
            }
        });
        self.after(Timer::CheckpointRestored, RESTORED_DELAY, |this| async move {
            this.store.update(|state| {
                state.checkpoints.restoring = None;
                if let Some(dialog) = &mut state.checkpoints.restore {
                    dialog.is_restoring = false;
                }
            });
        });
        if is_restored {
            self.load_checkpoints().await;
        }
    }

    /// Compares the files, not on the threads that answer requests.
    async fn view_diff(&self, diff: impl FnOnce() -> CheckpointDiff + Send + 'static, is_with_workspace: bool) -> Option<DiffView> {
        let look = self.store.read(|state| state.checkpoints.diff_look);
        let view = self.runtime.spawn_blocking(move || DiffView::new(diff(), is_with_workspace, look)).await;
        view.map_err(|error| LOG.error(format!("The files were not compared: {error}"))).ok()
    }

    /// Shows or hides what the restore would change, line by line.
    pub async fn toggle_restore_diff(self: &Arc<Self>) {
        let id = self.store.update(|state| {
            let dialog = state.checkpoints.restore.as_mut()?;
            if std::mem::take(&mut dialog.shows_diff) { None } else { Some(dialog.id.clone()) }
        });
        let Some(id) = id else { return };
        let dialog = self.work().checkpoints.dialog;
        let request = ComputeCheckpointDiff { checkpoint_id: id, compare_to_checkpoint_id: None, compare_to_workspace: Some(true) };
        let view = match self.ask(request).await {
            Ok(ComputedDiff { diff: Some(diff), .. }) => self.view_diff(|| diff.into(), true).await,
            Ok(_) => None,
            Err(error) => {
                LOG.warn(format!("The checkpoint was not compared: {error:#}"));
                None
            }
        };
        if self.work().checkpoints.dialog == dialog {
            self.change_restore(|dialog| (dialog.shows_diff, dialog.diff) = (view.is_some(), view));
        }
    }

    /// Chooses the first checkpoint of a comparison, or compares it with this one.
    pub async fn compare_checkpoint(self: &Arc<Self>, id: &str) {
        let first = self.store.update(|state| {
            let pick = &mut state.checkpoints.pick;
            if pick.as_deref().is_none_or(|pick| pick == id) {
                *pick = Some(id.into());
                return None;
            }
            pick.take()
        });
        if let Some(first) = first {
            self.open_compare_dialog([first, id.into()]).await;
        }
    }

    pub fn cancel_compare(&self) {
        self.store.update(|state| state.checkpoints.pick = None);
    }

    /// Shows what changed from the first checkpoint to the second.
    pub(super) async fn open_compare_dialog(self: &Arc<Self>, ids: [String; 2]) {
        let dialog = self.count_checkpoint_request(|work| &mut work.dialog);
        let [old, new] = ids.clone();
        self.store.update(|state| {
            let checkpoints = &mut state.checkpoints;
            let names = ids.map(|id| checkpoints.name(&id));
            checkpoints.compare = Some(CompareDialog { names, is_loading: true, ..CompareDialog::default() });
            (checkpoints.restore, checkpoints.pick) = (None, None);
        });
        let request = ComputeCheckpointDiff { checkpoint_id: new, compare_to_checkpoint_id: Some(old), compare_to_workspace: None };
        let result = match self.ask(request).await {
            Ok(ComputedDiff { success: true, diff: Some(diff) }) if diff.old_checkpoint.is_none() => Err("noPreviousCheckpoint"),
            Ok(ComputedDiff { success: true, diff: Some(diff) }) => self.view_diff(|| diff.into(), false).await.ok_or("failedToCompareCheckpoints"),
            Ok(_) => Err("failedToCompareCheckpoints"),
            Err(error) => {
                LOG.warn(format!("The checkpoints were not compared: {error:#}"));
                Err("failedToCompareCheckpoints")
            }
        };
        if self.work().checkpoints.dialog != dialog {
            return;
        }
        self.store.update(|state| {
            let Some(dialog) = &mut state.checkpoints.compare else { return };
            dialog.is_loading = false;
            match result {
                Ok(view) => dialog.diff = Some(view),
                Err(key) => dialog.error_key = Some(key),
            }
        });
    }

    /// Opens the details of a checkpoint. While others load, this waits for them.
    pub async fn open_checkpoint_details(self: &Arc<Self>, id: &str) {
        let (is_open, width) = (self.host.stored(Scope::Profile, TREE_OPEN_KEY), self.host.stored(Scope::Profile, TREE_WIDTH_KEY));
        let is_loading = self.store.update(|state| {
            let checkpoints = &mut state.checkpoints;
            if checkpoints.details.as_ref().is_some_and(|dialog| dialog.details.is_none()) {
                return true;
            }
            checkpoints.details = Some(DetailsDialog::new(id));
            checkpoints.file_tree.is_open = is_open.is_none_or(|is_open| is_open == "true");
            checkpoints.file_tree.width = saved_tree_width(width);
            false
        });
        if is_loading {
            return;
        }
        let request = self.count_checkpoint_request(|work| &mut work.details);
        let answer = self.ask(GetCheckpointDetails { checkpoint_id: id.into() }).await;
        if self.work().checkpoints.details != request {
            return;
        }
        let details = match answer {
            Ok(CheckpointDetails { success: true, details }) => details,
            Ok(_) => None,
            Err(error) => {
                LOG.warn(format!("No details of the checkpoint: {error:#}"));
                None
            }
        };
        let is_shown = self.store.update(|state| {
            let dialog = &mut state.checkpoints.details;
            match details {
                Some(details) => dialog.as_mut().map(|dialog| dialog.show(details.into())).is_some(),
                None => {
                    *dialog = None;
                    false
                }
            }
        });
        if is_shown {
            self.compare_details(CompareTarget::Previous).await;
        }
    }

    pub fn close_checkpoint_details(&self) {
        self.count_checkpoint_request(|work| &mut work.details);
        self.store.update(|state| state.checkpoints.details = None);
    }

    fn change_details(&self, change: impl FnOnce(&mut DetailsDialog)) {
        self.store.update(|state| state.checkpoints.details.as_mut().map(change));
    }

    pub fn set_details_tab(&self, tab: DetailsTab) {
        self.change_details(|dialog| {
            if dialog.is_enabled(tab) {
                dialog.tab = tab;
            }
        });
    }

    /// A row of the file tree was clicked: an entry of [`Details::tree`].
    pub fn click_details_entry(&self, entry: usize) {
        self.change_details(|dialog| dialog.click(entry));
    }

    pub fn toggle_details_wrap(&self) {
        self.change_details(|dialog| dialog.wraps = !dialog.wraps);
    }

    pub fn copy_details_file(self: &Arc<Self>) {
        let text = self.store.update(|state| {
            let dialog = state.checkpoints.details.as_mut()?;
            let text = dialog.file().filter(|file| !file.is_binary())?.text.clone();
            dialog.is_copied = true;
            Some(text)
        });
        if let Some(text) = text {
            self.host.copy_text(&text);
            self.after(Timer::CheckpointCopied, COPIED_DELAY, |this| async move { this.change_details(|dialog| dialog.is_copied = false) });
        }
    }

    pub fn toggle_checkpoint_file_tree(&self) {
        let is_open = self.store.update(|state| {
            let tree = &mut state.checkpoints.file_tree;
            tree.is_open = !tree.is_open;
            tree.is_open
        });
        self.host.store(Scope::Profile, TREE_OPEN_KEY, Some(if is_open { "true" } else { "false" }));
    }

    /// While the user drags the edge of the tree. [`Self::save_checkpoint_file_tree`] ends it.
    pub fn resize_checkpoint_file_tree(&self, width: f64, dialog_width: f64) {
        self.store.update(|state| state.checkpoints.file_tree.width = tree_width(width, dialog_width));
    }

    pub fn save_checkpoint_file_tree(&self) {
        let width = self.store.read(|state| state.checkpoints.file_tree.width);
        self.host.store(Scope::Profile, TREE_WIDTH_KEY, Some(&js::number_to_string(width)));
    }

    /// Restores the selected file of the details alone. The host says when it does not work.
    pub async fn restore_details_file(self: &Arc<Self>) {
        let request = self.store.update(|state| {
            let dialog = state.checkpoints.details.as_mut().filter(|dialog| dialog.restoring.is_none())?;
            let path = dialog.file()?.path.clone();
            dialog.restoring = Some(path.clone());
            Some(RestoreCheckpointFiles { checkpoint_id: dialog.id.clone(), relative_paths: vec![path] })
        });
        let Some(request) = request else { return };
        if let Err(error) = self.ask(request).await {
            LOG.warn(format!("The file was not restored: {error:#}"));
        }
        self.after(Timer::CheckpointFileRestored, RESTORED_DELAY, |this| async move { this.change_details(|dialog| dialog.restoring = None) });
    }

    /// Compares the checkpoint of the details. A host that cannot rebuild both sides has the files of the one before (K-12).
    pub async fn compare_details(self: &Arc<Self>, target: CompareTarget) {
        let shown = self.store.update(|state| {
            let dialog = state.checkpoints.details.as_mut()?;
            (dialog.target, dialog.is_diff_loading, dialog.diff) = (target.clone(), true, None);
            Some((dialog.id.clone(), dialog.details.clone()?))
        });
        let Some((id, details)) = shown else { return };
        let count = self.count_checkpoint_request(|work| &mut work.details_diff);
        let is_with_workspace = target == CompareTarget::Workspace;
        let request = ComputeCheckpointDiff {
            checkpoint_id: id.clone(),
            compare_to_workspace: is_with_workspace.then_some(true),
            compare_to_checkpoint_id: if let CompareTarget::Checkpoint(other) = target { Some(other) } else { None },
        };
        let view = match self.ask(request).await {
            Ok(ComputedDiff { success: true, diff: Some(diff) }) if diff.old_checkpoint.is_none() => None,
            Ok(ComputedDiff { success: true, diff: Some(diff) }) => self.view_diff(|| diff.into(), is_with_workspace).await,
            answer => {
                if let Err(error) = answer {
                    LOG.warn(format!("The checkpoint was not compared: {error:#}"));
                }
                if is_with_workspace { None } else { self.compare_with_previous_files(id, details).await }
            }
        };
        if self.work().checkpoints.details_diff == count {
            self.change_details(|dialog| (dialog.is_diff_loading, dialog.diff) = (false, view));
        }
    }

    async fn compare_with_previous_files(&self, id: String, details: Arc<Details>) -> Option<DiffView> {
        match self.ask(GetPreviousCheckpoint { checkpoint_id: id }).await {
            Ok(CheckpointDetails { success: true, details: Some(previous) }) => self.view_diff(move || details.diff_from(&previous.into()), false).await,
            Ok(_) => None,
            Err(error) => {
                LOG.debug(format!("No checkpoint before: {error:#}"));
                None
            }
        }
    }

    /// Another file of a diff was selected. Its lines are compared first.
    pub async fn select_diff_file(self: &Arc<Self>, place: DiffPlace, file: usize) {
        let diff = self.store.update(|state| {
            let view = state.checkpoints.diff(place)?;
            view.select(file);
            view.shown().is_none().then(|| view.diff.clone())
        });
        let Some(diff) = diff else { return };
        let own = diff.clone();
        match self.runtime.spawn_blocking(move || compare_lines(&own, file)).await {
            Ok(Some(lines)) => self.store.update(|state| {
                let look = state.checkpoints.diff_look;
                // The dialog may show another diff, or another file, by now.
                if let Some(view) = state.checkpoints.diff(place).filter(|view| Arc::ptr_eq(&view.diff, &diff) && view.is_selected(file)) {
                    view.show(file, lines, look);
                }
            }),
            Ok(None) => {}
            Err(error) => LOG.error(format!("The lines were not compared: {error}")),
        }
    }

    pub fn toggle_diff_folder(&self, place: DiffPlace, path: &str) {
        self.store.update(|state| state.checkpoints.diff(place).map(|view| view.toggle_folder(path)));
    }

    /// Shows unchanged lines: `start` is that of the [`crate::checkpoints::diff::DiffRow::Gap`].
    pub fn open_diff_gap(&self, place: DiffPlace, start: usize) {
        self.store.update(|state| {
            let look = state.checkpoints.diff_look;
            state.checkpoints.diff(place).map(|view| view.open_gap(start, look))
        });
    }

    /// How diffs show, in every dialog.
    pub fn set_diff_look(&self, look: DiffLook) {
        self.store.update(|state| {
            let checkpoints = &mut state.checkpoints;
            let changes_rows = std::mem::replace(&mut checkpoints.diff_look, look).is_unified != look.is_unified;
            for place in [DiffPlace::Restore, DiffPlace::Compare, DiffPlace::Details].into_iter().filter(|_| changes_rows) {
                if let Some(view) = checkpoints.diff(place) {
                    view.lay_out(look);
                }
            }
        });
    }
}
