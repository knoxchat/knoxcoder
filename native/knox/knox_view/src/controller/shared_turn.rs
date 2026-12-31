// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A turn on the agent's loop (K-010, `gui/controller/sharedTurn.ts`). The host runs it to its end and reports what
//! happens; here that becomes text and tool cards. A permission card answers the loop, as with `/autonomous`.

use std::sync::Arc;

use anyhow::Result;
use knox_types::protocol::events::{ChatTurnEvent, Hold, LoopStep, LoopToolCall, StoppedReason, StreamRetry};
use knox_types::protocol::turn::{RunChatTurn, TurnCompletionOptions};
use knox_types::{AssistantMessage, CancellationToken, ChatRole, ContextItem, ToolStatus};
use knox_util::{clock, crypto};
use serde_json::{Map, Value};
use tokio::sync::{mpsc, oneshot};

use super::Controller;
use super::tools::finish_generating;
use crate::agent_request::{failure_text, prior_calls, to_model};
use crate::session_history::output_item;
use crate::sessions::is_settled;
use crate::state::{HistoryItem, ToolCall, ToolOutputItem, chat};
use crate::stream_error::StreamError;
use crate::stream_text::message_text;

/// Errors that end a call without an error card: the model was told why.
const TOLD_ERRORS: [&str; 2] = ["permission_denied", "doom_loop"];

struct OpenTurn {
    session_id: String,
    /// Events of an older turn have another one.
    run_id: String,
    /// The calls that ask the user. The answer starts the next turn.
    asked: Vec<String>,
    done: CancellationToken,
}

#[derive(Default)]
pub(super) struct Work(Option<OpenTurn>);

impl Work {
    pub fn is_open(&self) -> bool {
        self.0.is_some()
    }

    /// Ignores the events from now on. `true`: a turn was open.
    pub fn end(&mut self) -> bool {
        self.0.take().inspect(|turn| turn.done.cancel()).is_some()
    }
}

/// Handled in the order in which they were sent, also when one has to wait for a save.
pub(super) enum TurnMessage {
    Event {
        session_id: String,
        run_id: Option<String>,
        event: ChatTurnEvent,
    },
    /// Everything before it was handled.
    Reached(oneshot::Sender<()>),
}

impl Controller {
    pub(super) fn is_shared_turn(&self) -> bool {
        self.work().turn.is_open()
    }

    /// Runs one turn, until its last event is drawn.
    pub(super) async fn run_shared_turn(self: &Arc<Self>) -> Result<()> {
        let (run_id, done) = (crypto::uuid(), CancellationToken::new());
        let session_id = self.store.read(|state| state.chat.session_id.clone());
        let (injected_context, seed, no_context) = {
            let mut work = self.work();
            work.stream.live.restart();
            work.turn.0 = Some(OpenTurn { session_id: session_id.clone(), run_id: run_id.clone(), asked: Vec::new(), done: done.clone() });
            (work.stream.inject.clone(), std::mem::take(&mut work.stream.seed_session_doom), work.stream.no_context)
        };
        let request = self.store.read(|state| {
            let title = state.models.title();
            let chosen = state.models.selected.clone().filter(|title| !title.is_empty());
            let user = state.chat.history.iter().rfind(|item| item.role == ChatRole::User);
            RunChatTurn {
                history: to_model(&state.chat.history),
                session_id: session_id.clone(),
                injected_context,
                include_tools: true,
                tool_settings: Some(state.tools.settings.clone()),
                excluded_groups: Some(state.tools.excluded_groups.clone()),
                drop_search_web: Some(state.drops_web_search()),
                model_title: title.into(),
                view_read_model_title: chosen.clone(),
                real_time_search_model_title: chosen,
                permission_mode: Some(state.chat.permission_mode),
                session_allowlist: Some(state.tools.session_allowlist.clone()),
                completion_options: Some(TurnCompletionOptions { reasoning_effort: state.effort(), web_search: state.web_search() }),
                turn_id: Some(user.map_or(session_id, |item| item.id.clone())),
                run_id: Some(run_id.clone()),
                turn_tool_calls: Some(prior_calls(&state.chat.history, seed)),
                prior_steps: Some(state.chat.tool_loop_steps),
                skip_turn_context: Some(no_context),
                plan_mode: Some(state.chat.plan_mode),
            }
        });
        let result = self.ask(request).await;
        if result.is_ok() {
            done.cancelled().await;
        } else {
            self.events_drawn().await;
        }
        let mut work = self.work();
        if work.turn.0.as_ref().is_some_and(|turn| turn.run_id == run_id) {
            work.turn.end();
        }
        result.map(drop)
    }

    /// Draws the events that arrived until now.
    async fn events_drawn(&self) {
        let (reached, wait) = oneshot::channel();
        if self.events.send(TurnMessage::Reached(reached)).is_ok() {
            // An error means that the view closed.
            _ = wait.await;
        }
    }

    pub(super) async fn draw_events(self: Arc<Self>, mut events: mpsc::UnboundedReceiver<TurnMessage>) {
        while let Some(message) = events.recv().await {
            match message {
                TurnMessage::Event { session_id, run_id, event } => {
                    let is_open = self.work().turn.0.as_ref().is_some_and(|turn| turn.session_id == session_id && run_id.is_none_or(|id| turn.run_id == id));
                    if is_open {
                        self.draw_event(event).await;
                    }
                }
                // Nobody waits any more after Stop.
                TurnMessage::Reached(reached) => _ = reached.send(()),
            }
        }
    }

    async fn draw_event(self: &Arc<Self>, event: ChatTurnEvent) {
        if !matches!(event, ChatTurnEvent::Done { .. }) {
            // Stop stays while anything still arrives.
            self.store.update_if(|state| !std::mem::replace(&mut state.chat.is_streaming, true));
        }
        match event {
            ChatTurnEvent::Chunk(chunk) => {
                self.store.update_if(|state| state.chat.stream_retry.take().is_some());
                self.add_chunk(&chunk);
            }
            ChatTurnEvent::Retry(retry) => self.retry_reply(&retry),
            ChatTurnEvent::Assistant { assistant, tool_calls } => self.complete_reply(&assistant, tool_calls),
            ChatTurnEvent::ToolAsk { call_id, name, args, .. } if self.tool(&call_id).is_none() => {
                self.show_child_call(call_id.clone(), name, args);
                self.show_project_rule(&call_id);
            }
            ChatTurnEvent::ToolAsk { call_id, awaits_user, .. } => {
                self.change_tool(&call_id, |call| call.awaiting_approval = true);
                if !awaits_user {
                    self.show_project_rule(&call_id);
                } else if let Some(turn) = &mut self.work().turn.0 {
                    turn.asked.push(call_id);
                }
            }
            ChatTurnEvent::ToolStart { call_id, .. } => self.change_tool(&call_id, |call| {
                if call.status == ToolStatus::Generated {
                    call.status = ToolStatus::Calling;
                }
            }),
            ChatTurnEvent::ToolEnd { call_id, ok, output, error, .. } => self.settle_tool(&call_id, ok, output, error.as_deref()),
            ChatTurnEvent::Step(step) => self.end_step(*step).await,
            ChatTurnEvent::Hold(hold) => self.hold_reply(hold).await,
            ChatTurnEvent::PromptLog(log) => self.record_prompt_log(*log),
            ChatTurnEvent::Done { stopped_reason, summary, .. } => self.end_shared_turn(stopped_reason, &summary).await,
        }
    }

    /// The request failed and starts again, so what it gave until then goes.
    fn retry_reply(&self, retry: &StreamRetry) {
        self.store.update(|state| {
            let StreamRetry { attempt, max_attempts, using_fallback, .. } = *retry;
            state.chat.stream_retry = Some(chat::StreamRetry { attempt, max_attempts, using_fallback });
            state.chat.history.finish_thinking(clock::now_ms());
            let mut work = self.work();
            if work.stream.live.is_split {
                state.chat.history.truncate(state.chat.history.len() - 1);
            }
            if let Some(reply) = state.chat.history.last_reply() {
                *reply = HistoryItem { id: std::mem::take(&mut reply.id), ..HistoryItem::reply() };
            }
            work.stream.live.restart();
        });
    }

    /// The reply is complete: the loop has its text without tool markup, and the ids and arguments of its calls. Text that
    /// the chat shows in a reply before the calls is not repeated with them.
    fn complete_reply(&self, assistant: &AssistantMessage, calls: Vec<LoopToolCall>) {
        {
            let mut work = self.work();
            let live = &mut work.stream.live;
            live.text.finish();
            if !live.is_split {
                live.text.content = message_text(&assistant.content);
            }
            let mut streamed = std::mem::take(&mut live.calls).into_iter();
            let complete = |call: LoopToolCall| {
                let streamed = streamed.next();
                let id = call.id.filter(|id| !id.is_empty()).or_else(|| streamed.as_ref().map(|call| call.id.clone())).unwrap_or_else(crypto::uuid);
                let arguments = call.raw_arguments.unwrap_or_else(|| serde_json::Value::Object(call.args.clone()).to_string());
                let new = ToolCall { parsed_args: call.args, ..ToolCall::new(id, call.name, arguments, ToolStatus::Generated) };
                ToolCall { questions: streamed.map(|call| call.questions).unwrap_or_default(), ..new }
            };
            live.calls = calls.into_iter().map(complete).collect();
            finish_generating(&mut live.calls);
            live.is_new = true;
        }
        self.show_live();
        self.store.update(|state| state.chat.history.finish_thinking(clock::now_ms()));
    }

    /// Asks for a call of a subagent. Whatever ends it, [`Controller::settle_tool`] takes the question back.
    fn show_child_call(&self, id: String, name: String, args: Map<String, Value>) {
        let arguments = Value::Object(args.clone()).to_string();
        let call = ToolCall { parsed_args: args, awaiting_approval: true, ..ToolCall::new(id, name, arguments, ToolStatus::Generated) };
        self.store.update(|state| state.chat.child_calls.push(call));
    }

    fn settle_tool(&self, id: &str, ok: bool, output: Vec<ContextItem>, error: Option<&str>) {
        let (name, description) = (self.text("toolCallErrorName"), self.text("toolCallFailed"));
        self.store.update(|state| {
            state.chat.child_calls.retain(|call| call.id != id);
            let Some(call) = state.chat.history.tool_mut(id).filter(|call| !is_settled(call.status)) else { return };
            let mut items: Vec<_> = output.into_iter().map(output_item).collect();
            if ok || error.is_some_and(|error| TOLD_ERRORS.contains(&error)) {
                return call.settle(ToolStatus::Done, items);
            }
            if items.is_empty() {
                let content = failure_text(&call.name, error.unwrap_or_default(), false);
                items.push(ToolOutputItem { name: Some(name), description: Some(description), content });
            }
            call.settle(ToolStatus::Errored, items);
        });
    }

    /// All results are in. Denied calls and those of a loop had no event of their own.
    async fn end_step(self: &Arc<Self>, step: LoopStep) {
        let asked = self.work().turn.0.as_ref().map(|turn| turn.asked.clone()).unwrap_or_default();
        for (call, result) in step.tool_calls.into_iter().zip(step.results) {
            if let Some(id) = call.id.filter(|id| !asked.contains(id)) {
                self.settle_tool(&id, result.ok, result.output, result.error.as_deref());
            }
        }
        self.begin_next_step().await;
    }

    /// The loop did not let the reply end the turn.
    async fn hold_reply(self: &Arc<Self>, hold: Hold) {
        self.show_live();
        self.store.update(|state| state.chat.history.last_reply().map(|reply| reply.hold = Some(hold)));
        self.begin_next_step().await;
    }

    async fn begin_next_step(self: &Arc<Self>) {
        self.store.update(|state| state.chat.tool_loop_steps += 1);
        self.next_reply();
        self.save_current_session(true).await;
    }

    async fn end_shared_turn(self: &Arc<Self>, reason: StoppedReason, summary: &str) {
        self.show_live();
        self.store.update(|state| {
            state.chat.stream_retry = None;
            state.chat.child_calls.clear();
            state.chat.history.finish_thinking(clock::now_ms());
            state.drop_blank_reply();
            if reason == StoppedReason::Error {
                state.chat.stream_error = Some(StreamError::in_chat(if summary.is_empty() { "Agent loop error" } else { summary }, state));
            }
        });
        let (awaits_user, done) = {
            let work = self.work();
            let Some(turn) = &work.turn.0 else { return };
            (!turn.asked.is_empty(), turn.done.clone())
        };
        // Both copy the chat before the next message can go into it.
        let finished = (!awaits_user).then(|| self.finished_turn());
        let mut save = std::pin::pin!(self.save_current_session(true));
        let is_saved = futures::poll!(&mut save).is_ready();
        done.cancel();
        if !is_saved {
            save.await;
        }
        if let Some(mut finished) = finished {
            self.store.read(|state| {
                if state.chat.session_id == finished.session_id {
                    finished.title.clone_from(&state.chat.title);
                }
            });
            self.finish_turn(finished);
        }
    }
}
