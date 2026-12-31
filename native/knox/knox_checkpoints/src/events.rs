// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What other parts follow (`historyEvents.ts` and the events of `CheckpointManager.ts`). The side bar and the graph are
//! separate pages, and both show the history.

use crate::model::ChangeType;
use indexmap::IndexMap;
use std::sync::{Arc, Mutex, PoisonError, Weak};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Created {
        checkpoint_id: String,
    },
    /// Created, deleted, pinned, restored, branched or imported.
    HistoryChanged,
    /// Another folder is the active one.
    ActiveFolder(Option<String>),
    /// A tracked file of a folder changed on the disk. The only watcher is the app's (CP-31).
    File {
        folder: String,
        path: String,
        change: ChangeType,
    },
    /// The chat session that the side bar shows; the graph has no chat of its own.
    ChatSession(Option<String>),
    /// A change of a tool was recorded, undone or redone, so `can_undo_tool` and `can_redo_tool` may be different.
    ToolHistory,
}

type Listener = Arc<dyn Fn(&Event) + Send + Sync>;

#[derive(Default)]
struct Listeners {
    next: u64,
    all: IndexMap<u64, Listener>,
    chat_session: Option<String>,
}

#[derive(Default)]
pub struct Events(Arc<Mutex<Listeners>>);

/// Ends with the value.
#[must_use]
pub struct Subscription {
    listeners: Weak<Mutex<Listeners>>,
    id: u64,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(listeners) = self.listeners.upgrade() {
            listeners.lock().unwrap_or_else(PoisonError::into_inner).all.shift_remove(&self.id);
        }
    }
}

impl Events {
    /// The listener runs on the thread of the event, so it must return at once.
    pub fn subscribe(&self, listener: impl Fn(&Event) + Send + Sync + 'static) -> Subscription {
        let mut listeners = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let id = listeners.next;
        listeners.next += 1;
        listeners.all.insert(id, Arc::new(listener));
        Subscription { listeners: Arc::downgrade(&self.0), id }
    }

    pub fn fire(&self, event: &Event) {
        let listeners: Vec<Listener> = self.0.lock().unwrap_or_else(PoisonError::into_inner).all.values().cloned().collect();
        for listener in listeners {
            listener(event);
        }
    }

    pub fn chat_session(&self) -> Option<String> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).chat_session.clone()
    }

    pub fn set_chat_session(&self, session_id: Option<&str>) {
        let session = session_id.filter(|id| !id.is_empty()).map(String::from);
        let before = std::mem::replace(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner).chat_session, session.clone());
        if before != session {
            self.fire(&Event::ChatSession(session));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listeners_hear_events_until_they_are_dropped() {
        let events = Events::default();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let log = heard.clone();
        let subscription = events.subscribe(move |event| log.lock().unwrap().push(event.clone()));
        events.fire(&Event::HistoryChanged);
        for session in [Some("s1"), Some("s1"), Some(""), None] {
            events.set_chat_session(session);
        }
        drop(subscription);
        events.set_chat_session(Some("s2"));
        assert_eq!(*heard.lock().unwrap(), [Event::HistoryChanged, Event::ChatSession(Some("s1".into())), Event::ChatSession(None)]);
        assert_eq!(events.chat_session().as_deref(), Some("s2"));
    }
}
