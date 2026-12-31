// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The other pages of the checkpoint panel: the list, the timeline, analysis, sharing, the settings and the dashboard.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use anyhow::bail;
use knox_types::protocol::host::*;
use knox_util::js;

use super::super::{Controller, LOG, Timer, message};
use super::dialogs::COPIED_DELAY;
use crate::checkpoints::analysis::{Analysis, Choice, LIMIT as ANALYSIS_LIMIT};
use crate::checkpoints::config::{ConfigStatus, Field, Switch};
use crate::checkpoints::dashboard::{Dashboard, DashboardTab, HISTORY_DAYS};
use crate::checkpoints::details::CatalogEntry;
use crate::checkpoints::graph::{Branch, LIMIT};
use crate::checkpoints::list::{ListView, PAGE, older_first};
use crate::checkpoints::timeline::{BranchForm, TimelineView};
use crate::checkpoints::{Kind, Node};

/// The host searches when the user stops to type. What is here already is searched at once.
const SEARCH_DELAY: Duration = Duration::from_millis(250);
const STATUS_DELAY: Duration = Duration::from_secs(3);
const SHARED_LIMIT: usize = 100;

impl Controller {
    /// Reads the first page of the list again, or adds one when `is_more`.
    pub async fn load_checkpoint_list(self: &Arc<Self>, is_more: bool) {
        let request = self.store.update(|state| {
            let session = Some(state.checkpoint_session().to_string()).filter(|id| !id.is_empty());
            let list = &mut state.checkpoints.list;
            if is_more && (list.is_loading_more || !list.has_more) {
                return None;
            }
            *(if is_more { &mut list.is_loading_more } else { &mut list.is_loading }) = true;
            Some(ListCheckpoints {
                query: Some(js::trim(&list.query).to_string()).filter(|query| !query.is_empty()),
                offset: Some(if is_more { list.items.len() } else { 0 }),
                limit: Some(PAGE),
                session_id: session.filter(|_| !list.shows_all_sessions),
                this_session_only: Some(!list.shows_all_sessions),
            })
        });
        let Some(request) = request else { return };
        let count = self.count_checkpoint_request(|work| &mut work.list);
        let answer = self.ask(request).await;
        if self.work().checkpoints.list != count {
            // The list was asked for again. That answer sets the flags.
            return;
        }
        self.store.update(|state| {
            let checkpoints = &mut state.checkpoints;
            (checkpoints.list.is_loading, checkpoints.list.is_loading_more) = (false, false);
            let page = match answer {
                Ok(page) => page,
                Err(error) => return LOG.warn(format!("The checkpoints were not listed: {error:#}")),
            };
            let rows = page.checkpoints.into_iter().map(Node::from);
            if is_more {
                let known: HashSet<String> = checkpoints.list.items.iter().map(|node| node.id.clone()).collect();
                checkpoints.list.items.extend(rows.filter(|node| !known.contains(&node.id)));
            } else {
                checkpoints.list.items = rows.collect();
                checkpoints.catalog = page.compare_catalog.into_iter().filter(|entry| !entry.id.is_empty()).map(CatalogEntry::from).collect();
            }
            (checkpoints.list.total, checkpoints.list.has_more) = (page.total as usize, page.has_more);
            let folders = page.workspace_folders.filter(|folders| !folders.is_empty()).unwrap_or_else(|| checkpoints.folders.clone());
            checkpoints.set_folders(Some(folders), page.active_workspace_path);
            state.lay_out_checkpoints();
        });
    }

    pub fn search_checkpoints(self: &Arc<Self>, query: &str) {
        self.store.update(|state| {
            state.checkpoints.list.query = query.into();
            state.filter_checkpoints();
        });
        self.after(Timer::CheckpointSearch, SEARCH_DELAY, |this| async move { this.load_checkpoint_list(false).await });
    }

    /// Lists the checkpoints of the open session alone, or all of them.
    pub async fn toggle_this_session(self: &Arc<Self>) {
        self.store.update(|state| {
            state.checkpoints.list.shows_all_sessions = !state.checkpoints.list.shows_all_sessions;
            state.filter_checkpoints();
        });
        self.load_checkpoint_list(false).await;
    }

    fn change_checkpoint_list(&self, change: impl FnOnce(&mut ListView)) {
        self.store.update(|state| change(&mut state.checkpoints.list));
    }

    /// A card, or its box, was clicked.
    pub fn click_checkpoint(&self, id: &str, shift: bool) {
        self.store.update(|state| {
            if !state.checkpoints.list.click(id, shift) {
                state.checkpoints.selected = Some(id.into());
            }
        });
    }

    pub fn set_selecting_checkpoints(&self, is_selecting: bool) {
        self.change_checkpoint_list(|list| list.set_selecting(is_selecting));
    }

    pub fn select_all_checkpoints(&self) {
        self.change_checkpoint_list(ListView::select_all);
    }

    pub fn clear_selected_checkpoints(&self) {
        self.change_checkpoint_list(|list| list.selected.clear());
    }

    /// Asks before the selected checkpoints are deleted, or before `id` alone is.
    pub fn ask_delete_checkpoints(&self, id: Option<&str>) {
        self.change_checkpoint_list(|list| match id {
            Some(id) => list.ask_delete(id),
            None => list.asks_delete = list.selected_count() > 0,
        });
    }

    pub fn cancel_delete_checkpoints(&self) {
        self.change_checkpoint_list(|list| list.asks_delete = false);
    }

    pub async fn confirm_delete_checkpoints(self: &Arc<Self>) {
        let ids = self.store.update(|state| if state.checkpoints.list.asks_delete { state.checkpoints.list.take_deleted() } else { Vec::new() });
        self.delete_checkpoints(ids).await;
    }

    /// Compares the two selected checkpoints, the older one on the left.
    pub async fn compare_selected_checkpoints(self: &Arc<Self>) {
        let ids = self.store.read(|state| {
            let checkpoints = &state.checkpoints;
            let time = |id: &String| {
                let known = checkpoints.catalog.iter().find(|entry| entry.id == *id).map(|entry| entry.time);
                known.or_else(|| checkpoints.node(id).map(|node| node.time)).flatten()
            };
            let [left, right] = <[&String; 2]>::try_from(checkpoints.list.selected.iter().collect::<Vec<_>>()).ok()?;
            Some(older_first([left, right].map(|id| (id.clone(), time(id)))))
        });
        if let Some(ids) = ids {
            self.open_compare_dialog(ids).await;
        }
    }

    pub fn copy_checkpoint_id(self: &Arc<Self>, id: &str) {
        self.host.copy_text(id);
        self.change_checkpoint_list(|list| list.copied = Some(id.into()));
        self.after(Timer::CheckpointCopied, COPIED_DELAY, |this| async move { this.change_checkpoint_list(|list| list.copied = None) });
    }

    /// Without an answer the timeline shows what the graph has.
    pub(super) async fn load_checkpoint_timeline(self: &Arc<Self>, shows_loading: bool) {
        if shows_loading {
            self.store.update(|state| state.checkpoints.timeline.is_loading = true);
        }
        let answer = self.ask(GetCheckpointTimeline { limit: Some(LIMIT) }).await.unwrap_or_else(|error| {
            LOG.warn(format!("No timeline: {error:#}"));
            CheckpointTimeline::default()
        });
        self.store.update(|state| {
            let timeline = &mut state.checkpoints.timeline;
            timeline.is_loading = false;
            timeline.own_nodes = answer.checkpoints.into_iter().map(Node::from).collect();
            timeline.own_branches = answer.branches.into_iter().map(Branch::from).collect();
            state.lay_out_checkpoints();
        });
    }

    fn change_timeline(&self, change: impl FnOnce(&mut TimelineView)) {
        self.store.update(|state| change(&mut state.checkpoints.timeline));
    }

    pub fn search_timeline(&self, query: &str) {
        self.change_timeline(|timeline| {
            timeline.query = query.into();
            timeline.filter();
        });
    }

    pub fn filter_timeline(&self, kind: Option<Kind>) {
        self.change_timeline(|timeline| {
            timeline.kind = kind;
            timeline.filter();
        });
    }

    pub fn toggle_timeline_branches(&self) {
        self.change_timeline(|timeline| timeline.shows_branches = !timeline.shows_branches);
    }

    pub fn toggle_timeline_item(&self, id: &str) {
        self.change_timeline(|timeline| timeline.toggle(id));
    }

    pub fn select_checkpoint(&self, id: &str) {
        self.store.update(|state| state.checkpoints.selected = Some(id.into()));
    }

    /// Asks before a checkpoint of the timeline is deleted. `None` closes the question.
    pub fn ask_delete_in_timeline(&self, id: Option<&str>) {
        self.change_timeline(|timeline| timeline.deleting = id.map(String::from));
    }

    pub async fn confirm_delete_in_timeline(self: &Arc<Self>) {
        let id = self.store.update(|state| state.checkpoints.timeline.deleting.take());
        self.delete_checkpoints(id.into_iter().collect()).await;
    }

    /// Asks for the name of a branch from this checkpoint. `None` closes the dialog.
    pub fn ask_timeline_branch(&self, base: Option<&str>) {
        self.change_timeline(|timeline| timeline.branching = base.map(|base| BranchForm { base: base.into(), name: String::new() }));
    }

    pub fn set_timeline_branch_name(&self, name: &str) {
        self.change_timeline(|timeline| timeline.branching.iter_mut().for_each(|form| form.name = name.into()));
    }

    pub async fn create_timeline_branch(self: &Arc<Self>) {
        if let Some((name, base)) = self.store.update(|state| state.checkpoints.timeline.take_branch()) {
            self.create_checkpoint_branch(name, base).await;
        }
    }

    /// Offers the newest checkpoints, and analyses one of them.
    pub(super) async fn load_checkpoint_analyses(self: &Arc<Self>) {
        self.store.update(|state| state.checkpoints.analysis.is_loading = true);
        let request = ListCheckpoints { limit: Some(ANALYSIS_LIMIT), this_session_only: Some(false), query: None, offset: None, session_id: None };
        let (listed, groups) = futures::join!(self.ask(request), self.ask(SuggestCheckpointGroups { limit: Some(ANALYSIS_LIMIT) }));
        let groups = groups.unwrap_or_else(|error| {
            LOG.debug(format!("No groups of checkpoints: {error:#}"));
            SuggestedGroups::default()
        });
        let id = self.store.update(|state| {
            let choices = match listed {
                Ok(page) => {
                    page.compare_catalog.into_iter().map(|entry| Choice::new(entry.id, entry.description)).filter(|choice| !choice.id.is_empty()).collect()
                }
                Err(error) => {
                    LOG.warn(format!("The checkpoints were not listed: {error:#}"));
                    state.checkpoints.graph.graph.checkpoints().iter().map(Choice::from).collect()
                }
            };
            let analysis = &mut state.checkpoints.analysis;
            analysis.is_loading = false;
            analysis.set_groups(groups.groups);
            analysis.set_choices(choices)
        });
        self.analyze_checkpoint(id).await;
    }

    async fn analyze_checkpoint(&self, id: Option<String>) {
        let count = self.count_checkpoint_request(|work| &mut work.analysis);
        self.store.update(|state| {
            let analysis = &mut state.checkpoints.analysis;
            (analysis.is_pending, analysis.analysis, analysis.selected) = (id.is_some(), None, id.clone());
        });
        let Some(id) = id else { return };
        let answer = self.ask(AnalyzeCheckpoint { checkpoint_id: id }).await.unwrap_or_else(|error| {
            LOG.warn(format!("The checkpoint was not analysed: {error:#}"));
            AnalyzedCheckpoint::default()
        });
        if self.work().checkpoints.analysis == count {
            self.store.update(|state| {
                let analysis = answer.analysis.filter(|_| answer.success).map(|analysis| Arc::new(Analysis::from(analysis)));
                (state.checkpoints.analysis.is_pending, state.checkpoints.analysis.analysis) = (false, analysis);
            });
        }
    }

    pub async fn choose_analyzed_checkpoint(&self, id: &str) {
        self.store.update(|state| state.checkpoints.analysis.close_group());
        self.analyze_checkpoint(Some(id.into())).await;
    }

    /// Opens or closes a group. The analysis of one of its checkpoints shows in it.
    pub async fn toggle_analysis_group(&self, group: usize) {
        if let Some(id) = self.store.update(|state| state.checkpoints.analysis.toggle(group)) {
            self.analyze_checkpoint(Some(id)).await;
        }
    }

    pub(super) async fn load_shared_bundles(&self, shows_loading: bool) {
        if shows_loading {
            self.store.update(|state| state.checkpoints.share.is_loading = true);
        }
        let answer = self.ask(GetSharedCheckpointBundles { limit: Some(SHARED_LIMIT) }).await.unwrap_or_else(|error| {
            LOG.warn(format!("No shared checkpoints: {error:#}"));
            SharedBundles::default()
        });
        let (bundles, audit) = if answer.success { (answer.bundles, answer.audit_records) } else { Default::default() };
        self.store.update(|state| {
            let share = &mut state.checkpoints.share;
            share.is_loading = false;
            share.bundles = bundles.into_iter().map(Into::into).collect();
            share.audit = audit.into_iter().map(Into::into).collect();
        });
    }

    /// The host asks where to save the bundle.
    pub async fn share_checkpoints(&self) {
        match self.ask(ShareCheckpoints { checkpoint_ids: None, description: None, file_path: None }).await {
            Ok(answer) if answer.success => self.load_shared_bundles(false).await,
            Ok(_) => {}
            Err(error) => LOG.warn(format!("The checkpoints were not shared: {error:#}")),
        }
    }

    pub async fn import_shared_bundle(self: &Arc<Self>, path: &str) {
        match self.ask(ImportSharedBundle { file_path: path.into(), merge: None, remap_ids: None }).await {
            Ok(answer) if answer.success => {
                self.load_shared_bundles(false).await;
                self.load_checkpoints().await;
            }
            Ok(_) => {}
            Err(error) => LOG.warn(format!("The checkpoints were not imported: {error:#}")),
        }
    }

    pub fn reveal_shared_bundle(&self, path: &str) {
        self.post(RevealSharedBundle { file_path: path.into() });
    }

    pub fn show_share_audit(&self, shows_audit: bool) {
        self.store.update(|state| state.checkpoints.share.shows_audit = shows_audit);
    }

    pub fn toggle_audit_row(&self, id: &str) {
        self.store.update(|state| state.checkpoints.share.toggle(id));
    }

    pub(super) async fn load_checkpoint_config(&self) {
        self.store.update(|state| state.checkpoints.config.is_busy = true);
        let answer = self.ask(GetCheckpointConfig {}).await;
        self.store.update(|state| {
            let form = &mut state.checkpoints.config;
            form.is_busy = false;
            match answer {
                Ok(CheckpointConfigResponse { config: Some(config), .. }) => form.show(config, None),
                Ok(_) => form.show(CheckpointConfig::default(), Some(ConfigStatus::Defaults)),
                Err(error) => {
                    LOG.warn(format!("The settings of the checkpoints cannot be read: {error:#}"));
                    form.show(CheckpointConfig::default(), Some(ConfigStatus::Defaults));
                }
            }
        });
    }

    pub fn type_checkpoint_setting(&self, field: Field, text: &str) {
        self.store.update(|state| state.checkpoints.config.set_text(field, text));
    }

    pub fn leave_checkpoint_setting(&self, field: Field) {
        self.store.update(|state| state.checkpoints.config.blur(field));
    }

    pub fn toggle_checkpoint_setting(&self, switch: Switch) {
        self.store.update_if(|state| {
            let form = &mut state.checkpoints.config;
            if !form.is_busy {
                form.toggle(switch);
            }
            !form.is_busy
        });
    }

    /// How often old checkpoints are removed, in hours.
    pub fn set_cleanup_interval(&self, hours: i64) {
        self.store.update(|state| state.checkpoints.config.draft.cleanup_interval_hours = hours);
    }

    /// Fills the form with the values of a new installation. Saving is another step.
    pub fn reset_checkpoint_config(&self) {
        self.store.update(|state| state.checkpoints.config.set_draft(CheckpointConfig::default(), Some(ConfigStatus::Reset)));
    }

    pub fn cancel_checkpoint_config(&self) {
        self.store.update(|state| {
            let form = &mut state.checkpoints.config;
            form.set_draft(form.saved.clone(), None);
        });
    }

    pub async fn save_checkpoint_config(self: &Arc<Self>) {
        let config = self.store.update(|state| {
            let form = &mut state.checkpoints.config;
            if form.has_errors() {
                form.status = Some(ConfigStatus::Invalid);
                return None;
            }
            (form.is_busy, form.status) = (true, None);
            Some(form.draft.clone())
        });
        let Some(config) = config else { return };
        let answer = self.ask(SaveCheckpointConfig { config: config.clone() }).await;
        let saved = answer.and_then(|answer| if answer.status == "error" { bail!("") } else { Ok(()) });
        let is_saved = saved.is_ok();
        self.store.update(|state| {
            let form = &mut state.checkpoints.config;
            form.is_busy = false;
            match saved {
                Ok(()) => form.show(config, Some(ConfigStatus::Saved)),
                Err(error) => form.status = Some(ConfigStatus::Failed(Some(message(&error)).filter(|text| !text.is_empty()))),
            }
        });
        if is_saved {
            self.after(Timer::CheckpointConfigSaved, STATUS_DELAY, |this| async move {
                this.store.update(|state| _ = state.checkpoints.config.status.take_if(|status| *status == ConfigStatus::Saved));
            });
        }
    }

    pub(super) async fn load_checkpoint_dashboard(&self) {
        self.store.update(|state| state.checkpoints.is_dashboard_loading = true);
        let answer = self.ask(GetPerformanceDashboard { history_days: Some(HISTORY_DAYS) }).await.unwrap_or_else(|error| {
            LOG.warn(format!("No numbers about the checkpoints: {error:#}"));
            None
        });
        let dashboard = answer.map(|data| Arc::new(Dashboard::from(data)));
        self.store.update(|state| (state.checkpoints.is_dashboard_loading, state.checkpoints.dashboard) = (false, dashboard));
    }

    pub fn set_dashboard_tab(&self, tab: DashboardTab) {
        self.store.update(|state| state.checkpoints.dashboard_tab = tab);
    }
}
