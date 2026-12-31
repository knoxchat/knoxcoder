// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The task that follows a job from its start to its end. It is the only one that writes the output.

use super::log_file::JobLog;
use super::spawn::{Event, Stream};
use super::{FORCE_KILL_MS, JOB_PANEL_UPDATE_MS, Job, LOG, OnComplete, OnOutput, PARTIAL_OUTPUT_THROTTLE_MS, Registry, lock};
use crate::process::{Signal, Utf8Decoder, kill_tree, tree_alive};
use knox_types::protocol::jobs::{JobEvent, JobStatus};
use knox_util::clock;
use std::sync::{Arc, Weak};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep, sleep_until};

/// How long a terminal may still deliver output after its shell has ended (node-pty).
const PTY_DRAIN: Duration = Duration::from_millis(200);
const FORCE_KILL: Duration = Duration::from_millis(FORCE_KILL_MS);

/// The first report goes out at once, the later ones at most once per interval, and the newest is never lost.
pub(super) struct Throttle {
    interval: Duration,
    started: bool,
    due: Option<Instant>,
}

impl Throttle {
    pub fn new(interval_ms: u64) -> Self {
        Self { interval: Duration::from_millis(interval_ms), started: false, due: None }
    }

    /// Something changed; true: report it now.
    pub fn push(&mut self, now: Instant) -> bool {
        if !self.started {
            self.started = true;
            return true;
        }
        self.due.get_or_insert(now + self.interval);
        false
    }

    /// True when a report is due.
    pub fn fire(&mut self, now: Instant) -> bool {
        self.due.take_if(|due| *due <= now).is_some()
    }

    /// True when a report was still to come.
    pub fn flush(&mut self) -> bool {
        self.due.take().is_some()
    }
}

pub(super) struct Supervisor {
    job: Arc<Job>,
    /// Weak: a job does not keep the registry alive, whose end kills it.
    registry: Weak<Registry>,
    log: Option<JobLog>,
    on_output: Option<OnOutput>,
    on_complete: Option<OnComplete>,
    panel: Throttle,
    partial: Throttle,
    stdout: Utf8Decoder,
    stderr: Utf8Decoder,
    finished: bool,
}

impl Supervisor {
    pub fn new(job: Arc<Job>, registry: Weak<Registry>, log: Option<JobLog>, on_output: Option<OnOutput>, on_complete: Option<OnComplete>) -> Self {
        let (panel, partial) = (Throttle::new(JOB_PANEL_UPDATE_MS), Throttle::new(PARTIAL_OUTPUT_THROTTLE_MS));
        let (stdout, stderr) = Default::default();
        Self { job, registry, log, on_output, on_complete, panel, partial, stdout, stderr, finished: false }
    }

    /// Follows the job to its end; `events` is the reason when it did not start.
    pub async fn run(mut self, events: Result<mpsc::Receiver<Event>, String>) {
        let code = match events {
            Ok(events) => self.follow(events).await,
            Err(message) => {
                self.append_log(&format!("\n{message}\n"));
                let mut state = lock(&self.job.state);
                state.output_bytes += message.len() as u64 + 2;
                state.stderr.push(&message);
                Some(1)
            }
        };
        self.finish(code);
        self.kill_leftovers().await;
    }

    /// Returns the exit code when the process has ended and its output is closed.
    async fn follow(&mut self, mut events: mpsc::Receiver<Event>) -> Option<i32> {
        let mut stopped = self.job.stopped.subscribe();
        let mut code = None;
        let mut drained = None;
        loop {
            let stop = *stopped.borrow_and_update();
            let kill = stop.map(|(_, at)| at + FORCE_KILL);
            let deadline = [self.panel.due, self.partial.due, drained, kill].into_iter().flatten().min();
            tokio::select! {
                event = events.recv() => match event {
                    Some(Event::Output(stream, bytes)) => {
                        let decoder = if stream == Stream::Stdout { &mut self.stdout } else { &mut self.stderr };
                        let text = decoder.push(&bytes);
                        self.append(stream, &text);
                    }
                    Some(Event::Exited(status)) => {
                        code = status;
                        drained = self.job.pty_native.then(|| Instant::now() + PTY_DRAIN);
                    }
                    None => break,
                },
                // Cannot fail while the job has the sender; the loop then reads the new value.
                _ = stopped.changed() => {}
                () = sleep_until(deadline.unwrap_or_else(Instant::now)), if deadline.is_some() => {
                    let now = Instant::now();
                    self.report(now);
                    if drained.is_some_and(|at| at <= now) {
                        break;
                    }
                    match stop {
                        Some((Signal::Kill, at)) if at + FORCE_KILL <= now => {
                            // Somebody outside the process group holds the output. The job itself is dead.
                            break;
                        }
                        Some((_, at)) if at + FORCE_KILL <= now => {
                            self.job.signal(Signal::Kill);
                            self.job.stopped.send_replace(Some((Signal::Kill, now)));
                        }
                        _ => {}
                    }
                }
            }
        }
        for (stream, rest) in [(Stream::Stdout, self.stdout.finish()), (Stream::Stderr, self.stderr.finish())] {
            self.append(stream, &rest);
        }
        code
    }

    fn append_log(&mut self, text: &str) {
        if let Some(log) = &mut self.log
            && let Err(error) = log.append(text)
        {
            LOG.warn(format!("the log of job {} stops here: {error}", self.job.id));
            self.log = None;
            lock(&self.job.state).log_path = None;
        }
    }

    fn append(&mut self, stream: Stream, text: &str) {
        if text.is_empty() {
            return;
        }
        // The log first: a reader takes `output_bytes` as what is there.
        self.append_log(text);
        let bytes = {
            let mut state = lock(&self.job.state);
            state.output_bytes += text.len() as u64;
            if stream == Stream::Stdout {
                state.stdout.push(text)
            } else {
                state.stderr.push(text)
            }
            state.output_bytes
        };
        self.job.progress.send_modify(|progress| progress.bytes = bytes);
        let now = Instant::now();
        let (partial, panel) = (self.partial.push(now), self.panel.push(now));
        self.emit(partial, panel);
    }

    fn report(&mut self, now: Instant) {
        let (partial, panel) = (self.partial.fire(now), self.panel.fire(now));
        self.emit(partial, panel);
    }

    fn emit(&mut self, partial: bool, panel: bool) {
        if partial && let Some(on_output) = &mut self.on_output {
            on_output(&self.job.snapshot());
        }
        if panel && let Some(registry) = self.registry.upgrade() {
            registry.emit(JobEvent::Updated, &self.job.snapshot());
        }
    }

    fn finish(&mut self, code: Option<i32>) {
        // The end tells the panel everything; a card may still wait for its last output.
        let partial = self.partial.flush();
        self.emit(partial, false);
        {
            let mut state = lock(&self.job.state);
            if state.status == JobStatus::Running {
                state.status = JobStatus::Exited;
            }
            // Without a code a signal ended it.
            state.exit_code.get_or_insert(code.unwrap_or(1));
            state.ended_at = Some(clock::now_ms());
        }
        lock(&self.job.input).take();
        self.finished = true;
        let snapshot = self.job.snapshot();
        if let Some(on_complete) = self.on_complete.take() {
            on_complete(&snapshot);
        }
        let registry = self.registry.upgrade();
        if let Some(registry) = &registry {
            registry.emit(JobEvent::Completed, &snapshot);
        }
        self.job.progress.send_modify(|progress| progress.finished = true);
        if let Some(registry) = registry {
            registry.prune();
        }
    }

    /// A killed job may leave a process that ignored SIGTERM and has closed its output.
    async fn kill_leftovers(&mut self) {
        let (Some(pid), Some((Signal::Terminate, at))) = (self.job.pid, *self.job.stopped.borrow()) else { return };
        while tree_alive(pid) {
            if at.elapsed() >= FORCE_KILL {
                return kill_tree(pid, Signal::Kill);
            }
            sleep(Duration::from_millis(50)).await;
        }
    }
}

impl Drop for Supervisor {
    /// The runtime ends before the job: nobody would follow or stop it any more.
    fn drop(&mut self) {
        if !self.finished {
            self.job.stop(Signal::Kill);
            lock(&self.job.state).ended_at.get_or_insert_with(clock::now_ms);
            self.job.progress.send_modify(|progress| progress.finished = true);
        } else if let (Some(pid), Some(_)) = (self.job.pid, *self.job.stopped.borrow())
            && tree_alive(pid)
        {
            kill_tree(pid, Signal::Kill);
        }
    }
}
