// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What Knox's views need from their window.

use std::path::Path;
use std::sync::{Arc, Mutex, Weak};

use knox_view::Scope;
use storage::Storage;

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

#[cfg(test)]
mod tests {
    use super::*;

    fn get(stores: &Stores, scope: Scope, key: &str) -> Option<String> {
        stores.of(scope).lock().unwrap().get(key).map(str::to_owned)
    }

    #[test]
    fn windows_of_a_profile_hear_of_its_values_and_a_folder_keeps_its_own() {
        let dir = std::env::temp_dir().join(format!("knox-stores-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let open = |name: &str| Arc::new(Mutex::new(Storage::open(&dir.join(name))));
        let window = |folder: &str| Stores { profile: open("profile.vscdb"), workspace: open(folder) };
        let (first, second) = (window("a.vscdb"), window("b.vscdb"));
        let heard = Arc::new(Mutex::new(Vec::new()));
        for (name, stores) in [("first", &first), ("second", &second)] {
            let heard = heard.clone();
            stores.listen(Arc::new(move |_, key| {
                heard.lock().unwrap().push((name, key.to_owned()));
                key != "last"
            }));
        }
        let news = || std::mem::take(&mut *heard.lock().unwrap());

        first.set(Scope::Profile, "language", Some("zh"));
        assert_eq!(get(&second, Scope::Profile, "language").as_deref(), Some("zh"));
        assert_eq!(news(), [("first", "language".into()), ("second", "language".into())]);
        first.set(Scope::Profile, "language", Some("zh"));
        assert_eq!(news(), [], "it did not change");
        first.set(Scope::Workspace, "tabs", Some("[]"));
        assert_eq!((get(&second, Scope::Workspace, "tabs"), news()), (None, vec![("first", "tabs".into())]));
        second.set(Scope::Profile, "language", None);
        assert_eq!((get(&first, Scope::Profile, "language"), news().len()), (None, 2));

        first.set(Scope::Profile, "last", Some("1"));
        first.set(Scope::Profile, "language", Some("en"));
        assert_eq!(news().len(), 2, "they heard the last thing they wanted");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
