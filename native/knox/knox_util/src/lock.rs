// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A lock between processes, for folders that several windows share (`core/util/fileLock.ts`).
//!
//! Taking it is `mkdir`, which is atomic everywhere. The holder writes `owner.json` and renews the folder's time. A lock
//! is stale when its process is dead (same host) or the time is older than `stale`; it is renamed away before it is
//! deleted, so a slow contender cannot delete a new lock. The format is that of 2.x, whose windows may be open too.

use crate::{atomic, clock, crypto};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashSet;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use std::{fmt, fs, io};

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub timeout: Duration,
    pub stale: Duration,
    /// Longest wait between two tries.
    pub poll: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self { timeout: Duration::from_secs(15), stale: Duration::from_secs(30), poll: Duration::from_millis(100) }
    }
}

/// `FileLockTimeoutError`.
#[derive(Debug)]
pub struct LockTimeout {
    pub path: PathBuf,
    pub waited: Duration,
}

impl fmt::Display for LockTimeout {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Timed out after {} ms waiting for lock {}", self.waited.as_millis(), self.path.display())
    }
}

impl std::error::Error for LockTimeout {}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Owner {
    pid: u32,
    host: String,
    token: String,
    acquired_at: i64,
}

fn owner_file(lock: &Path) -> PathBuf {
    lock.join("owner.json")
}

fn read_owner(lock: &Path) -> Option<Owner> {
    serde_json::from_slice(&fs::read(owner_file(lock)).ok()?).ok()
}

fn host() -> String {
    gethostname::gethostname().to_string_lossy().into_owned()
}

#[cfg(unix)]
pub fn process_alive(pid: u32) -> bool {
    let Some(pid) = i32::try_from(pid).ok().and_then(rustix::process::Pid::from_raw) else { return false };
    // EPERM: it exists and belongs to somebody else.
    !matches!(rustix::process::test_kill_process(pid), Err(rustix::io::Errno::SRCH))
}

#[cfg(windows)]
pub fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, GetLastError, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: plain calls; the handle is checked before use and closed once.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return GetLastError() != ERROR_INVALID_PARAMETER;
        }
        let mut code = 0;
        let known = GetExitCodeProcess(process, &mut code) != 0;
        CloseHandle(process);
        !known || code == STILL_ACTIVE as u32
    }
}

/// Sets the time of a folder. Windows opens folders only when asked to, and not for reading alone when their time is to change.
pub fn set_time(folder: &Path, time: SystemTime) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    #[cfg(not(windows))]
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_WRITE_ATTRIBUTES};
        options.access_mode(FILE_WRITE_ATTRIBUTES).custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
    }
    options.open(folder)?.set_modified(time)
}

/// Another process has the lock, or is just removing it (Windows reports that as a denied access).
fn is_contention(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::AlreadyExists || (cfg!(windows) && (error.kind() == io::ErrorKind::PermissionDenied || error.raw_os_error() == Some(32)))
}

fn is_stale(lock: &Path, stale: Duration) -> bool {
    // It is gone: the next try gets it.
    let Ok(modified) = fs::metadata(lock).and_then(|metadata| metadata.modified()) else { return false };
    if read_owner(lock).is_some_and(|owner| owner.host == host() && !process_alive(owner.pid)) {
        return true;
    }
    SystemTime::now().duration_since(modified).is_ok_and(|age| age > stale)
}

fn remove_stale(lock: &Path) {
    let mut aside = lock.as_os_str().to_owned();
    aside.push(format!(".stale-{}", crypto::uuid()));
    // A failed rename means that somebody else removed or took it.
    if fs::rename(lock, &aside).is_ok() {
        let _ = atomic::remove_folder(Path::new(&aside));
    }
}

/// The lock on disk; dropping it, also on an error or a cancelled future, releases it.
struct Held {
    path: PathBuf,
    token: String,
}

impl Held {
    /// One try: the lock, or how it stands.
    fn try_take(path: &Path, stale: Duration) -> io::Result<Option<Self>> {
        loop {
            match fs::create_dir(path) {
                Ok(()) => break,
                Err(error) if !is_contention(&error) => return Err(error),
                Err(_) if is_stale(path, stale) => remove_stale(path),
                Err(_) => return Ok(None),
            }
        }
        let token = crypto::uuid();
        let owner = Owner { pid: std::process::id(), host: host(), token: token.clone(), acquired_at: clock::now_ms() };
        // Without the owner the lock still works, by its time.
        if let Ok(json) = serde_json::to_vec(&owner) {
            let _ = fs::write(owner_file(path), json);
        }
        Ok(Some(Self { path: path.to_path_buf(), token }))
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        // While this process was suspended, another one may have declared the lock stale and taken it.
        if read_owner(&self.path).is_none_or(|owner| owner.token == self.token) {
            let _ = atomic::remove_folder(&self.path);
        }
    }
}

fn prepare(lock: &Path) -> io::Result<PathBuf> {
    let path = std::path::absolute(lock)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    Ok(path)
}

tokio::task_local!(static HELD: Arc<HashSet<PathBuf>>);

/// Runs `work` while this process holds the lock folder `lock`. Work that holds it already goes on.
pub async fn with_file_lock<T>(lock: &Path, options: Options, work: impl Future<Output = T>) -> anyhow::Result<T> {
    let path = prepare(lock)?;
    let outer = HELD.try_with(Arc::clone).unwrap_or_default();
    if outer.contains(&path) {
        return Ok(work.await);
    }
    let started = Instant::now();
    let mut delay = options.poll.min(Duration::from_millis(10));
    let held = loop {
        if let Some(held) = Held::try_take(&path, options.stale)? {
            break held;
        }
        if started.elapsed() >= options.timeout {
            return Err(LockTimeout { path, waited: started.elapsed() }.into());
        }
        tokio::time::sleep(delay).await;
        delay = options.poll.min(delay * 2);
    };

    let period = (options.stale / 3).max(Duration::from_millis(50));
    let renewed = held.path.clone();
    let heartbeat = async move {
        loop {
            tokio::time::sleep(period).await;
            let _ = set_time(&renewed, SystemTime::now());
        }
    };
    let mut inside = HashSet::clone(&outer);
    inside.insert(path);
    let work = HELD.scope(Arc::new(inside), work);
    tokio::pin!(work, heartbeat);
    let result = tokio::select! {
        biased;
        result = &mut work => result,
        () = &mut heartbeat => unreachable!("the heartbeat never ends"),
    };
    drop(held);
    Ok(result)
}

thread_local!(static HELD_SYNC: RefCell<HashSet<PathBuf>> = RefCell::new(HashSet::new()));

struct SyncMark(PathBuf);

impl Drop for SyncMark {
    fn drop(&mut self) {
        HELD_SYNC.with_borrow_mut(|held| held.remove(&self.0));
    }
}

/// [`with_file_lock`] for short blocking work: no heartbeat, so it must end well before `stale`.
pub fn with_file_lock_sync<T>(lock: &Path, options: Options, work: impl FnOnce() -> T) -> anyhow::Result<T> {
    let path = prepare(lock)?;
    if HELD_SYNC.with_borrow(|held| held.contains(&path)) {
        return Ok(work());
    }
    let started = Instant::now();
    let held = loop {
        if let Some(held) = Held::try_take(&path, options.stale)? {
            break held;
        }
        if started.elapsed() >= options.timeout {
            return Err(LockTimeout { path, waited: started.elapsed() }.into());
        }
        std::thread::sleep(options.poll.min(Duration::from_millis(50)));
    };
    HELD_SYNC.with_borrow_mut(|held| held.insert(path.clone()));
    let mark = SyncMark(path);
    let result = work();
    drop(mark);
    drop(held);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn quick(ms: u64) -> Options {
        Options { timeout: Duration::from_millis(ms), poll: Duration::from_millis(20), ..Options::default() }
    }

    fn occupy(lock: &Path, pid: u32, host: &str) {
        fs::create_dir(lock).unwrap();
        let owner = Owner { pid, host: host.into(), token: "x".into(), acquired_at: 0 };
        fs::write(owner_file(lock), serde_json::to_vec(&owner).unwrap()).unwrap();
    }

    #[tokio::test]
    async fn critical_sections_do_not_overlap() {
        let dir = TempDir::new("lock");
        let lock = dir.path().join("nested/.store.lock");
        let (active, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let run = || {
            with_file_lock(&lock, Options::default(), async {
                most.fetch_max(active.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(15)).await;
                active.fetch_sub(1, Ordering::SeqCst);
            })
        };
        let (a, b, c, d) = tokio::join!(run(), run(), run(), run());
        assert!([a, b, c, d].iter().all(Result::is_ok));
        assert_eq!(most.load(Ordering::SeqCst), 1);
        assert!(!lock.exists());
    }

    #[tokio::test]
    async fn a_holder_can_take_it_again_and_others_time_out() {
        let dir = TempDir::new("lock");
        let lock = dir.path().join("l");
        let inner = with_file_lock(&lock, Options::default(), async {
            let again = with_file_lock(&lock, quick(100), async { "inner" }).await.unwrap();
            let other = tokio::spawn({
                let lock = lock.clone();
                async move { with_file_lock(&lock, quick(100), async {}).await }
            });
            assert!(other.await.unwrap().unwrap_err().is::<LockTimeout>());
            again
        });
        assert_eq!(inner.await.unwrap(), "inner");
        assert!(!lock.exists());
    }

    #[tokio::test]
    async fn a_cancelled_holder_releases_it() {
        let dir = TempDir::new("lock");
        let lock = dir.path().join("l");
        let never = with_file_lock(&lock, Options::default(), std::future::pending::<()>());
        assert!(tokio::time::timeout(Duration::from_millis(50), never).await.is_err());
        assert!(!lock.exists());
    }

    #[tokio::test]
    async fn stale_locks_are_taken_over() {
        let dir = TempDir::new("lock");
        let dead = dir.path().join("dead");
        occupy(&dead, (1 << 22) + 12345, &host());
        with_file_lock(&dead, quick(500), async {}).await.unwrap();

        let old = dir.path().join("old");
        occupy(&old, std::process::id(), "other-host");
        set_time(&old, SystemTime::now() - Duration::from_secs(60)).unwrap();
        with_file_lock(&old, quick(500), async {}).await.unwrap();

        let fresh = dir.path().join("fresh");
        occupy(&fresh, std::process::id(), "other-host");
        assert!(with_file_lock(&fresh, quick(100), async {}).await.unwrap_err().is::<LockTimeout>());
    }

    #[test]
    fn sync_locks_nest_and_release() {
        let dir = TempDir::new("lock");
        let lock = dir.path().join("l");
        let result = with_file_lock_sync(&lock, Options::default(), || with_file_lock_sync(&lock, quick(100), || 7).unwrap());
        assert_eq!(result.unwrap(), 7);
        assert!(!lock.exists());
    }

    const WORKER: &str = "KNOX_TEST_LOCK_WORKER";

    /// Runs only as a child of the test below: adds 1 to the counter file 15 times.
    #[test]
    fn worker() {
        let Some(dir) = std::env::var_os(WORKER).map(PathBuf::from) else { return };
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        for turn in 0..15 {
            let add = || {
                let count: u32 = fs::read_to_string(dir.join("counter")).unwrap().parse().unwrap();
                std::thread::sleep(Duration::from_millis(1));
                fs::write(dir.join("counter"), (count + 1).to_string()).unwrap();
            };
            let lock = dir.join("lock");
            if turn % 2 == 0 {
                with_file_lock_sync(&lock, Options::default(), add).unwrap();
            } else {
                runtime.block_on(with_file_lock(&lock, Options::default(), async { add() })).unwrap();
            }
        }
    }

    #[test]
    fn processes_lose_no_update_and_a_killed_holder_blocks_nobody() {
        let dir = TempDir::new("lock-process");
        fs::write(dir.path().join("counter"), "0").unwrap();
        let spawn = || {
            let mut command = Command::new(std::env::current_exe().unwrap());
            command.args(["--exact", "lock::tests::worker"]).env(WORKER, dir.path()).stdout(Stdio::null()).spawn().unwrap()
        };
        for mut child in [spawn(), spawn(), spawn(), spawn()] {
            assert!(child.wait().unwrap().success());
        }
        assert_eq!(fs::read_to_string(dir.path().join("counter")).unwrap(), "60");

        let mut child = spawn();
        let pid = child.id();
        child.kill().unwrap();
        child.wait().unwrap();
        let lock = dir.path().join("killed");
        occupy(&lock, pid, &host());
        with_file_lock_sync(&lock, quick(3000), || {}).unwrap();
    }
}
