// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The seats in the panel of background jobs (`jobs.ts`, ORG-046): a row for each session. The rows of a run share its cancellation, so
//! that stopping any of them stops the whole run.

use indexmap::IndexMap;
use knox_shell::job_board::{JobListener, JobSource};
use knox_shell::jobs::Subscription;
use knox_types::CancellationToken;
use knox_types::protocol::jobs::{BackgroundJob, JobEvent, JobKind, JobStatus};
use knox_util::{clock, js};
use parking_lot::Mutex;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Rows of sessions that have ended.
const MAX_FINISHED: usize = 30;

/// The seats of one window. Clones share them.
#[derive(Clone, Default)]
pub struct SeatJobs(Arc<Shared>);

#[derive(Default)]
struct Shared {
    started: AtomicU64,
    rows: Mutex<IndexMap<String, Row>>,
    listeners: Mutex<Vec<(u64, Arc<JobListener>)>>,
    subscribed: AtomicU64,
}

struct Row {
    job: BackgroundJob,
    run: CancellationToken,
}

impl SeatJobs {
    /// A session that runs until [`SeatJob::finish`]. `run` stops the run it belongs to.
    pub fn start(&self, run_id: &str, run: &CancellationToken, seat: &str, title: &str) -> SeatJob {
        let id = format!("seat:{run_id}:{seat}:{}", self.0.started.fetch_add(1, Ordering::Relaxed) + 1);
        let job = BackgroundJob {
            id: id.clone(),
            kind: JobKind::Seat,
            title: js::truncate(&format!("{seat}: {title}"), 200).into(),
            status: JobStatus::Running,
            started_at: Some(clock::now_ms()),
            ..BackgroundJob::default()
        };
        self.0.rows.lock().insert(id.clone(), Row { job: job.clone(), run: run.clone() });
        self.tell(JobEvent::Started, &job);
        SeatJob { jobs: self.clone(), id }
    }

    fn tell(&self, event: JobEvent, job: &BackgroundJob) {
        let listeners: Vec<_> = self.0.listeners.lock().iter().map(|(_, listener)| listener.clone()).collect();
        for listener in listeners {
            listener(event, job.clone());
        }
    }

    /// Changes the row of a session that still runs.
    fn change(&self, id: &str, event: JobEvent, change: impl FnOnce(&mut Row)) {
        let job = {
            let mut rows = self.0.rows.lock();
            let Some(row) = rows.get_mut(id).filter(|row| row.job.status == JobStatus::Running) else { return };
            change(row);
            row.job.clone()
        };
        self.tell(event, &job);
    }

    /// Forgets the oldest sessions that have ended.
    fn prune(&self) {
        let mut rows = self.0.rows.lock();
        let mut ended: Vec<(Option<i64>, String)> =
            rows.iter().filter(|(_, row)| row.job.status != JobStatus::Running).map(|(id, row)| (row.job.ended_at, id.clone())).collect();
        ended.sort_by_key(|(at, _)| *at);
        ended.truncate(ended.len().saturating_sub(MAX_FINISHED));
        for (_, id) in ended {
            rows.shift_remove(&id);
        }
    }
}

/// The row of a session. A session that is dropped ends as killed.
pub struct SeatJob {
    jobs: SeatJobs,
    id: String,
}

impl SeatJob {
    pub fn id(&self) -> &str {
        &self.id
    }

    /// What the seat does now.
    pub fn progress(&self, detail: &str) {
        self.jobs.change(&self.id, JobEvent::Updated, |row| row.job.detail = Some(js::truncate(detail, 500).into()));
    }

    /// The error is why the session gave no result.
    pub fn finish(self, result: Result<(), &str>) {
        self.end(if result.is_ok() { JobStatus::Exited } else { JobStatus::Failed }, result.err());
    }

    fn end(&self, status: JobStatus, detail: Option<&str>) {
        self.jobs.change(&self.id, JobEvent::Completed, |row| {
            row.job.status = if row.run.is_cancelled() { JobStatus::Killed } else { status };
            row.job.ended_at = Some(clock::now_ms());
            if let Some(detail) = detail.filter(|detail| !detail.is_empty()) {
                row.job.detail = Some(js::truncate(detail, 500).into());
            }
        });
        self.jobs.prune();
    }
}

impl Drop for SeatJob {
    fn drop(&mut self) {
        self.end(JobStatus::Killed, None);
    }
}

impl JobSource for SeatJobs {
    fn list(&self) -> Vec<BackgroundJob> {
        self.0.rows.lock().values().map(|row| row.job.clone()).collect()
    }

    /// The row ends when the session has: it may still have to put its records in order.
    fn kill(&self, id: &str) -> bool {
        let run = self.0.rows.lock().get(id).filter(|row| row.job.status == JobStatus::Running).map(|row| row.run.clone());
        run.map(|run| run.cancel()).is_some()
    }

    fn kill_all(&self) {
        let runs: Vec<_> = self.0.rows.lock().values().filter(|row| row.job.status == JobStatus::Running).map(|row| row.run.clone()).collect();
        runs.iter().for_each(CancellationToken::cancel);
    }

    fn dismiss(&self, id: &str) -> bool {
        let mut rows = self.0.rows.lock();
        rows.get(id).is_some_and(|row| row.job.status != JobStatus::Running) && rows.shift_remove(id).is_some()
    }

    fn dismiss_finished(&self) {
        self.0.rows.lock().retain(|_, row| row.job.status == JobStatus::Running);
    }

    fn subscribe(&self, listener: JobListener) -> Subscription {
        let id = self.0.subscribed.fetch_add(1, Ordering::Relaxed);
        self.0.listeners.lock().push((id, Arc::new(listener)));
        let shared = Arc::downgrade(&self.0);
        Subscription::new(move || {
            if let Some(shared) = shared.upgrade() {
                shared.listeners.lock().retain(|(other, _)| *other != id);
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stopping_a_seat_stops_its_run() {
        let (jobs, run) = (SeatJobs::default(), CancellationToken::new());
        let heard: Arc<Mutex<Vec<String>>> = Arc::default();
        let log = heard.clone();
        let subscription =
            jobs.subscribe(Box::new(move |event, job| log.lock().push(format!("{event:?} {:?}: {}", job.status, job.detail.unwrap_or_default()))));
        let job = jobs.start("r1", &run, "engineer-1", "KX-1 change");
        let row = jobs.list().remove(0);
        assert_eq!((row.id.as_str(), row.kind, row.title.as_str()), ("seat:r1:engineer-1:1", JobKind::Seat, "engineer-1: KX-1 change"));
        job.progress("thinking");
        assert!(!jobs.dismiss(&row.id) && !jobs.kill("seat:nope"));
        assert!(jobs.kill(&row.id) && run.is_cancelled());
        assert_eq!(jobs.list()[0].status, JobStatus::Running);
        job.finish(Ok(()));
        assert_eq!(*heard.lock(), ["Started Running: ", "Updated Running: thinking", "Completed Killed: thinking"]);
        assert!(!jobs.kill(&row.id) && jobs.dismiss(&row.id));
        drop(subscription);
        assert!(jobs.list().is_empty() && jobs.0.listeners.lock().is_empty());
    }

    #[test]
    fn a_row_says_how_its_session_ended() {
        let (jobs, run) = (SeatJobs::default(), CancellationToken::new());
        jobs.start("r2", &run, "qa", "KX-2 test_report").finish(Ok(()));
        jobs.start("r2", &run, "tech-lead", "KX-2 review").finish(Err("no verdict"));
        drop(jobs.start("r2", &run, "scout", "KX-3 findings"));
        let ends = || jobs.list().into_iter().map(|job| (job.status, job.detail)).collect::<Vec<_>>();
        assert_eq!(ends(), [(JobStatus::Exited, None), (JobStatus::Failed, Some("no verdict".into())), (JobStatus::Killed, None)]);
        let running = jobs.start("r2", &run, "qa", "KX-9 test_report");
        for _ in 0..40 {
            jobs.start("r2", &run, "qa", "again").finish(Ok(()));
        }
        assert_eq!(jobs.list().len(), MAX_FINISHED + 1);
        jobs.dismiss_finished();
        assert_eq!(jobs.list().len(), 1);
        drop(running);
    }
}
