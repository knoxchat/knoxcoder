// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A turn: from the message of the user to the end of the reply (`gui/controller/stream.ts`).

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use futures::StreamExt;
use futures::future::join_all;
use knox_types::protocol::core::*;
use knox_types::protocol::events::EditStatus;
use knox_types::protocol::host::{AcceptDiff, ApplyToFile, EditSendPrompt, RejectDiff};
use knox_types::protocol::jobs::JobAction;
use knox_types::protocol::turn::{BuildAgentRequest, CancelChatTurn, FinishTurn, HydrateAssistant, MemoryBuildContext, StartTurn};
use knox_types::{
    CancellationToken, ChatMessage, ChatRole, ChatStreamItem, CompletionOptions, ContextItem, FunctionCallDelta, Position, PromptLog, Range, RangeInFile,
    RangeInFileWithContents, SlashCommandDescription, Tool, ToolCallDelta,
};
use knox_util::{clock, crypto, js};

use super::tools::finish_generating;
use super::{Controller, LOG, message};
use crate::agent_request::*;
use crate::code_block::{next_to_apply, pending};
use crate::context_meter::{ContextUsage, context_limit};
use crate::edit::{is_single_range, multifile_prompt};
use crate::input::Doc;
use crate::input::commands::find_command;
use crate::input::doc::bare_command;
use crate::input::slash::{expand_prompt, leading};
use crate::input::submit::{can_submit, is_blocked_by_tool, uses_active_file};
use crate::links::{missing_symbols, parse_symbols};
use crate::queue::{QueuedMessage, TurnEnd, enqueue, next_to_send};
use crate::session_history::{attached, context_items};
use crate::state::chat::{Autonomous, AutonomousStatus};
use crate::state::panels::{ReviewAction, WorktreeAction};
use crate::state::recipes::{RecipeSource, TurnRecipe};
use crate::state::{AttachedContext, ChatMode, CodeToEdit, HistoryItem, State, ToolCall};
use crate::stream_error::StreamError;
use crate::stream_text::StreamText;
use crate::task_plan::TaskPlan;
use crate::tools::args::merge;
use crate::{agent_request, chrome};

const START_LIMIT: Duration = Duration::from_secs(5);
const AUTO_CONTEXT_LIMIT: Duration = Duration::from_millis(2500);
/// How often text that streams is drawn.
const DRAW_INTERVAL: Duration = Duration::from_millis(50);

/// A message to send.
#[derive(Clone, Debug, Default)]
pub(super) struct Submit {
    /// Instead of what is in the composer.
    pub text: Option<String>,
    pub doc: Option<Doc>,
    pub images: Option<Vec<String>>,
    /// The message that it replaces, with everything after it.
    pub index: Option<usize>,
    /// Alt was held: the open file goes along when it otherwise does not, and the other way round.
    pub alt: bool,
    pub no_context: Option<bool>,
    /// Its id in the queue.
    pub queued: Option<String>,
}

#[derive(Clone, Default)]
struct Turn {
    id: u64,
    cancel: CancellationToken,
    /// Set once the next one can begin.
    ended: CancellationToken,
}

/// What the user's message asks for.
struct Request {
    turn: Turn,
    /// The id of the message in the chat.
    user: String,
    doc: Doc,
    text: String,
    no_context: bool,
    is_resubmitted: bool,
    /// A command that code runs in place of the model.
    command: Option<SlashCommandDescription>,
    autonomous_goal: Option<String>,
}

enum Begun {
    Turn(Request),
    /// Edit mode with one range: the host changes the file, and the chat stays empty.
    Edit(Doc, String),
}

/// The reply that is being streamed.
#[derive(Default)]
pub(super) struct Live {
    pub text: StreamText,
    pub calls: Vec<ToolCall>,
    /// To complete the names of the calls.
    tools: Vec<Tool>,
    /// The chat does not show the newest text yet.
    pub is_new: bool,
    /// The text before the calls has a reply of its own.
    pub is_split: bool,
    is_scheduled: bool,
}

#[derive(Default)]
pub(super) struct Work {
    /// The newest turn. Its token is cancelled by Stop.
    turn: Turn,
    is_running: bool,
    pub no_context: bool,
    /// What goes to the model next to the message: memories, a note about a restored checkpoint, a recipe.
    pub inject: Option<String>,
    pub recipe_hint: Option<String>,
    /// K-066: Execute looks for loops in the whole session.
    pub seed_session_doom: bool,
    pub live: Live,
}

impl Live {
    pub fn restart(&mut self) {
        (self.text, self.calls, self.is_new, self.is_split) = (StreamText::default(), Vec::new(), false, false);
    }

    /// Shows the reply so far. A card that the user opened or closed stays so.
    fn write(&mut self, state: &mut State) {
        self.is_new = false;
        let now = clock::now_ms();
        if !state.chat.history.iter().any(|item| item.role == ChatRole::Assistant) {
            state.chat.history.push(HistoryItem::reply());
        }
        // Thinking and tools go on after `is_streaming` was cleared, and Stop has to stay.
        state.chat.is_streaming = true;
        let Some(reply) = state.chat.history.last_reply() else { return };
        let mut calls = self.calls.clone();
        for (call, shown) in calls.iter_mut().zip(&reply.tool_calls) {
            call.collapsed = shown.collapsed;
        }
        reply.tool_calls = calls;
        reply.content.clone_from(&self.text.content);
        if !self.text.thinking.is_empty() {
            reply.thinking = Some(self.text.thinking.clone());
            reply.thinking_active = self.text.in_think_tag || (self.text.content.is_empty() && self.calls.is_empty());
            reply.thinking_start_at.get_or_insert(now);
            reply.thinking_end_at = (!reply.thinking_active).then(|| reply.thinking_end_at.unwrap_or(now));
            reply.redacted_thinking = self.text.redacted.clone().or(reply.redacted_thinking.take());
            reply.thinking_signature = self.text.signature.clone().or(reply.thinking_signature.take());
        }
    }
}

impl From<&CodeToEdit> for RangeInFile {
    fn from(code: &CodeToEdit) -> Self {
        let range = code.range.unwrap_or_default();
        let [start, end] = [range.start, range.end].map(|at| Position { line: at.line, character: at.character.unwrap_or(0) });
        Self { filepath: code.filepath.clone(), range: Range { start, end } }
    }
}

/// The message as the model gets it, the command that it starts with and the goal of `/autonomous` (KN-374).
fn resolve_command(doc: &Doc, text: String, commands: &[SlashCommandDescription]) -> (String, Option<SlashCommandDescription>, Option<String>) {
    let typed = leading(&text);
    let Some(name) = doc.slash().or(typed.map(|(name, _)| name)) else { return (text, None, None) };
    let rest = typed.map_or_else(|| js::trim(text.trim_start_matches('/').trim_start_matches(bare_command(name))), |(_, rest)| rest).to_string();
    match find_command(name, commands) {
        Some(command) => match command.prompt.as_deref().filter(|prompt| !prompt.is_empty()) {
            Some(prompt) => (expand_prompt(prompt, &rest), None, None),
            None if bare_command(&command.name) == "autonomous" => (text, None, Some(js::trim(&rest).into())),
            None => (text, Some(command), None),
        },
        None => (text, None, None),
    }
}

fn tool_deltas(chunk: &ChatMessage) -> &[ToolCallDelta] {
    match chunk {
        ChatMessage::Assistant(message) => message.tool_calls.as_deref().unwrap_or_default(),
        _ => &[],
    }
}

impl State {
    /// Whether the provider searches the web, or cannot be asked: then the model gets no search tool.
    pub(super) fn drops_web_search(&self) -> bool {
        (self.models.web_search_supported && self.models.web_search_enabled) || self.models.title().is_empty()
    }

    /// The effort for the next request, if the model has any.
    pub(super) fn effort(&self) -> Option<String> {
        self.models.reasoning_effort.clone().filter(|effort| !self.models.reasoning_efforts.is_empty() && !effort.is_empty())
    }

    pub(super) fn web_search(&self) -> Option<bool> {
        self.models.web_search_supported.then_some(self.models.web_search_enabled)
    }

    /// Takes away the empty reply that nothing filled.
    pub(super) fn drop_blank_reply(&mut self) {
        let history = &mut self.chat.history;
        if history.last().is_some_and(|item| item.is_blank_reply()) {
            history.truncate(history.len() - 1);
        }
    }

    pub(super) fn append_to_reply(&mut self, text: &str) {
        if let Some(reply) = self.chat.history.trailing_reply() {
            if !reply.content.is_empty() {
                reply.content.push_str("\n\n");
            }
            reply.content.push_str(text);
        }
    }
}

impl Controller {
    /// Sends `text` as if the user had typed it: a starter, or a button in the chat.
    pub fn send_text(self: &Arc<Self>, text: &str) {
        self.submit(Submit { text: Some(text.into()), ..Submit::default() });
    }

    /// Asks for the rest of a reply that was cut off.
    pub fn continue_reply(self: &Arc<Self>) {
        self.send_text(&self.text("continueFromWhereYouLeftOff"));
    }

    /// Starts a turn, unless one runs or a permission waits.
    pub(super) fn submit(self: &Arc<Self>, submit: Submit) {
        if submit.index.is_some() && self.store.read(|state| state.chat.is_streaming || is_blocked_by_tool(state)) {
            self.cancel();
        }
        match self.begin(submit) {
            Some(Begun::Turn(request)) => {
                self.close_picker();
                self.ensure_session_id();
                let title = self.fallback_title();
                self.store.update(|state| {
                    if state.chat.title.is_empty() {
                        let id = state.chat.session_id.clone();
                        state.sync_tab(&id, &title);
                        state.chat.title = title;
                    }
                });
                self.run(|this| async move { this.run_turn(request).await });
            }
            Some(Begun::Edit(doc, text)) => {
                self.close_picker();
                self.run(|this| async move { this.send_edit_prompt(&doc, &text).await });
            }
            None => {}
        }
    }

    /// Takes the message into the chat. The check and the change are one step, so two senders cannot both start a turn.
    fn begin(&self, submit: Submit) -> Option<Begun> {
        self.store.update(|state| {
            let is_resubmitted = submit.index.is_some();
            let is_typed = submit.text.is_none() && submit.doc.is_none();
            if submit.text.is_none() {
                state.chat.execute_plan_turn = false;
            }
            let composer = &state.composer;
            let doc = submit.doc.unwrap_or_else(|| submit.text.as_deref().map_or_else(|| composer.doc.clone(), Doc::from_text));
            let images = submit.images.unwrap_or_else(|| {
                let attached = composer.images.iter().map(|image| &image.url).chain(&composer.historical_images);
                if is_typed { attached.collect::<indexmap::IndexSet<_>>().into_iter().cloned().collect() } else { Vec::new() }
            });
            if !can_submit(state, &doc, !images.is_empty(), is_resubmitted) {
                return None;
            }
            if let Some(id) = &submit.queued {
                state.chat.queue.retain(|message| message.id != *id);
            }
            let text = js::trim(&doc.to_text()).to_string();
            let (text, command, autonomous_goal) = resolve_command(&doc, text, &state.settings.slash_commands);
            let no_context = submit.no_context.unwrap_or_else(|| !uses_active_file(&state.settings.default_context, submit.alt));
            if is_single_range(state.chat.mode, &state.edit.code) {
                state.chat.is_gathering_context = true;
                return Some(Begun::Edit(doc, text));
            }

            let user = HistoryItem {
                images,
                input_doc: Some(doc.clone()),
                context_items: state.composer.context_items.clone(),
                prompt_preamble: (state.chat.mode == ChatMode::Edit).then(|| multifile_prompt(&state.edit.code)),
                created_at: Some(clock::now_iso()),
                ..HistoryItem::new(ChatRole::User, text.clone())
            };
            let user_id = user.id.clone();
            if let Some(index) = submit.index.or(state.chat.editing_user.filter(|_| is_typed)) {
                state.chat.history.truncate(index);
                state.composer.edited_doc = Doc::default();
                state.composer.historical_images.clear();
            } else if is_typed {
                state.composer.clear_message();
            }
            state.chat.history.push(user);
            state.chat.history.push(HistoryItem::reply());
            let chat = &mut state.chat;
            (chat.is_streaming, chat.is_gathering_context, chat.auto_scroll) = (true, true, true);
            (chat.editing_user, chat.stream_error, chat.stream_retry) = (None, None, None);
            chat.tool_loop_steps = 0;
            state.recipes.current = None;
            let turn = self.start_turn(state);
            let mut work = self.work();
            (work.stream.no_context, work.stream.inject, work.stream.recipe_hint) = (no_context, None, None);
            Some(Begun::Turn(Request { turn, user: user_id, doc, text, no_context, is_resubmitted, command, autonomous_goal }))
        })
    }

    fn start_turn(&self, state: &State) -> Turn {
        let mut work = self.work();
        let turn = Turn { id: work.stream.turn.id + 1, ..Turn::default() };
        work.stream.turn = turn.clone();
        work.stream.is_running = true;
        work.stream.live = Live { tools: state.tools.tools.clone(), ..Live::default() };
        turn
    }

    async fn run_turn(self: &Arc<Self>, request: Request) {
        let turn = request.turn.clone();
        turn.cancel.run_until_cancelled(self.answer(request, turn.cancel.clone())).await;
        self.end_turn(&turn);
    }

    /// Goes on after the results of tools that the user settled.
    pub(super) fn continue_turn(self: &Arc<Self>) {
        let (previous, is_running) = {
            let work = self.work();
            (work.stream.turn.clone(), work.stream.is_running)
        };
        self.run(|this| async move {
            // The turn that asked may still be about to end.
            if is_running {
                previous.ended.cancelled().await;
            }
            if previous.cancel.is_cancelled() {
                return;
            }
            let turn = this.store.update(|state| {
                if chrome::turn_is_active(state) || !should_continue(&state.chat.history) {
                    return None;
                }
                state.chat.tool_loop_steps += 1;
                state.chat.is_streaming = true;
                state.chat.history.push(HistoryItem::reply());
                Some(this.start_turn(state))
            });
            if let Some(turn) = turn {
                turn.cancel.run_until_cancelled(this.run_round(None, turn.cancel.clone())).await;
                this.end_turn(&turn);
            }
        });
    }

    /// The turn is over, unless a newer one took its place.
    fn end_turn(self: &Arc<Self>, turn: &Turn) {
        {
            let mut work = self.work();
            if work.stream.turn.id != turn.id {
                return turn.ended.cancel();
            }
            work.stream.is_running = false;
        }
        let (has_worktree, has_review) = self.store.update(|state| {
            (state.chat.is_streaming, state.chat.is_gathering_context) = (false, false);
            state.chat.history.finish_thinking(clock::now_ms());
            (state.panels.worktree.state.enabled, state.panels.review.enabled)
        });
        turn.ended.cancel();
        self.run(|this| async move { this.refresh_git(true).await });
        if has_worktree {
            self.run(|this| async move { this.run_worktree(WorktreeAction::Status).await });
        }
        if has_review {
            self.run(|this| async move { this.run_review(ReviewAction::Status, None).await });
        }
        self.send_next_queued(turn);
    }

    async fn answer(self: &Arc<Self>, request: Request, cancel: CancellationToken) {
        let Request { user, doc, text, no_context, is_resubmitted, command, autonomous_goal, .. } = request;
        // ORG-045: the Department takes the message before the turn is counted, or hands it back.
        let is_plain = autonomous_goal.is_none() && command.is_none() && !is_resubmitted;
        if is_plain && self.store.read(|state| state.org.department_mode) && self.route_to_department(&text).await {
            return self.save_current_session(true).await;
        }
        let items = self.gather_context(&doc, &text, no_context).await;
        if !items.is_empty() {
            self.store.update(|state| state.chat.history.by_id(&user).map(|item| item.context_items = items));
        }
        let memory_limit = self.announce_turn(&text).await;
        if let Some(goal) = autonomous_goal {
            self.store.update(|state| state.chat.is_gathering_context = false);
            return self.run_autonomous(&goal).await;
        }
        // MC-30, MC-35: a verified recipe can answer without the model.
        if self.resolve_recipe().await {
            self.save_current_session(true).await;
            return self.finish_turn(self.finished_turn());
        }
        let memory = self.build_memory(&text, memory_limit).await;
        let notice = self.store.update(|state| {
            state.chat.is_gathering_context = false;
            let id = state.chat.session_id.clone();
            state.chat.restore_notice.take_if(|notice| notice.session_id == id).map(|notice| notice.content)
        });
        {
            let mut work = self.work();
            let hint = work.stream.recipe_hint.take();
            let parts: Vec<_> = turn_inject(memory.as_deref(), notice.as_deref()).into_iter().chain(hint).filter(|part| !part.is_empty()).collect();
            work.stream.inject = Some(parts.join("\n\n")).filter(|inject| !inject.is_empty());
        }
        let command = command.map(|command| {
            self.store.read(|state| {
                let index = state.chat.history.iter().position(|item| item.id == user).unwrap_or_default();
                SlashCommandCall {
                    command,
                    input: text,
                    context_items: state.chat.history.get(index).map(|item| context_items(item)).unwrap_or_default(),
                    history_index: index,
                    selected_code: state.edit.code.iter().map(RangeInFile::from).collect(),
                }
            })
        });
        self.run_round(command, cancel).await;
    }

    /// One answer of the model: a whole turn on the agent's loop, or a single reply without tools (K-010).
    async fn run_round(self: &Arc<Self>, command: Option<SlashCommandCall>, cancel: CancellationToken) {
        let has_tools = self.store.read(|state| state.chat.mode == ChatMode::Agent && state.models.tools_supported);
        let result = if has_tools && command.is_none() { self.run_shared_turn().await } else { self.stream_reply(command, cancel).await };
        if let Err(error) = result {
            self.fail_turn(&message(&error));
        }
    }

    pub(super) fn fail_turn(&self, message: &str) {
        self.show_live();
        self.store.update(|state| {
            state.chat.history.finish_thinking(clock::now_ms());
            state.chat.stream_error = Some(StreamError::in_chat(message, state));
            state.chat.history.cancel_tools();
        });
    }

    async fn stream_reply(self: &Arc<Self>, slash_command: Option<SlashCommandCall>, cancel: CancellationToken) -> Result<()> {
        let messages = self.build_request().await;
        let request = self.store.read(|state| StreamChat {
            messages,
            title: state.models.title().into(),
            completion_options: CompletionOptions { reasoning_effort: state.effort(), web_search: state.web_search(), ..CompletionOptions::default() },
            slash_command,
        });
        let mut stream = self.host.stream_chat(request, cancel).await?;
        let mut log = None;
        while let Some(item) = stream.next().await {
            match item? {
                ChatStreamItem::Chunk(chunk) => self.add_chunk(&chunk),
                ChatStreamItem::Done(end) => log = Some(end),
            }
        }
        self.finish_reply().await;
        if let Some(log) = log {
            self.record_prompt_log(*log);
        }
        self.ensure_checkpoint().await;
        self.save_current_session(true).await;
        self.finish_turn(self.finished_turn());
        Ok(())
    }

    /// The host builds the messages: system prompt, context and compaction. Without it the plain transcript goes.
    async fn build_request(&self) -> Vec<ChatMessage> {
        let (inject, seed) = {
            let mut work = self.work();
            (work.stream.inject.clone(), std::mem::take(&mut work.stream.seed_session_doom))
        };
        let request = self.store.read(|state| BuildAgentRequest {
            history: to_model(&state.chat.history),
            session_id: state.chat.session_id.clone(),
            injected_context: inject.clone(),
            include_tools: false,
            tool_settings: Some(state.tools.settings.clone()),
            excluded_groups: Some(state.tools.excluded_groups.clone()),
            drop_search_web: Some(state.drops_web_search()),
            defer_tools: None,
            tool_loop_steps: Some(state.chat.tool_loop_steps),
            turn_tool_calls: Some(prior_calls(&state.chat.history, seed)),
            skip_turn_context: None,
            plan_mode: None,
        });
        let history = request.history.clone();
        match self.ask(request).await {
            Ok(request) => request.messages,
            Err(error) => {
                LOG.warn(format!("The request could not be built: {error:#}"));
                fallback_messages(history, inject.as_deref())
            }
        }
    }

    /// Adds a piece of the reply. New text is drawn every [`DRAW_INTERVAL`], a new tool call at once.
    pub(super) fn add_chunk(self: &Arc<Self>, chunk: &ChatMessage) {
        let deltas = tool_deltas(chunk);
        let splits = {
            let mut work = self.work();
            let live = &mut work.stream.live;
            live.text.add(chunk);
            live.is_new = true;
            let splits = live.text.splits_for_tools(!live.calls.is_empty(), deltas.len());
            if splits {
                live.text.finish();
            }
            splits
        };
        if splits {
            self.show_live();
            self.next_reply();
            self.work().stream.live.is_split = true;
        }
        let (is_urgent, is_scheduled) = {
            let mut work = self.work();
            let live = &mut work.stream.live;
            let count = live.calls.len();
            merge(&mut live.calls, deltas, &live.tools, crypto::uuid);
            live.is_new = true;
            (live.calls.len() != count, std::mem::replace(&mut live.is_scheduled, true))
        };
        if is_urgent {
            self.show_live();
        }
        if !is_scheduled {
            self.run(|this| async move {
                tokio::time::sleep(DRAW_INTERVAL).await;
                this.work().stream.live.is_scheduled = false;
                this.show_live();
            });
        }
    }

    /// Puts the newest text and calls into the chat.
    pub(super) fn show_live(&self) {
        self.store.update_if(|state| {
            let mut work = self.work();
            let shows = work.stream.live.is_new && !work.stream.turn.cancel.is_cancelled();
            if shows {
                work.stream.live.write(state);
            }
            shows
        });
    }

    /// Opens the next reply of the turn.
    pub(super) fn next_reply(&self) {
        self.store.update(|state| {
            state.chat.history.finish_thinking(clock::now_ms());
            state.chat.history.push(HistoryItem::reply());
            self.work().stream.live.restart();
        });
    }

    /// The stream of a reply without tools is over. Tool markup that leaked into its text goes.
    async fn finish_reply(&self) {
        let (content, tool_calls) = {
            let mut work = self.work();
            let live = &mut work.stream.live;
            live.text.finish();
            live.is_new = true;
            let delta = |call: &ToolCall| ToolCallDelta {
                id: Some(call.id.clone()),
                function: Some(FunctionCallDelta { name: Some(call.name.clone()), arguments: Some(call.arguments.clone()) }),
                ..ToolCallDelta::default()
            };
            (live.text.content.clone(), live.calls.iter().map(delta).collect())
        };
        self.show_live();
        let mut clean = None;
        if content.contains('<') {
            match self.ask(HydrateAssistant { content, tool_calls: Some(tool_calls) }).await {
                Ok(reply) => clean = Some(reply.content),
                Err(error) => LOG.debug(format!("The reply stays as it streamed: {error:#}")),
            }
        }
        {
            let mut work = self.work();
            let live = &mut work.stream.live;
            live.text.content = clean.unwrap_or_else(|| std::mem::take(&mut live.text.content));
            finish_generating(&mut live.calls);
            live.is_new = true;
        }
        self.show_live();
        self.store.update(|state| state.chat.history.finish_thinking(clock::now_ms()));
    }

    pub(super) fn record_prompt_log(&self, log: PromptLog) {
        self.store.update(|state| {
            let models = &state.models;
            let model = models.models.iter().find(|model| model.title == models.title()).map(|model| model.model.as_str());
            let limit = context_limit(model, &[&models.knox_chat.models, &models.open_router.models]);
            if let Some(usage) = ContextUsage::from_log(&log, limit, &state.chat.session_id) {
                state.chat.context_usage = Some(usage);
            }
            if let Some(reply) = state.chat.history.last_reply() {
                reply.prompt_logs.push(log);
            }
        });
    }

    /// Stop. What the reply has so far stays.
    pub fn cancel(self: &Arc<Self>) {
        self.stop_turn(true);
    }

    pub(super) fn is_turn_running(&self) -> bool {
        let work = self.work();
        work.stream.is_running || work.turn.is_open()
    }

    /// Stops the turn before the chat shows another session: its events would go into that one. `saves`: the session
    /// still exists.
    pub(super) fn leave_turn(self: &Arc<Self>, saves: bool) {
        if self.is_turn_running() {
            self.stop_turn(saves);
        }
    }

    fn stop_turn(self: &Arc<Self>, saves: bool) {
        self.show_live();
        let was_shared = {
            let mut work = self.work();
            work.stream.turn.cancel.cancel();
            work.recipes.choice = None;
            work.turn.end()
        };
        let session_id = self.store.read(|state| state.chat.session_id.clone());
        self.post(Abort { message_id: None });
        self.post(ToolsCancel { session_id: Some(session_id.clone()), tool_call_id: None });
        let applies: Vec<_> = self.store.update(|state| {
            let chat = &mut state.chat;
            (chat.is_streaming, chat.is_gathering_context, chat.stream_retry) = (false, false, None);
            chat.child_calls.clear();
            chat.history.finish_thinking(clock::now_ms());
            chat.history.cancel_tools();
            if let Some(autonomous) = chat.autonomous.as_mut().filter(|autonomous| autonomous.status == AutonomousStatus::Running) {
                autonomous.status = AutonomousStatus::Cancelled;
            }
            if let Some(recipe) = &mut state.recipes.current {
                recipe.awaiting_choice = false;
            }
            state.drop_blank_reply();
            let streaming = state.chat.apply_states.iter().filter(|apply| apply.status.as_deref() == Some("streaming"));
            streaming.filter_map(|apply| Some((apply.filepath.clone().filter(|path| !path.is_empty())?, apply.stream_id.clone()))).collect()
        });
        self.run(|this| async move { this.run_job(JobAction::KillAll, None).await });
        for (filepath, stream_id) in applies {
            self.post(RejectDiff { filepath, stream_id: Some(stream_id) });
        }
        self.post(BrainCancelAutonomousLoop { session_id: session_id.clone() });
        if was_shared {
            self.post(CancelChatTurn { session_id });
        }
        if saves {
            self.finish_turn(self.finished_turn());
            self.save_in_background(false);
        }
    }

    /// Keeps the composer's message until the turn ends (K-042). `false`: there is nothing to wait for, or no message.
    pub(super) fn queue_input(&self) -> bool {
        let is_queued = self.store.update(|state| {
            let text = js::trim(&state.composer.doc.to_text()).to_string();
            let images: Vec<_> = state.composer.images.iter().map(|image| image.url.clone()).collect();
            if !chrome::turn_is_active(state) || state.chat.mode == ChatMode::Edit || (text.is_empty() && images.is_empty()) || is_blocked_by_tool(state) {
                return false;
            }
            let message = QueuedMessage { id: crypto::uuid(), session_id: state.chat.session_id.clone(), text, images, created_at: clock::now_ms() };
            enqueue(&mut state.chat.queue, message);
            state.composer.clear_message();
            true
        });
        if is_queued {
            self.close_picker();
        }
        is_queued
    }

    pub fn remove_queued(&self, id: &str) {
        self.store.update(|state| state.chat.queue.retain(|message| message.id != id));
    }

    fn submit_queued(self: &Arc<Self>, message: QueuedMessage) {
        let QueuedMessage { id, text, images, .. } = message;
        self.submit(Submit { doc: Some(Doc::from_text(&text)), images: Some(images), queued: Some(id), ..Submit::default() });
    }

    /// Stops the turn that runs and sends this message.
    pub fn send_queued_now(self: &Arc<Self>, id: &str) {
        let (message, is_active) = self.store.read(|state| (state.chat.queue.iter().find(|message| message.id == id).cloned(), chrome::turn_is_active(state)));
        let Some(message) = message else { return };
        if is_active {
            self.cancel();
        }
        self.submit_queued(message);
    }

    /// A turn that ended by itself lets the next message go. Stop never does.
    fn send_next_queued(self: &Arc<Self>, turn: &Turn) {
        let next = self.store.read(|state| {
            let end = TurnEnd {
                aborted: turn.cancel.is_cancelled(),
                blocked_by_tool: is_blocked_by_tool(state),
                has_error: state.chat.stream_error.is_some(),
                is_streaming: chrome::turn_is_active(state),
            };
            next_to_send(&state.chat.queue, &state.chat.session_id, end).cloned()
        });
        if let Some(next) = next {
            self.submit_queued(next);
        }
    }

    async fn send_edit_prompt(self: &Arc<Self>, doc: &Doc, text: &str) {
        let items = self.gather_context(doc, text, true).await;
        let parts = items.iter().map(|item| item.content.as_str()).chain([text]).filter(|part| !part.is_empty());
        let prompt = parts.collect::<Vec<_>>().join("\n\n");
        let request = self.store.update(|state| {
            state.composer.clear_message();
            (state.chat.editing_user, state.chat.is_gathering_context, state.chat.auto_scroll) = (None, false, true);
            let code = state.edit.code.first()?;
            let RangeInFile { filepath, range } = code.into();
            let range = RangeInFileWithContents { filepath, range, contents: code.contents.clone().unwrap_or_default() };
            state.edit.status = EditStatus::Streaming;
            state.edit.previous_inputs.push(prompt.clone());
            Some(EditSendPrompt { prompt: prompt.into(), range, selected_model_title: state.models.title().into() })
        });
        if let Some(request) = request {
            self.post(request);
        }
    }

    /// Tells the host that a turn starts. It answers with a recipe that fits and the time that memories may take.
    async fn announce_turn(&self, text: &str) -> Duration {
        let request = self.store.read(|state| StartTurn {
            session_id: state.chat.session_id.clone(),
            title: state.chat.title.clone(),
            user_message: text.into(),
            permission_mode: Some(state.chat.permission_mode),
        });
        match self.ask_within(START_LIMIT, request).await {
            Ok(started) => {
                self.work().stream.recipe_hint = started.recipe_hint.filter(|hint| !hint.is_empty());
                if let Some(decision) = started.recipe_decision {
                    self.store.update(|state| state.recipes.current = Some(TurnRecipe::new(decision, RecipeSource::Turn)));
                }
                Duration::from_millis(started.memory_build_timeout_ms)
            }
            Err(error) => {
                LOG.debug(format!("The turn was not recorded: {error:#}"));
                START_LIMIT
            }
        }
    }

    /// `/autonomous`: the core runs the loop, and its events change the chat. The result is added unless it is there.
    async fn run_autonomous(self: &Arc<Self>, goal: &str) {
        if goal.is_empty() {
            return self.store.update(|state| state.chat.stream_error = Some(StreamError::in_chat("Usage: /autonomous <goal description>", state)));
        }
        let request = self.store.update(|state| {
            state.chat.autonomous = Some(Autonomous { status: AutonomousStatus::Running, goal: Some(goal.into()), ..Autonomous::default() });
            BrainRunAutonomousLoop {
                session_id: state.chat.session_id.clone(),
                goal: goal.into(),
                max_iterations: None,
                model_title: state.models.selected.clone(),
                permission_mode: Some(state.chat.permission_mode),
                tool_settings: Some(state.tools.settings.clone()),
                session_allowlist: Some(state.tools.session_allowlist.clone()),
            }
        });
        let result = self.ask(request).await;
        self.store.update(|state| {
            if let Some(autonomous) = state.chat.autonomous.as_mut().filter(|autonomous| autonomous.status == AutonomousStatus::Running) {
                let is_complete = result.as_ref().is_ok_and(|outcome| !outcome.cancelled);
                autonomous.status = if is_complete { AutonomousStatus::Completed } else { AutonomousStatus::Cancelled };
                autonomous.iteration = result.as_ref().map_or(autonomous.iteration, |outcome| outcome.iterations);
            }
        });
        let summary = match result {
            Ok(outcome) if outcome.final_result.is_empty() => self.text("autonomousLoopCompleted"),
            Ok(outcome) => outcome.final_result,
            Err(error) => {
                let text = Some(message(&error)).filter(|text| !text.is_empty()).unwrap_or_else(|| self.text("autonomousLoopFailed"));
                return self.store.update(|state| state.chat.stream_error = Some(StreamError::in_chat(&text, state)));
            }
        };
        self.store.update(|state| {
            if state.chat.history.last().is_some_and(|item| !item.content.contains(js::trim(&summary))) {
                state.append_to_reply(&summary);
            }
        });
        self.save_current_session(true).await;
        self.finish_turn(self.finished_turn());
    }

    /// What the host records of the turn that just ended. Taken before the next one can begin.
    pub(super) fn finished_turn(&self) -> FinishTurn {
        self.store.update(|state| {
            let (user_message, assistant_message) = turn_messages(&state.chat.history);
            FinishTurn {
                session_id: state.chat.session_id.clone(),
                title: state.chat.title.clone(),
                user_message,
                assistant_message,
                turn_tools: turn_tools(&state.chat.history),
                allow_command_recipes: Some(std::mem::take(&mut state.chat.execute_plan_turn)),
            }
        })
    }

    /// Records the turn, for the memory and as a recipe.
    pub(super) fn finish_turn(self: &Arc<Self>, turn: FinishTurn) {
        let answer = self.ask(turn);
        self.run(|this| async move {
            match answer.await {
                Ok(Some(capture)) => this.store.update(|state| state.recipes.capture = Some(capture)),
                Ok(None) => {}
                Err(error) => LOG.debug(format!("The end of the turn was not recorded: {error:#}")),
            }
        });
    }

    async fn provider_items(&self, name: &str, query: &str, full_input: &str, code: &[RangeInFile]) -> Vec<AttachedContext> {
        let request = GetContextItems {
            name: name.into(),
            query: query.into(),
            full_input: full_input.into(),
            selected_code: code.to_vec(),
            selected_model_title: self.store.read(|state| state.models.title().into()),
        };
        match self.ask(request).await {
            Ok(items) => with_provider(items, name).collect(),
            Err(error) => {
                LOG.warn(format!("No context of {name}: {error:#}"));
                Vec::new()
            }
        }
    }

    /// What goes to the model with the message: the open file, mentions, the default providers, files that fit the text, and
    /// what the user attached.
    async fn gather_context(self: &Arc<Self>, doc: &Doc, text: &str, no_context: bool) -> Vec<AttachedContext> {
        let (defaults, code, is_edit, model) = self.store.read(|state| {
            let code: Vec<_> = state.edit.code.iter().map(RangeInFile::from).collect();
            (state.settings.default_context.clone(), code, state.chat.mode == ChatMode::Edit, state.models.selected.clone())
        });
        let mentions = doc.mentions().map(|mention| (mention.provider_name(), mention.query.as_deref().unwrap_or_default()));
        let defaults = defaults.iter().filter(|name| *name != "activeFile" && *name != "currentFile").map(|name| (name.as_str(), ""));
        let requests: Vec<_> = mentions.chain(defaults).map(|(name, query)| self.provider_items(name, query, text, &code)).collect();
        let mut items: Vec<_> = join_all(requests).await.into_iter().flatten().collect();
        let mut uris: HashSet<String> = items.iter().filter_map(|item| item.uri.clone()).collect();
        if !no_context
            && let Some(current) = self.provider_items("currentFile", "non-mention-usage", "", &[]).await.into_iter().next()
            && current.uri.as_ref().is_none_or(|uri| uris.insert(uri.clone()))
        {
            items.insert(0, AttachedContext { provider: Some("file".into()), ..current });
        }
        if !is_edit && !js::trim(text).is_empty() {
            let request = GetAutoContext {
                message: text.into(),
                existing_context_paths: uris.iter().cloned().collect(),
                model_name: model.filter(|name| !name.is_empty()),
            };
            match self.ask_within(AUTO_CONTEXT_LIMIT, request).await {
                Ok(found) => items.extend(with_provider(found, "auto").filter(|item| item.uri.as_ref().is_none_or(|uri| uris.insert(uri.clone())))),
                Err(error) => LOG.debug(format!("No files that fit the message: {error:#}")),
            }
        }
        items.extend(self.store.read(|state| state.composer.context_items.clone()));
        let files: Vec<_> = items.iter().filter_map(|item| item.uri.clone()).chain(code.into_iter().map(|code| code.filepath)).collect();
        self.run(|this| async move { this.load_symbols(files).await });
        items
    }

    /// The names that the chat can link to code. Newer ones of a file replace the old.
    async fn load_symbols(&self, uris: Vec<String>) {
        let uris: Vec<String> = uris.into_iter().filter(|uri| !uri.is_empty()).collect::<indexmap::IndexSet<_>>().into_iter().collect();
        if uris.is_empty() {
            return;
        }
        match self.ask(GetSymbolsForFiles { uris }).await {
            Ok(files) => {
                let symbols = parse_symbols(files);
                if !symbols.is_empty() {
                    self.store.update(|state| state.chat.file_symbols.extend(symbols));
                }
            }
            Err(error) => LOG.debug(format!("No symbols: {error:#}")),
        }
    }

    /// The symbols of the files in the chat that has none of them yet.
    pub(super) async fn update_symbols(&self) {
        let uris = self.store.read(|state| missing_symbols(&state.chat.history, &state.chat.file_symbols));
        self.load_symbols(uris).await;
    }

    async fn build_memory(self: &Arc<Self>, text: &str, limit: Duration) -> Option<String> {
        let request = self.store.read(|state| {
            let plan = TaskPlan::latest(&state.chat.history);
            MemoryBuildContext {
                message: text.into(),
                max_tokens: None,
                session_id: Some(state.chat.session_id.clone()),
                goal: agent_request::memory_goal(text, plan.as_ref().map(|plan| plan.title.as_str())),
                memory_mode: None,
            }
        });
        let built = match self.ask_within(limit, request).await {
            Ok(built) => built,
            Err(error) => {
                LOG.warn(format!("No memories: {error:#}"));
                let (title, reason) = (self.text("memoryInjectUnavailable"), self.text("memoryContextTimeoutReason"));
                self.store.update(|state| state.chat.injected_memories = vec![InjectedMemory { kind: "timeout".into(), title, reason, ..Default::default() }]);
                return None;
            }
        };
        let items = built.items.unwrap_or_default();
        let is_new = self.store.update(|state| {
            let is_new = items.len() != state.chat.injected_memories.len();
            state.memory.last_inject = items.iter().filter(|item| item.kind != "timeout" && item.kind != "goal").cloned().collect();
            state.chat.injected_memories = items;
            is_new
        });
        if is_new {
            self.run(|this| async move { this.load_memory_config().await });
        }
        built.context.filter(|context| !context.is_empty())
    }

    pub fn delete_message(&self, index: usize) {
        self.store.update(|state| state.chat.history.remove(index));
    }

    pub fn clear_error(&self) {
        self.store.update(|state| state.chat.stream_error = None);
    }

    /// Accepts every change that waits in the editors.
    pub fn accept_all(self: &Arc<Self>) {
        let (applies, is_edit) = self.store.read(|state| (pending(&state.chat.apply_states).cloned().collect::<Vec<_>>(), state.chat.mode == ChatMode::Edit));
        for apply in applies {
            self.post(AcceptDiff { filepath: apply.filepath.unwrap_or_default(), stream_id: Some(apply.stream_id) });
        }
        if is_edit {
            self.run(|this| async move { this.exit_edit_mode(true).await });
        }
    }

    pub fn reject_all(&self) {
        let applies = self.store.read(|state| pending(&state.chat.apply_states).cloned().collect::<Vec<_>>());
        for apply in applies {
            self.post(RejectDiff { filepath: apply.filepath.unwrap_or_default(), stream_id: Some(apply.stream_id) });
        }
    }

    pub fn copy_text(&self, text: &str) {
        self.host.copy_text(text);
    }

    /// Applies the next code block of the newest reply.
    pub fn apply_next_code(&self) {
        let request = self.store.read(|state| {
            let (stream_id, fence) = next_to_apply(&state.chat.history, &state.chat.apply_states)?;
            let title = state.models.selected.clone().filter(|title| !title.is_empty())?;
            Some(ApplyToFile { text: fence.code, stream_id, cur_selected_model_title: title, filepath: fence.filepath })
        });
        if let Some(request) = request {
            self.post(request);
        }
    }
}

fn with_provider(items: Vec<ContextItem>, provider: &str) -> impl Iterator<Item = AttachedContext> {
    items.into_iter().filter(|item| !item.content.is_empty()).map(attached).map(move |mut item| {
        item.provider.get_or_insert_with(|| provider.into());
        item
    })
}
