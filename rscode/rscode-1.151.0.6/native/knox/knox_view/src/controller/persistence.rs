// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a view stores and what the views share through the storage (`gui/controller/persistence.ts`).

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tokio::sync::watch;
use tokio::time::Instant;

use super::Controller;
use crate::chrome::SendCounter;
use crate::host::{Scope, ViewHost};
use crate::persist::{self, Draft, LastActive, ProfilePreferences, SavedUi, keys};
use crate::state::chat::PermissionReason;
use crate::state::{Overlay, Route, State};
use crate::{queue, sessions};

/// A crash loses at most this much of the chat.
const DRAFT_INTERVAL: Duration = Duration::from_secs(2);
/// An edit of the chat is saved once the user pauses, but not too often.
const SAVE_DEBOUNCE: Duration = Duration::from_secs(2);
const SAVE_INTERVAL: Duration = Duration::from_secs(5);

/// The state that the last window left.
pub(super) fn restore(host: &dyn ViewHost, state: &mut State) {
    let profile = |key: &str| host.stored(Scope::Profile, key);
    let workspace = |key: &str| host.stored(Scope::Workspace, key);
    let stored_language = profile(keys::LANGUAGE);
    state.language = persist::resolve_language(stored_language.as_deref(), &host.locale());
    if stored_language.as_deref() != Some(state.language.code()) {
        host.store(Scope::Profile, keys::LANGUAGE, Some(state.language.code()));
    }
    SavedUi::from_storage(profile(keys::UI_STATE).as_deref()).restore(state);
    // What the user chose in this folder goes before what they chose anywhere.
    if let Some(mode) = persist::saved_permission(workspace(keys::WORKSPACE_PERMISSION).as_deref()) {
        state.chat.permission_mode = mode;
        state.chat.permission_reason = Some(PermissionReason::Saved);
    }
    if let Some(tabs) = persist::tabs_from_storage(workspace(keys::TABS).as_deref()) {
        state.sessions.tabs = tabs.pruned("", &HashSet::new());
    }
    // K-042: what the user queued before a crash comes back, and nothing is sent by itself.
    state.chat.queue = queue::from_storage(workspace(keys::QUEUE).as_deref());
    state.sessions.pinned = sessions::pinned_from_storage(profile(keys::PINNED_SESSIONS).as_deref());
    let is_open = |key: &str| profile(key).map(|open| open == "true");
    state.panels.jobs_open = is_open(keys::JOBS_EXPANDED).unwrap_or(true);
    state.panels.git_open = is_open(keys::GIT_DIFF_EXPANDED);
    state.panels.activity_open = is_open(keys::ACTIVITY_EXPANDED) == Some(true);
    state.panels.composer_collapsed = is_open(keys::COMPOSER_COLLAPSED) == Some(true);
}

/// What was stored last, by the [`Controller::watch`] task.
pub(super) struct Saver {
    ui: String,
    queue: String,
    tabs: String,
    last_active: String,
    draft: String,
    /// The chat at the last change.
    session_id: String,
    title: String,
    revision: u64,
    was_streaming: bool,
    route: (Route, Option<String>),
    history_open: bool,
    draft_at: Option<Instant>,
    save_at: Option<Instant>,
    saved_at: Option<Instant>,
}

/// What this view stores of the choices that all views share.
fn shared_ui(state: &State) -> String {
    match state.locked_route {
        None => persist::ui_to_storage(state),
        Some(Route::Config) => persist::settings_to_storage(None, state),
        Some(_) => String::new(),
    }
}

fn queue_to_storage(state: &State) -> String {
    json!(state.chat.queue).to_string()
}

impl Saver {
    pub(super) fn new(controller: &Controller) -> Self {
        controller.store.read(|state| Self {
            ui: shared_ui(state),
            queue: queue_to_storage(state),
            tabs: String::new(),
            last_active: String::new(),
            draft: String::new(),
            session_id: state.chat.session_id.clone(),
            title: state.chat.title.clone(),
            revision: state.chat.history.revision(),
            was_streaming: state.chat.is_streaming,
            // A view of its own loads its page when it starts.
            route: (state.route, state.provider_name.clone()),
            history_open: state.locked_route == Some(Route::History),
            draft_at: None,
            save_at: None,
            saved_at: None,
        })
    }

    /// The next time that something is due.
    async fn due(&self) {
        match [self.draft_at, self.save_at].into_iter().flatten().min() {
            Some(at) => tokio::time::sleep_until(at).await,
            None => std::future::pending().await,
        }
    }

    fn write_draft(&mut self, controller: &Controller) {
        self.draft_at = None;
        let (session_id, title, history, is_streaming) =
            controller.store.read(|state| (state.chat.session_id.clone(), state.chat.title.clone(), state.chat.history.clone(), state.chat.is_streaming));
        if is_streaming || session_id.is_empty() {
            return;
        }
        let draft = Draft::to_storage(&session_id, &title, &history);
        if draft != self.draft {
            controller.host.store(Scope::Workspace, keys::DRAFT_SESSION, Some(&draft));
            self.draft = draft;
        }
    }

    fn save_session(&mut self, controller: &Arc<Controller>) {
        self.save_at = None;
        let may_save = controller.store.read(|state| !state.chat.is_streaming && !state.chat.history.is_empty());
        if may_save && self.saved_at.is_none_or(|at| at.elapsed() >= SAVE_INTERVAL) {
            self.saved_at = Some(Instant::now());
            controller.run(|this| async move { this.save_current_session(false).await });
        }
    }

    fn write_changes(&mut self, controller: &Arc<Controller>) {
        let host = controller.host.as_ref();
        let ui = controller.store.read(shared_ui);
        if ui != self.ui {
            let stored = match controller.store.read(|state| state.locked_route) {
                // Settings leaves the rest as the chat wrote it.
                Some(_) => controller.store.read(|state| persist::settings_to_storage(host.stored(Scope::Profile, keys::UI_STATE).as_deref(), state)),
                None => ui.clone(),
            };
            controller.work().own_ui = Some(stored.clone());
            host.store(Scope::Profile, keys::UI_STATE, Some(&stored));
            self.ui = ui;
        }
        if controller.store.read(State::is_dedicated) {
            return;
        }
        let (queue, is_empty) = controller.store.read(|state| (queue_to_storage(state), state.chat.queue.is_empty()));
        if queue != self.queue {
            host.store(Scope::Workspace, keys::QUEUE, (!is_empty).then_some(queue.as_str()));
            self.queue = queue;
        }
        if !controller.store.read(|state| state.setup_complete) {
            return;
        }
        let (tabs, chat) = controller.store.read(|state| {
            let chat = &state.chat;
            let last_active = LastActive { session_id: chat.session_id.clone(), is_empty: chat.history.is_empty() };
            (
                json!(state.sessions.pruned_tabs(&chat.session_id)).to_string(),
                (last_active, chat.title.clone(), chat.history.revision(), chat.is_streaming, chat.is_loading),
            )
        });
        if tabs != self.tabs {
            host.store(Scope::Workspace, keys::TABS, Some(&tabs));
            self.tabs = tabs;
        }
        let (last_active, title, revision, is_streaming, is_loading) = chat;
        let last_active_json = json!(last_active).to_string();
        if !last_active.session_id.is_empty() && !is_loading && last_active_json != self.last_active {
            host.store(Scope::Workspace, keys::LAST_ACTIVE_SESSION, Some(&last_active_json));
            self.last_active = last_active_json;
        }
        let switched = last_active.session_id != self.session_id;
        let edited = revision != self.revision || title != self.title;
        let stream_ended = self.was_streaming && !is_streaming;
        if (edited || stream_ended || switched) && !is_loading {
            self.draft_at.get_or_insert_with(|| Instant::now() + DRAFT_INTERVAL);
        }
        if edited && !switched && !is_loading {
            self.save_at = Some(Instant::now() + SAVE_DEBOUNCE);
        }
        (self.session_id, self.title, self.revision) = (last_active.session_id, title, revision);
    }

    /// What follows from a change of the state.
    fn react(&mut self, controller: &Arc<Controller>) {
        let (route, history_open, is_streaming, find_open) = controller.store.read(|state| {
            let history_open = state.overlay == Some(Overlay::History) || state.route == Route::History;
            ((state.route, state.provider_name.clone()), history_open, state.chat.is_streaming, state.chat.find.open)
        });
        if history_open && !self.history_open {
            controller.run(|this| async move { this.refresh_history().await });
        }
        self.history_open = history_open;
        if route != self.route {
            self.route = route;
            controller.run(|this| async move { this.opened_route().await });
        }
        // There are no matches while a reply streams.
        if is_streaming != self.was_streaming && find_open {
            controller.update_find(|_| {});
        }
        self.was_streaming = is_streaming;
    }
}

impl Controller {
    /// Stores what changes and starts what follows from it, until the view closes.
    pub(super) async fn watch(self: Arc<Self>, mut changes: watch::Receiver<u64>, mut saver: Saver) {
        loop {
            tokio::select! {
                biased;
                () = self.closed.cancelled() => break,
                // The sender lives as long as `self`.
                _ = changes.changed() => {
                    saver.write_changes(&self);
                    saver.react(&self);
                }
                () = saver.due() => {
                    let now = Instant::now();
                    if saver.draft_at.is_some_and(|at| at <= now) {
                        saver.write_draft(&self);
                    }
                    if saver.save_at.is_some_and(|at| at <= now) {
                        saver.save_session(&self);
                    }
                }
            }
        }
        saver.write_changes(&self);
        if saver.draft_at.is_some() {
            saver.write_draft(&self);
        }
    }

    /// The views share the language, the pins, the tool settings, the form that adds a model and the marked commands.
    pub(super) fn listen_to_storage(self: &Arc<Self>) {
        let this = Arc::downgrade(self);
        self.host.on_did_store(Arc::new(move |scope, key| {
            let Some(this) = this.upgrade().filter(|this| !this.closed.is_cancelled()) else { return false };
            let shared = [keys::LANGUAGE, keys::PINNED_SESSIONS, keys::UI_STATE, keys::PROFILE_PREFERENCES];
            if let Some(key) = shared.into_iter().find(|shared| scope == Scope::Profile && *shared == key) {
                this.run(|this| async move { this.apply_stored(key) });
            }
            true
        }));
    }

    fn apply_stored(self: &Arc<Self>, key: &'static str) {
        let raw = self.host.stored(Scope::Profile, key);
        let raw = raw.as_deref();
        match key {
            keys::LANGUAGE => {
                if let Some(language) = raw.and_then(knox_util::i18n::Language::from_code) {
                    self.store.update_if(|state| std::mem::replace(&mut state.language, language) != language);
                }
            }
            keys::PINNED_SESSIONS => {
                let pinned = sessions::pinned_from_storage(raw);
                self.store.update_if(|state| pinned != std::mem::replace(&mut state.sessions.pinned, pinned.clone()));
            }
            keys::PROFILE_PREFERENCES => self.store.update_if(|state| {
                let Some(id) = &state.settings.profile_id else { return false };
                let preferences = persist::profile_preferences(raw).swap_remove(id).unwrap_or_default();
                let settings = &state.settings;
                let is_dedicated = state.is_dedicated();
                let is_new = preferences.bookmarked != settings.bookmarked_commands || (!is_dedicated && preferences.recent != settings.recent_commands);
                state.settings.bookmarked_commands = preferences.bookmarked;
                if !is_dedicated {
                    state.settings.recent_commands = preferences.recent;
                }
                is_new
            }),
            _ => {
                // What this view wrote may be older than its state by now.
                if raw.is_none() || self.work().own_ui.as_deref() == raw {
                    return;
                }
                let saved = SavedUi::from_storage(raw);
                let tab = saved.settings_tab.filter(|tab| self.store.read(|state| state.settings.tab != *tab));
                self.store.update_if(|state| saved.share(state));
                match tab {
                    Some(tab) if self.store.read(|state| state.locked_route == Some(Route::Config)) => self.set_settings_tab(tab),
                    Some(tab) => self.store.update(|state| state.settings.tab = tab),
                    None => {}
                }
            }
        }
    }

    /// The commands that `profile` marked and used. What 1.x marked for all profiles goes to the first that has none.
    pub(super) fn load_preferences(&self, profile: &str) -> ProfilePreferences {
        let mut all = persist::profile_preferences(self.host.stored(Scope::Profile, keys::PROFILE_PREFERENCES).as_deref());
        if !all.contains_key(profile)
            && let Some(old) = self.host.stored(Scope::Profile, keys::OLD_BOOKMARKS).filter(|old| !old.is_empty())
        {
            let bookmarked = old.split(',').filter(|name| !name.is_empty()).map(Into::into).collect();
            all.insert(profile.into(), ProfilePreferences { bookmarked, recent: Vec::new() });
            self.host.store(Scope::Profile, keys::PROFILE_PREFERENCES, Some(&json!(all).to_string()));
            self.host.store(Scope::Profile, keys::OLD_BOOKMARKS, None);
        }
        all.swap_remove(profile).unwrap_or_default()
    }

    /// Stores the marked and the recent commands of the profile, once there is one.
    pub(super) fn save_preferences(&self) {
        let (id, bookmarked, recent) = self.store.read(|state| {
            let recent = (!state.is_dedicated()).then(|| state.settings.recent_commands.clone());
            (state.settings.profile_id.clone(), state.settings.bookmarked_commands.clone(), recent)
        });
        let Some(id) = id else { return };
        let mut all = persist::profile_preferences(self.host.stored(Scope::Profile, keys::PROFILE_PREFERENCES).as_deref());
        let preferences = all.entry(id).or_default();
        preferences.bookmarked = bookmarked;
        if let Some(recent) = recent {
            preferences.recent = recent;
        }
        self.host.store(Scope::Profile, keys::PROFILE_PREFERENCES, Some(&json!(all).to_string()));
    }

    /// Counts a message sent from the composer; the 300th opens a dialog.
    pub(super) fn count_send(&self) {
        let stored = |key: &str| self.host.stored(Scope::Profile, key);
        let before = SendCounter::from_storage(stored(SendCounter::COUNT_KEY).as_deref(), stored(SendCounter::SHOWN_KEY).as_deref());
        let mut counter = before;
        let opens = counter.sent();
        if counter.count != before.count {
            self.host.store(Scope::Profile, SendCounter::COUNT_KEY, Some(&counter.count.to_string()));
        }
        if counter.shown && !before.shown {
            self.host.store(Scope::Profile, SendCounter::SHOWN_KEY, Some("true"));
        }
        if opens {
            self.store.update(|state| state.chat.milestone_open = true);
        }
    }

    /// Forgets the UI's state, for the page that shows after a failure. The next start of the view begins afresh.
    pub fn reset_stored_state(&self) {
        for key in [keys::UI_STATE, keys::PROFILE_PREFERENCES, keys::INPUT_HISTORY_CHAT] {
            self.host.store(Scope::Profile, key, None);
        }
        for key in [keys::WORKSPACE_PERMISSION, keys::TABS, keys::QUEUE, keys::LAST_ACTIVE_SESSION, keys::DRAFT_SESSION] {
            self.host.store(Scope::Workspace, key, None);
        }
    }
}
