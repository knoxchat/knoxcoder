// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The panels around the chat (`gui/controller/panels.ts`), and opening the files that it names.

use std::sync::Arc;
use std::time::Duration;

use knox_types::ToastType;
use knox_types::protocol::core::*;
use knox_types::protocol::host::*;
use knox_types::protocol::jobs::{BackgroundJob, JobAction, JobStatus};
use knox_util::{js, tool_path};
use tokio::time::Instant;

use super::{Controller, LOG, Timer, message};
use crate::host::Scope;
use crate::input::OpenAction;
use crate::links::{ContextTarget, OpenPath, open_path};
use crate::persist::keys;
use crate::state::panels::{HooksAction, Review, ReviewAction, Worktree, WorktreeAction};
use crate::state::{AttachedContext, PanelsState};
use crate::task_plan::LivePlan;

const GIT_LIMIT: Duration = Duration::from_secs(5);
const GIT_POLL: Duration = Duration::from_secs(5);
/// The shortest time between two looks at the changed files that nothing asked for.
const GIT_GAP: Duration = Duration::from_millis(1500);
const IDLE_GIT_GAP: Duration = Duration::from_secs(15);
const PENDING_FILES_DELAY: Duration = Duration::from_millis(200);
const HOOK_ENTRIES: usize = 50;
/// The shortest time between two looks at the plan.
const PLAN_GAP: Duration = Duration::from_millis(200);

#[derive(Default)]
pub(super) struct Work {
    last_git: Option<Instant>,
}

/// What to do with the edits that wait in the editors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BatchAction {
    AcceptAll,
    RejectAll,
    /// URIs.
    Accept(Vec<String>),
    Reject(Vec<String>),
}

impl Controller {
    /// Opens a path as the model wrote it: relative to a folder of the workspace, absolute or a URI, also with `:12` or
    /// `#L3-L9` after it. `lines` are 1-based and count more than those.
    pub fn show_file(self: &Arc<Self>, path: &str, lines: Option<(u32, u32)>) {
        let path = path.to_string();
        self.run(|this| async move {
            let parsed = tool_path::parse(&path);
            let lines = lines.or_else(|| parsed.start_line.map(|start| (start, parsed.end_line.unwrap_or(start)))).filter(|(start, _)| *start > 0);
            let ide = this.host.ide();
            let dirs = match open_path(&parsed.filepath, &[]) {
                Some(OpenPath { is_direct: true, .. }) => Vec::new(),
                _ => ide.workspace_dirs().await.unwrap_or_default(),
            };
            let Some(OpenPath { candidates, fallback, .. }) = open_path(&parsed.filepath, &dirs) else { return };
            let mut uri = fallback;
            for candidate in candidates {
                if ide.file_exists(&candidate).await.unwrap_or(false) {
                    uri = candidate;
                    break;
                }
            }
            let opened = match lines {
                Some((start, end)) => ide.show_lines(&uri, start - 1, end.max(1) - 1).await,
                None => ide.open_file(&uri).await,
            };
            if let Err(error) = opened {
                LOG.warn(format!("{uri} could not be opened: {error:#}"));
            }
        });
    }

    /// Opens what is attached to a message.
    pub fn open_context_item(self: &Arc<Self>, item: &AttachedContext) {
        self.open(item.target());
    }

    pub fn open(self: &Arc<Self>, target: ContextTarget) {
        self.run(|this| async move {
            let ide = this.host.ide();
            let opened = match &target {
                ContextTarget::Url(url) => ide.open_url(url).await,
                ContextTarget::Open(OpenAction::Lines { uri, start, end }) => ide.show_lines(uri, *start, *end).await,
                ContextTarget::Open(OpenAction::File { uri }) => ide.open_file(uri).await,
                ContextTarget::Open(OpenAction::Virtual { name, content }) => ide.show_virtual_file(name, content).await,
            };
            if let Err(error) = opened {
                LOG.warn(format!("The context could not be opened: {error:#}"));
            }
        });
    }

    fn store_choice(&self, key: &str, is_open: bool, set: impl FnOnce(&mut PanelsState)) {
        self.host.store(Scope::Profile, key, Some(if is_open { "true" } else { "false" }));
        self.store.update(|state| set(&mut state.panels));
    }

    pub fn set_git_open(&self, is_open: bool) {
        self.store_choice(keys::GIT_DIFF_EXPANDED, is_open, |panels| panels.git_open = Some(is_open));
    }

    pub fn set_activity_open(&self, is_open: bool) {
        self.store_choice(keys::ACTIVITY_EXPANDED, is_open, |panels| panels.activity_open = is_open);
    }

    pub fn set_composer_collapsed(&self, is_collapsed: bool) {
        self.store_choice(keys::COMPOSER_COLLAPSED, is_collapsed, |panels| panels.composer_collapsed = is_collapsed);
    }

    pub fn set_jobs_open(&self, is_open: bool) {
        self.store_choice(keys::JOBS_EXPANDED, is_open, |panels| panels.jobs_open = is_open);
    }

    pub fn set_compaction_open(&self, is_open: bool) {
        self.store.update(|state| state.panels.session.compaction_open = is_open);
    }

    pub fn dismiss_compaction(&self) {
        self.store.update(|state| state.chat.compaction = None);
    }

    /// Keeps the plan at what the tools did. That reads the whole chat, so it happens beside the window and not with every
    /// word of a reply.
    pub(super) async fn follow_plan(self: Arc<Self>) {
        let mut changes = self.store.changes();
        let mut seen = None;
        loop {
            let history = self.store.read(|state| Some(&state.chat.history).filter(|history| seen != Some(history.revision())).cloned());
            if let Some(history) = history {
                seen = Some(history.revision());
                match tokio::task::spawn_blocking(move || LivePlan::new(&history)).await {
                    Ok(plan) => self.store.update_if(|state| plan != std::mem::replace(&mut state.panels.plan, plan.clone())),
                    Err(error) => LOG.error(format!("The plan could not be read: {error}")),
                }
                tokio::time::sleep(PLAN_GAP).await;
            }
            if changes.changed().await.is_err() {
                return;
            }
        }
    }

    pub fn set_plan_open(&self, is_open: bool) {
        self.store.update(|state| {
            state.panels.session.folded_plan = state.panels.plan.as_ref().filter(|_| !is_open).map(|live| live.plan.structure());
        });
    }

    /// Closes the plan until the model changes it.
    pub fn dismiss_plan(&self) {
        self.store.update(|state| state.panels.session.dismissed_plan = state.panels.plan.as_ref().map(|live| live.version.clone()));
    }

    pub fn set_memories_open(&self, is_open: bool) {
        self.store.update(|state| state.panels.session.memories_open = is_open);
    }

    pub fn toggle_low_scores(&self) {
        self.store.update(|state| state.panels.session.shows_low_scores ^= true);
    }

    pub fn dismiss_injected_memories(&self) {
        self.store.update(|state| state.chat.injected_memories.clear());
    }

    fn set_busy_memory(&self, id: Option<i64>) {
        self.store.update(|state| state.panels.session.busy_memory = id);
    }

    /// Pins a memory that the last prompt got, or lets it go again.
    pub async fn pin_injected_memory(&self, id: i64, pin: bool) {
        self.set_busy_memory(Some(id));
        let result = if pin { self.ask(BrainPinMemory { id }).await } else { self.ask(BrainUnpinMemory { id }).await };
        self.set_busy_memory(None);
        match result {
            Ok(done) if done.success => self.store.update(|state| {
                state.chat.injected_memories.iter_mut().filter(|item| item.id == Some(id)).for_each(|item| item.pinned = Some(pin));
            }),
            Ok(_) => {}
            Err(error) => LOG.warn(format!("The memory stays as it was: {error:#}")),
        }
    }

    async fn drop_injected_memory(&self, id: i64, request: impl Future<Output = anyhow::Result<knox_types::protocol::Success>>) {
        self.set_busy_memory(Some(id));
        let result = request.await;
        self.set_busy_memory(None);
        match result {
            Ok(done) if done.success => self.store.update(|state| state.chat.injected_memories.retain(|item| item.id != Some(id))),
            Ok(_) => {}
            Err(error) => LOG.warn(format!("The memory stays as it was: {error:#}")),
        }
    }

    pub async fn forget_injected_memory(&self, id: i64) {
        self.drop_injected_memory(id, self.ask(BrainDeleteMemory { id })).await;
    }

    /// The memory does not fit this chat.
    pub async fn mismatch_injected_memory(&self, id: i64) {
        let session_id = self.store.read(|state| Some(state.chat.session_id.clone()));
        self.drop_injected_memory(id, self.ask(BrainMismatchMemory { id, session_id })).await;
    }

    /// Shows the output of a job below its row, or hides it.
    pub fn toggle_job_log(&self, id: &str) {
        self.store.update(|state| {
            let open = &mut state.panels.session.open_job;
            *open = Some(id.to_string()).filter(|id| open.as_ref() != Some(id));
        });
    }

    /// Shows the jobs of the answer, and returns why the action was refused.
    pub(super) async fn ask_jobs(&self, request: AgentJobs) -> anyhow::Result<Option<String>> {
        let answer = self.ask(request).await?;
        self.store.update(|state| state.panels.jobs = answer.jobs);
        Ok(answer.error.filter(|_| !answer.ok))
    }

    /// Runs the composer's text as a job in the background (P3.1).
    pub async fn start_background_job(self: &Arc<Self>) {
        let (task, permission_mode, is_streaming) =
            self.store.read(|state| (js::trim(&state.composer.doc.to_text()).to_string(), Some(state.chat.permission_mode), state.chat.is_streaming));
        if task.is_empty() || is_streaming {
            return;
        }
        match self.ask_jobs(AgentJobs { action: JobAction::Start, job_id: None, task: Some(task), permission_mode }).await {
            Ok(refused) => {
                self.store.update(|state| state.panels.jobs_open = true);
                refused.into_iter().for_each(|reason| self.toast(ToastType::Error, reason));
            }
            // The host shows it.
            Err(error) => LOG.warn(format!("The job did not start: {error:#}")),
        }
    }

    pub async fn run_job(self: &Arc<Self>, action: JobAction, id: Option<&str>) {
        let request = AgentJobs { action, job_id: id.map(Into::into), task: None, permission_mode: None };
        let error = match self.ask_jobs(request).await {
            // 2.x did not say it. A job that ended just before it was stopped is no news.
            Ok(Some(reason)) if matches!(action, JobAction::Merge | JobAction::Discard) => return self.toast(ToastType::Error, reason),
            Ok(_) => return,
            Err(error) => error,
        };
        LOG.warn(format!("The jobs did not change: {error:#}"));
        self.store.update_if(|state| {
            let keeps: Box<dyn Fn(&BackgroundJob) -> bool> = match (action, id) {
                (JobAction::Dismiss, Some(id)) => Box::new(move |job| job.id != id),
                (JobAction::Clear, _) => Box::new(|job| job.status == JobStatus::Running),
                _ => return false,
            };
            state.panels.jobs.retain(|job| keeps(job));
            true
        });
    }

    pub(super) async fn refresh_jobs(&self) {
        if let Err(error) = self.ask_jobs(AgentJobs { action: JobAction::List, job_id: None, task: None, permission_mode: None }).await {
            LOG.debug(format!("No jobs: {error:#}"));
        }
    }

    /// Looks for uncommitted changes, unless it just did.
    pub(super) async fn refresh_git(&self, force: bool) {
        {
            let mut work = self.work();
            if !force && work.panels.last_git.is_some_and(|last| last.elapsed() < GIT_GAP) {
                return;
            }
            work.panels.last_git = Some(Instant::now());
        }
        match tokio::time::timeout(GIT_LIMIT, self.host.ide().git_changed_files()).await {
            Ok(Ok(files)) => _ = self.store.update_if(|state| files != std::mem::replace(&mut state.panels.git_files, files.clone())),
            Ok(Err(error)) => LOG.debug(format!("No git: {error:#}")),
            Err(_) => LOG.debug("git took too long"),
        }
    }

    pub(super) async fn poll_git(self: Arc<Self>) {
        let mut was_streaming = false;
        loop {
            tokio::time::sleep(GIT_POLL).await;
            let (is_streaming, has_worktree, has_review, has_hooks) = self.store.read(|state| {
                let panels = &state.panels;
                (state.chat.is_streaming, panels.worktree.state.enabled, panels.review.enabled, panels.hooks.open || !panels.hooks.events.is_empty())
            });
            if was_streaming && !is_streaming {
                self.run(|this| async move { this.refresh_git(true).await });
                if has_worktree {
                    self.run(|this| async move { this.run_worktree(WorktreeAction::Status).await });
                }
                if has_review {
                    self.run(|this| async move { this.run_review(ReviewAction::Status, None).await });
                }
                if has_hooks {
                    self.run(|this| async move { this.run_hooks(HooksAction::Status).await });
                }
            } else {
                let gap = if is_streaming { GIT_POLL } else { IDLE_GIT_GAP };
                if self.work().panels.last_git.is_none_or(|last| last.elapsed() >= gap) {
                    self.run(|this| async move { this.refresh_git(is_streaming).await });
                }
            }
            was_streaming = is_streaming;
        }
    }

    /// Opens a changed file, or its diff when there is no file any more.
    pub async fn open_git_file(&self, uri: &str, is_deleted: bool) {
        if !is_deleted && self.host.ide().open_file(uri).await.is_ok() {
            return;
        }
        self.post(OpenGitChange { uri: uri.into(), staged: false });
    }

    /// Lets the session work in a worktree of its own, or brings its files back.
    pub async fn run_worktree(&self, action: WorktreeAction) {
        let session_id = self.store.update(|state| {
            state.panels.worktree.busy = true;
            Some(state.chat.session_id.clone())
        });
        let result = self.ask(AgentWorktree { action: action.as_str().into(), session_id }).await;
        self.store.update(|state| match result {
            Ok(answer) => {
                let new = answer.state.filter(|new| answer.ok && new.enabled).unwrap_or_default();
                state.panels.worktree = Worktree { state: new, busy: false, error: answer.error.filter(|error| !error.is_empty()) };
            }
            Err(error) => (state.panels.worktree.busy, state.panels.worktree.error) = (false, Some(message(&error))),
        });
    }

    /// The host's staged review (K-026). `files`: URIs; unset = all.
    pub async fn run_review(&self, action: ReviewAction, files: Option<Vec<String>>) {
        let session_id = self.store.update(|state| {
            state.panels.review.busy = true;
            Some(state.chat.session_id.clone())
        });
        let first = files.as_ref().and_then(|files| files.first().cloned());
        let result = self.ask(AgentReview { action: action.as_str().into(), session_id, file_uris: files }).await;
        self.store.update(|state| {
            let review = &mut state.panels.review;
            match result {
                Ok(answer) => {
                    let files: Vec<_> = answer.files.into_iter().filter(|file| !file.file_uri.is_empty()).collect();
                    let open = match action {
                        ReviewAction::Diff => first.zip(answer.diff),
                        ReviewAction::Status => review.open.take().filter(|(uri, _)| files.iter().any(|file| file.file_uri == *uri)),
                        _ => None,
                    };
                    let error = answer.error.filter(|error| !answer.ok && !error.is_empty());
                    *review = Review { enabled: answer.enabled, busy: false, files, open, error };
                }
                Err(error) => (review.busy, review.error) = (false, Some(message(&error))),
            }
        });
    }

    pub fn set_review_open(&self, is_open: bool) {
        self.store.update(|state| state.panels.review_open = is_open);
    }

    /// Hides the diff that [`ReviewAction::Diff`] opened.
    pub fn close_review_diff(&self) {
        self.store.update(|state| state.panels.review.open = None);
    }

    /// Shows a staged file in the diff editor.
    pub async fn open_review(&self, uri: &str) {
        let session_id = self.store.read(|state| Some(state.chat.session_id.clone()));
        let request = AgentReview { action: ReviewAction::Diff.as_str().into(), session_id, file_uris: Some(vec![uri.into()]) };
        match self.ask(request).await {
            Ok(answer) if answer.ok => self.post(ShowStagedDiff { file_uri: uri.into(), before: answer.before, after: answer.after }),
            Ok(_) => {}
            Err(error) => LOG.warn(format!("No diff of {uri}: {error:#}")),
        }
    }

    pub fn set_hooks_open(self: &Arc<Self>, is_open: bool) {
        self.store.update(|state| state.panels.hooks.open = is_open);
        if is_open {
            self.run(|this| async move { this.run_hooks(HooksAction::Status).await });
        }
    }

    /// The configured hooks and the newest lines of their log (K-023).
    pub async fn run_hooks(&self, action: HooksAction) {
        match self.ask(AgentHooks { action: action.as_str().into(), limit: Some(HOOK_ENTRIES), event: None }).await {
            Ok(hooks) => self.store.update(|state| (state.panels.hooks.events, state.panels.hooks.entries) = (hooks.events, hooks.entries)),
            Err(error) => LOG.debug(format!("No hooks: {error:#}")),
        }
    }

    pub(super) async fn load_pending_files(&self) {
        let files = self.ask(BatchGetPendingFiles {}).await;
        self.store.update(|state| {
            state.panels.batch_busy = false;
            match files {
                Ok(files) => state.panels.pending_files = files,
                Err(error) => LOG.debug(format!("No pending edits: {error:#}")),
            }
        });
    }

    pub(super) fn schedule_pending_files(self: &Arc<Self>) {
        self.after(Timer::PendingFiles, PENDING_FILES_DELAY, |this| async move { this.load_pending_files().await });
    }

    pub async fn settle_pending_files(&self, action: BatchAction) {
        self.store.update(|state| state.panels.batch_busy = true);
        let result = match action {
            BatchAction::AcceptAll => self.ask(BatchAcceptAll {}).await,
            BatchAction::RejectAll => self.ask(BatchRejectAll {}).await,
            BatchAction::Accept(file_uris) => self.ask(BatchAcceptSelected { file_uris }).await,
            BatchAction::Reject(file_uris) => self.ask(BatchRejectSelected { file_uris }).await,
        };
        match result {
            Ok(_) => self.load_pending_files().await,
            Err(error) => {
                LOG.warn(format!("The edits still wait: {error:#}"));
                self.store.update(|state| state.panels.batch_busy = false);
            }
        }
    }
}
