// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The work of a background agent (`cli/backgroundRun.ts`): a turn as in the chat, but in its worktree and without anybody to ask. The
//! permission mode, the policy and the hooks decide alone.

use super::{Background, Job, Listed, MAX_RUNNING, RUNNING, Running};
use crate::Core;
use crate::request::experimental;
use anyhow::{Context as _, Result, bail};
use async_trait::async_trait;
use knox_agent::context::codebase_card;
use knox_agent::turn::agent_loop::{LoopHost, LoopOptions, LoopResult, LoopTools};
use knox_agent::turn::chat::{Allowed, ChatTurn, Permissions};
use knox_agent::turn::rights::TurnRights;
use knox_config::agent_profile::{self, WorkspaceKind, unattended_max_steps};
use knox_config::config::KnoxConfig;
use knox_config::hooks::Hooks;
use knox_config::permissions::PermissionGate;
use knox_config::policy::config_policy;
use knox_llm::messages::system_prompt::SystemPrompt;
use knox_shell::jobs::WaitOptions;
use knox_tools::context::{CallOptions, ToolContext};
use knox_tools::deferred::{Active, ToolSet, promotes_lsp};
use knox_tools::registry::Offer;
use knox_tools::run::{Verification, run_tool};
use knox_tools::subagent::isolation::seed;
use knox_tools::worktree::{EnterOptions, Worktree};
use knox_types::protocol::events::{LoopToolCall, StoppedReason};
use knox_types::protocol::jobs::{JobEvent, JobStatus};
use knox_types::{AgentProfile, CancellationToken, ChatMessage, ContextItem, Ide, Llm, PermissionMode, ToastType, Tool, ToolCallError};
use knox_util::fs_ide::FileSystemIde;
use knox_util::{clock, crypto, js};
use serde_json::Value;
use std::path::PathBuf;
use std::process;
use std::sync::Arc;
use tokio::sync::Mutex;

/// A command that is stopped gets two seconds to end by itself.
const MAX_END_MS: u64 = 5_000;

/// What an agent is to do, and with what.
pub(crate) struct Task {
    /// The folder of the workspace.
    pub folder: PathBuf,
    pub text: String,
    pub llm: Arc<dyn Llm>,
    pub config: Arc<KnoxConfig>,
    pub permission_mode: PermissionMode,
    pub systems: bool,
    pub defer_tools: bool,
    pub composite: bool,
}

impl Background {
    /// Returns when the agent runs (`startBackgroundAgentJob`). An error is for the user.
    pub async fn start(&self, core: &Arc<Core>, mut task: Task) -> Result<()> {
        task.text = js::trim(&task.text).into();
        if task.text.is_empty() {
            bail!("Task is empty");
        }
        // Whoever asked may be gone before there is a record of the worktree.
        let (this, window) = (self.clone(), Arc::clone(core));
        core.spawn_to_end(async move { this.start_job(window, task).await }).await.context("The background agent did not start")?
    }

    async fn start_job(self, core: Arc<Core>, task: Task) -> Result<()> {
        static STARTING: Mutex<()> = Mutex::const_new(());
        let _one_at_a_time = STARTING.lock().await;
        self.settle().await;
        if self.jobs().iter().filter(|job| job.status == JobStatus::Running).count() >= MAX_RUNNING {
            bail!("At most {MAX_RUNNING} background jobs can run at once.");
        }
        let job = self.create(&*core.ide, &task).await?;
        let running = Running { cancel: core.closed.child_token(), ended: CancellationToken::new() };
        crate::lock(&RUNNING).insert(job.id.clone(), running.clone());
        crate::lock(&self.0.started).push(job.id.clone());
        let listed = Listed(job.id.clone(), running);
        self.tell(JobEvent::Started, &job);
        let window = Arc::clone(&core);
        drop(core.spawn_to_end(async move { self.run(window, job, task, listed).await }));
        Ok(())
    }

    /// The worktree with the files as the user sees them, and its record.
    async fn create(&self, ide: &dyn Ide, task: &Task) -> Result<Job> {
        let id = js::truncate(&crypto::uuid(), 6).to_owned();
        let options = EnterOptions {
            path: Some(self.0.root.join(&id).join("tree")),
            branch: Some(format!("knox/bg-{id}")),
            root: Some(task.folder.clone()),
            ..EnterOptions::default()
        };
        let tree = Worktree::enter(ide, &id, None, options).await?;
        let job = Job {
            task: task.text.clone(),
            repo: tree.workspace().to_string_lossy().into_owned(),
            branch: tree.branch.clone(),
            worktree: tree.worktree_path.clone(),
            started_at: clock::now_iso(),
            pid: Some(process::id()),
            id,
            ..Job::default()
        };
        // Without the edits that are not committed, the agent would work on other files than the user sees.
        let ready = match seed(&tree, None).await {
            Ok(_) => self.save(&job),
            Err(error) => Err(error),
        };
        if let Err(error) = ready {
            tree.discard().await?;
            return Err(error);
        }
        Ok(job)
    }

    async fn run(self, core: Arc<Core>, mut job: Job, task: Task, listed: Listed) {
        let LoopResult { stopped, steps, summary } = core.work_in_background(&job, task, listed.1.cancel.clone()).await;
        job.status = if stopped == StoppedReason::Completed { JobStatus::Done } else { JobStatus::Failed };
        job.stopped_reason = Some(stopped.as_str().into());
        job.steps = Some(steps);
        job.summary = Some(summary);
        // What the agent leaves running could write to the files while they are committed.
        for id in core.shell_jobs.kill_within(&[&job.worktree]) {
            let _ = core.shell_jobs.wait(&id, WaitOptions { timeout_ms: Some(MAX_END_MS), ..WaitOptions::default() }).await;
        }
        job.finish().await;
        if let Err(error) = self.save(&job) {
            super::LOG.error(format_args!("The record of job {} is not written: {error:#}", job.id));
        }
        drop(listed);
        self.tell(JobEvent::Completed, &job);
        let text = [job.summary.as_deref().map(|text| js::truncate(text, 120)), job.error.as_deref()].into_iter().flatten().find(|text| !text.is_empty());
        let message = format!("Knox background job {} {}: {}", job.id, job.status.name(), text.unwrap_or(&job.task));
        // The message stays until the user closes it.
        let ide = Arc::clone(&core.ide);
        core.spawn(async move {
            if let Err(error) = ide.show_toast(ToastType::Info, &message, &[]).await {
                super::LOG.debug(format_args!("{message}: {error:#}"));
            }
        });
    }
}

/// The tools of a background agent, on the files of its worktree.
struct Worker(ToolContext);

#[async_trait]
impl LoopHost for Worker {
    async fn run(&self, tool: &Tool, call: &LoopToolCall) -> Result<Vec<ContextItem>, ToolCallError> {
        let mut cx = self.0.clone();
        cx.tool_call_id.clone_from(&call.id);
        run_tool(tool, &Value::Object(call.args.clone()), &Verification::default(), &cx).await
    }
}

impl Core {
    /// `runBackgroundAgent`.
    async fn work_in_background(self: &Arc<Self>, job: &Job, task: Task, cancel: CancellationToken) -> LoopResult {
        let tree = job.tree();
        // The worktree is on this machine. 2.x did not say so, and the terminal then took it for a remote one and ran nothing.
        let ide = tree.ide(Arc::new(FileSystemIde::new(tree.worktree_uri.clone()).with_remote_name("local")));
        let kind = WorkspaceKind::of_workspace(&*ide).await;
        let profile = if task.systems { AgentProfile::Systems } else { agent_profile::resolve(Some(AgentProfile::Auto), kind.into()) };
        let tools = Offer::new(task.systems, task.composite, &*ide).await.select(task.config.settings.tools.clone());
        let tools = if task.defer_tools {
            let lsp = promotes_lsp(kind, task.systems);
            ToolSet::new(tools, Active { systems: task.systems, lsp, memory: self.memory.offers_tool().await, composite: task.composite })
        } else {
            ToolSet { active: tools, deferred: Vec::new() }
        };

        // Rules name the files of the user's folder, or those of the worktree.
        let folders = vec![tree.worktree_uri.clone(), tree.workspace_uri.clone()];
        let settings = experimental(Some(&task.config));
        let gate = PermissionGate {
            mode: task.permission_mode,
            policy: settings.and_then(|settings| settings.agent_policy.clone()),
            policy_from_rules: settings.and_then(|settings| settings.agent_policy_from_rules.clone()),
            workspace_dirs: folders.clone(),
            unattended: true,
            ..PermissionGate::default()
        };
        let permissions = Permissions::from(Allowed { gate, plan_mode: false });
        let names = [&tools.active, &tools.deferred].into_iter().flatten().map(|tool| tool.name().to_string()).collect();
        let mut cx = ToolContext::new(Arc::clone(&ide), Arc::clone(&task.llm), Arc::clone(&self.tools));
        cx.cancel = cancel.clone();
        cx.resolve_model = Some(self.resolve_model());
        cx.parent_rights = Some(Arc::new(TurnRights { permissions: permissions.clone(), tools: names, emit: Arc::new(|_| {}) }));
        cx.options = Arc::new(CallOptions {
            policy: Some(config_policy(settings)),
            workspace_dirs: Some(folders),
            hooks: Hooks::load(&*ide, self.host.is_trusted()).await.map(Arc::new),
            ..CallOptions::default()
        });

        let mut messages = vec![ChatMessage::system(SystemPrompt { systems: task.systems, tools: None, roots: &[] }.build())];
        let card = codebase_card::load(&*ide).await.unwrap_or_default();
        if !card.is_empty() {
            messages.push(ChatMessage::system(card));
        }
        messages.push(ChatMessage::user(task.text));
        let options = LoopOptions {
            max_steps: unattended_max_steps(None, profile),
            holds_on_red_oracle: true,
            jev: Some(Arc::new(self.jev.clone())),
            memory: self.memory.config(),
            ..LoopOptions::default()
        };
        ChatTurn {
            session_id: &format!("bg:{}", job.id),
            llm: task.llm,
            messages: &mut messages,
            tools: &LoopTools::from(tools),
            host: &Worker(cx),
            permissions: &permissions,
            hooks: None,
            starts_session: false,
            options,
            cancel,
        }
        .run()
        .await
    }
}
