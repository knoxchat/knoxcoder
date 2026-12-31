// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Runs a turn of the chat from the message of the user to the last answer (`host/extension/sharedChatTurn.ts`).
//!
//! A turn does not end with the request that started it: the UI drops that request when the user presses Stop, and may close a view. It ends
//! when it is done, when it is cancelled, when a new turn starts in the same session, when the session is deleted, or with the window.

use crate::features::Memory;
use crate::request::{TurnRequest, profile};
use crate::tools::ToolCallRequest;
use crate::{Core, lock};
use anyhow::{Context as _, Result};
use async_trait::async_trait;
use indexmap::IndexSet;
use knox_agent::turn::agent_loop::{LoopHost, LoopOptions, LoopTools};
use knox_agent::turn::chat::{Allowed, ChatTurn, Permissions};
use knox_agent::turn::child::ParentTurn;
use knox_agent::turn::plan::{Plan, SessionPlan};
use knox_agent::turn::rights::TurnRights;
use knox_agent::turn::scope::TurnScope;
use knox_config::agent_profile::doom_loop_threshold;
use knox_config::hooks::Hooks;
use knox_config::permissions::approval::{self, ApprovalDecision};
use knox_config::permissions::{PermissionGate, turn_writes};
use knox_config::policy::config_policy;
use knox_config::skills::{TurnInput, matched_hint, select_for_turn};
use knox_tools::context::{ToolContext, Turn};
use knox_types::protocol::core::BrainResolveAutonomousTool;
use knox_types::protocol::events::{ChatTurnEvent, LoopToolCall, UiEvent};
use knox_types::protocol::turn::{BuildAgentRequest, CancelChatTurn, ChatTurnOutcome, RunChatTurn, UpdateTurnPermissions};
use knox_types::{AgentPolicy, AssistantMessage, CancellationToken, CompletionOptions, ContextItem, Tool, ToolCallError};
use knox_util::log::Logger;
use knox_util::{clock, crypto, js};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const LOG: Logger = Logger("ChatTurn");

/// A call that failed for a passing reason runs again so often.
const TOOL_RETRIES: u32 = 2;
const TOOL_RETRY_DELAY: Duration = Duration::from_millis(800);
/// Words in the message of a failure that may pass.
const PASSING: [&str; 10] =
    ["timeout", "ebusy", "eagain", "disposed", "network", "econnreset", "circuit", "rate limit", "execution_timeout", "ide_operation_failed"];
const STARTED_SESSIONS: usize = 64;
/// A turn that was stopped gives its tools two seconds to clean up.
const TIME_TO_END: Duration = Duration::from_secs(3);

/// The turn of an iteration of `/autonomous`, for its checkpoints and events.
pub(crate) fn autonomous_turn(session_id: &str, iteration: u32) -> String {
    format!("autonomous-{session_id}-{iteration}")
}

/// The turns that run, one for each session.
pub(crate) struct Running {
    turns: Mutex<HashMap<String, Current>>,
    /// Sessions that had a turn since the start, for the `SessionStart` hook.
    started: Mutex<IndexSet<String>>,
    /// Sessions whose last turn was stopped by the user.
    stopped: Mutex<HashSet<String>>,
    memory: Arc<dyn Memory>,
}

#[derive(Clone, Default)]
struct Current {
    cancel: CancellationToken,
    /// Cancelled when the turn is over.
    ended: CancellationToken,
    permissions: Permissions,
    scope: Arc<TurnScope>,
}

/// Takes the turn off the list when it is over, unless another one took its place.
pub(crate) struct Entry {
    turns: Arc<Running>,
    session_id: String,
    pub cancel: CancellationToken,
    ended: CancellationToken,
}

impl Drop for Entry {
    fn drop(&mut self) {
        let mut turns = lock(&self.turns.turns);
        if turns.get(&self.session_id).is_some_and(|turn| turn.cancel == self.cancel) {
            turns.remove(&self.session_id);
        }
        self.ended.cancel();
    }
}

impl Running {
    pub fn new(memory: Arc<dyn Memory>) -> Self {
        Self { turns: Mutex::default(), started: Mutex::default(), stopped: Mutex::default(), memory }
    }

    /// Starts a turn, in the place of one that still runs in this session.
    pub fn begin(self: &Arc<Self>, session_id: &str, permissions: &Permissions) -> Entry {
        let turn = Current { permissions: permissions.clone(), ..Default::default() };
        let (cancel, ended) = (turn.cancel.clone(), turn.ended.clone());
        lock(&self.stopped).remove(session_id);
        if let Some(stale) = lock(&self.turns).insert(session_id.into(), turn) {
            stale.cancel.cancel();
        }
        Entry { turns: Arc::clone(self), session_id: session_id.into(), cancel, ended }
    }

    pub fn set_scope(&self, entry: &Entry, scope: &Arc<TurnScope>) {
        if let Some(turn) = lock(&self.turns).get_mut(&entry.session_id).filter(|turn| turn.cancel == entry.cancel) {
            turn.scope = Arc::clone(scope);
        }
    }

    fn get(&self, session_id: &str) -> Option<Current> {
        lock(&self.turns).get(session_id).cloned()
    }

    pub fn is_running(&self, session_id: &str) -> bool {
        lock(&self.turns).contains_key(session_id)
    }

    /// Whether the user stopped the last turn of the session. It is told once.
    pub fn was_stopped(&self, session_id: &str) -> bool {
        lock(&self.stopped).remove(session_id)
    }

    /// A new policy for all turns that run.
    pub fn set_policy(&self, policy: &AgentPolicy) {
        for turn in lock(&self.turns).values() {
            turn.permissions.update(|allowed| allowed.gate.policy = Some(policy.clone()));
        }
    }

    pub fn stop_all(&self) {
        lock(&self.turns).values().for_each(|turn| turn.cancel.cancel());
    }

    /// `true` for the first turn of a session since the start.
    fn mark_started(&self, session_id: &str) -> bool {
        let mut started = lock(&self.started);
        let is_new = !started.shift_remove(session_id);
        if started.len() >= STARTED_SESSIONS {
            started.shift_remove_index(0);
        }
        started.insert(session_id.into());
        is_new
    }
}

/// Subagents see the turn that started them.
#[async_trait]
impl ParentTurn for Running {
    async fn scope(&self, cx: &ToolContext) -> TurnScope {
        let session_id = cx.soul.session_id.as_deref().unwrap_or_default();
        self.get(session_id).map(|turn| (*turn.scope).clone()).unwrap_or_default()
    }

    async fn skills(&self, prompt: &str, cx: &ToolContext) -> Option<String> {
        let skills = cx.services.skills.get()?;
        let active = knox_config::rules::active_paths(&*cx.ide).await;
        let workspace = knox_config::agent_profile::WorkspaceKind::of_workspace(&*cx.ide).await;
        let input = TurnInput { message: prompt, active: &active, picked: None, profile: None, workspace };
        Some(matched_hint(&select_for_turn(skills.visible(&active), input)))
    }

    async fn memories(&self, prompt: &str, cx: &ToolContext) -> Option<String> {
        self.memory.for_child(prompt, cx).await
    }

    fn plan(&self, cx: &ToolContext) -> Option<Arc<dyn Plan>> {
        Some(Arc::new(SessionPlan { store: cx.services.plans.clone(), session: cx.soul.session_id.clone() }))
    }
}

/// What the agent loop of a turn needs from the window.
struct TurnHost {
    core: Arc<Core>,
    session_id: String,
    turn_id: String,
    model_title: String,
    turn: Arc<Turn>,
    rights: Arc<TurnRights>,
    cancel: CancellationToken,
}

#[async_trait]
impl LoopHost for TurnHost {
    fn emit(&self, event: ChatTurnEvent) {
        (self.rights.emit)(event);
    }

    /// Each tool that writes makes a checkpoint first. An answer without tools gets one here, so that the user can come back to it.
    async fn before_tools(&self, _: &AssistantMessage, calls: &[LoopToolCall]) {
        if calls.is_empty() {
            self.core.checkpoint(&self.session_id, &self.turn_id, "chat_turn").await;
        }
    }

    async fn run(&self, tool: &Tool, call: &LoopToolCall) -> Result<Vec<ContextItem>, ToolCallError> {
        let name = tool.name();
        let mut attempt = 0;
        loop {
            let request = ToolCallRequest {
                tool: tool.clone(),
                call_id: Some(call.id.clone().unwrap_or_else(|| format!("{name}-{}", clock::now_ms()))),
                arguments: Value::Object(call.args.clone()),
                model_title: self.model_title.clone(),
                session_id: Some(self.session_id.clone()),
                turn_id: Some(self.turn_id.clone()),
                turn: Arc::clone(&self.turn),
                rights: Some(Arc::clone(&self.rights) as _),
                cancel: self.cancel.clone(),
            };
            let error = match self.core.call_tool(request).await {
                Ok(items) => return Ok(items),
                Err(error) => error,
            };
            let message = error.message.to_lowercase();
            if self.cancel.is_cancelled() || re!(r"cancel+ed").is_match(&message) {
                return Err(ToolCallError::cancelled(name, error.message).retryable(false));
            }
            if attempt == TOOL_RETRIES || message.contains("aborted") || !PASSING.iter().any(|word| message.contains(word)) {
                return Err(error);
            }
            let pause = tokio::time::sleep(TOOL_RETRY_DELAY * 2_u32.pow(attempt));
            if self.cancel.run_until_cancelled(pause).await.is_none() {
                return Err(ToolCallError::cancelled(name, error.message).retryable(false));
            }
            attempt += 1;
        }
    }
}

pub(crate) fn serve(core: &Arc<Core>) {
    core.on(|core, request: RunChatTurn| async move {
        let runtime = core.runtime.clone();
        runtime.spawn(core.run_chat_turn(request)).await.context("The turn failed")?
    });
    core.on(|core, request: CancelChatTurn| async move { Ok(core.cancel_chat_turn(&request.session_id)) });
    core.on(|core, request: UpdateTurnPermissions| async move { Ok(core.update_turn_permissions(request)) });
    core.on(|_, request: BrainResolveAutonomousTool| async move {
        let decision = ApprovalDecision { allow: request.allow, always: request.always == Some(true) };
        Ok(approval::resolve(&request.session_id, &request.call_id, decision))
    });
}

impl Core {
    /// Stops the turn of a session with its tools; `false` when none runs.
    pub fn cancel_chat_turn(&self, session_id: &str) -> bool {
        let turn = self.turns.get(session_id);
        if let Some(turn) = &turn {
            turn.cancel.cancel();
            lock(&self.turns.stopped).insert(session_id.into());
        }
        self.cancel_tools(Some(session_id), None);
        turn.is_some()
    }

    /// Whether a turn runs in this session.
    pub fn is_turn_running(&self, session_id: &str) -> bool {
        self.turns.is_running(session_id)
    }

    /// Stops all work of a session that the user deleted, and forgets what is kept for it.
    pub(crate) async fn forget_session(&self, session_id: &str) {
        let turn = self.turns.get(session_id);
        self.cancel_chat_turn(session_id);
        approval::reject_session(session_id);
        if let Some(turn) = turn {
            // Until then it can still write its plan.
            if tokio::time::timeout(TIME_TO_END, turn.ended.cancelled()).await.is_err() {
                LOG.warn("A turn of a deleted session does not end");
            }
        }
        turn_writes::reset(Some(session_id));
        lock(&self.memory_blocks).forget(session_id);
        self.tools.plans.delete(session_id);
        self.memory.forget_session(session_id).await;
    }

    /// Changes what the user allows a turn that runs; `false` when none does.
    fn update_turn_permissions(&self, request: UpdateTurnPermissions) -> bool {
        let Some(turn) = self.turns.get(&request.session_id) else { return false };
        turn.permissions.update(|allowed| {
            if let Some(mode) = request.permission_mode {
                allowed.gate.mode = mode;
            }
            if let Some(settings) = request.tool_settings {
                allowed.gate.tool_settings = settings;
            }
            if let Some(allowlist) = request.session_allowlist {
                *lock(&allowed.gate.session_allowlist) = allowlist;
            }
            if let Some(plan_mode) = request.plan_mode {
                allowed.plan_mode = plan_mode;
            }
        });
        true
    }

    /// Makes the checkpoint of a turn, if it has none. The work goes on without it.
    pub(crate) async fn checkpoint(&self, session_id: &str, turn_id: &str, reason: &str) -> Option<String> {
        let checkpoints = self.ide.checkpoints()?;
        checkpoints.ensure_turn_checkpoint(session_id, turn_id, reason).await.unwrap_or_else(|error| {
            LOG.warn(format_args!("No checkpoint for {reason}: {error:#}"));
            None
        })
    }

    /// Runs one turn (`runSharedChatTurn`). Its progress goes to the UI as [`UiEvent::ChatTurn`].
    pub async fn run_chat_turn(self: Arc<Self>, input: RunChatTurn) -> Result<ChatTurnOutcome> {
        let run_id = input.run_id.as_deref().map(js::trim).filter(|id| !id.is_empty()).map_or_else(crypto::uuid, Into::into);
        // The user can change what is allowed from here on, so the turn has its permissions before the rest is ready.
        let permissions = Permissions::from(Allowed {
            gate: PermissionGate {
                mode: input.permission_mode.unwrap_or_default(),
                tool_settings: input.tool_settings.clone().unwrap_or_default(),
                session_allowlist: Arc::new(Mutex::new(input.session_allowlist.unwrap_or_default())),
                ..Default::default()
            },
            plan_mode: input.plan_mode == Some(true),
        });
        let running = self.turns.begin(&input.session_id, &permissions);
        let cancel = running.cancel.clone();
        if self.closed.is_cancelled() {
            anyhow::bail!("Knox was closed");
        }

        let config = self.loaded_config().await?;
        let llm = self.model_of(&config, Some(&input.model_title)).await?;
        let session_id = input.session_id;
        let build = BuildAgentRequest {
            history: input.history,
            session_id: session_id.clone(),
            injected_context: input.injected_context,
            include_tools: input.include_tools,
            tool_settings: input.tool_settings,
            excluded_groups: input.excluded_groups,
            drop_search_web: input.drop_search_web,
            defer_tools: Some(self.ide.ide_settings().await.unwrap_or_default().defer_tools != Some(false)),
            tool_loop_steps: None,
            turn_tool_calls: None,
            skip_turn_context: input.skip_turn_context,
            plan_mode: input.plan_mode,
        };
        let TurnRequest { mut messages, tools, max_steps, scope, .. } = self.build_request(Some(&config), &build).await;
        let scope = Arc::new(scope);
        self.turns.set_scope(&running, &scope);

        let experimental = config.settings.experimental.as_ref();
        let workspace_dirs = self.workspace_dirs().await;
        permissions.update(|allowed| {
            allowed.gate.policy = Some(config_policy(experimental));
            allowed.gate.workspace_dirs = workspace_dirs;
        });
        let fallback = match self.host.fallback_model().filter(|title| !js::trim(title).is_empty()) {
            Some(title) => {
                self.model_of(&config, Some(js::trim(&title))).await.inspect_err(|error| LOG.warn(format_args!("No fallback model: {error:#}"))).ok()
            }
            None => None,
        };
        let hooks = Hooks::load(&*self.ide, self.host.is_trusted()).await;
        let starts_session = self.turns.mark_started(&session_id);

        let messenger = Arc::clone(&self.messenger);
        let session = session_id.clone();
        let emit = move |event| messenger.send(UiEvent::ChatTurn { session_id: session.clone(), run_id: Some(run_id.clone()), event });
        let names = tools.active.iter().chain(&tools.deferred).map(|tool| tool.name().to_string()).collect();
        let rights = Arc::new(TurnRights { permissions: permissions.clone(), tools: names, emit: Arc::new(emit) });
        let host = TurnHost {
            core: Arc::clone(&self),
            session_id: session_id.clone(),
            turn_id: input.turn_id.unwrap_or_else(|| session_id.clone()),
            model_title: input.model_title,
            turn: Arc::new(scope.tools.clone()),
            rights,
            cancel: cancel.clone(),
        };
        let completion = input.completion_options.unwrap_or_default();
        let options = LoopOptions {
            max_steps: max_steps.map(|steps| steps.saturating_sub(input.prior_steps.unwrap_or(0)).max(1)),
            doom_loop_threshold: doom_loop_threshold(experimental.and_then(|settings| settings.agent_doom_loop_threshold), profile(Some(&config))),
            earlier_calls: input.turn_tool_calls.unwrap_or_default(),
            holds_on_red_oracle: true,
            plan: Some(Arc::new(SessionPlan { store: self.tools.plans.clone(), session: Some(session_id.clone()) })),
            fallback,
            jev: Some(Arc::new(self.jev.clone())),
            completion: CompletionOptions { reasoning_effort: completion.reasoning_effort, web_search: completion.web_search, ..Default::default() },
            memory: self.memory.config(),
            ..Default::default()
        };
        let tools = LoopTools::from(tools);
        let turn = ChatTurn {
            session_id: &session_id,
            llm,
            messages: &mut messages,
            tools: &tools,
            host: &host,
            permissions: &permissions,
            hooks: hooks.as_ref(),
            starts_session,
            options,
            cancel,
        };
        let result = turn.run().await;
        Ok(ChatTurnOutcome { stopped_reason: result.stopped.as_str().into(), steps: result.steps, summary: result.summary })
    }
}

#[cfg(test)]
mod tests;
