// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Calls that write the same file run one after the other, in the whole process: a subagent and its parent may edit at the same time.

use knox_config::policy::paths;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError, Weak};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

type Lock = AsyncMutex<()>;

static LOCKS: LazyLock<Mutex<HashMap<String, Weak<Lock>>>> = LazyLock::new(Mutex::default);

/// `canonicalizeWriteLockPath`: one key for each way to name a file. Lower case, because some disks do not tell cases apart.
pub(crate) fn key(path: &str, workspace_dirs: &[String]) -> String {
    let path = knox_util::js::decode_uri_component(path).unwrap_or_else(|| path.into());
    paths::resolve(&path, workspace_dirs, &paths::home_dir()).absolute.to_lowercase()
}

fn lock(key: &str) -> Arc<Lock> {
    let mut locks = LOCKS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(lock) = locks.get(key).and_then(Weak::upgrade) {
        return lock;
    }
    locks.retain(|_, lock| lock.strong_count() > 0);
    let lock = Arc::new(Lock::default());
    locks.insert(key.into(), Arc::downgrade(&lock));
    lock
}

/// Locks for files; they end with the value.
#[derive(Default)]
pub(super) struct Held {
    pub keys: Vec<String>,
    _guards: Vec<OwnedMutexGuard<()>>,
}

/// Waits for the files, in the order of their keys, so that two patches cannot wait for each other. `held` are the locks of the call that
/// this one is part of.
pub(super) async fn acquire(files: &[String], workspace_dirs: &[String], held: &[String]) -> Held {
    let mut keys: Vec<String> = files.iter().map(|file| key(file, workspace_dirs)).filter(|key| !held.contains(key)).collect();
    keys.sort_unstable();
    keys.dedup();
    let mut guards = Vec::with_capacity(keys.len());
    for key in &keys {
        guards.push(lock(key).lock_owned().await);
    }
    keys.extend_from_slice(held);
    Held { keys, _guards: guards }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::time::timeout;

    /// `path` on the drive of the test.
    fn here(path: &str) -> String {
        if cfg!(windows) { std::path::absolute(path).unwrap().to_string_lossy().replace('\\', "/").to_lowercase() } else { path.into() }
    }

    #[test]
    fn each_way_to_name_a_file_is_one_key() {
        let expected = here("/tmp/ws/src/a.ts");
        let dirs = ["file:///tmp/ws".to_string()];
        for path in ["src/A.ts", "./src/a.ts", "src\\a.ts", "/tmp/ws/src/a.ts", "file:///tmp/ws/src/a.ts", "src/%61.ts"] {
            assert_eq!(key(path, &dirs), expected, "{path}");
        }
    }

    #[tokio::test]
    async fn one_writer_for_each_file() {
        let files = |names: &[&str]| names.iter().map(|name| format!("/locks/{name}")).collect::<Vec<_>>();
        let first = acquire(&files(&["b", "a", "b"]), &[], &[]).await;
        assert_eq!(first.keys, ["/locks/a", "/locks/b"].map(here));
        let waits = async |held: &[String]| timeout(Duration::from_millis(20), acquire(&files(&["b", "c"]), &[], held)).await.is_err();
        assert!(waits(&[]).await);
        assert!(!waits(&first.keys).await, "a call inside the call that holds the lock");
        drop(first);
        assert!(!waits(&[]).await);
    }
}
