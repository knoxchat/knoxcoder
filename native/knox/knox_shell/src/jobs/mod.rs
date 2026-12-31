// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Shell jobs: commands that a tool starts and waits for, or leaves running for `builtin_await_shell` and the panel of
//! background jobs (`shellJobs.ts`).

mod log_file;
mod spawn;
mod supervise;
#[cfg(test)]
mod tests;
mod wait;

pub use log_file::job_output_since;
pub use wait::{TERMINAL_TOOL_NAME, WaitOptions, WaitOutputOptions, is_long_running_command, parse_block_until_ms, resolve_terminal_wait_ms, resolve_wait_ms};

use crate::process::{Signal, kill_tree};
use indexmap::IndexMap;
use knox_types::protocol::jobs::{JobEvent, JobStatus};
use knox_util::log::Logger;
use knox_util::{clock, crypto, js, paths};
use log_file::JobLog;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

const LOG: Logger = Logger("shell");

/// UTF-16 units kept of each stream; the log on disk has everything.
pub const MAX_SHELL_OUTPUT_CHARS: usize = 200_000;
pub const DEFAULT_BLOCK_UNTIL_MS: u64 = 30_000;
/// Below the time limit of the terminal tool, so that a long command goes to the background instead of being aborted.
pub const SHELL_WAIT_HARD_CAP_MS: u64 = 110_000;
/// How long `builtin_await_shell` waits when it is not told (HL-14).
pub const DEFAULT_AWAIT_TIMEOUT_MS: u64 = 600_000;
/// Added to the time limit of a tool, so that a wait it asked for does not end as a timeout.
pub const TOOL_TIMEOUT_SLACK_MS: u64 = 10_000;
pub const PARTIAL_OUTPUT_THROTTLE_MS: u64 = 100;
/// Rows of the panel change more slowly than the card of a running tool.
pub const JOB_PANEL_UPDATE_MS: u64 = 250;
/// Finished jobs kept for the panel; running ones always stay.
pub const MAX_COMPLETED_SHELL_JOBS: usize = 20;
/// Ends the header of a job log.
pub const JOB_LOG_BODY_MARKER: &str = "# ---\n";
const LOG_CLEANING_PAUSE: Duration = Duration::from_secs(60 * 60);
/// From SIGTERM to SIGKILL.
const FORCE_KILL_MS: u64 = 2_000;

/// A job as it was at one moment.
#[derive(Clone, Debug, PartialEq)]
pub struct JobSnapshot {
    pub id: String,
    /// The command to show, which may differ from the one that runs.
    pub command: String,
    pub cwd: String,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub stdout: Arc<str>,
    pub stderr: Arc<str>,
    pub exit_code: Option<i32>,
    /// `Running`, `Exited` or `Killed`.
    pub status: JobStatus,
    /// `stdout` or `stderr` lost its beginning.
    pub truncated: bool,
    /// The whole output on disk (HL-09, HL-15); none when it cannot be written.
    pub log_path: Option<PathBuf>,
    /// Bytes of both streams so far, which is a position in the log.
    pub output_bytes: u64,
    /// It takes input (HL-13).
    pub stdin: bool,
    /// It runs in a real pseudo terminal.
    pub pty_native: bool,
}

/// `agent.jobs` of config.yaml; an empty value restores the default.
#[derive(Clone, Debug, Default)]
pub struct JobsOptions {
    pub log_dir: Option<String>,
    pub await_timeout_ms: Option<u64>,
}

type OnOutput = Box<dyn FnMut(&JobSnapshot) + Send>;
type OnComplete = Box<dyn FnOnce(&JobSnapshot) + Send>;

/// What to run.
#[derive(Default)]
pub struct StartJob {
    pub command: String,
    pub display_command: Option<String>,
    pub cwd: String,
    /// Keeps an input open for [`ShellJobs::write_stdin`]; a pty always has one.
    pub stdin: bool,
    /// Runs it in a pseudo terminal, or on pipes when there is none.
    pub pty: bool,
    /// Gets the output so far, at most every [`PARTIAL_OUTPUT_THROTTLE_MS`].
    pub on_output: Option<OnOutput>,
    pub on_complete: Option<OnComplete>,
}

impl StartJob {
    pub fn new(command: impl Into<String>, cwd: impl Into<String>) -> Self {
        Self { command: command.into(), cwd: cwd.into(), ..Self::default() }
    }
}

type Listener = Arc<dyn Fn(JobEvent, &JobSnapshot) + Send + Sync>;

/// Gets the command that is shown and the line that would run, and returns the line that runs in its place; `None`: the job runs as it is.
#[cfg(feature = "testing")]
pub type StandIn = Arc<dyn Fn(&str, &str) -> Option<String> + Send + Sync>;

/// Stops the calls of a listener when it is dropped.
#[must_use = "dropping it ends the subscription"]
pub struct Subscription(Option<Box<dyn FnOnce() + Send + Sync>>);

impl Subscription {
    pub fn new(end: impl FnOnce() + Send + Sync + 'static) -> Self {
        Self(Some(Box::new(end)))
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(end) = self.0.take() {
            end();
        }
    }
}

/// The jobs of one host. Clones share them, and when the last one is dropped the jobs that still run are killed.
#[derive(Clone)]
pub struct ShellJobs(Arc<Registry>);

struct Registry {
    ptys: bool,
    started: AtomicU64,
    options: Mutex<JobsOptions>,
    jobs: Mutex<IndexMap<String, Arc<Job>>>,
    listeners: Mutex<Vec<(u64, Listener)>>,
    /// The folder where old logs were deleted last, and when.
    cleaned: Mutex<Option<(PathBuf, Instant)>>,
    #[cfg(feature = "testing")]
    stand_in: Mutex<Option<StandIn>>,
}

/// The newest text of a stream.
#[derive(Default)]
struct Tail {
    text: String,
    units: usize,
    truncated: bool,
    /// `text` as the last snapshot got it, so that finished jobs are not copied again and again.
    shared: Option<Arc<str>>,
}

impl Tail {
    fn push(&mut self, chunk: &str) {
        self.text.push_str(chunk);
        self.units += js::len(chunk);
        self.shared = None;
        self.truncated |= self.units > MAX_SHELL_OUTPUT_CHARS;
        // Not on every chunk: that would copy the whole tail each time.
        if self.units > 2 * MAX_SHELL_OUTPUT_CHARS {
            self.cut();
        }
    }

    fn cut(&mut self) {
        if self.units > MAX_SHELL_OUTPUT_CHARS {
            self.text = js::slice(&self.text, -(MAX_SHELL_OUTPUT_CHARS as isize), None).to_string();
            self.units = js::len(&self.text);
        }
    }

    fn share(&mut self) -> Arc<str> {
        if let Some(shared) = &self.shared {
            return shared.clone();
        }
        self.cut();
        let shared: Arc<str> = self.text.as_str().into();
        self.shared = Some(shared.clone());
        shared
    }
}

#[derive(Default)]
struct State {
    status: JobStatus,
    ended_at: Option<i64>,
    exit_code: Option<i32>,
    stdout: Tail,
    stderr: Tail,
    log_path: Option<PathBuf>,
    output_bytes: u64,
    read_cursor: u64,
}

#[derive(Clone, Copy, Default)]
struct Progress {
    bytes: u64,
    /// Everybody has been told of the end.
    finished: bool,
}

struct Job {
    id: String,
    command: String,
    cwd: String,
    started_at: i64,
    stdin: bool,
    pty_native: bool,
    /// None when the process did not start.
    pid: Option<u32>,
    input: Mutex<Option<mpsc::UnboundedSender<Vec<u8>>>>,
    state: Mutex<State>,
    /// While the job is in the list, no window deletes its log.
    _log: Option<File>,
    progress: watch::Sender<Progress>,
    /// The last signal that has to end it, and when it was sent.
    stopped: watch::Sender<Option<(Signal, Instant)>>,
}

/// A panic elsewhere does not make the state of a job wrong.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Job {
    fn snapshot(&self) -> JobSnapshot {
        let mut state = lock(&self.state);
        JobSnapshot {
            id: self.id.clone(),
            command: self.command.clone(),
            cwd: self.cwd.clone(),
            started_at: self.started_at,
            ended_at: state.ended_at,
            stdout: state.stdout.share(),
            stderr: state.stderr.share(),
            exit_code: state.exit_code,
            status: state.status,
            truncated: state.stdout.truncated || state.stderr.truncated,
            log_path: state.log_path.clone(),
            output_bytes: state.output_bytes,
            stdin: self.stdin,
            pty_native: self.pty_native,
        }
    }

    fn running(&self) -> bool {
        lock(&self.state).status == JobStatus::Running
    }

    fn signal(&self, signal: Signal) {
        // A terminal turns the key into the signal, for whatever runs in it at the moment.
        if signal == Signal::Interrupt && self.pty_native {
            self.write(b"\x03".to_vec());
        } else if let Some(pid) = self.pid {
            kill_tree(pid, signal);
        }
    }

    /// Marks it killed, then signals it; false when it had ended.
    fn stop(&self, signal: Signal) -> bool {
        {
            let mut state = lock(&self.state);
            if state.status != JobStatus::Running {
                return false;
            }
            state.status = JobStatus::Killed;
            if signal == Signal::Terminate {
                state.exit_code.get_or_insert(1);
            }
        }
        self.signal(signal);
        // Only the supervisor listens, and it is gone when the runtime is.
        self.stopped.send_replace(Some((signal, Instant::now())));
        true
    }

    fn write(&self, bytes: Vec<u8>) -> bool {
        lock(&self.input).as_ref().is_some_and(|input| input.send(bytes).is_ok())
    }
}

impl Registry {
    fn emit(&self, event: JobEvent, snapshot: &JobSnapshot) {
        // Copied, so that a listener may subscribe or end its subscription.
        let listeners: Vec<Listener> = lock(&self.listeners).iter().map(|(_, listener)| listener.clone()).collect();
        for listener in listeners {
            listener(event, snapshot);
        }
    }

    fn prune(&self) {
        let mut jobs = lock(&self.jobs);
        let mut ended: Vec<(i64, String)> = Vec::new();
        for (id, job) in jobs.iter() {
            let state = lock(&job.state);
            if state.status != JobStatus::Running {
                ended.push((state.ended_at.unwrap_or(0), id.clone()));
            }
        }
        let extra = ended.len().saturating_sub(MAX_COMPLETED_SHELL_JOBS);
        ended.sort_by_key(|(ended_at, _)| *ended_at);
        for (_, id) in ended.iter().take(extra) {
            jobs.shift_remove(id);
        }
    }

    fn kill_all_now(&self) -> usize {
        let jobs: Vec<Arc<Job>> = lock(&self.jobs).values().cloned().collect();
        jobs.iter().filter(|job| job.stop(Signal::Kill)).count()
    }

    /// Deletes old logs, at the first job and then at most once per hour.
    fn delete_old_logs(&self) {
        let dir = self.log_dir();
        let mut cleaned = lock(&self.cleaned);
        if !cleaned.as_ref().is_some_and(|(cleaned, at)| *cleaned == dir && at.elapsed() < LOG_CLEANING_PAUSE) {
            *cleaned = Some((dir.clone(), Instant::now()));
            tokio::task::spawn_blocking(move || log_file::delete_old(&dir));
        }
    }

    fn log_dir(&self) -> PathBuf {
        match &lock(&self.options).log_dir {
            Some(dir) => {
                let dir = expand_home(dir);
                std::path::absolute(&dir).unwrap_or(dir)
            }
            None => paths::global().join("jobs"),
        }
    }
}

impl Drop for Registry {
    fn drop(&mut self) {
        self.kill_all_now();
    }
}

fn expand_home(path: &str) -> PathBuf {
    match (path.strip_prefix('~'), std::env::home_dir()) {
        (Some(""), Some(home)) => home,
        (Some(rest), Some(home)) if rest.starts_with(std::path::is_separator) => home.join(&rest[1..]),
        _ => path.into(),
    }
}

fn job_id(prefix: &str, number: u64) -> String {
    let base36 = |mut value: u64| {
        let mut digits = Vec::new();
        while value > 0 || digits.is_empty() {
            digits.push(char::from_digit((value % 36) as u32, 36).unwrap_or('0'));
            value /= 36;
        }
        digits.into_iter().rev().collect::<String>()
    };
    let random = u64::from_str_radix(&crypto::uuid()[..8], 16).unwrap_or(0) % 36_u64.pow(6);
    format!("{prefix}_{}_{:0>6}", base36(number), base36(random))
}

impl Default for ShellJobs {
    fn default() -> Self {
        Self::new()
    }
}

impl ShellJobs {
    pub fn new() -> Self {
        Self::with_ptys(true)
    }

    /// Without pseudo terminals: a pty job runs on pipes, as on a system that has none left.
    pub fn without_ptys() -> Self {
        Self::with_ptys(false)
    }

    fn with_ptys(ptys: bool) -> Self {
        Self(Arc::new(Registry {
            ptys,
            started: AtomicU64::new(0),
            options: Mutex::default(),
            jobs: Mutex::default(),
            listeners: Mutex::default(),
            cleaned: Mutex::default(),
            #[cfg(feature = "testing")]
            stand_in: Mutex::default(),
        }))
    }

    /// The jobs of this process. A static is never dropped: the host calls [`Self::kill_all_now`] when it ends.
    pub fn global() -> &'static Self {
        static JOBS: LazyLock<ShellJobs> = LazyLock::new(ShellJobs::new);
        &JOBS
    }

    pub fn configure(&self, options: JobsOptions) {
        *lock(&self.0.options) = JobsOptions {
            log_dir: options.log_dir.map(|dir| js::trim(&dir).to_string()).filter(|dir| !dir.is_empty()),
            await_timeout_ms: options.await_timeout_ms.map(|timeout| timeout.clamp(1_000, 3_600_000)),
        };
    }

    pub fn await_timeout_ms(&self) -> u64 {
        lock(&self.0.options).await_timeout_ms.unwrap_or(DEFAULT_AWAIT_TIMEOUT_MS)
    }

    /// Where the logs are: `~/.knoxcoder/jobs` or `agent.jobs.logDir`.
    pub fn log_dir(&self) -> PathBuf {
        self.0.log_dir()
    }

    /// Calls `listener` for every start, end and new output. It runs on the thread of the job, so it has to be quick.
    pub fn subscribe(&self, listener: impl Fn(JobEvent, &JobSnapshot) + Send + Sync + 'static) -> Subscription {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        lock(&self.0.listeners).push((number, Arc::new(listener)));
        let registry: Weak<Registry> = Arc::downgrade(&self.0);
        Subscription::new(move || {
            if let Some(registry) = registry.upgrade() {
                lock(&registry.listeners).retain(|(other, _)| *other != number);
            }
        })
    }

    /// From now on `stand_in` says what runs, so that a test decides what a command does.
    #[cfg(feature = "testing")]
    pub fn stand_in(&self, stand_in: StandIn) {
        *lock(&self.0.stand_in) = Some(stand_in);
    }

    /// Starts a job and returns its id. A command that does not start is a job that ended with exit code 1. Has to be
    /// called in a tokio runtime, which must live as long as the job.
    pub fn start(&self, options: StartJob) -> String {
        let StartJob { command, display_command, cwd, stdin, pty, on_output, on_complete } = options;
        let id = job_id(if pty { "pty" } else { "sh" }, self.0.started.fetch_add(1, Ordering::Relaxed) + 1);
        let display = display_command.unwrap_or_else(|| command.clone());
        #[cfg(feature = "testing")]
        let command = {
            let stand_in = lock(&self.0.stand_in).clone();
            stand_in.and_then(|stand_in| stand_in(&display, &command)).unwrap_or(command)
        };
        let log = JobLog::create(&self.log_dir(), &id, &display, &cwd);
        self.0.delete_old_logs();

        let in_pty = if pty && self.0.ptys {
            spawn::in_pty(&command, &cwd).inspect_err(|error| LOG.warn(format!("no pseudo terminal, using pipes: {error:#}"))).ok()
        } else {
            None
        };
        let pty_native = in_pty.is_some();
        let stdin = stdin || pty;
        let (pid, input, events) = match in_pty.map_or_else(|| spawn::piped(&command, &cwd, stdin), Ok) {
            Ok(spawned) => (Some(spawned.pid), spawned.input, Ok(spawned.events)),
            Err(message) => (None, None, Err(message)),
        };
        let job = Arc::new(Job {
            id: id.clone(),
            command: display,
            cwd,
            started_at: clock::now_ms(),
            stdin,
            pty_native,
            pid,
            input: Mutex::new(input),
            state: Mutex::new(State { log_path: log.as_ref().map(|log| log.path.clone()), ..State::default() }),
            _log: log.as_ref().and_then(JobLog::keeper),
            progress: watch::Sender::new(Progress::default()),
            stopped: watch::Sender::new(None),
        });
        lock(&self.0.jobs).insert(id.clone(), job.clone());
        self.0.emit(JobEvent::Started, &job.snapshot());
        let supervisor = supervise::Supervisor::new(job, Arc::downgrade(&self.0), log, on_output, on_complete);
        tokio::spawn(supervisor.run(events));
        id
    }

    fn job(&self, id: &str) -> Option<Arc<Job>> {
        lock(&self.0.jobs).get(js::trim(id)).cloned()
    }

    pub fn get(&self, id: &str) -> Option<JobSnapshot> {
        self.job(id).map(|job| job.snapshot())
    }

    /// Oldest first.
    pub fn list(&self) -> Vec<JobSnapshot> {
        let jobs: Vec<Arc<Job>> = lock(&self.0.jobs).values().cloned().collect();
        jobs.iter().map(|job| job.snapshot()).collect()
    }

    /// SIGTERM for the whole process tree, and SIGKILL when it is still there after two seconds. None: no such job.
    pub fn kill(&self, id: &str) -> Option<JobSnapshot> {
        let job = self.job(id)?;
        let stopped = job.stop(Signal::Terminate);
        let snapshot = job.snapshot();
        if stopped {
            self.0.emit(JobEvent::Updated, &snapshot);
        }
        Some(snapshot)
    }

    /// The jobs it killed.
    pub fn kill_all(&self) -> Vec<JobSnapshot> {
        let running: Vec<String> = lock(&self.0.jobs).values().filter(|job| job.running()).map(|job| job.id.clone()).collect();
        running.iter().filter_map(|id| self.kill(id)).collect()
    }

    /// Kills the jobs that run in one of these folders, which an agent leaves; their ids.
    pub fn kill_within(&self, folders: &[impl AsRef<Path>]) -> Vec<String> {
        let is_there = |job: &Job| folders.iter().any(|folder| Path::new(&job.cwd).starts_with(folder));
        let ids: Vec<String> = lock(&self.0.jobs).values().filter(|job| job.running() && is_there(job)).map(|job| job.id.clone()).collect();
        for id in &ids {
            self.kill(id);
        }
        ids
    }

    /// SIGKILL for every job at once, because this process may end right after. Returns how many there were.
    pub fn kill_all_now(&self) -> usize {
        self.0.kill_all_now()
    }

    /// Sends a signal and changes nothing else; false when the job is not running.
    pub fn signal(&self, id: &str, signal: Signal) -> bool {
        let Some(job) = self.job(id).filter(|job| job.running()) else { return false };
        job.signal(signal);
        true
    }

    /// Forgets a job that has ended.
    pub fn dismiss(&self, id: &str) -> bool {
        let mut jobs = lock(&self.0.jobs);
        let id = js::trim(id);
        jobs.get(id).is_some_and(|job| !job.running()) && jobs.shift_remove(id).is_some()
    }

    /// Forgets every job that has ended, and returns how many.
    pub fn dismiss_finished(&self) -> usize {
        let mut jobs = lock(&self.0.jobs);
        let before = jobs.len();
        jobs.retain(|_, job| job.running());
        before - jobs.len()
    }

    /// False when the job does not run or takes no input.
    pub fn write_stdin(&self, id: &str, data: &str) -> bool {
        self.job(id).is_some_and(|job| job.running() && job.write(data.as_bytes().to_vec()))
    }

    /// Ends the input: `^D` in a terminal, else the pipe is closed.
    pub fn close_stdin(&self, id: &str) -> bool {
        let Some(job) = self.job(id) else { return false };
        if job.pty_native { job.write(b"\x04".to_vec()) } else { lock(&job.input).take().is_some() }
    }

    /// How far `builtin_pty_read` has read.
    pub fn read_cursor(&self, id: &str) -> u64 {
        self.job(id).map_or(0, |job| lock(&job.state).read_cursor)
    }

    pub fn set_read_cursor(&self, id: &str, cursor: u64) {
        if let Some(job) = self.job(id) {
            lock(&job.state).read_cursor = cursor;
        }
    }
}

/// `path` for a log line or the model.
fn display(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}
