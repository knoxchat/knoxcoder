// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! One window at a time drives a Department (`runLease.ts`, ORG-157): the queue and the lock of the tree are per process, so two
//! windows on one folder could land over each other.
//!
//! The holder writes `run.lock` beside the store and renews it. It counts as gone when its process is dead (same host) or when it
//! has not written for five minutes. Runs in one process share the lease. The board needs none: its steps are single transactions.

use crate::store::OrgStore;
use anyhow::Result;
use knox_util::lock::{self, process_alive};
use knox_util::{atomic, clock, crypto, js};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;
use std::{fmt, fs, thread};

use crate::department::LOG;

const FILE: &str = "run.lock";
const BEAT: Duration = Duration::from_secs(10);
/// A process that is there but silent for so long is another one with the same number, or a frozen window.
const STALE_MS: i64 = 5 * 60_000;

/// The window that has the lease.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Holder {
    pub pid: u32,
    pub host: String,
    token: String,
    since: i64,
    beat: i64,
}

impl Holder {
    fn read(file: &Path) -> Option<Self> {
        fs::read(file).ok().and_then(|text| serde_json::from_slice(&text).ok())
    }

    fn write(&self, file: &Path) -> Result<()> {
        let mut part = file.as_os_str().to_owned();
        part.push(format!(".{}", self.token));
        let part = PathBuf::from(part);
        atomic::write_with_mode(&part, js::stringify(self)?, Some(0o600))?;
        Ok(atomic::rename(&part, file)?)
    }

    fn is_live(&self) -> bool {
        clock::now_ms() - self.beat <= STALE_MS && (self.host != host() || process_alive(self.pid))
    }
}

fn host() -> String {
    gethostname::gethostname().to_string_lossy().into_owned()
}

/// Another window works on this folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeaseTaken {
    pub pid: u32,
    pub host: String,
}

impl fmt::Display for LeaseTaken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "The Department is already working on this folder in another window (process {} on {}).", self.pid, self.host)
    }
}

impl std::error::Error for LeaseTaken {}

type OnLost = Box<dyn FnOnce() + Send>;

/// The lease of this process on one folder.
struct Held {
    token: String,
    /// What to call when it is lost, by the number of the share.
    shares: HashMap<u64, OnLost>,
    next_share: u64,
    /// Dropped to stop the renewal.
    _stop: mpsc::Sender<()>,
}

static HELD: LazyLock<Mutex<HashMap<PathBuf, Held>>> = LazyLock::new(Default::default);

/// A share of the lease; the last one that is dropped gives it back.
#[derive(Debug)]
pub struct RunLease {
    file: PathBuf,
    token: String,
    share: u64,
}

impl Drop for RunLease {
    fn drop(&mut self) {
        let mut all = HELD.lock();
        let Some(held) = all.get_mut(&self.file).filter(|held| held.token == self.token) else { return };
        held.shares.remove(&self.share);
        if held.shares.is_empty() {
            all.remove(&self.file);
            if Holder::read(&self.file).is_some_and(|holder| holder.token == self.token)
                && let Err(error) = fs::remove_file(&self.file)
            {
                LOG.warn(format_args!("the lease was not given back: {error}"));
            }
        }
    }
}

/// The other window that works on this folder, if one does.
pub fn foreign_holder(store: &OrgStore) -> Option<LeaseTaken> {
    foreign(&store.dir().join(FILE))
}

fn foreign(file: &Path) -> Option<LeaseTaken> {
    let holder = Holder::read(file).filter(Holder::is_live)?;
    let is_own = HELD.lock().get(file).is_some_and(|held| held.token == holder.token);
    (!is_own).then_some(LeaseTaken { pid: holder.pid, host: holder.host })
}

/// Takes the lease or a share of it; the error is a [`LeaseTaken`] when another window has it. `on_lost` runs when another process
/// takes it over, as after a long sleep of the computer: stop the runs then.
pub async fn acquire(store: &OrgStore, on_lost: impl FnOnce() + Send + 'static) -> Result<RunLease> {
    acquire_file(store.dir().join(FILE), Box::new(on_lost), BEAT).await
}

async fn acquire_file(file: PathBuf, on_lost: OnLost, beat: Duration) -> Result<RunLease> {
    let mut mutex = file.as_os_str().to_owned();
    mutex.push(".mutex");
    let take = async {
        let mut all = HELD.lock();
        if !all.contains_key(&file) {
            if let Some(holder) = Holder::read(&file).filter(Holder::is_live) {
                return Err(LeaseTaken { pid: holder.pid, host: holder.host }.into());
            }
            let now = clock::now_ms();
            let holder = Holder { pid: std::process::id(), host: host(), token: crypto::uuid(), since: now, beat: now };
            holder.write(&file)?;
            let (stop, stopped) = mpsc::channel();
            all.insert(file.clone(), Held { token: holder.token.clone(), shares: HashMap::new(), next_share: 0, _stop: stop });
            let file = file.clone();
            thread::Builder::new().name("org-lease".into()).spawn(move || renew(&file, holder, &stopped, beat))?;
        }
        let Some(held) = all.get_mut(&file) else { anyhow::bail!("the lease is gone") };
        let share = held.next_share;
        held.next_share += 1;
        held.shares.insert(share, on_lost);
        Ok(RunLease { file: file.clone(), token: held.token.clone(), share })
    };
    lock::with_file_lock(Path::new(&mutex), lock::Options::default(), take).await?
}

/// Writes the time until the lease is given back or somebody else has it.
fn renew(file: &Path, mut holder: Holder, stopped: &mpsc::Receiver<()>, beat: Duration) {
    while stopped.recv_timeout(beat) == Err(RecvTimeoutError::Timeout) {
        let lost = {
            // Not while a share is dropped: the file would come back.
            let mut all = HELD.lock();
            if all.get(file).is_none_or(|held| held.token != holder.token) {
                return;
            }
            if Holder::read(file).is_some_and(|now| now.token == holder.token) {
                holder.beat = clock::now_ms();
                if let Err(error) = holder.write(file) {
                    LOG.warn(format_args!("the lease was not renewed: {error:#}"));
                }
                continue;
            }
            all.remove(file)
        };
        LOG.warn("another process took the lease of the Department over");
        lost.into_iter().flat_map(|held| held.shares.into_values()).for_each(|on_lost| on_lost());
        return;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_util::testing::TempDir;
    use std::process::Command;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn acquire(file: &Path) -> Result<RunLease> {
        futures::executor::block_on(acquire_file(file.into(), Box::new(|| {}), BEAT))
    }

    fn holder(pid: u32, host: String, beat: i64) -> Holder {
        Holder { pid, host, token: "other".into(), since: beat, beat }
    }

    #[test]
    fn a_second_process_waits_until_the_first_is_gone() {
        let dir = TempDir::new("org-lease");
        let file = dir.path().join(FILE);
        let (program, args): (_, &[&str]) = if cfg!(windows) { ("ping", &["-n", "60", "127.0.0.1"]) } else { ("sleep", &["60"]) };
        let mut child = Command::new(program).args(args).stdout(std::process::Stdio::null()).spawn().unwrap();
        holder(child.id(), host(), clock::now_ms()).write(&file).unwrap();
        let taken = LeaseTaken { pid: child.id(), host: host() };
        assert_eq!(foreign(&file), Some(taken.clone()));
        let refused = acquire(&file).unwrap_err();
        assert_eq!(refused.downcast_ref(), Some(&taken));
        assert!(refused.to_string().contains("in another window (process "));
        child.kill().unwrap();
        child.wait().unwrap();
        let first = acquire(&file).unwrap();
        let second = acquire(&file).unwrap();
        assert_eq!(foreign(&file), None);
        drop(first);
        assert!(file.exists());
        drop(second);
        assert!(!file.exists() && !file.with_extension("lock.mutex").exists());
    }

    #[test]
    fn a_silent_holder_loses_it_wherever_it_is() {
        let dir = TempDir::new("org-lease");
        let file = dir.path().join(FILE);
        holder(std::process::id(), "other-host".into(), clock::now_ms()).write(&file).unwrap();
        assert!(foreign(&file).is_some());
        for (pid, host) in [(1, "other-host".to_string()), (std::process::id(), host())] {
            holder(pid, host, clock::now_ms() - STALE_MS - 1).write(&file).unwrap();
            assert_eq!(foreign(&file), None);
        }
        fs::write(&file, "{\"pid\":").unwrap();
        drop(acquire(&file).unwrap());
    }

    #[test]
    fn who_loses_the_lease_is_told_and_leaves_the_file() {
        let dir = TempDir::new("org-lease");
        let file = dir.path().join(FILE);
        let lost = Arc::new(AtomicBool::new(false));
        let on_lost = Box::new({
            let lost = Arc::clone(&lost);
            move || lost.store(true, Ordering::SeqCst)
        });
        let lease = futures::executor::block_on(acquire_file(file.clone(), on_lost, Duration::from_millis(20))).unwrap();
        let first = Holder::read(&file).unwrap();
        while Holder::read(&file).unwrap().beat == first.beat {
            thread::sleep(Duration::from_millis(5));
        }
        let other = holder(1, "other-host".into(), clock::now_ms());
        // A renewal may be under way, and it writes once more.
        while !lost.load(Ordering::SeqCst) {
            other.write(&file).unwrap();
            thread::sleep(Duration::from_millis(30));
        }
        drop(lease);
        assert_eq!(Holder::read(&file), Some(other));
    }
}
