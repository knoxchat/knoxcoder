// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The panel of background jobs (`agentJobs.ts`): shell jobs, child agents, background runs and Department seats in one
//! list. Each kind lives in its own crate and is a [`JobSource`] here.

use crate::jobs::{JobSnapshot, ShellJobs, Subscription};
use crate::session::parse_shell_meta;
use anyhow::Result;
use futures::future::BoxFuture;
use knox_types::protocol::core::AgentJobs;
use knox_types::protocol::jobs::{BackgroundJob, JobAction, JobEvent, JobKind, JobUpdate, JobsResponse};
use knox_util::js;
use std::sync::{Arc, Weak};

/// UTF-16 units.
const MAX_DETAIL: usize = 80;
const MAX_OUTPUT: usize = 4_000;

pub type JobListener = Box<dyn Fn(JobEvent, BackgroundJob) + Send + Sync>;

/// What to do with the branch of a background run that has ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BranchAction {
    Merge,
    Discard,
}

/// One kind of background job. The ids it gets may be those of another source.
pub trait JobSource: Send + Sync {
    fn list(&self) -> Vec<BackgroundJob>;
    /// False when the job is not one of its own, or cannot be stopped.
    fn kill(&self, id: &str) -> bool;
    /// Stops what runs because the user pressed Stop.
    fn kill_all(&self);
    /// Stops what runs because the host ends, so there is no time to be polite.
    fn shut_down(&self) {
        self.kill_all();
    }
    /// Forgets a job; false when it is not one of its own, or still runs.
    fn dismiss(&self, _id: &str) -> bool {
        false
    }
    fn dismiss_finished(&self) {}
    /// None: the job is not one of its own, or has no branch. The error is for the user.
    fn finish_branch<'a>(&'a self, _id: &'a str, _action: BranchAction) -> Option<BoxFuture<'a, Result<()>>> {
        None
    }
    fn subscribe(&self, listener: JobListener) -> Subscription;
}

/// The last line with text, for the row of a job.
pub fn last_output_line(text: &str) -> Option<String> {
    let line = js::trim(js::trim(text).lines().next_back()?);
    Some(if js::len(line) > MAX_DETAIL { format!("{}…", js::truncate(line, MAX_DETAIL - 1)) } else { line.to_string() })
}

/// The end of both streams.
fn output_preview(stdout: &str, stderr: &str) -> Option<String> {
    let text = [stdout, stderr].map(js::trim).into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join("\n--- stderr ---\n");
    if js::len(&text) > MAX_OUTPUT {
        Some(format!("…{}", js::slice(&text, 1 - MAX_OUTPUT as isize, None)))
    } else {
        Some(text).filter(|text| !text.is_empty())
    }
}

/// The row of a shell job.
pub fn shell_job(snapshot: &JobSnapshot) -> BackgroundJob {
    let meta = parse_shell_meta(&snapshot.stderr);
    let log_path = snapshot.log_path.as_ref().map(|path| path.to_string_lossy().into_owned());
    let log = log_path.as_ref().map(|path| format!("Full log: {path}"));
    let output: Vec<String> = output_preview(&snapshot.stdout, &meta.stderr).into_iter().chain(log).collect();
    BackgroundJob {
        id: snapshot.id.clone(),
        kind: JobKind::Shell,
        title: snapshot.command.clone(),
        status: snapshot.status,
        started_at: Some(snapshot.started_at),
        ended_at: snapshot.ended_at,
        exit_code: meta.exit_code.or(snapshot.exit_code),
        detail: last_output_line(if snapshot.stdout.is_empty() { &meta.stderr } else { &snapshot.stdout }),
        output: (!output.is_empty()).then(|| output.join("\n\n")),
        truncated: snapshot.truncated.then_some(true),
        log_path,
    }
}

impl JobSource for ShellJobs {
    fn list(&self) -> Vec<BackgroundJob> {
        ShellJobs::list(self).iter().map(shell_job).collect()
    }
    fn kill(&self, id: &str) -> bool {
        ShellJobs::kill(self, id).is_some()
    }
    fn kill_all(&self) {
        ShellJobs::kill_all(self);
    }
    fn shut_down(&self) {
        self.kill_all_now();
    }
    fn dismiss(&self, id: &str) -> bool {
        ShellJobs::dismiss(self, id)
    }
    fn dismiss_finished(&self) {
        ShellJobs::dismiss_finished(self);
    }
    fn subscribe(&self, listener: JobListener) -> Subscription {
        ShellJobs::subscribe(self, move |event, snapshot| listener(event, shell_job(snapshot)))
    }
}

/// All background jobs, in the order of their sources.
#[derive(Clone)]
pub struct JobBoard(Arc<Vec<Box<dyn JobSource>>>);

impl JobBoard {
    pub fn new(sources: Vec<Box<dyn JobSource>>) -> Self {
        Self(Arc::new(sources))
    }

    pub fn list(&self) -> Vec<BackgroundJob> {
        self.0.iter().flat_map(|source| source.list()).collect()
    }

    /// The user pressed Stop: ends everything that runs.
    pub fn cancel_all(&self) {
        self.0.iter().for_each(|source| source.kill_all());
    }

    /// The host ends: nothing that was started may outlive it.
    pub fn shut_down(&self) {
        self.0.iter().for_each(|source| source.shut_down());
    }

    /// Calls `listener` for every change, with the whole list. It ends when the subscriptions are dropped, and does not
    /// keep the jobs alive.
    pub fn subscribe(&self, listener: impl Fn(JobUpdate) + Send + Sync + 'static) -> Vec<Subscription> {
        let listener = Arc::new(listener);
        let subscribe = |source: &Box<dyn JobSource>| {
            let (sources, listener): (Weak<_>, _) = (Arc::downgrade(&self.0), listener.clone());
            source.subscribe(Box::new(move |event, job| {
                let jobs = sources.upgrade().map(|sources| Self(sources).list()).unwrap_or_default();
                listener(JobUpdate { event, job, jobs });
            }))
        };
        self.0.iter().map(subscribe).collect()
    }

    async fn finish_branch(&self, id: &str, action: BranchAction) -> Result<(), String> {
        match self.0.iter().find_map(|source| source.finish_branch(id, action)) {
            Some(finish) => finish.await.map_err(|error| error.to_string()),
            None => Err(format!("unknown job {}", id.strip_prefix("bg:").unwrap_or(id))),
        }
    }

    async fn run(&self, action: JobAction, id: &str) -> Result<(), String> {
        let sources = &self.0;
        let done = |done: bool, error: &str| if done { Ok(()) } else { Err(format!("{error}: {id}")) };
        match action {
            JobAction::List => Ok(()),
            JobAction::KillAll => {
                self.cancel_all();
                Ok(())
            }
            JobAction::Clear => {
                sources.iter().for_each(|source| source.dismiss_finished());
                Ok(())
            }
            // It needs a model and a workspace.
            JobAction::Start => Err("Background start is handled by Core".into()),
            _ if id.is_empty() => Err("Missing jobId".into()),
            JobAction::Kill => done(sources.iter().any(|source| source.kill(id)), "Unknown job"),
            JobAction::Dismiss => done(sources.iter().any(|source| source.dismiss(id)), "Cannot dismiss job"),
            JobAction::Merge => self.finish_branch(id, BranchAction::Merge).await,
            JobAction::Discard => self.finish_branch(id, BranchAction::Discard).await,
        }
    }

    /// Answers `agent/jobs`, but for `start`, which the core does itself.
    pub async fn handle(&self, request: &AgentJobs) -> JobsResponse {
        let error = self.run(request.action, js::trim(request.job_id.as_deref().unwrap_or_default())).await.err();
        JobsResponse { ok: error.is_none(), error, jobs: self.list() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::{JobsOptions, StartJob, WaitOptions};
    use knox_types::protocol::jobs::JobStatus;
    use knox_util::testing::TempDir;
    use std::sync::Mutex;

    const HANG: &str = if cfg!(windows) { "ping -n 30 127.0.0.1 >nul" } else { "sleep 30" };

    /// A background run, as another crate has them.
    struct Runs(Arc<Mutex<Vec<BackgroundJob>>>);

    impl JobSource for Runs {
        fn list(&self) -> Vec<BackgroundJob> {
            self.0.lock().unwrap().clone()
        }
        fn kill(&self, id: &str) -> bool {
            self.0.lock().unwrap().iter_mut().filter(|job| job.id == id).map(|job| job.status = JobStatus::Killed).count() > 0
        }
        fn kill_all(&self) {
            self.0.lock().unwrap().iter_mut().for_each(|job| job.status = JobStatus::Killed);
        }
        fn finish_branch<'a>(&'a self, id: &'a str, action: BranchAction) -> Option<BoxFuture<'a, Result<()>>> {
            self.list()
                .iter()
                .any(|job| job.id == id)
                .then(|| Box::pin(async move { if action == BranchAction::Merge { anyhow::bail!("job is running") } else { Ok(()) } }) as BoxFuture<'a, _>)
        }
        fn subscribe(&self, _listener: JobListener) -> Subscription {
            Subscription::new(|| {})
        }
    }

    struct Fixture {
        board: JobBoard,
        jobs: ShellJobs,
        dir: TempDir,
    }

    fn fixture() -> Fixture {
        let dir = TempDir::new("job-board");
        let jobs = ShellJobs::new();
        jobs.configure(JobsOptions { log_dir: Some(dir.path().to_string_lossy().into_owned()), await_timeout_ms: None });
        let run = BackgroundJob { id: "bg:1".into(), kind: JobKind::Bg, title: "tidy".into(), ..BackgroundJob::default() };
        let board = JobBoard::new(vec![Box::new(jobs.clone()), Box::new(Runs(Arc::new(Mutex::new(vec![run]))))]);
        Fixture { board, jobs, dir }
    }

    impl Fixture {
        fn start(&self, command: &str) -> String {
            self.jobs.start(StartJob::new(command, self.dir.path().to_string_lossy()))
        }
        async fn ask(&self, action: JobAction, id: Option<&str>) -> JobsResponse {
            self.board.handle(&AgentJobs { action, job_id: id.map(str::to_string), ..AgentJobs::default() }).await
        }
    }

    fn status(answer: &JobsResponse, id: &str) -> Option<JobStatus> {
        answer.jobs.iter().find(|job| job.id == id).map(|job| job.status)
    }

    fn snapshot(stdout: &str, stderr: &str) -> JobSnapshot {
        JobSnapshot {
            id: "sh_1".into(),
            command: "pnpm test".into(),
            cwd: "/".into(),
            started_at: 1,
            ended_at: Some(2),
            stdout: stdout.into(),
            stderr: stderr.into(),
            exit_code: Some(1),
            status: JobStatus::Exited,
            truncated: false,
            log_path: None,
            output_bytes: 0,
            stdin: false,
            pty_native: false,
        }
    }

    #[test]
    fn a_row_shows_the_last_line() {
        assert_eq!(last_output_line(" \n"), None);
        assert_eq!(last_output_line("hello\r\nworld \r\n\n").as_deref(), Some("world"));
        assert_eq!(last_output_line(&format!("{}\n", "x".repeat(100))), Some(format!("{}…", "x".repeat(79))));
    }

    #[test]
    fn a_shell_job_becomes_a_row() {
        let row = shell_job(&snapshot("ok\npassed", ""));
        let expected = BackgroundJob {
            id: "sh_1".into(),
            title: "pnpm test".into(),
            status: JobStatus::Exited,
            started_at: Some(1),
            ended_at: Some(2),
            exit_code: Some(1),
            detail: Some("passed".into()),
            output: Some("ok\npassed".into()),
            ..BackgroundJob::default()
        };
        assert_eq!(row, expected);
        assert_eq!(shell_job(&snapshot("", "")).output, None);

        // What the wrapped command reported is not shown, but its exit code counts.
        let row = shell_job(&snapshot("Compiling tetris\nFinished", "warn\n__KNOX_META__\t0\t/tmp/proj\n"));
        assert_eq!((row.exit_code, row.detail.as_deref()), (Some(0), Some("Finished")));
        assert_eq!(row.output.as_deref(), Some("Compiling tetris\nFinished\n--- stderr ---\nwarn"));

        let row = shell_job(&JobSnapshot { log_path: Some("/logs/sh_1.log".into()), truncated: true, ..snapshot(&"é".repeat(5_000), "") });
        let output = row.output.unwrap();
        assert_eq!(js::len(output.strip_suffix("\n\nFull log: /logs/sh_1.log").unwrap()), 4_000);
        assert!(output.starts_with('…') && row.truncated == Some(true) && row.log_path.as_deref() == Some("/logs/sh_1.log"));
    }

    #[tokio::test]
    async fn jobs_are_listed_killed_and_dismissed() {
        let test = fixture();
        let id = test.start(HANG);
        let listed = test.ask(JobAction::List, None).await;
        assert!(listed.ok && status(&listed, &id) == Some(JobStatus::Running) && listed.jobs[1].id == "bg:1");
        assert_eq!(test.ask(JobAction::Dismiss, Some(&id)).await.error, Some(format!("Cannot dismiss job: {id}")));

        let killed = test.ask(JobAction::Kill, Some(&format!(" {id} "))).await;
        assert!(killed.ok && status(&killed, &id) == Some(JobStatus::Killed) && status(&killed, "bg:1") == Some(JobStatus::Running));
        assert_eq!(status(&test.ask(JobAction::Kill, Some("bg:1")).await, "bg:1"), Some(JobStatus::Killed));
        let dismissed = test.ask(JobAction::Dismiss, Some(&id)).await;
        assert!(dismissed.ok && status(&dismissed, &id).is_none());
    }

    #[tokio::test]
    async fn requests_that_cannot_be_done_say_why() {
        let test = fixture();
        for action in [JobAction::Kill, JobAction::Dismiss, JobAction::Merge, JobAction::Discard] {
            assert_eq!(test.ask(action, Some(" ")).await.error.as_deref(), Some("Missing jobId"));
        }
        for (action, id, error) in [
            (JobAction::Kill, "x", "Unknown job: x"),
            (JobAction::Start, "", "Background start is handled by Core"),
            (JobAction::Merge, "bg:1", "job is running"),
            (JobAction::Merge, "bg:2", "unknown job 2"),
        ] {
            let answer = test.ask(action, Some(id)).await;
            assert_eq!((answer.ok, answer.error.as_deref(), answer.jobs.len()), (false, Some(error), 1));
        }
        assert!(test.ask(JobAction::Discard, Some("bg:1")).await.ok);
    }

    #[tokio::test]
    async fn stop_ends_the_jobs_of_every_source() {
        let test = fixture();
        let id = test.start(HANG);
        let killed = test.ask(JobAction::KillAll, None).await;
        assert!(killed.ok && status(&killed, &id) == Some(JobStatus::Killed) && status(&killed, "bg:1") == Some(JobStatus::Killed));
        let other = test.start(HANG);
        test.board.shut_down();
        assert_eq!(test.jobs.get(&other).unwrap().status, JobStatus::Killed);
    }

    #[tokio::test]
    async fn finished_jobs_are_cleared() {
        let test = fixture();
        let id = test.start("echo clear-panel");
        test.jobs.wait(&id, WaitOptions::default()).await.unwrap();
        assert_eq!(status(&test.ask(JobAction::List, None).await, &id), Some(JobStatus::Exited));
        assert_eq!(status(&test.ask(JobAction::Clear, None).await, &id), None);
    }

    #[tokio::test]
    async fn listeners_get_the_job_and_the_list() {
        let test = fixture();
        let updates = Arc::new(Mutex::new(Vec::new()));
        let seen = updates.clone();
        let subscriptions = test.board.subscribe(move |update| seen.lock().unwrap().push(update));
        let id = test.start("echo hello");
        test.jobs.wait(&id, WaitOptions::default()).await.unwrap();
        {
            let updates = updates.lock().unwrap();
            let (first, last) = (updates.first().unwrap(), updates.last().unwrap());
            assert_eq!((first.event, first.job.id.as_str(), first.jobs.len()), (JobEvent::Started, id.as_str(), 2));
            assert_eq!((last.event, last.job.detail.as_deref(), last.jobs[0].status), (JobEvent::Completed, Some("hello"), JobStatus::Exited));
        }
        drop(subscriptions);
        updates.lock().unwrap().clear();
        let id = test.start("echo hello");
        test.jobs.wait(&id, WaitOptions::default()).await.unwrap();
        assert!(updates.lock().unwrap().is_empty());
    }
}
