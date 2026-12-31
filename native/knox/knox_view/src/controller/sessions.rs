// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Opening, saving, forking and deleting sessions, their tabs, and Edit mode (`gui/controller/sessions.ts`).

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use knox_types::protocol::core::*;
use knox_types::protocol::events::{EditStatus, UiEvent};
use knox_types::protocol::host::{EditExit, RejectDiff, SetActiveChatSession};
use knox_types::{ChatRole, Session, SessionMetadata, ToastType};
use knox_util::{clock, crypto, js};
use serde_json::{Map, json};

use super::{Controller, LOG, Timer, message};
use crate::edit::focuses_editor_on_exit;
use crate::host::Scope;
use crate::persist::keys;
use crate::session_history::{from_session, to_session};
use crate::session_list::{export_markdown, export_name};
use crate::sessions::{fork, fork_title, toggle_pinned};
use crate::state::panels::{HooksAction, ReviewAction};
use crate::state::sessions::AfterClose;
use crate::state::{ChatMode, EditState, HistoryItem, HistorySession, Overlay, Route, State};
use crate::transcript::is_large;

const SEARCH_DEBOUNCE: Duration = Duration::from_millis(250);
const SEARCH_MIN_LENGTH: usize = 2;
const OPEN_CHAT_COMMAND: &str = "workbench.action.knox.openChat";
const FOCUS_EDITOR_COMMAND: &str = "workbench.action.focusActiveEditorGroup";

#[derive(Default)]
pub(super) struct Work {
    /// The first folder of the workspace. Empty without one.
    workspace: String,
    /// The newest search in the messages.
    search: u64,
    /// The newest session that was asked for.
    load: u64,
}

impl From<SessionMetadata> for HistorySession {
    fn from(session: SessionMetadata) -> Self {
        Self { id: session.session_id, title: session.title, date: session.date_created, workspace_directory: session.workspace_directory }
    }
}

impl From<&HistorySession> for SessionMetadata {
    fn from(session: &HistorySession) -> Self {
        Self {
            session_id: session.id.clone(),
            title: session.title.clone(),
            date_created: session.date.clone(),
            workspace_directory: session.workspace_directory.clone(),
            extra: Map::new(),
        }
    }
}

fn saved_history(history: &[impl AsRef<HistoryItem>]) -> Vec<knox_types::ChatHistoryItem> {
    history.iter().map(|item| to_session(item.as_ref())).collect()
}

impl Controller {
    /// The URI of the first folder; empty without one.
    pub fn workspace(&self) -> String {
        self.work().sessions.workspace.clone()
    }

    pub(super) async fn resolve_workspace(&self) -> String {
        let directory = match self.host.ide().workspace_dirs().await {
            Ok(directories) => directories.into_iter().next().unwrap_or_default(),
            Err(error) => {
                LOG.warn(format!("No workspace: {error:#}"));
                String::new()
            }
        };
        self.work().sessions.workspace.clone_from(&directory);
        directory
    }

    /// The chat has no name of its own yet.
    fn is_untitled(&self, title: &str) -> bool {
        title.is_empty() || title == self.text("newChat") || title.starts_with("Chat ")
    }

    fn open_empty_session(self: &Arc<Self>) {
        let untitled = self.text("newChat");
        self.store.update(|state| {
            let id = crypto::uuid();
            state.new_session(id.clone());
            state.sync_tab(&id, &untitled);
        });
        self.announce_session();
    }

    fn end_memory_session(&self, session_id: &str) {
        if !session_id.is_empty() {
            self.post(BrainDispatch { action: "close_session".into(), args: Map::from_iter([("session_id".into(), json!(session_id))]) });
        }
    }

    /// Starts a new chat. An empty one is used again.
    pub async fn new_session(self: &Arc<Self>, generate_title: bool, saves_current: bool) {
        self.leave_turn(saves_current);
        if self.store.read(|state| state.chat.history.is_empty()) {
            if self.store.read(|state| state.chat.session_id.is_empty()) {
                self.open_empty_session();
            } else {
                let untitled = self.text("newChat");
                self.store.update(|state| {
                    let id = state.chat.session_id.clone();
                    state.chat.title.clone_from(&untitled);
                    (state.overlay, state.route) = (None, Route::Chat);
                    state.enforce_lock();
                    state.sync_tab(&id, &untitled);
                });
            }
            return self.post_agent_mode();
        }
        if saves_current {
            self.save_current_session(generate_title).await;
        }
        self.end_memory_session(&self.store.read(|state| state.chat.session_id.clone()));
        self.open_empty_session();
        self.post_agent_mode();
    }

    /// The id of the chat, which gets one now if it has none.
    pub(super) fn ensure_session_id(&self) -> String {
        let untitled = self.text("newChat");
        self.store.update(|state| {
            if js::trim(&state.chat.session_id).is_empty() {
                let id = crypto::uuid();
                state.chat.session_id.clone_from(&id);
                let title = if state.chat.title.is_empty() { untitled } else { state.chat.title.clone() };
                state.sync_tab(&id, &title);
            }
            js::trim(&state.chat.session_id).into()
        })
    }

    /// Opens a session of the list, in the chat. The id can be empty: 2.x left such a file.
    pub async fn open_session(self: &Arc<Self>, id: &str) {
        if self.store.read(State::is_dedicated) {
            self.messenger.send(UiEvent::FocusSession { session_id: Some(id.into()) });
            self.command(OPEN_CHAT_COMMAND);
            return self.store.update(|state| state.chat.session_id = id.into());
        }
        let is_open = self.store.read(|state| state.chat.session_id == id && !(js::trim(id).is_empty() && state.chat.history.is_empty()));
        if !is_open {
            self.load_session(id, true).await;
        }
        self.store.update(|state| state.navigate("/", false));
    }

    pub async fn load_session(self: &Arc<Self>, id: &str, saves_current: bool) {
        let (previous, is_empty) = self.store.read(|state| (state.chat.session_id.clone(), state.chat.history.is_empty()));
        self.leave_turn(saves_current);
        if saves_current && !previous.is_empty() && previous != id && !is_empty {
            self.save_current_session(true).await;
            self.end_memory_session(&previous);
        }
        let load = {
            let mut work = self.work();
            work.sessions.load += 1;
            work.sessions.load
        };
        self.store.update(|state| {
            (state.chat.is_loading, state.chat.auto_scroll) = (true, true);
            (state.overlay, state.route) = (None, Route::Chat);
            state.enforce_lock();
        });
        let session = self.ask(HistoryLoad { id: id.into() }).await;
        if self.work().sessions.load != load {
            return;
        }
        let session = match session {
            Ok(session) => session,
            Err(error) => {
                LOG.warn(format!("The session could not be loaded: {error:#}"));
                return self.store.update(|state| state.chat.is_loading = false);
            }
        };
        let untitled = self.text("newChat");
        // The user may have sent something while it loaded.
        self.leave_turn(saves_current);
        let track = BrainTrackSession { session_id: session.session_id.clone(), title: session.title.clone(), workspace_dir: self.workspace() };
        self.store.update(|state| {
            let Session { session_id, title, history, .. } = session;
            state.sync_tab(&session_id, if title.is_empty() { &untitled } else { &title });
            let chat = &mut state.chat;
            chat.clear_turn();
            (chat.session_id, chat.title, chat.is_loading) = (session_id, title, false);
            chat.history.set(history.into_iter().enumerate().map(|(index, item)| from_session(item, index)).collect());
            chat.is_large = is_large(&chat.history);
            state.recipes.leave_chat();
            state.tools.session_allowlist.clear();
            (state.overlay, state.route) = (None, Route::Chat);
            state.enforce_lock();
        });
        self.run(|this| async move { this.update_symbols().await });
        self.announce_session();
        self.post_agent_mode();
        self.post(track);
    }

    pub async fn activate_tab(self: &Arc<Self>, id: &str) {
        let session = self.store.read(|state| {
            let tab = state.sessions.tabs.tabs.iter().find(|tab| tab.id == id && tab.id != state.sessions.tabs.active)?;
            Some(tab.session_id.clone().filter(|session| !session.is_empty() && *session != state.chat.session_id))
        });
        match session {
            Some(Some(session)) => self.load_session(&session, true).await,
            Some(None) => self.store.update(|state| state.sessions.tabs.active = id.into()),
            None => {}
        }
    }

    pub async fn close_tab(self: &Arc<Self>, id: &str) {
        match self.store.update(|state| state.sessions.tabs.close(id)) {
            AfterClose::NewSession => self.new_session(true, true).await,
            AfterClose::Load(session) if self.store.read(|state| state.chat.session_id != session) => self.load_session(&session, true).await,
            _ => {}
        }
    }

    pub async fn delete_sessions(self: &Arc<Self>, ids: &[String]) {
        let ids: HashSet<&str> = ids.iter().map(String::as_str).collect();
        if ids.is_empty() {
            return;
        }
        for id in &ids {
            self.post(HistoryDelete { id: (*id).into() });
        }
        let (is_current, overlay, route, next) = self.store.update(|state| {
            let sessions = &mut state.sessions;
            sessions.list.retain(|session| !ids.contains(session.id.as_str()));
            sessions.selected.clear();
            (sessions.selection_mode, sessions.confirm_delete) = (false, false);
            sessions.tabs.tabs.retain(|tab| tab.session_id.as_deref().is_none_or(|id| !ids.contains(id)));
            let next = sessions.list.first().map(|session| session.id.clone());
            (ids.contains(state.chat.session_id.as_str()), state.overlay, state.route, next)
        });
        if is_current {
            self.leave_turn(false);
            if self.store.read(|state| state.locked_route) == Some(Route::History) {
                self.messenger.send(UiEvent::ReplaceDeletedSession);
                self.command(OPEN_CHAT_COMMAND);
                self.store.update(|state| {
                    state.chat.session_id.clear();
                    state.chat.history.set(Vec::new());
                });
            } else if overlay == Some(Overlay::History) || route == Route::History {
                self.open_empty_session();
                self.store.update(|state| {
                    state.overlay = overlay.filter(|overlay| *overlay == Overlay::History);
                    state.route = if route == Route::History { route } else { Route::Chat };
                });
            } else if let Some(next) = next {
                self.load_session(&next, false).await;
            } else {
                self.open_empty_session();
            }
        }
        self.send_sessions();
    }

    /// The newest session of the workspace, else a new chat.
    pub(super) async fn load_last_session(self: &Arc<Self>) {
        let mut last = None;
        if !self.workspace().is_empty() {
            self.refresh_sessions().await;
            last = self.store.read(|state| state.sessions.list.first().map(|session| session.id.clone()));
        }
        match last {
            Some(last) => self.load_session(&last, false).await,
            None => self.open_empty_session(),
        }
    }

    /// Tells the host which session is open, and asks for what belongs to it (K-026).
    pub(super) fn announce_session(self: &Arc<Self>) {
        let session_id = self.store.update(|state| {
            (state.panels.review, state.panels.session) = Default::default();
            Some(state.chat.session_id.clone()).filter(|id| !id.is_empty())
        });
        self.post(SetActiveChatSession { session_id });
        self.run(|this| async move { this.run_review(ReviewAction::Status, None).await });
        self.run(|this| async move { this.run_hooks(HooksAction::Status).await });
    }

    /// The title of a chat that no model named: the last line of the first message.
    pub(super) fn fallback_title(&self) -> String {
        let line = self.store.read(|state| {
            let first = state.chat.history.iter().find(|item| item.role == ChatRole::User)?;
            first.content.split('\n').map(js::trim).rfind(|line| !line.is_empty()).map(String::from)
        });
        match line {
            Some(line) if js::len(&line) > 100 => format!("{}...", js::truncate(&line, 97)),
            Some(line) => line,
            None => self.text("newChat"),
        }
    }

    /// Asks the model for a title, from its first reply.
    async fn described_title(&self) -> Option<String> {
        let (text, selected_model_title) = self.store.read(|state| {
            let reply = state.chat.history.iter().find(|item| item.role == ChatRole::Assistant && !js::trim(&item.content).is_empty())?;
            let model = state.models.selected.clone().filter(|title| state.settings.auto_name_sessions && !title.is_empty())?;
            Some((reply.content.clone(), model))
        })?;
        match self.ask(DescribeChat { selected_model_title, text }).await {
            Ok(title) => title.map(|title| js::trim(&title).to_string()).filter(|title| !title.is_empty()),
            Err(error) => {
                LOG.debug(format!("No title: {error:#}"));
                None
            }
        }
    }

    async fn write_session(&self, session_id: &str, title: &str, history: &[impl AsRef<HistoryItem>]) -> Result<()> {
        let session = Session {
            session_id: session_id.into(),
            title: title.into(),
            workspace_directory: self.workspace(),
            history: saved_history(history),
            ..Session::default()
        };
        self.ask(HistorySave { session }).await
    }

    /// Saves the chat, which gets a title first if it has none. `generate_title`: a model may write it.
    pub async fn save_current_session(self: &Arc<Self>, generate_title: bool) {
        if self.store.read(|state| state.chat.history.is_empty()) {
            return;
        }
        let id = self.ensure_session_id();
        let (history, mut title) = self.store.read(|state| (state.chat.history.clone(), state.chat.title.clone()));
        if self.is_untitled(&title) {
            let fallback = self.fallback_title();
            let described = if generate_title { self.described_title().await } else { None };
            title = described.filter(|title| !self.is_untitled(title)).unwrap_or(fallback);
        }
        self.store.update(|state| {
            if state.chat.session_id == id {
                state.chat.title.clone_from(&title);
                // Closing the tab of the chat saves it too, which must not open the tab again.
                if state.sessions.tabs.has(&id) {
                    state.sync_tab(&id, &title);
                }
            }
        });
        if let Err(error) = self.write_session(&id, &title, &history).await {
            return LOG.warn(format!("The session could not be saved: {error:#}"));
        }
        let workspace_directory = self.workspace();
        self.store.update(|state| {
            state.sessions.list.retain(|session| session.id != id);
            state.sessions.list.insert(0, HistorySession { id, title, date: clock::now_iso(), workspace_directory });
        });
        self.send_sessions();
    }

    /// Opens Edit mode. `focus_after`: the composer gets the focus only then, not while the chat before it is saved.
    pub(super) fn enter_edit_mode(self: &Arc<Self>, clears_session: bool, focus_after: Option<Duration>) {
        self.leave_turn(true);
        let (has_history, session_id) = self.store.read(|state| (!state.chat.history.is_empty(), state.chat.session_id.clone()));
        if has_history {
            // It takes what it saves before the chat below is emptied.
            self.save_in_background(!clears_session);
            self.end_memory_session(&session_id);
        }
        if clears_session || has_history {
            self.open_empty_session();
        }
        self.store.update(|state| {
            state.edit = EditState::default();
            state.chat.mode = ChatMode::Edit;
            state.composer.focused = focus_after.is_none();
            state.composer.add_file_open = false;
        });
        self.post_agent_mode();
        if let Some(delay) = focus_after {
            self.after(Timer::FocusEdit, delay, |this| async move {
                this.store.update(|state| state.composer.focused |= state.chat.mode == ChatMode::Edit);
            });
        }
    }

    /// Saves the chat as it is now, while the caller goes on to another one.
    pub(super) fn save_in_background(self: &Arc<Self>, generate_title: bool) {
        let mut save = Box::pin({
            let this = self.clone();
            async move { this.save_current_session(generate_title).await }
        });
        // The first poll copies the chat.
        if futures::FutureExt::now_or_never(&mut save).is_none() {
            self.run(|_| save);
        }
    }

    /// Leaves Edit mode and drops the diffs that nobody accepted. `restores_last`: back to the newest session.
    pub async fn exit_edit_mode(self: &Arc<Self>, restores_last: bool) {
        if self.store.read(|state| state.chat.mode != ChatMode::Edit) {
            return self.command(FOCUS_EDITOR_COMMAND);
        }
        let (code, should_focus_editor) = self.store.update(|state| {
            let code = std::mem::take(&mut state.edit.code);
            let focuses = focuses_editor_on_exit(state.chat.mode, &code);
            state.edit = EditState { status: EditStatus::Done, ..EditState::default() };
            state.chat.mode = ChatMode::Agent;
            (state.composer.add_file_open, state.composer.focused) = (false, false);
            (code, focuses)
        });
        for code in code {
            self.post(RejectDiff { filepath: code.filepath, stream_id: None });
        }
        self.post(EditExit { should_focus_editor });
        self.post_agent_mode();
        if restores_last {
            self.load_last_session().await;
        }
    }

    pub fn focus_editor(self: &Arc<Self>) {
        self.command(FOCUS_EDITOR_COMMAND);
    }

    /// Lists the sessions of the workspace again.
    pub async fn refresh_sessions(&self) {
        match self.ask(HistoryList { offset: None, limit: None, workspace_directory: Some(self.workspace()) }).await {
            Ok(sessions) => self.apply_sessions(sessions),
            Err(error) => LOG.debug(format!("No sessions: {error:#}")),
        }
    }

    pub(super) fn apply_sessions(&self, sessions: Vec<SessionMetadata>) {
        self.store.update(|state| {
            state.sessions.list = sessions.into_iter().map(HistorySession::from).collect();
            let ids: HashSet<&str> = state.sessions.list.iter().map(|session| session.id.as_str()).collect();
            state.sessions.selected.retain(|id| ids.contains(id.as_str()));
            state.sessions.confirm_delete &= !state.sessions.selected.is_empty();
            state.sessions.tabs = state.sessions.pruned_tabs(&state.chat.session_id);
        });
    }

    /// Another view may have renamed the open session.
    pub(super) fn apply_listed_title(&self) {
        self.store.update_if(|state| {
            let id = state.chat.session_id.clone();
            let title = state.sessions.list.iter().find(|session| session.id == id).map(|session| session.title.clone());
            let Some(title) = title.filter(|title| !state.is_dedicated() && *title != state.chat.title) else { return false };
            state.sync_tab(&id, &title);
            state.chat.title = title;
            true
        });
    }

    /// The other views list the same sessions.
    fn send_sessions(&self) {
        let sessions = self.store.read(|state| state.sessions.list.iter().map(SessionMetadata::from).collect());
        self.messenger.send(UiEvent::HistorySessionsUpdated { sessions });
    }

    /// The list when it opens. The History view marks the session of the chat.
    pub(super) async fn refresh_history(&self) {
        self.resolve_workspace().await;
        self.refresh_sessions().await;
        if self.store.read(|state| state.locked_route) == Some(Route::History) {
            let session_id = self.host.chat_session().unwrap_or_default();
            self.store.update_if(|state| session_id != std::mem::replace(&mut state.chat.session_id, session_id.clone()));
        }
    }

    pub async fn rename_session(self: &Arc<Self>, id: &str, title: &str) {
        let title = js::trim(title);
        if title.is_empty() {
            return;
        }
        let is_open = self.store.update(|state| {
            state.sessions.list.iter_mut().filter(|session| session.id == id).for_each(|session| session.title = title.into());
            let is_current = state.chat.session_id == id;
            if is_current {
                state.chat.title = title.into();
            }
            let is_open = is_current && !state.is_dedicated();
            if is_open {
                state.sync_tab(id, title);
            }
            is_open
        });
        self.send_sessions();
        if is_open {
            return self.save_current_session(false).await;
        }
        let renamed = async {
            let session = self.ask(HistoryLoad { id: id.into() }).await?;
            self.ask(HistorySave { session: Session { session_id: id.into(), title: title.into(), ..session } }).await
        };
        if let Err(error) = renamed.await {
            LOG.warn(format!("The session could not be renamed: {error:#}"));
        }
    }

    /// Writes the session as Markdown into the workspace and opens it.
    pub async fn export_session(self: &Arc<Self>, id: &str) {
        match self.write_export(id).await {
            Ok(filename) => self.toast(ToastType::Info, self.text_with("sessionExportedTo", &[("filename", &filename)])),
            Err(error) => self.toast(ToastType::Error, self.text_with("failedToExportSession", &[("error", &message(&error))])),
        }
    }

    async fn write_export(&self, id: &str) -> Result<String> {
        let open =
            self.store.read(|state| (state.chat.session_id == id && !state.is_dedicated()).then(|| (state.chat.title.clone(), state.chat.history.clone())));
        let language = self.store.read(|state| state.language);
        let (title, markdown) = match open {
            Some((title, history)) => {
                let markdown = export_markdown(&title, &self.workspace(), &history, language);
                (title, markdown)
            }
            None => {
                let session = self.ask(HistoryLoad { id: id.into() }).await?;
                let history: Vec<_> = session.history.into_iter().enumerate().map(|(index, item)| Arc::new(from_session(item, index))).collect();
                (session.title.clone(), export_markdown(&session.title, &session.workspace_directory, &history, language))
            }
        };
        let filename = export_name(&title);
        let directory = match self.resolve_workspace().await {
            workspace if workspace.is_empty() => knox_util::uri::from_path(&std::env::temp_dir()),
            workspace => workspace,
        };
        let uri = format!("{}/{filename}", directory.trim_end_matches('/'));
        let ide = self.host.ide();
        ide.write_file(&uri, &markdown).await?;
        ide.open_file(&uri).await?;
        Ok(filename)
    }

    /// K-043: the pins are the user's, in every workspace.
    pub fn toggle_pinned(&self, id: &str) {
        let pinned = self.store.update(|state| {
            toggle_pinned(&mut state.sessions.pinned, id);
            json!(state.sessions.pinned).to_string()
        });
        self.host.store(Scope::Profile, keys::PINNED_SESSIONS, Some(&pinned));
    }

    /// Filters the list by title at once, and by the text of the messages (K-043) when the user pauses.
    pub fn search_sessions(self: &Arc<Self>, query: &str) {
        self.store.update(|state| state.sessions.query = query.into());
        let query = js::trim(query).to_string();
        let search = {
            let mut work = self.work();
            work.sessions.search += 1;
            work.sessions.search
        };
        if js::len(&query) < SEARCH_MIN_LENGTH {
            self.stop_timer(Timer::HistorySearch);
            return self.store.update(|state| state.sessions.content_hits.clear());
        }
        self.after(Timer::HistorySearch, SEARCH_DEBOUNCE, move |this| async move {
            let workspace_directory = Some(this.workspace());
            match this.ask(HistorySearch { query, workspace_directory, limit: None }).await {
                Ok(hits) if this.work().sessions.search == search => {
                    this.store.update(|state| state.sessions.content_hits = hits.into_iter().map(|hit| (hit.session_id, hit.snippet)).collect());
                }
                Ok(_) => {}
                Err(error) => LOG.debug(format!("No search in the messages: {error:#}")),
            }
        });
    }

    /// Continues from the message `index` in a new session (K-043). The old one stays as it is.
    pub async fn fork_session(self: &Arc<Self>, index: usize) {
        let (is_streaming, history, title) = self.store.read(|state| (state.chat.is_streaming, state.chat.history.clone(), state.chat.title.clone()));
        let forked = fork(&history, index);
        if is_streaming || forked.is_empty() {
            return;
        }
        let title = if title.is_empty() { self.fallback_title() } else { title };
        self.save_current_session(false).await;
        let id = crypto::uuid();
        let forked: Vec<_> = forked.into_iter().map(Arc::new).collect();
        if let Err(error) = self.write_session(&id, &fork_title(&title, &self.text("forkSuffix")), &forked).await {
            return self.toast(ToastType::Error, self.text_with("forkFailed", &[("error", &message(&error))]));
        }
        self.load_session(&id, false).await;
        // A fork at a message of the user leaves that message out, so its text is there to change.
        if let Some(source) = history.get(index).filter(|item| item.role == ChatRole::User) {
            self.store.update(|state| state.composer.set_text(&source.content));
        }
        self.refresh_sessions().await;
        self.send_sessions();
    }
}
