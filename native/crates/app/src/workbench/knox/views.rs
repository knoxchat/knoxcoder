// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What Knox's views need from their window (`knox_view::ViewHost`), and where the window finds them.

use std::path::Path;
use std::sync::{Arc, Mutex, Weak};

use anyhow::{Context as _, Result};
use async_trait::async_trait;
use futures::channel::mpsc;
use gpui::ClipboardItem;
use knox_types::protocol::core::StreamChat;
use knox_types::protocol::events::{UiEvent, UiSink};
use knox_types::{CancellationToken, ChatStream, Ide};
use knox_view::controller::Controller;
use knox_view::state::Route;
use knox_view::{Scope, ViewHost};
use serde_json::Value;
use storage::Storage;

use super::editor::Job;

type Listener = Arc<dyn Fn(Scope, &str) -> bool + Send + Sync>;

/// The storages of a window, from which Knox's threads read and write.
#[derive(Clone)]
pub(super) struct Stores {
    pub profile: Arc<Mutex<Storage>>,
    pub workspace: Arc<Mutex<Storage>>,
}

/// Who hears of the values of a window. A window that is closed leaves its entry until the next change.
struct Listening {
    profile: Weak<Mutex<Storage>>,
    workspace: Weak<Mutex<Storage>>,
    listener: Listener,
}

static LISTENERS: Mutex<Vec<Listening>> = Mutex::new(Vec::new());

impl Stores {
    fn of(&self, scope: Scope) -> &Arc<Mutex<Storage>> {
        match scope {
            Scope::Profile => &self.profile,
            Scope::Workspace => &self.workspace,
        }
    }

    pub fn get(&self, scope: Scope, key: &str) -> Option<String> {
        self.of(scope).lock().unwrap().get(key).map(str::to_owned)
    }

    /// Writes the value, `None` to remove it. Every window with the same storage hears of a change, this one too.
    pub fn set(&self, scope: Scope, key: &str, value: Option<&str>) {
        let own = self.of(scope);
        let file = {
            let mut storage = own.lock().unwrap();
            if storage.get(key) == value {
                return;
            }
            match value {
                Some(value) => storage.set(key, value.to_owned()),
                None => storage.delete(key),
            }
            storage.path().map(Path::to_owned)
        };
        let hears = |listening: &Listening| {
            let storage = match scope {
                Scope::Profile => &listening.profile,
                Scope::Workspace => &listening.workspace,
            };
            let Some(storage) = storage.upgrade() else { return false };
            if Arc::ptr_eq(&storage, own) {
                return true;
            }
            // Each window keeps a copy of what its file holds.
            let mut storage = storage.lock().unwrap();
            let is_same = file.is_some() && storage.path() == file.as_deref();
            match value {
                Some(value) if is_same => storage.take_written(key, value.to_owned()),
                None if is_same => storage.delete(key),
                _ => {}
            }
            is_same
        };
        let told: Vec<Listener> = LISTENERS.lock().unwrap().iter().filter(|listening| hears(listening)).map(|listening| listening.listener.clone()).collect();
        let gone: Vec<Listener> = told.into_iter().filter(|listener| !listener(scope, key)).collect();
        let is_open = |listening: &Listening| listening.profile.strong_count() > 0 && !gone.iter().any(|gone| Arc::ptr_eq(gone, &listening.listener));
        LISTENERS.lock().unwrap().retain(is_open);
    }

    /// `listener` hears of each change until it returns false.
    pub fn listen(&self, listener: Listener) {
        let (profile, workspace) = (Arc::downgrade(&self.profile), Arc::downgrade(&self.workspace));
        LISTENERS.lock().unwrap().push(Listening { profile, workspace, listener });
    }
}

/// The open views of a window: the chat, and a page for each editor tab.
#[derive(Default)]
pub(super) struct Views(Mutex<Vec<(Option<Route>, Arc<Controller>)>>);

impl Views {
    /// The chat for `None`, else the view of a page.
    pub fn get(&self, route: Option<Route>) -> Option<Arc<Controller>> {
        self.0.lock().unwrap().iter().find(|(open, _)| *open == route).map(|(_, view)| view.clone())
    }

    pub fn add(&self, route: Option<Route>, view: Arc<Controller>) {
        self.0.lock().unwrap().push((route, view));
    }

    pub fn remove(&self, view: &Arc<Controller>) {
        self.0.lock().unwrap().retain(|(_, open)| !Arc::ptr_eq(open, view));
    }

    /// All of them, which are no longer open after this.
    pub fn take(&self) -> Vec<Arc<Controller>> {
        std::mem::take(&mut *self.0.lock().unwrap()).into_iter().map(|(_, view)| view).collect()
    }
}

impl UiSink for Views {
    fn send(&self, event: UiEvent) {
        let views = self.0.lock().unwrap().clone();
        views.iter().for_each(|(_, view)| view.handle_event(event.clone()));
    }
}

pub(super) struct WindowHost {
    pub window: Arc<knox_host::Window>,
    pub stores: Stores,
    pub views: Arc<Views>,
    pub jobs: mpsc::UnboundedSender<Job>,
}

#[async_trait]
impl ViewHost for WindowHost {
    fn stored(&self, scope: Scope, key: &str) -> Option<String> {
        self.stores.get(scope, key)
    }

    fn store(&self, scope: Scope, key: &str, value: Option<&str>) {
        self.stores.set(scope, key, value);
    }

    fn on_did_store(&self, listener: Listener) {
        self.stores.listen(listener);
    }

    fn locale(&self) -> String {
        exthost::language_packs::nls().user_locale.clone()
    }

    async fn execute_command(&self, id: &str, args: Vec<Value>) -> Result<Value> {
        self.window.editor.run_command(id, args).await
    }

    fn copy_text(&self, text: &str) {
        let text = text.to_owned();
        // A window that is closed has no views to copy from.
        let _ = self.jobs.unbounded_send(Box::new(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(text))));
    }

    fn ide(&self) -> Arc<dyn Ide> {
        self.window.ide.clone()
    }

    fn chat_session(&self) -> Option<String> {
        self.views.get(None).map(|chat| chat.store.read(|state| state.chat.session_id.clone()))
    }

    async fn stream_chat(&self, request: StreamChat, cancel: CancellationToken) -> Result<ChatStream> {
        self.window.core().context("The window has no agent")?.stream_chat(request, cancel).await
    }
}
