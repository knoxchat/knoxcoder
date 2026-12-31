// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! One writer at a time for a store that several windows share (`storeLock.ts`): manifests, the index, garbage
//! collection and retention.

use knox_util::lock::{Options, with_file_lock_sync};
use std::cell::Cell;
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, SystemTime};
use std::{fs, thread};

pub const DIRNAME: &str = ".store.lock";

thread_local!(static DEPTH: Cell<usize> = const { Cell::new(0) });

/// Runs `work` while this thread holds the lock of `store`. Work that holds it already goes on.
pub fn with_store_lock<T>(store: &Path, work: impl FnOnce() -> T) -> anyhow::Result<T> {
    let options = Options::default();
    let lock = store.join(DIRNAME);
    with_file_lock_sync(&lock, options, || {
        if DEPTH.get() > 0 {
            return nested(work);
        }
        // Garbage collection or a landing can take longer than the time after which others call a lock abandoned.
        let (lock, (done, stopped)) = (&lock, mpsc::channel::<()>());
        thread::scope(|scope| {
            scope.spawn(move || renew(lock, options.stale / 3, stopped));
            let result = nested(work);
            drop(done);
            result
        })
    })
}

fn nested<T>(work: impl FnOnce() -> T) -> T {
    struct Leave;
    impl Drop for Leave {
        fn drop(&mut self) {
            DEPTH.set(DEPTH.get() - 1);
        }
    }
    DEPTH.set(DEPTH.get() + 1);
    let _leave = Leave;
    work()
}

fn renew(lock: &Path, period: Duration, stopped: mpsc::Receiver<()>) {
    while stopped.recv_timeout(period) == Err(RecvTimeoutError::Timeout) {
        // Losing the lock is noticed by nobody; failing to renew it once is no reason to stop either.
        let _ = fs::File::open(lock).and_then(|folder| folder.set_modified(SystemTime::now()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_util::testing::TempDir;

    #[test]
    fn the_lock_nests_is_renewed_and_released() {
        let store = TempDir::new("store-lock");
        let lock = store.path().join(DIRNAME);
        let answer = with_store_lock(store.path(), || {
            assert!(lock.join("owner.json").exists());
            with_store_lock(store.path(), || 7).unwrap()
        });
        assert_eq!(answer.unwrap(), 7);
        assert!(!lock.exists());

        fs::create_dir(&lock).unwrap();
        fs::File::open(&lock).unwrap().set_modified(SystemTime::UNIX_EPOCH).unwrap();
        let (done, stopped) = mpsc::channel();
        thread::scope(|scope| {
            let lock = &lock;
            scope.spawn(move || renew(lock, Duration::from_millis(5), stopped));
            while fs::metadata(&lock).unwrap().modified().unwrap() == SystemTime::UNIX_EPOCH {
                thread::sleep(Duration::from_millis(5));
            }
            drop(done);
        });
    }

    #[test]
    fn a_panic_releases_it() {
        let store = TempDir::new("store-lock");
        let failed = std::panic::catch_unwind(|| with_store_lock(store.path(), || panic!("expected by the test")));
        assert!(failed.is_err() && !store.path().join(DIRNAME).exists());
        assert_eq!(DEPTH.get(), 0);
    }
}
