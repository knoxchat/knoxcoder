// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A turn of the chat on the [agent loop](super::agent_loop) (K-010, `core/agent/chatTurn.ts`). It adds the user's hooks and permissions,
//! and tells the UI when the turn is done.

use super::agent_loop::{AgentLoop, Approval, Approve, LoopHost, LoopOptions, LoopResult, LoopTools};
use super::budget::{self, Block, Kind};
use anyhow::Result;
use async_trait::async_trait;
use knox_config::hooks::{HookEvent, HookInput, Hooks};
use knox_config::permissions::{PendingCall, PermissionGate, plan_mode};
use knox_config::tool_names as names;
use knox_llm::messages::content::text_of;
use knox_types::protocol::events::{ChatTurnEvent, LoopToolCall, StoppedReason};
use knox_types::{CancellationToken, ChatMessage, Llm, Tool, ToolCallError, ToolCallErrorCode};
use knox_util::js;
use serde_json::Value;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// What the user allows in a session.
#[derive(Clone, Debug, Default)]
pub struct Allowed {
    pub gate: PermissionGate,
    /// The agent only reads and plans until the user leaves Plan mode.
    pub plan_mode: bool,
}

/// [`Allowed`] as it is now. The user can change it while a turn runs, and the next call follows it (`knox/updateTurnPermissions`). Clones are
/// the same permissions.
#[derive(Clone, Debug, Default)]
pub struct Permissions(Arc<Mutex<Allowed>>);

impl From<Allowed> for Permissions {
    fn from(allowed: Allowed) -> Self {
        Self(Arc::new(Mutex::new(allowed)))
    }
}

impl Permissions {
    fn state(&self) -> MutexGuard<'_, Allowed> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn now(&self) -> Allowed {
        self.state().clone()
    }

    pub fn update(&self, change: impl FnOnce(&mut Allowed)) {
        change(&mut self.state());
    }

    /// Plan mode and the policy first, which no answer can lift, then the mode, the settings and the user. `ask` shows the question to them.
    pub async fn check(&self, tool: &Tool, call: PendingCall<'_>, ask: impl Future<Output = Result<()>>) -> Result<Approval, ToolCallError> {
        self.check_in(None, tool, call, ask).await
    }

    /// [`Permissions::check`] for work in other folders than those of the window.
    pub async fn check_in(
        &self,
        folders: Option<&[String]>,
        tool: &Tool,
        call: PendingCall<'_>,
        ask: impl Future<Output = Result<()>>,
    ) -> Result<Approval, ToolCallError> {
        let Allowed { mut gate, plan_mode } = self.now();
        if let Some(folders) = folders {
            gate.workspace_dirs = folders.to_vec();
        }
        if let Some(reason) = plan_mode::deny_reason(tool, call.args).filter(|_| plan_mode) {
            return Err(ToolCallError::new(ToolCallErrorCode::PermissionDenied, tool.name(), reason).retryable(false));
        }
        let allowed = gate.resolve(call, ask).await.map_err(|error| ToolCallError::from_error(&error, tool.name()))?;
        Ok(if allowed { Approval::Allow } else { Approval::Deny })
    }
}

/// Asks the user with a card. [`approval::resolve`](knox_config::permissions::approval::resolve) brings the answer.
pub struct AskUser<'a> {
    pub session_id: &'a str,
    pub permissions: &'a Permissions,
    pub host: &'a dyn LoopHost,
    pub cancel: &'a CancellationToken,
}

#[async_trait]
impl Approve for AskUser<'_> {
    async fn approve(&self, tool: &Tool, call: &LoopToolCall) -> Result<Approval, ToolCallError> {
        let tool_name = tool.name();
        let call_id = call.id.as_deref().unwrap_or(tool_name);
        let args = Value::Object(call.args.clone());
        let ask = |awaits_user| ChatTurnEvent::ToolAsk { call_id: call_id.into(), name: tool_name.into(), args: call.args.clone(), awaits_user };
        if tool_name == names::ASK_USER {
            // The user answers in the chat, and that starts the next turn. This one ends here.
            self.host.emit(ask(true));
            return Err(ToolCallError::cancelled(tool_name, "cancelled"));
        }
        let pending = PendingCall { tool_name, args: &args, session_id: self.session_id, call_id, cancel: self.cancel };
        let show = async {
            self.host.emit(ask(false));
            Ok(())
        };
        self.permissions.check(tool, pending, show).await
    }
}

pub struct ChatTurn<'a> {
    pub session_id: &'a str,
    pub llm: Arc<dyn Llm>,
    /// The request, as [`construct_messages`](knox_llm::messages::construct::construct_messages) and [`budget::pack`] make it.
    pub messages: &'a mut Vec<ChatMessage>,
    pub tools: &'a LoopTools,
    pub host: &'a dyn LoopHost,
    pub permissions: &'a Permissions,
    pub hooks: Option<&'a Hooks>,
    /// The first turn since the session was opened.
    pub starts_session: bool,
    pub options: LoopOptions,
    pub cancel: CancellationToken,
}

impl ChatTurn<'_> {
    /// The last event is [`ChatTurnEvent::Done`], with the result in it.
    pub async fn run(self) -> LoopResult {
        let Self { session_id, llm, messages, tools, host, permissions, hooks, starts_session, options, cancel } = self;
        let result = match before_turn(messages, hooks, starts_session).await {
            Err(reason) => LoopResult { stopped: StoppedReason::Aborted, steps: 0, summary: format!("Blocked by hook: {reason}") },
            Ok(()) => {
                let approval = &AskUser { session_id, permissions, host, cancel: &cancel };
                let result = AgentLoop { llm, messages, tools, host, approval, options, cancel: cancel.clone() }.run().await;
                if let Some(hooks) = hooks {
                    hooks.run(HookEvent::Stop, HookInput { result: Some(result.summary.clone()), ..Default::default() }).await;
                }
                result
            }
        };
        host.emit(ChatTurnEvent::Done { stopped_reason: result.stopped, steps: result.steps, summary: result.summary.clone() });
        result
    }
}

/// Runs the hooks before a turn (K-023), and adds to the request what they say. An error is the reason why the turn may not start.
async fn before_turn(messages: &mut Vec<ChatMessage>, hooks: Option<&Hooks>, starts_session: bool) -> Result<(), String> {
    let Some(hooks) = hooks else { return Ok(()) };
    let mut context = Vec::new();
    if starts_session {
        context.extend(hooks.run(HookEvent::SessionStart, HookInput::default()).await.additional_context);
    }
    if hooks.has(HookEvent::UserPromptSubmit) {
        let prompt =
            messages.iter().rev().find_map(|message| if let ChatMessage::User { content } = message { Some(text_of(content).into_owned()) } else { None });
        let submitted = hooks.run(HookEvent::UserPromptSubmit, HookInput { prompt: Some(prompt.unwrap_or_default()), ..Default::default() }).await;
        if let Some(denied) = submitted.denied {
            return Err(denied.reason);
        }
        context.extend(submitted.additional_context);
    }
    let text = context.iter().map(|text| js::trim(text)).filter(|text| !text.is_empty()).collect::<Vec<_>>().join("\n\n");
    if !text.is_empty() {
        let block = Block::new(Kind::Hooks, format!("<hook_context>\n{text}\n</hook_context>"));
        *messages = budget::pack(std::mem::take(messages), vec![block], budget::cap());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
