// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Agents that work on a task in the background (K-050, `cli/background.ts`): each in a git worktree with a branch of its own, until the
//! user merges or discards it.
//!
//! A job is a folder below `~/.knoxcoder/bg` with its record `job.json` and its worktree `tree`, in the form of 2.x. All windows show all
//! jobs. An agent ends with the window that started it; what it has done by then is committed on its branch.

mod work;

pub(crate) use work::Task;

use anyhow::{Context as _, Result, anyhow, bail};
use futures::FutureExt;
use futures::future::BoxFuture;
use knox_shell::job_board::{BranchAction, JobListener, JobSource};
use knox_shell::jobs::Subscription;
use knox_tools::worktree::{Worktree, git};
use knox_types::CancellationToken;
use knox_types::protocol::jobs::{BackgroundJob, JobEvent, JobKind, JobStatus};
use knox_util::log::Logger;
use knox_util::{clock, js, lock as file_lock, paths, private};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use crate::lock;

const LOG: Logger = Logger("Background");

/// Jobs that run at the same time, in all windows (`MAX_CONCURRENT_BG_JOBS`).
const MAX_RUNNING: usize = 2;

/// A record of 2.x does not name its process. After this time, its agent is taken for dead.
const MAX_AGE_MS: i64 = 24 * 60 * 60 * 1000;

/// `job.json` (`BgJob`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Job {
    pub id: String,
    pub task: String,
    /// The root of the user's repository.
    pub repo: String,
    pub branch: String,
    pub worktree: String,
    pub status: JobStatus,
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_files: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The process of the agent, only while it runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

/// An agent of this process.
#[derive(Clone)]
struct Running {
    cancel: CancellationToken,
    /// Its record is written.
    ended: CancellationToken,
}

static RUNNING: LazyLock<Mutex<HashMap<String, Running>>> = LazyLock::new(Mutex::default);

/// The jobs of all windows; it starts and ends those of one. Clones are the same.
#[derive(Clone)]
pub(crate) struct Background(Arc<Shared>);

struct Shared {
    root: PathBuf,
    /// What this window started.
    started: Mutex<Vec<String>>,
    listeners: Mutex<Vec<(u64, Arc<JobListener>)>>,
    subscribed: AtomicU64,
}

/// `toBgAgentJob`, but a discarded job is not a killed one: 2.x offered to discard it again.
fn row(job: &Job) -> BackgroundJob {
    let status = match job.status {
        JobStatus::Done => JobStatus::Exited,
        status => status,
    };
    BackgroundJob {
        id: format!("bg:{}", job.id),
        kind: JobKind::Bg,
        title: job.task.clone(),
        status,
        started_at: js::parse_date(&job.started_at),
        ended_at: job.finished_at.as_deref().and_then(js::parse_date),
        exit_code: match job.status {
            JobStatus::Failed => Some(1),
            JobStatus::Done | JobStatus::Merged => Some(0),
            _ => None,
        },
        detail: Some(job.status.name().into()),
        output: job.summary.clone().or_else(|| job.error.clone()),
        ..BackgroundJob::default()
    }
}

/// What `git` prints; the error is what it says.
async fn run_git(dir: &Path, args: &[&str]) -> Result<String> {
    let ran = git(dir, args).await;
    if ran.ok { Ok(js::trim(&ran.stdout).into()) } else { Err(anyhow!("{}", js::trim(&ran.stderr))) }
}

impl Job {
    fn tree(&self) -> Worktree {
        Worktree::at(Path::new(&self.repo), Path::new(&self.worktree), &self.id, &self.branch)
    }

    fn running(&self) -> Option<Running> {
        lock(&RUNNING).get(&self.id).cloned()
    }

    /// The record says that it runs, but its process is gone.
    fn is_left(&self) -> bool {
        if self.status != JobStatus::Running || self.running().is_some() {
            return false;
        }
        match self.pid {
            Some(pid) => pid == process::id() || !file_lock::process_alive(pid),
            None => js::parse_date(&self.started_at).is_none_or(|started| clock::now_ms() - started > MAX_AGE_MS),
        }
    }

    /// Commits what the agent changed and did not commit itself; the files of the branch that differ from the workspace of the user.
    async fn commit(&self) -> Result<Vec<String>> {
        let tree = self.tree();
        let changed = tree.changed_files().await;
        run_git(tree.path(), &["add", "-A"]).await?;
        if !run_git(tree.path(), &["diff", "--cached", "--name-only"]).await?.is_empty() {
            let message = format!("knox bg {}: {}", self.id, js::truncate(&self.task, 60));
            let author = ["-c", "user.name=Knox", "-c", "user.email=knox@localhost", "-c", "commit.gpgsign=false"];
            run_git(tree.path(), &[&author[..], &["commit", "-m", &message]].concat()).await?;
        }
        Ok(changed)
    }

    /// The agent has stopped, for whatever reason: its work is on its branch, and the record says how it went.
    async fn finish(&mut self) {
        match self.commit().await {
            Ok(changed) => self.changed_files = Some(changed),
            Err(error) => {
                LOG.warn(format_args!("The work of job {} is not committed: {error:#}", self.id));
                self.status = JobStatus::Failed;
                self.error.get_or_insert(format!("{error:#}"));
            }
        }
        self.finished_at = Some(clock::now_iso());
        self.pid = None;
    }

    /// `mergeJob`: merges the branch into the one that the user has checked out. After a conflict, the repository is as it was.
    async fn merge(&self) -> Result<()> {
        if !matches!(self.status, JobStatus::Done | JobStatus::Failed) {
            bail!("job is {}", self.status.name());
        }
        if self.changed_files.as_ref().is_none_or(Vec::is_empty) {
            bail!("job made no changes; use discard");
        }
        let repo = Path::new(&self.repo);
        // Taking our merge back would take back the one that the user has begun.
        if git(repo, &["rev-parse", "--quiet", "--verify", "MERGE_HEAD"]).await.ok {
            bail!("A merge is not finished in {}. Commit or abort it first.", self.repo);
        }
        let Err(error) = run_git(repo, &["merge", "--no-edit", &self.branch]).await else {
            if let Err(error) = self.tree().remove_folder().await {
                LOG.warn(format_args!("The worktree of job {} stays: {error:#}", self.id));
            }
            return Ok(());
        };
        let ours = run_git(repo, &["rev-parse", "--abbrev-ref", "HEAD"]).await.ok().filter(|name| !name.is_empty()).unwrap_or_else(|| "HEAD".into());
        let files = run_git(repo, &["diff", "--name-only", "--diff-filter=U"]).await.unwrap_or_default();
        if files.is_empty() {
            bail!("Could not merge job branch \"{}\" into workspace branch \"{ours}\": {error}. Repo left unchanged.", self.branch);
        }
        run_git(repo, &["merge", "--abort"]).await.context("The merge has conflicts and could not be taken back")?;
        // K-103: both sides and the files.
        bail!(
            "Merge conflict between workspace branch \"{ours}\" and job branch \"{0}\". Files: {1}. Repo left unchanged. Branch {0} is kept.",
            self.branch,
            files.lines().collect::<Vec<_>>().join(", ")
        )
    }
}

/// Takes the agent off the list when its run is over, also when that was dropped.
struct Listed(String, Running);

impl Drop for Listed {
    fn drop(&mut self) {
        lock(&RUNNING).remove(&self.0);
        self.1.ended.cancel();
    }
}

impl Background {
    pub fn new() -> Self {
        Self::at(paths::global().join("bg"))
    }

    fn at(root: PathBuf) -> Self {
        Self(Arc::new(Shared { root, started: Mutex::default(), listeners: Mutex::default(), subscribed: AtomicU64::new(0) }))
    }

    fn file(&self, id: &str) -> PathBuf {
        self.0.root.join(id).join("job.json")
    }

    fn save(&self, job: &Job) -> Result<()> {
        let file = self.file(&job.id);
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let text = serde_json::to_string_pretty(job)?;
        file_lock::with_file_lock_sync(&file.with_extension("json.lock"), Default::default(), || private::write(&file, text))??;
        Ok(())
    }

    /// The oldest first.
    fn jobs(&self) -> Vec<Job> {
        let folders = match std::fs::read_dir(&self.0.root) {
            Ok(folders) => folders,
            Err(error) => {
                if error.kind() != ErrorKind::NotFound {
                    LOG.warn(format_args!("The background jobs cannot be read: {error}"));
                }
                return Vec::new();
            }
        };
        let read = |id: String| -> Option<Job> {
            let text = std::fs::read(self.file(&id)).ok()?;
            let job = serde_json::from_slice(&text).inspect_err(|error| LOG.warn(format_args!("The record of job {id} is broken: {error}")));
            job.ok().filter(|job: &Job| job.id == id)
        };
        let mut jobs: Vec<Job> = folders.flatten().filter_map(|folder| read(folder.file_name().into_string().ok()?)).collect();
        jobs.sort_by(|a, b| a.started_at.cmp(&b.started_at));
        jobs
    }

    /// The id with or without `bg:`.
    fn job(&self, id: &str) -> Option<Job> {
        let id = id.strip_prefix("bg:").unwrap_or(id);
        self.jobs().into_iter().find(|job| job.id == id)
    }

    fn tell(&self, event: JobEvent, job: &Job) {
        let listeners: Vec<_> = lock(&self.0.listeners).iter().map(|(_, listener)| Arc::clone(listener)).collect();
        for listener in listeners {
            listener(event, row(job));
        }
    }

    /// Ends the records of agents whose process is gone. They would count as running for ever, and nobody could merge their work.
    pub async fn settle(&self) {
        for mut job in self.jobs().into_iter().filter(Job::is_left) {
            job.status = JobStatus::Failed;
            job.error = Some("Knox was closed before the agent was done.".into());
            job.finish().await;
            match self.save(&job) {
                Ok(()) => self.tell(JobEvent::Completed, &job),
                Err(error) => LOG.warn(format_args!("The record of job {} is not written: {error:#}", job.id)),
            }
        }
    }

    async fn discard(&self, mut job: Job) -> Result<()> {
        if let Some(running) = job.running() {
            running.cancel.cancel();
            // It writes its files and its record until then.
            running.ended.cancelled().await;
            job = self.job(&job.id).unwrap_or(job);
        } else if job.status == JobStatus::Running && job.pid.is_some() && !job.is_left() {
            bail!("The agent works in another program. Stop it there first.");
        }
        job.tree().discard().await?;
        job.status = JobStatus::Discarded;
        self.save_ended(&job)
    }

    /// Saves what became of the work, and shows it. Not only the chat ends a job: there are commands for it, too.
    fn save_ended(&self, job: &Job) -> Result<()> {
        self.save(job)?;
        self.tell(JobEvent::Updated, job);
        Ok(())
    }
}

impl JobSource for Background {
    fn list(&self) -> Vec<BackgroundJob> {
        self.jobs().iter().map(row).collect()
    }

    /// The row changes when the agent has stopped and its work is saved.
    fn kill(&self, id: &str) -> bool {
        let running = lock(&RUNNING).get(id.strip_prefix("bg:").unwrap_or(id)).cloned();
        running.inspect(|running| running.cancel.cancel()).is_some()
    }

    fn kill_all(&self) {
        let started = lock(&self.0.started).clone();
        for id in started {
            self.kill(&id);
        }
    }

    fn finish_branch<'a>(&'a self, id: &'a str, action: BranchAction) -> Option<BoxFuture<'a, Result<()>>> {
        let mut job = self.job(id)?;
        let work = async move {
            if action == BranchAction::Discard {
                return self.discard(job).await;
            }
            job.merge().await?;
            job.status = JobStatus::Merged;
            self.save_ended(&job)
        };
        Some(work.boxed())
    }

    fn subscribe(&self, listener: JobListener) -> Subscription {
        let id = self.0.subscribed.fetch_add(1, Ordering::Relaxed);
        lock(&self.0.listeners).push((id, Arc::new(listener)));
        let shared = Arc::downgrade(&self.0);
        Subscription::new(move || {
            if let Some(shared) = shared.upgrade() {
                lock(&shared.listeners).retain(|(other, _)| *other != id);
            }
        })
    }
}

#[cfg(test)]
mod tests;
