// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the UI sees of an iteration: the events of the loop, cut to a size that a card shows.

use super::{AutonomousHost, LOG};
use crate::turn::agent_loop::{Approval, Approve, LoopHost, LoopTools};
use crate::turn::chat::AskUser;
use async_trait::async_trait;
use knox_llm::messages::content::text_of;
use knox_types::protocol::events::{AutonomousEvent, ChatTurnEvent, LoopToolCall};
use knox_types::{AssistantMessage, CancellationToken, ContextItem, Tool, ToolCallError};
use knox_util::js;
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard, PoisonError};

const MAX_CHARS: usize = 4000;
const MAX_ITEMS: usize = 8;

pub(super) fn shorten(text: &str) -> String {
    if js::len(text) <= MAX_CHARS { text.into() } else { format!("{}\n…(truncated)", js::truncate(text, MAX_CHARS)) }
}

fn shorten_args(args: Map<String, Value>) -> Map<String, Value> {
    match js::stringify(&args) {
        Ok(text) if js::len(&text) <= MAX_CHARS => args,
        Ok(text) => Map::from_iter([("_truncated".into(), true.into()), ("preview".into(), js::truncate(&text, MAX_CHARS).into())]),
        Err(_) => Map::new(),
    }
}

/// What the UI is told of an event of a loop, if anything. Also for the questions of the agents that a tool starts
/// ([`TurnRights::emit`](crate::turn::rights::TurnRights)).
pub fn event_of(event: ChatTurnEvent) -> Option<AutonomousEvent> {
    Some(match event {
        ChatTurnEvent::ToolAsk { call_id, name, args, .. } => AutonomousEvent::ToolAsk { call_id, name, args: shorten_args(args) },
        ChatTurnEvent::ToolStart { call_id, name, args } => AutonomousEvent::ToolStart { call_id, name, args: shorten_args(args) },
        ChatTurnEvent::ToolEnd { call_id, name, ok, output, error } => {
            let output = match error {
                Some(error) => vec![ContextItem::new("Tool Call Error", "failed", shorten(&error))],
                None => output.into_iter().take(MAX_ITEMS).map(|item| ContextItem { content: shorten(&item.content), ..item }).collect(),
            };
            AutonomousEvent::ToolEnd { call_id, name, ok, output }
        }
        ChatTurnEvent::Step(step) => {
            let content = shorten(&text_of(&step.assistant.content));
            if js::trim(&content).is_empty() {
                return None;
            }
            AutonomousEvent::Assistant { content }
        }
        _ => return None,
    })
}

/// The host of one iteration.
pub(super) struct Shown<'a> {
    host: &'a dyn AutonomousHost,
    tools: &'a LoopTools,
    cancel: &'a CancellationToken,
    turn_id: String,
    seen: Mutex<Seen>,
}

#[derive(Default)]
struct Seen {
    /// The names of the tools that ran.
    ran: Vec<String>,
    /// The questions that have no answer yet.
    asked: HashSet<String>,
    /// Whether there is a checkpoint, once it was time for one.
    checkpoint: Option<bool>,
}

impl<'a> Shown<'a> {
    pub fn new(host: &'a dyn AutonomousHost, tools: &'a LoopTools, cancel: &'a CancellationToken, turn_id: String) -> Self {
        Self { host, tools, cancel, turn_id, seen: Mutex::default() }
    }

    fn seen(&self) -> MutexGuard<'_, Seen> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The tools that ran, and whether there is a checkpoint.
    pub fn end(self) -> (Vec<String>, bool) {
        let seen = self.seen.into_inner().unwrap_or_else(PoisonError::into_inner);
        (seen.ran, seen.checkpoint == Some(true))
    }
}

#[async_trait]
impl LoopHost for Shown<'_> {
    fn emit(&self, event: ChatTurnEvent) {
        match &event {
            ChatTurnEvent::ToolStart { name, .. } => self.seen().ran.push(name.clone()),
            ChatTurnEvent::ToolAsk { call_id, .. } => drop(self.seen().asked.insert(call_id.clone())),
            _ => {}
        }
        if let Some(event) = event_of(event) {
            self.host.show(event);
        }
    }

    async fn before_tools(&self, assistant: &AssistantMessage, calls: &[LoopToolCall]) {
        let active = self.tools.active();
        let only_reads = |call: &LoopToolCall| active.iter().any(|tool| tool.name() == call.name && tool.readonly);
        if self.seen().checkpoint.is_none() && !calls.iter().all(only_reads) {
            let taken = self.cancel.run_until_cancelled(self.host.checkpoint(&self.turn_id)).await;
            let taken = taken.unwrap_or(Ok(false)).unwrap_or_else(|error| {
                LOG.warn(format!("No checkpoint before the changes of {}: {error:#}", self.turn_id));
                false
            });
            self.seen().checkpoint = Some(taken);
        }
        self.host.before_tools(assistant, calls).await;
    }

    async fn run(&self, tool: &Tool, call: &LoopToolCall) -> Result<Vec<ContextItem>, ToolCallError> {
        self.host.run(tool, call).await
    }

    fn missing_tool(&self, name: &str) -> String {
        self.host.missing_tool(name)
    }
}

/// Asks the user as the chat does, and takes the question back when the call does not run.
pub(super) struct Ask<'a> {
    pub user: AskUser<'a>,
    pub shown: &'a Shown<'a>,
}

/// A question. When it is dropped without a yes, its card is closed.
struct Question<'a> {
    shown: &'a Shown<'a>,
    name: &'a str,
    call_id: &'a str,
    allowed: bool,
}

impl Drop for Question<'_> {
    fn drop(&mut self) {
        if self.shown.seen().asked.remove(self.call_id) && !self.allowed {
            let output = vec![ContextItem::new("Agent", "permission-denied", "The user denied this tool call.")];
            self.shown.host.show(AutonomousEvent::ToolEnd { call_id: self.call_id.into(), name: self.name.into(), ok: false, output });
        }
    }
}

#[async_trait]
impl Approve for Ask<'_> {
    async fn approve(&self, tool: &Tool, call: &LoopToolCall) -> Result<Approval, ToolCallError> {
        let name = tool.name();
        let mut question = Question { shown: self.shown, name, call_id: call.id.as_deref().unwrap_or(name), allowed: false };
        let answer = self.user.approve(tool, call).await;
        question.allowed = matches!(answer, Ok(Approval::Allow));
        answer
    }
}
