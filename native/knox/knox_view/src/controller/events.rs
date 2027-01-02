// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the core and the host tell the view (`gui/controller/inbound.ts`), and what a page loads when it opens.

use std::sync::Arc;
use std::time::Duration;

use indexmap::IndexMap;
use knox_types::protocol::events::UiEvent;
use knox_types::{ContextItem, ToolStatus};
use knox_util::i18n::Language;
use knox_util::{crypto, js};
use serde::Deserialize;
use serde_json::{Map, Value};

use super::shared_turn::TurnMessage;
use super::stream::Submit;
use super::{Controller, LOG, Timer};
use crate::edit::{add_code, can_become};
use crate::input::mutate::insert_text;
use crate::session_history::{attached, output_item};
use crate::state::chat::{Autonomous, AutonomousStatus};
use crate::state::{ChatMode, Route, SettingsTab, State, ToolCall};

/// An editor that opens for Edit mode takes the focus first.
const FOCUS_EDIT_DELAY: Duration = Duration::from_secs(2);
/// How often the output of a tool that runs is drawn.
const PARTIAL_OUTPUT_INTERVAL: Duration = Duration::from_millis(50);
/// A turn changes the memory many times in a row.
const MEMORY_PAUSE: Duration = Duration::from_millis(500);

#[derive(Default)]
pub(super) struct Work {
    /// The newest output of the tools that run.
    partial_output: IndexMap<String, Vec<ContextItem>>,
}

/// Events for the chat alone. The views next to it hear them too.
fn is_for_chat(event: &UiEvent) -> bool {
    use UiEvent::*;
    matches!(
        event,
        NewSession { .. }
            | FocusSession { .. }
            | ReplaceDeletedSession
            | FocusInput { .. }
            | AddModel
            | Navigate { .. }
            | UserInput { .. }
            | HighlightedCode { .. }
            | EditCode(_)
            | EditStatus { .. }
            | ExitEdit
            | FocusEdit { .. }
            | ApplyCodeFromChat
            | PartialOutput { .. }
            | JobUpdate(_)
            | CompactionApplied(_)
            | AddImage { .. }
            | AddContextItem { .. }
            | AgentModeChanged { .. }
            | ChatTurn { .. }
    )
}

/// The data of the `autonomous:…` events, each of which has some of it.
#[derive(Default, Deserialize)]
#[serde(default)]
struct LoopEvent {
    session_id: Option<String>,
    goal: Option<String>,
    max_iterations: Option<u32>,
    iteration: Option<u32>,
    iterations: Option<u32>,
    call_id: Option<String>,
    name: String,
    args: Map<String, Value>,
    ok: Option<bool>,
    output: Option<Vec<ContextItem>>,
    content: String,
}

impl State {
    /// Follows the `/autonomous` loop of this session. After Stop it may go on for a moment, which is not shown.
    fn apply_autonomous(&mut self, kind: &str, event: LoopEvent) {
        let chat = &mut self.chat;
        if event.session_id.as_ref().is_some_and(|id| !id.is_empty() && *id != chat.session_id) {
            return;
        }
        if kind == "started" {
            let LoopEvent { goal, max_iterations: max, .. } = event;
            chat.autonomous = Some(Autonomous { status: AutonomousStatus::Running, iteration: 0, max, goal });
            return;
        }
        let Some(now) = chat.autonomous.as_mut().filter(|now| now.status == AutonomousStatus::Running) else { return };
        match kind {
            "iteration" => (now.iteration, now.max) = (event.iteration.unwrap_or(now.iteration), event.max_iterations.or(now.max)),
            "completed" => (now.status, now.iteration) = (AutonomousStatus::Completed, event.iterations.unwrap_or(now.iteration)),
            "cancelled" => (now.status, now.iteration) = (AutonomousStatus::Cancelled, event.iteration.unwrap_or(now.iteration)),
            "tool_start" | "tool_ask" => {
                let asks = kind == "tool_ask";
                let status = if asks { ToolStatus::Generated } else { ToolStatus::Calling };
                let id = event.call_id.filter(|id| !id.is_empty()).unwrap_or_else(crypto::uuid);
                if let Some(call) = chat.history.tool_mut(&id) {
                    (call.status, call.awaiting_approval) = (status, asks);
                } else if let Some(reply) = chat.history.last_reply() {
                    let arguments = Value::Object(event.args.clone()).to_string();
                    let call = ToolCall::new(id, event.name, arguments, status);
                    reply.tool_calls.push(ToolCall { parsed_args: event.args, awaiting_approval: asks, ..call });
                }
            }
            "tool_end" => {
                let Some(call) = event.call_id.and_then(|id| chat.history.tool_mut(&id)) else { return };
                let status = if event.ok == Some(false) { ToolStatus::Canceled } else { ToolStatus::Done };
                call.settle(status, event.output.unwrap_or_default().into_iter().map(output_item).collect());
                chat.tool_loop_steps += 1;
            }
            // The summary at the end repeats the last text.
            "assistant" if !event.content.trim().is_empty() => {
                if let Some(reply) = chat.history.last_reply().filter(|reply| !reply.content.contains(event.content.trim())) {
                    reply.content.push_str(&event.content);
                }
            }
            _ => {}
        }
    }
}

impl Controller {
    /// Takes an event of the core or the host. They have to come in order, and none is waited for.
    pub fn handle_event(self: &Arc<Self>, event: UiEvent) {
        let (is_dedicated, route) = self.store.read(|state| (state.is_dedicated(), state.route));
        if is_dedicated && is_for_chat(&event) {
            return;
        }
        match event {
            UiEvent::NewSession { prompt } => {
                self.open_chat_page();
                self.run(|this| async move { this.start_session(prompt, true).await });
            }
            UiEvent::ReplaceDeletedSession => {
                self.open_chat_page();
                self.run(|this| async move { this.start_session(None, false).await });
            }
            UiEvent::FocusSession { session_id } => {
                // The open session stays as it is: a turn may run in it.
                if let Some(id) = session_id.filter(|id| !id.is_empty()) {
                    self.run(|this| async move { this.open_session(&id).await });
                }
            }
            UiEvent::ActiveSessionChanged { session_id } => self.active_session_changed(session_id.unwrap_or_default()),
            UiEvent::HistorySessionsUpdated { sessions } => {
                self.apply_sessions(sessions);
                self.apply_listed_title();
            }

            UiEvent::FocusInput { clear } => {
                self.open_chat_page();
                let has_messages = self.store.update(|state| {
                    if clear {
                        state.edit.code.clear();
                    }
                    state.composer.focused = true;
                    !state.chat.history.is_empty()
                });
                if clear && has_messages {
                    self.run(|this| async move {
                        this.new_session(true, true).await;
                        this.store.update(|state| state.composer.focused = true);
                    });
                }
            }
            UiEvent::UserInput { input } => {
                self.store.update(|state| {
                    let (doc, caret) = insert_text(&state.composer.doc, state.composer.caret, &input);
                    (state.composer.doc, state.composer.caret) = (doc, Some(caret));
                });
                self.submit(Submit { no_context: Some(true), ..Submit::default() });
            }
            UiEvent::HighlightedCode { range, prompt, should_run } => {
                self.open_chat_page();
                self.insert_code(range, prompt.as_deref(), should_run);
            }
            UiEvent::AddImage { image_url, name } => self.add_image(name, image_url),
            UiEvent::AddContextItem { history_index, item } => self.store.update(|state| {
                if let Some(message) = state.chat.history.get_mut(history_index) {
                    message.context_items.push(attached(item));
                }
            }),
            UiEvent::RefreshSubmenuItems { .. } => self.forget_submenus(),
            UiEvent::AddModel | UiEvent::AddApiKey => self.open_add_model(),
            UiEvent::Navigate { path, toggle } => self.store.update(|state| state.navigate(&path, toggle)),

            UiEvent::EditCode(code) => self.store.update(|state| {
                add_code(&mut state.edit.code, [code.into()]);
                state.chat.mode = ChatMode::Edit;
                state.composer.focused = true;
            }),
            UiEvent::EditStatus { status, file_after_edit } => {
                self.store.update_if(|state| {
                    let changes = can_become(state.edit.status, status);
                    if changes {
                        state.edit.status = status;
                        state.edit.file_after_edit = file_after_edit.or(state.edit.file_after_edit.take());
                    }
                    changes
                });
            }
            UiEvent::ExitEdit => _ = self.run(|this| async move { this.exit_edit_mode(true).await }),
            UiEvent::FocusEdit { clear } => self.enter_edit_mode(clear, (!clear).then_some(FOCUS_EDIT_DELAY)),
            UiEvent::FilesClosed { uris } => {
                self.store.update_if(|state| {
                    let count = state.edit.code.len();
                    state.edit.code.retain(|code| !uris.contains(&code.filepath));
                    state.edit.code.len() != count
                });
            }
            UiEvent::ApplyCodeFromChat => self.apply_next_code(),
            UiEvent::ApplyState(apply) => {
                self.store.update(|state| {
                    state.chat.apply_states.retain(|other| other.stream_id != apply.stream_id);
                    state.chat.apply_states.push(apply);
                });
                self.schedule_pending_files();
            }

            UiEvent::ChatTurn { session_id, run_id, event } => {
                if self.events.send(TurnMessage::Event { session_id, run_id, event }).is_err() {
                    LOG.debug("An event of a turn came after the view closed");
                }
            }
            UiEvent::PartialOutput { tool_call_id, context_items } => self.add_partial_output(tool_call_id, context_items),
            UiEvent::CompactionApplied(compaction) => self.store.update(|state| {
                let is_smaller = compaction.tokens_saved > 0 || compaction.original_message_count > compaction.compacted_message_count;
                state.chat.compaction = is_smaller.then_some(compaction);
            }),
            // New jobs leave the panel as the user has it.
            UiEvent::JobUpdate(update) => self.store.update(|state| state.panels.jobs = update.jobs),
            UiEvent::MemoryEvent { kind, data, .. } => {
                if let Some(kind) = kind.strip_prefix("autonomous:").filter(|_| !is_dedicated) {
                    match serde_json::from_value::<LoopEvent>(Value::Object(data)) {
                        Ok(event) => {
                            let asked = event.call_id.clone().filter(|_| kind == "tool_ask");
                            self.store.update(|state| state.apply_autonomous(kind, event));
                            if let Some(id) = asked {
                                self.show_project_rule(&id);
                            }
                        }
                        Err(error) => LOG.warn(format!("An event of the autonomous loop cannot be read: {error}")),
                    }
                }
            }
            UiEvent::MemoryChanged => self.memory_changed(route),
            // The chat follows a mode that the host turns on. One that it turns off stays.
            UiEvent::AgentModeChanged { active } => {
                if active && self.store.read(|state| state.chat.mode == ChatMode::Edit) {
                    self.run(|this| async move { this.exit_edit_mode(true).await });
                }
            }
            UiEvent::OrgUpdate(_) => self.org_updated(),

            UiEvent::ConfigUpdate(profile) => self.apply_config(*profile),
            UiEvent::ProfilesChanged(profiles) => {
                self.apply_profiles(profiles);
                self.run(|this| async move { this.reload_config().await });
            }
            UiEvent::LanguageChanged { language } => {
                if let Some(language) = Language::from_code(&language) {
                    self.set_language(language);
                }
            }
            UiEvent::KnoxOAuth(status) => self.apply_knox_status(status),
            UiEvent::OpenRouterOAuth(status) => self.apply_open_router_status(status),

            UiEvent::GitStateChanged => _ = self.run(|this| async move { this.refresh_git(true).await }),
            UiEvent::CheckpointsChanged => _ = self.run(|this| async move { this.load_checkpoints().await }),
            UiEvent::SelectCheckpoint { checkpoint_id } => {
                let id = js::trim(&checkpoint_id);
                if !id.is_empty() {
                    self.store.update(|state| {
                        state.checkpoints.selected = Some(id.into());
                        state.navigate(Route::CheckpointGraph.path(), false);
                    });
                }
            }
            UiEvent::CheckpointRestored(restored) => {
                self.checkpoint_restored(&restored);
                self.run(|this| async move { this.load_checkpoints().await });
            }
        }
    }

    /// Secondary pages make room for what the host sends to the chat.
    fn open_chat_page(&self) {
        self.store.update(|state| state.navigate(Route::Chat.path(), false));
    }

    /// Starts a chat for the host, with a message to send if there is one, and leaves Edit mode.
    async fn start_session(self: &Arc<Self>, prompt: Option<String>, saves_current: bool) {
        let code = self.store.read(|state| (state.chat.mode == ChatMode::Edit).then(|| state.edit.code.clone()));
        self.new_session(true, saves_current).await;
        if let Some(code) = code
            && self.store.read(|state| state.chat.mode == ChatMode::Edit)
        {
            // The diffs of these files are still open, and leaving rejects them.
            self.store.update(|state| state.edit.code = code);
            self.exit_edit_mode(false).await;
        }
        if let Some(prompt) = prompt {
            self.store.update(|state| state.composer.set_text(&prompt));
            self.submit(Submit::default());
        }
    }

    fn active_session_changed(self: &Arc<Self>, id: String) {
        match self.store.read(|state| state.locked_route) {
            Some(Route::CheckpointGraph) => _ = self.run(|this| async move { this.chat_session_changed(&id).await }),
            // It marks the session that the chat shows.
            Some(Route::History) => _ = self.store.update_if(|state| id != std::mem::replace(&mut state.chat.session_id, id.clone())),
            Some(_) => {}
            None => {
                if !id.is_empty() && self.store.read(|state| state.chat.session_id != id) {
                    self.run(|this| async move { this.load_session(&id, true).await });
                }
            }
        }
    }

    /// Loads the page again after a burst of changes. A [`UiEvent::MemoryEvent`] does not: a search is one too, and the page searches.
    fn memory_changed(self: &Arc<Self>, route: Route) {
        if route == Route::Memory {
            self.after(Timer::MemoryChanged, MEMORY_PAUSE, |this| async move { this.refresh_memory().await });
        }
    }

    /// Of the output of a running tool only the newest is drawn.
    fn add_partial_output(self: &Arc<Self>, id: String, items: Vec<ContextItem>) {
        let is_first = {
            let mut work = self.work();
            let is_first = work.events.partial_output.is_empty();
            work.events.partial_output.insert(id, items);
            is_first
        };
        if is_first {
            self.run(|this| async move {
                tokio::time::sleep(PARTIAL_OUTPUT_INTERVAL).await;
                let output = std::mem::take(&mut this.work().events.partial_output);
                for (id, items) in output {
                    this.apply_partial_output(&id, items);
                }
            });
        }
    }

    /// The tab of the page is in front again. What others changed meanwhile comes, such as an edited `org.yaml`.
    pub fn shown_again(self: &Arc<Self>) {
        self.run(|this| async move {
            match this.store.read(|state| (state.route, state.settings.tab)) {
                (Route::History, _) => this.refresh_history().await,
                (Route::Department, _) => this.reload_org_board().await,
                (Route::Config, SettingsTab::Department) => this.load_org_settings().await,
                _ => {}
            }
        });
    }

    /// Loads what the page shows.
    pub(super) async fn opened_route(self: &Arc<Self>) {
        let (route, tab) = self.store.read(|state| (state.route, state.settings.tab));
        match (route, tab) {
            (Route::BatchDiff, _) => self.load_pending_files().await,
            (Route::Memory, _) => self.open_memory().await,
            (Route::Config, SettingsTab::Models) | (Route::AddModel | Route::AddModelProvider, _) => self.load_catalogs(),
            (Route::Config, SettingsTab::Department) => self.load_org_settings().await,
            (Route::CheckpointGraph, _) => self.load_checkpoints().await,
            (Route::History, _) => self.refresh_history().await,
            (Route::Department, _) => self.load_org_board().await,
            _ => {}
        }
    }
}
