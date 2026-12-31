// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A view's state (`knoxGuiStore.ts`). The controller changes it on Knox's runtime and the window draws it on the main
//! thread, so a lock lasts only as long as one closure and never spans an `.await`.

use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::watch;

pub struct Store<S> {
    state: Mutex<Arc<S>>,
    /// Counts the changes; the window redraws when it moves.
    version: watch::Sender<u64>,
}

impl<S: Clone> Store<S> {
    pub fn new(state: S) -> Self {
        Self { state: Mutex::new(Arc::new(state)), version: watch::Sender::new(0) }
    }

    pub fn read<T>(&self, read: impl FnOnce(&S) -> T) -> T {
        read(&self.state.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// The state as it is now, to draw it: nothing changes in the middle of a frame. A change while someone holds it copies the state.
    pub fn snapshot(&self) -> Arc<S> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Changes the state in one step and tells the window. Several changes that belong together go in one call, so that
    /// the window never draws half of them.
    pub fn update<T>(&self, update: impl FnOnce(&mut S) -> T) -> T {
        let result = update(Arc::make_mut(&mut self.state.lock().unwrap_or_else(PoisonError::into_inner)));
        self.version.send_modify(|version| *version += 1);
        result
    }

    /// Like [`Self::update`], but the window hears of it only when `update` returns `true`.
    pub fn update_if(&self, update: impl FnOnce(&mut S) -> bool) {
        if update(Arc::make_mut(&mut self.state.lock().unwrap_or_else(PoisonError::into_inner))) {
            self.version.send_modify(|version| *version += 1);
        }
    }

    /// Wakes at the next change. Changes in between are seen as one.
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.version.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::Store;

    #[tokio::test]
    async fn changes_are_seen_once() {
        let store = Store::new(0);
        let mut changes = store.changes();
        assert!(!changes.has_changed().unwrap());
        store.update(|state| *state += 1);
        assert_eq!(store.update(|state| std::mem::replace(state, 5)), 1);
        changes.changed().await.unwrap();
        store.update_if(|_| false);
        assert!(!changes.has_changed().unwrap());
        store.update_if(|_| true);
        assert!(changes.has_changed().unwrap());
        let drawn = store.snapshot();
        store.update(|state| *state += 1);
        assert_eq!((*drawn, store.read(|state| *state)), (5, 6));
    }
}
