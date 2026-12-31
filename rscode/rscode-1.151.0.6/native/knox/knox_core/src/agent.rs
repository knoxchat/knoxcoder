// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What is around the tools of an agent: its background jobs, its worktree, the review of its edits, and the hooks (`core/core/agent.ts`).

use crate::features::BackgroundTask;
use crate::{Core, lock};
use anyhow::{Result, bail};
use knox_config::agent_profile::{WorkspaceKind, overlay_auto};
use knox_config::hooks::{HookEvent, HookInput, Hooks, log};
use knox_config::tool_names;
use knox_shell::jobs::JobSnapshot;
use knox_tools::events::{EventKind, ToolEvent};
use knox_tools::staged::StagedEdits;
use knox_tools::worktree::{self, EnterOptions, Worktree, default_branch, default_path};
use knox_types::protocol::core::{
    Abort, AgentHooks, AgentJobs, AgentReview, AgentWorktree, HooksStatus, Ping, ReviewResponse, WorktreeResponse, WorktreeState,
};
use knox_types::protocol::events::UiEvent;
use knox_types::protocol::jobs::{BackgroundJob, JobAction, JobEvent, JobKind, JobStatus, JobUpdate, JobsResponse};
use knox_types::{AgentProfile, ModelRole};
use knox_util::i18n::t;
use knox_util::log::Logger;
use knox_util::uri;
use serde_json::{Map, json};
use std::sync::Arc;

const LOG: Logger = Logger("Agent");

/// The session of a request that names none.
const NO_SESSION: &str = "default";
const HOOK_ENTRIES: usize = 50;
const MAX_HOOK_ENTRIES: usize = 200;

fn event(session_id: &str, kind: EventKind, tool_name: &str, summary: String) -> ToolEvent {
    let session_id = session_id.into();
    let ok = kind == EventKind::Success;
    ToolEvent {
        session_id,
        kind,
        tool_name: tool_name.into(),
        files: Vec::new(),
        workspace_checkpoint_id: None,
        ok,
        policy: None,
        summary,
        oracle: None,
        metadata: Map::new(),
    }
}

/// The end of a background command.
fn job_event(session_id: &str, job: &JobSnapshot) -> ToolEvent {
    let killed = job.status == JobStatus::Killed;
    let ok = !killed && job.exit_code.is_none_or(|code| code == 0);
    let summary = if killed {
        format!("Background job {} killed: {}", job.id, job.command)
    } else {
        let code = job.exit_code.map_or("?".into(), |code| code.to_string());
        format!("Background job {} exited {code}: {}", job.id, job.command)
    };
    let metadata = Map::from_iter([("jobId".into(), json!(job.id)), ("exitCode".into(), json!(job.exit_code)), ("status".into(), json!(job.status))]);
    let kind = if ok { EventKind::Success } else { EventKind::Error };
    ToolEvent { metadata, ..event(session_id, kind, tool_names::RUN_TERMINAL_COMMAND, summary) }
}

/// Shows the UI each change of a job, and tells the memory how background commands ended.
pub(crate) fn watch_jobs(core: &Arc<Core>) {
    let messenger = Arc::clone(&core.messenger);
    let mut subscriptions = core.jobs.subscribe(move |update| messenger.send(UiEvent::JobUpdate(Box::new(update))));
    if let Some(events) = core.tools.events.clone() {
        let (memory, runtime) = (Arc::clone(&core.memory), core.runtime.clone());
        subscriptions.push(core.shell_jobs.subscribe(move |change, job| {
            let Some(session_id) = memory.active_session().filter(|_| change == JobEvent::Completed) else { return };
            let (events, ended) = (Arc::clone(&events), job_event(&session_id, job));
            drop(runtime.spawn(async move { events.record(ended).await }));
        }));
    }
    lock(&core.subscriptions).extend(subscriptions);
}

pub(crate) fn serve(core: &Arc<Core>) {
    core.on(|_, request: Ping| async move {
        if request.text != "ping" {
            bail!(t("pingIncorrect"));
        }
        Ok("pong".into())
    });
    // Whoever started a stream cancels it with its token.
    core.on(|_, _: Abort| async move { Ok(()) });
    core.on(|core, request: AgentJobs| async move {
        if request.action != JobAction::Start {
            return Ok(core.jobs.handle(&request).await);
        }
        let error = core.start_in_background(request).await.err().map(|error| error.to_string());
        Ok(JobsResponse { ok: error.is_none(), error, jobs: core.jobs.list() })
    });
    core.on(|core, request: AgentWorktree| async move {
        let _one_at_a_time = core.worktree_action.lock().await;
        let session_id = request.session_id.as_deref().filter(|id| !id.is_empty()).unwrap_or(NO_SESSION);
        Ok(core.change_worktree(&request.action, session_id).await.unwrap_or_else(|error| {
            let state = lock(&core.worktree).as_ref().map(|worktree| WorktreeState {
                enabled: true,
                branch: Some(worktree.branch.clone()),
                path: Some(worktree.worktree_path.clone()),
                files: Vec::new(),
            });
            WorktreeResponse { ok: false, error: Some(format!("{error:#}")), state: Some(state.unwrap_or_default()) }
        }))
    });
    core.on(|core, request: AgentHooks| async move { Ok(core.hooks(request).await) });
    core.on(|core, request: AgentReview| async move { Ok(core.review(request).await) });
}

impl Core {
    /// Shows that the jobs were stopped, also when there were none.
    pub(crate) fn show_cancelled_jobs(&self) {
        let jobs = self.jobs.list();
        let job = jobs.first().cloned().unwrap_or_else(|| BackgroundJob { id: "cancel".into(), status: JobStatus::Killed, ..Default::default() });
        self.messenger.send(UiEvent::JobUpdate(Box::new(JobUpdate { event: JobEvent::Updated, job, jobs })));
    }

    /// Starts an agent that works on a task in the background (`startBackgroundFromCore`).
    async fn start_in_background(&self, request: AgentJobs) -> Result<()> {
        let dirs = self.workspace_dirs().await;
        let Some(folder) = dirs.first().map(|dir| uri::to_path(dir)) else { bail!("Open a folder to start a background agent.") };
        let config = self.current_config().await;
        let llm = match &config {
            Some(config) => self.selected_model(config, ModelRole::Chat).await,
            None => None,
        };
        let (Some(config), Some(llm)) = (config, llm) else { bail!("No chat model is available.") };
        let Some(agents) = &self.background else { bail!("Background agents are not available.") };
        let settings = self.ide.ide_settings().await.unwrap_or_default();
        let workspace = WorkspaceKind::of_workspace(&*self.ide).await;
        let systems = overlay_auto(config.settings.experimental.as_ref(), workspace.into(), None) == AgentProfile::Systems;
        let task = BackgroundTask {
            folder,
            task: request.task.unwrap_or_default(),
            llm,
            tools: config.settings.tools.clone(),
            permission_mode: request.permission_mode.unwrap_or_default(),
            systems,
            defer_tools: settings.defer_tools != Some(false),
            composite: settings.enable_composite_tools == Some(true),
        };
        agents.start(task).await?;
        let jobs = self.jobs.list();
        let started = jobs.iter().find(|job| job.kind == JobKind::Bg).or(jobs.first()).cloned();
        let job = started.unwrap_or_else(|| BackgroundJob { id: "bg".into(), kind: JobKind::Bg, ..Default::default() });
        self.messenger.send(UiEvent::JobUpdate(Box::new(JobUpdate { event: JobEvent::Updated, job, jobs })));
        Ok(())
    }

    /// Tells the memory about a step of the user that no tool made.
    fn record(&self, event: ToolEvent) {
        if let Some(events) = self.tools.events.clone() {
            self.spawn(async move { events.record(event).await });
        }
    }

    async fn change_worktree(&self, action: &str, session_id: &str) -> Result<WorktreeResponse> {
        let current = lock(&self.worktree).clone();
        match action {
            "status" => return Ok(worktree::status(current.as_ref()).await),
            "enter" => {
                let existing = match current {
                    Some(worktree) => Some(worktree),
                    None => self.left_worktree(session_id).await,
                };
                let worktree = Worktree::enter(&*self.ide, session_id, existing, EnterOptions::default()).await?;
                *lock(&self.worktree) = Some(worktree.clone());
                return Ok(worktree::status(Some(&worktree)).await);
            }
            _ => {}
        }
        let Some(worktree) = current else { bail!(t("worktreeNotActive")) };
        let session_id = Some(session_id).filter(|id| *id != NO_SESSION).map(Into::into).or_else(|| self.memory.active_session());
        let session_id = session_id.unwrap_or_else(|| NO_SESSION.into());
        if action == "apply" {
            let workspace_checkpoint_id = self.checkpoint(&session_id, &format!("worktree-apply-{session_id}"), "agent_worktree_apply").await;
            let files = worktree.apply(&*self.ide).await?;
            let count = files.len();
            let summary = format!("Applied {count} file{} from worktree {}", if count == 1 { "" } else { "s" }, worktree.branch);
            let applied = event(&session_id, EventKind::Success, "agent_worktree_apply", summary);
            self.record(ToolEvent { files: files.clone(), workspace_checkpoint_id, ..applied });
            let mut status = worktree::status(Some(&worktree)).await;
            if let Some(state) = &mut status.state {
                state.files = files;
            }
            return Ok(status);
        }
        worktree.discard().await?;
        *lock(&self.worktree) = None;
        let summary = format!("Discarded isolated worktree {} without applying files", worktree.branch);
        self.record(event(&session_id, EventKind::Success, "agent_worktree_discard", summary));
        Ok(worktree::status(None).await)
    }

    /// The worktree that this session had when its window was closed, if there is work in it. 2.x threw that away for a new one.
    async fn left_worktree(&self, session_id: &str) -> Option<Worktree> {
        let dirs = self.workspace_dirs().await;
        let root = self.ide.git_root_path(dirs.first()?).await.inspect_err(|error| LOG.debug(format_args!("no repository: {error:#}"))).ok()??;
        let root = uri::to_path(&root);
        let path = default_path(&root, session_id);
        // Git knows the worktrees of the repository. A folder that is only in the same place is not taken.
        let known = worktree::git(&root, &["worktree", "list", "--porcelain", "-z"]).await;
        let is_known = known.stdout.split('\0').filter_map(|line| line.strip_prefix("worktree ")).any(|known| std::path::Path::new(known) == path);
        if !is_known || !path.is_dir() {
            return None;
        }
        let worktree = Worktree::at(&root, &path, session_id, &default_branch(session_id));
        (!worktree.changed_files().await.is_empty()).then_some(worktree)
    }

    async fn hooks(&self, request: AgentHooks) -> HooksStatus {
        if request.action == "clear" {
            log::clear();
        }
        let hooks = Hooks::load(&*self.ide, self.host.is_trusted()).await;
        let events: Vec<HookEvent> = HookEvent::ALL.into_iter().filter(|event| hooks.as_ref().is_some_and(|hooks| hooks.has(*event))).collect();
        if request.action == "test"
            && let Some(hooks) = &hooks
        {
            let wanted = request.event.as_deref().and_then(HookEvent::from_name).filter(|event| events.contains(event));
            if let Some(event) = wanted.or(events.first().copied()) {
                let input = HookInput {
                    tool_name: Some(tool_names::READ_FILE.into()),
                    args: Some(json!({"filepath": "README.md"})),
                    prompt: Some("hook test".into()),
                    ..Default::default()
                };
                hooks.run(event, input).await;
            }
        }
        let limit = request.limit.unwrap_or(HOOK_ENTRIES).clamp(1, MAX_HOOK_ENTRIES);
        HooksStatus { events: events.into_iter().map(|event| event.name().into()).collect(), entries: log::last(limit) }
    }

    async fn review(&self, request: AgentReview) -> ReviewResponse {
        let session_id = request.session_id.as_deref().filter(|id| !id.is_empty()).unwrap_or(NO_SESSION);
        let staged = self.reviews.get(session_id);
        let result = match (&*request.action, &staged) {
            ("enable", _) => {
                self.reviews.enable(session_id);
                Ok(ReviewResponse::default())
            }
            ("status", _) => Ok(ReviewResponse::default()),
            (_, None) => Err("Review mode is not active".into()),
            ("diff", Some(staged)) => match request.file_uris.iter().flatten().next().and_then(|uri| staged.get(uri)) {
                Some(file) => Ok(ReviewResponse { diff: Some(file.diff_text()), before: file.before, after: file.after, ..Default::default() }),
                None => Err("File is not staged".into()),
            },
            ("discard", Some(staged)) => {
                staged.discard(request.file_uris.as_deref()).await;
                Ok(ReviewResponse::default())
            }
            ("disable", Some(_)) => {
                if self.reviews.disable(session_id) {
                    Ok(ReviewResponse::default())
                } else {
                    Err("Apply or discard the staged edits first".to_string())
                }
            }
            (_, Some(staged)) => Ok(self.apply_review(staged, session_id, request.file_uris.as_deref()).await),
        };
        let (error, response) = match result {
            Ok(response) => (response.error.clone(), response),
            Err(error) => (Some(error), ReviewResponse::default()),
        };
        let staged = self.reviews.get(session_id);
        let files = staged.as_ref().map(|staged| staged.list()).unwrap_or_default();
        ReviewResponse { ok: error.is_none(), error, enabled: staged.is_some(), files, ..response }
    }

    async fn apply_review(&self, staged: &Arc<StagedEdits>, session_id: &str, only: Option<&[String]>) -> ReviewResponse {
        let workspace_checkpoint_id = self.checkpoint(session_id, &format!("review-apply-{session_id}"), "agent_review_apply").await;
        let result = staged.apply(&*self.agent_ide(), only, &self.workspace_dirs().await).await;
        let (applied, failed) = (result.applied.len(), result.failed.len());
        if applied > 0 {
            let summary = format!("Applied {applied} reviewed file{}", if applied == 1 { "" } else { "s" });
            let done = event(session_id, EventKind::Success, "agent_review_apply", summary);
            self.record(ToolEvent { files: result.applied.clone(), workspace_checkpoint_id, ok: failed == 0, ..done });
        }
        ReviewResponse {
            error: (failed > 0).then(|| format!("{failed} file(s) failed to apply")),
            applied: Some(result.applied),
            failed: Some(result.failed),
            ..Default::default()
        }
    }
}
