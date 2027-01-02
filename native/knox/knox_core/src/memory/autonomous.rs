// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `/autonomous` in a window (`core/core/brainLoop.ts`): what [`knox_agent::autonomous`] needs of the config, the tools and the memory.

use super::WindowMemory;
use crate::tools::ToolCallRequest;
use crate::{Core, request, turns};
use anyhow::{Context as _, Result, bail};
use async_trait::async_trait;
use knox_agent::autonomous::{AutonomousHost, Prepared, Run, event_of};
use knox_agent::turn::agent_loop::{LoopHost, LoopOptions};
use knox_agent::turn::chat::{Allowed, Permissions};
use knox_agent::turn::plan::SessionPlan;
use knox_agent::turn::rights::TurnRights;
use knox_brain::memory::{ContextRequest, PipelineCall};
use knox_config::agent_profile::{WorkspaceHints, WorkspaceKind, doom_loop_threshold, overlay_auto, unattended_max_steps};
use knox_config::hooks::Hooks;
use knox_config::permissions::PermissionGate;
use knox_config::policy::config_policy;
use knox_tools::context::Turn;
use knox_tools::deferred::ToolSet;
use knox_types::protocol::core::{AutonomousOutcome, BrainCancelAutonomousLoop, BrainGetAutonomousLoopStatus, BrainRunAutonomousLoop};
use knox_types::protocol::events::{AutonomousEvent, LoopToolCall};
use knox_types::{AgentProfile, CancellationToken, ContextItem, ExperimentalConfig, Llm, ModelRole, Tool, ToolCallError};
use knox_util::clock;
use serde_json::Value;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

pub(super) fn serve(memory: &Arc<WindowMemory>, core: &Arc<Core>) {
    let (this, window) = (Arc::clone(memory), Arc::downgrade(core));
    core.messenger.on(move |request: BrainRunAutonomousLoop| {
        let (this, window) = (Arc::clone(&this), window.clone());
        async move {
            let core = window.upgrade().context("Knox was closed")?;
            let tracker = core.endings.clone();
            let runtime = core.runtime.clone();
            // The run goes on when the view that asked for it is closed.
            tracker.spawn_on(async move { run(this, core, request).await }, &runtime).await.context("The run failed")?
        }
    });
    let this = Arc::clone(memory);
    core.messenger.on(move |request: BrainCancelAutonomousLoop| {
        let cancelled = this.runs.cancel(&request.session_id);
        async move { Ok(cancelled) }
    });
    let this = Arc::clone(memory);
    core.messenger.on(move |request: BrainGetAutonomousLoopStatus| {
        let status = this.runs.status(&request.session_id);
        async move { Ok(status) }
    });
}

/// Jev is asked here where `auto` leaves a doubt: no turn of the chat was judged before the run.
async fn profile_of(core: &Core, experimental: Option<&ExperimentalConfig>, goal: &str, cancel: &CancellationToken) -> Result<AgentProfile> {
    let workspace: WorkspaceHints = WorkspaceKind::of_workspace(&*core.agent_ide()).await.into();
    let is_auto = experimental.and_then(|settings| settings.agent_profile_setting.or(settings.agent_profile)) == Some(AgentProfile::Auto);
    let confirmed = if is_auto { Some(core.jev.confirm_auto_profile(workspace, goal, cancel).await?) } else { None };
    Ok(overlay_auto(experimental, workspace, confirmed))
}

async fn run(memory: Arc<WindowMemory>, core: Arc<Core>, request: BrainRunAutonomousLoop) -> Result<AutonomousOutcome> {
    let session_id = request.session_id;
    // Before it takes the place of the other one.
    if memory.runs.status(&session_id).is_some() {
        bail!("Autonomous loop already running for session {session_id}");
    }
    let permissions = Permissions::from(Allowed {
        gate: PermissionGate {
            mode: request.permission_mode.unwrap_or_default(),
            tool_settings: request.tool_settings.unwrap_or_default(),
            session_allowlist: Arc::new(Mutex::new(request.session_allowlist.unwrap_or_default())),
            ..Default::default()
        },
        plan_mode: false,
    });
    // As a turn of the chat, so that the user can stop it and change what it may do, and its children know the project.
    let running = core.turns.begin(&session_id, &permissions);
    let cancel = running.cancel.clone();
    if core.closed.is_cancelled() {
        bail!("Knox was closed");
    }

    let config = core.loaded_config().await?;
    let llm = match core.model_of(&config, request.model_title.as_deref()).await {
        Ok(llm) => llm,
        Err(error) => core.selected_model(&config, ModelRole::Chat).await.ok_or(error)?,
    };
    memory.memory.set_model(Some(Arc::clone(&llm)));
    let scope = Arc::new(core.scope(request.goal.clone(), false).await);
    core.turns.set_scope(&running, &scope);
    let experimental = request::experimental(Some(&config));
    let workspace_dirs = core.workspace_dirs().await;
    permissions.update(|allowed| {
        allowed.gate.policy = Some(config_policy(experimental));
        allowed.gate.workspace_dirs = workspace_dirs;
    });
    let hooks = Hooks::load(&*core.agent_ide(), core.host.is_trusted()).await;
    let tools = ToolSet { active: core.agent_tools(&config).await, deferred: Vec::new() };
    let profile = profile_of(&core, experimental, &request.goal, &cancel).await?;
    let options = LoopOptions {
        max_steps: unattended_max_steps(experimental.and_then(|settings| settings.agent_max_steps), profile),
        doom_loop_threshold: doom_loop_threshold(experimental.and_then(|settings| settings.agent_doom_loop_threshold), profile),
        plan: Some(Arc::new(SessionPlan { store: core.tools.plans.clone(), session: Some(session_id.clone()) })),
        jev: Some(Arc::new(core.jev.clone())),
        memory: memory.brain().config(),
        ..Default::default()
    };
    let (messenger, session) = (Arc::clone(&core.messenger), session_id.clone());
    let show = Arc::new(move |event: AutonomousEvent| messenger.send(event.into_ui(&session, clock::now_iso())));
    let rights = TurnRights {
        permissions: permissions.clone(),
        tools: tools.active.iter().map(|tool| tool.name().to_string()).collect(),
        emit: {
            let show = Arc::clone(&show);
            Arc::new(move |event| event_of(event).into_iter().for_each(|event| show(event)))
        },
    };
    let host = WindowHost {
        memory: Arc::clone(&memory),
        model_title: llm.title().to_string(),
        llm,
        session_id: session_id.clone(),
        tool_count: tools.active.len() as u32,
        turn: Arc::new(scope.tools.clone()),
        rights: Arc::new(rights),
        show,
        iteration: AtomicU32::new(0),
        cancel: cancel.clone(),
        core,
    };
    let is_remembered = memory.memory.is_enabled();
    let run = Run {
        session_id: &session_id,
        goal: &request.goal,
        max_iterations: request.max_iterations,
        tools,
        permissions: &permissions,
        hooks: hooks.as_ref(),
        codebase_card: &scope.codebase_card,
        serial: &scope.serial,
        options,
        upkeep: is_remembered.then_some(&*memory.upkeep),
        host: &host,
        cancel,
    };
    memory.runs.run(run).await
}

struct WindowHost {
    core: Arc<Core>,
    memory: Arc<WindowMemory>,
    llm: Arc<dyn Llm>,
    model_title: String,
    session_id: String,
    tool_count: u32,
    turn: Arc<Turn>,
    rights: Arc<TurnRights>,
    show: Arc<dyn Fn(AutonomousEvent) + Send + Sync>,
    iteration: AtomicU32,
    cancel: CancellationToken,
}

impl WindowHost {
    async fn model(&self, title: &str) -> Option<Arc<dyn Llm>> {
        if title.is_empty() { None } else { self.core.model(title).await.ok() }
    }
}

#[async_trait]
impl LoopHost for WindowHost {
    async fn run(&self, tool: &Tool, call: &LoopToolCall) -> Result<Vec<ContextItem>, ToolCallError> {
        let request = ToolCallRequest {
            tool: tool.clone(),
            call_id: call.id.clone(),
            arguments: Value::Object(call.args.clone()),
            model_title: self.model_title.clone(),
            session_id: Some(self.session_id.clone()),
            turn_id: Some(turns::autonomous_turn(&self.session_id, self.iteration.load(Ordering::Relaxed))),
            turn: Arc::clone(&self.turn),
            rights: Some(self.rights.clone()),
            cancel: self.cancel.clone(),
        };
        self.core.call_tool(request).await
    }
}

#[async_trait]
impl AutonomousHost for WindowHost {
    fn show(&self, event: AutonomousEvent) {
        (self.show)(event);
    }

    /// The model is chosen first, so that the memory is planned for its window (MEM-27).
    async fn prepare(&self, message: &str, goal: &str) -> Result<Prepared> {
        self.iteration.fetch_add(1, Ordering::Relaxed);
        let mut llm = Arc::clone(&self.llm);
        let memory = &self.memory.memory;
        if !memory.is_enabled() {
            return Ok(Prepared::Ready { llm, context: String::new() });
        }
        let routed = memory.route_task(message, None, self.tool_count);
        if let Some(routed) = self.model(&routed.model_id).await {
            llm = routed;
        }
        let request = ContextRequest {
            message: message.into(),
            session_id: Some(self.session_id.clone()),
            goal: goal.into(),
            llm: Some(Arc::clone(&llm)),
            ..Default::default()
        };
        let Some(built) = memory.build_context_in_time(request, &self.cancel).await.built else {
            return Ok(Prepared::Ready { llm, context: String::new() });
        };
        if let Some(reason) = built.budget_error {
            return Ok(Prepared::Refused(reason));
        }
        if let Some(larger) = self.model(built.rerouted_model.as_deref().unwrap_or_default()).await {
            memory.set_model(Some(Arc::clone(&larger)));
            llm = larger;
        }
        Ok(Prepared::Ready { llm, context: built.context })
    }

    async fn learn(&self, message: &str, result: &str) -> Result<()> {
        let memory = &self.memory.memory;
        if !memory.is_enabled() {
            return Ok(());
        }
        let call = PipelineCall {
            mode: "post_turn".into(),
            message: result.into(),
            session_id: Some(self.session_id.clone()),
            role: "assistant".into(),
            turn_content: format!("{message}\n{result}"),
            assistant_message: result.into(),
            ..Default::default()
        };
        memory.run_pipeline(&call).await.map(drop)
    }

    async fn checkpoint(&self, turn_id: &str) -> Result<bool> {
        Ok(self.core.checkpoint(&self.session_id, turn_id, "autonomous_loop").await.is_some())
    }
}
