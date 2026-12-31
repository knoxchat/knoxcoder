// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Child agents in the panel of background jobs (HL-36, `subagent/jobs.ts`).

use indexmap::IndexMap;
use knox_shell::job_board::{JobListener, JobSource};
use knox_shell::jobs::Subscription;
use knox_types::CancellationToken;
use knox_types::protocol::jobs::{BackgroundJob, JobEvent, JobKind, JobStatus};
use knox_util::{clock, js};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// UTF-16 units.
const MAX_LOG: usize = 4_000;
const MAX_DETAIL: usize = 80;

/// The child agents of one window. Clones share them; it goes into the [`JobBoard`](knox_shell::job_board::JobBoard) as a source.
#[derive(Clone, Default)]
pub struct ChildJobs(Arc<Shared>);

#[derive(Default)]
struct Shared {
    started: AtomicU64,
    jobs: Mutex<IndexMap<String, Job>>,
    listeners: Mutex<Vec<(u64, Arc<JobListener>)>>,
    subscribed: AtomicU64,
}

struct Job {
    row: BackgroundJob,
    cancel: CancellationToken,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One line for the row of a job.
fn clip(text: &str) -> String {
    let text = re!(r"\s+").replace_all(js::trim(text), " ").into_owned();
    if js::len(&text) <= MAX_DETAIL { text } else { format!("{}…", js::truncate(&text, MAX_DETAIL - 1)) }
}

/// Shows a line in the row and adds it to the log, whose start goes when it is too long.
fn show(row: &mut BackgroundJob, line: String) {
    let log = match row.output.take() {
        Some(log) => format!("{log}\n{line}"),
        None => line.clone(),
    };
    let log = if js::len(&log) <= MAX_LOG { log } else { format!("…{}", js::slice(&log, 1 - MAX_LOG as isize, None)) };
    (row.detail, row.output) = (Some(line), Some(log));
}

impl ChildJobs {
    /// A job that runs until [`ChildJob::finish`]. `cancel` ends the child; the user stops it with the job.
    pub fn start(&self, profile: &str, title: &str, cancel: CancellationToken) -> ChildJob {
        let id = format!("task_child_{}", self.0.started.fetch_add(1, Ordering::Relaxed) + 1);
        let row = BackgroundJob {
            id: id.clone(),
            kind: JobKind::Task,
            title: format!("[{profile}] {title}"),
            status: JobStatus::Running,
            started_at: Some(clock::now_ms()),
            detail: Some("started".into()),
            ..BackgroundJob::default()
        };
        lock(&self.0.jobs).insert(id.clone(), Job { row: row.clone(), cancel });
        self.tell(JobEvent::Started, &row);
        ChildJob { jobs: self.clone(), id }
    }

    fn tell(&self, event: JobEvent, row: &BackgroundJob) {
        let listeners: Vec<_> = lock(&self.0.listeners).iter().map(|(_, listener)| listener.clone()).collect();
        for listener in listeners {
            listener(event, row.clone());
        }
    }

    /// Changes a job that still runs; false when it does not.
    fn change(&self, id: &str, event: JobEvent, change: impl FnOnce(&mut Job)) -> bool {
        let row = {
            let mut jobs = lock(&self.0.jobs);
            let Some(job) = jobs.get_mut(id).filter(|job| job.row.status == JobStatus::Running) else { return false };
            change(job);
            job.row.clone()
        };
        self.tell(event, &row);
        true
    }

    /// What the child does now, for its row and its log.
    pub(super) fn progress(&self, id: &str, line: &str) {
        let line = clip(line);
        if !line.is_empty() {
            self.change(id, JobEvent::Updated, |job| show(&mut job.row, line));
        }
    }

    fn finish(&self, id: &str, status: JobStatus, oracle: Option<&str>, summary: &str) -> bool {
        self.change(id, JobEvent::Completed, |job| {
            job.row.status = status;
            job.row.ended_at = Some(clock::now_ms());
            if !summary.is_empty() {
                let first = summary.split('\n').next().unwrap_or(summary);
                show(&mut job.row, clip(&oracle.map_or_else(|| first.into(), |oracle| format!("oracle={oracle} {first}"))));
            }
        })
    }
}

/// A child that runs. Dropping it ends the child as killed, so none stays in the list when its call is stopped.
pub struct ChildJob {
    jobs: ChildJobs,
    id: String,
}

impl ChildJob {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn finish(self, status: JobStatus, oracle: &str, summary: &str) {
        self.jobs.finish(&self.id, status, Some(oracle), summary);
    }
}

impl Drop for ChildJob {
    fn drop(&mut self) {
        JobSource::kill(&self.jobs, &self.id);
    }
}

impl JobSource for ChildJobs {
    /// The newest first.
    fn list(&self) -> Vec<BackgroundJob> {
        let mut rows: Vec<BackgroundJob> = lock(&self.0.jobs).values().map(|job| job.row.clone()).collect();
        rows.sort_by_key(|row| std::cmp::Reverse(row.started_at));
        rows
    }

    fn kill(&self, id: &str) -> bool {
        let Some(cancel) = lock(&self.0.jobs).get(id).filter(|job| job.row.status == JobStatus::Running).map(|job| job.cancel.clone()) else {
            return false;
        };
        cancel.cancel();
        self.finish(id, JobStatus::Killed, None, "killed")
    }

    /// The user pressed Stop: no child may go on.
    fn kill_all(&self) {
        let ids: Vec<String> = lock(&self.0.jobs).keys().cloned().collect();
        for id in ids {
            self.kill(&id);
        }
    }

    fn dismiss(&self, id: &str) -> bool {
        let mut jobs = lock(&self.0.jobs);
        jobs.get(id).is_some_and(|job| job.row.status != JobStatus::Running) && jobs.shift_remove(id).is_some()
    }

    fn dismiss_finished(&self) {
        lock(&self.0.jobs).retain(|_, job| job.row.status == JobStatus::Running);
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
mod tests {
    use super::*;

    fn heard(jobs: &ChildJobs) -> (Arc<Mutex<Vec<String>>>, Subscription) {
        let heard: Arc<Mutex<Vec<String>>> = Arc::default();
        let log = heard.clone();
        let listener = move |event: JobEvent, row: BackgroundJob| lock(&log).push(format!("{event:?} {:?}: {}", row.status, row.detail.unwrap_or_default()));
        let subscription = jobs.subscribe(Box::new(listener));
        (heard, subscription)
    }

    /// "streams child progress into the jobs panel record" of `agentJobs.test.ts`.
    #[test]
    fn progress_shows_in_the_panel() {
        let jobs = ChildJobs::default();
        let (heard, subscription) = heard(&jobs);
        let job = jobs.start("explore", "find auth", CancellationToken::new());
        jobs.progress(job.id(), "step 1:\n  builtin_read_file");
        jobs.progress(job.id(), " ");
        let row = jobs.list().remove(0);
        assert_eq!((row.id.as_str(), row.kind, row.title.as_str(), row.status), ("task_child_1", JobKind::Task, "[explore] find auth", JobStatus::Running));
        assert_eq!((row.detail.as_deref(), row.output.as_deref()), (Some("step 1: builtin_read_file"), Some("step 1: builtin_read_file")));

        job.finish(JobStatus::Exited, "pass", "Found it.\nIn src/auth.rs.");
        let row = jobs.list().remove(0);
        assert_eq!((row.detail.as_deref(), row.output.as_deref()), (Some("oracle=pass Found it."), Some("step 1: builtin_read_file\noracle=pass Found it.")));
        assert!(row.ended_at.is_some());
        drop(subscription);
        drop(jobs.start("explore", "unheard", CancellationToken::new()));
        assert_eq!(*lock(&heard), ["Started Running: started", "Updated Running: step 1: builtin_read_file", "Completed Exited: oracle=pass Found it."]);
    }

    #[test]
    fn long_texts_are_cut() {
        let jobs = ChildJobs::default();
        let job = jobs.start("general", "t", CancellationToken::new());
        for _ in 0..80 {
            jobs.progress(job.id(), &"é".repeat(100));
        }
        let row = jobs.list().remove(0);
        assert_eq!(row.detail.unwrap(), format!("{}…", "é".repeat(79)));
        let log = row.output.unwrap();
        assert!(log.starts_with('…') && js::len(&log) == 4_000, "{}", js::len(&log));
    }

    #[test]
    fn the_user_stops_and_clears_jobs() {
        let jobs = ChildJobs::default();
        let (first, second) = (CancellationToken::new(), CancellationToken::new());
        let running = jobs.start("general", "one", first.clone());
        let dropped = jobs.start("general", "two", second.clone());
        assert!(!jobs.dismiss(running.id()), "it still runs");
        assert!(jobs.kill(running.id()) && first.is_cancelled());
        assert!(!jobs.kill(running.id()) && !jobs.kill("task_child_9"));
        let row = jobs.list().into_iter().find(|row| row.id == running.id()).unwrap();
        assert_eq!((row.status, row.detail.as_deref()), (JobStatus::Killed, Some("killed")));
        // The end of a child that was stopped changes nothing.
        running.finish(JobStatus::Exited, "pass", "done");
        assert_eq!(jobs.list().into_iter().filter(|row| row.status == JobStatus::Killed).count(), 1);

        drop(dropped);
        assert!(second.is_cancelled(), "the child ends with its call");
        let third = CancellationToken::new();
        let _running = jobs.start("general", "three", third.clone());
        assert!(jobs.dismiss("task_child_1"));
        jobs.dismiss_finished();
        assert_eq!(jobs.list().len(), 1);
        jobs.kill_all();
        assert!(third.is_cancelled());
    }
}
