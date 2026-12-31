// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Waiting for the end or the output of a job, and how long a command may block its tool.

use super::{DEFAULT_BLOCK_UNTIL_MS, Job, JobSnapshot, Progress, SHELL_WAIT_HARD_CAP_MS, ShellJobs, lock};
use anyhow::{Result, anyhow};
use knox_types::protocol::jobs::JobStatus;
use knox_types::{CancellationToken, ToolCallError};
use knox_util::js;
use regex::Regex;
use serde_json::Value;
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tokio::time::sleep;

pub const TERMINAL_TOOL_NAME: &str = "builtin_run_terminal_command";
const DEFAULT_OUTPUT_TIMEOUT_MS: u64 = 5_000;

#[derive(Clone, Debug, Default)]
pub struct WaitOptions {
    /// None waits for the end, 0 only looks.
    pub timeout_ms: Option<u64>,
    pub cancel: CancellationToken,
    /// A cancelled wait, or one whose future is dropped, kills the job; without this it leaves it running.
    pub kill_on_cancel: bool,
    /// The tool that the error of a cancelled wait names; the terminal tool when it is None.
    pub tool_name: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct WaitOutputOptions {
    /// Waits for output after this byte; None: after what was read last.
    pub since_byte: Option<u64>,
    /// None is five seconds, 0 only looks.
    pub timeout_ms: Option<u64>,
    pub cancel: CancellationToken,
}

/// Kills the job unless the wait came to an end.
struct KillOnDrop<'a> {
    jobs: &'a ShellJobs,
    job: Option<Arc<Job>>,
}

impl Drop for KillOnDrop<'_> {
    fn drop(&mut self) {
        if let Some(job) = &self.job {
            self.jobs.kill(&job.id);
        }
    }
}

/// Never, without a timeout.
async fn after(timeout_ms: Option<u64>) {
    match timeout_ms {
        Some(timeout) => sleep(Duration::from_millis(timeout)).await,
        None => std::future::pending().await,
    }
}

/// True when `reached` came true, false after the timeout or when it was cancelled.
async fn progress(job: &Job, reached: impl FnMut(&Progress) -> bool, timeout_ms: Option<u64>, cancel: &CancellationToken) -> bool {
    let mut progress = job.progress.subscribe();
    tokio::select! {
        biased;
        // Cannot fail while the job, and with it the sender, is borrowed.
        reached = progress.wait_for(reached) => reached.is_ok(),
        () = cancel.cancelled() => false,
        () = after(timeout_ms) => false,
    }
}

impl ShellJobs {
    fn known(&self, id: &str) -> Result<Arc<Job>> {
        self.job(id).ok_or_else(|| anyhow!("Unknown shell job: {id}"))
    }

    /// Waits until the job has ended, and returns it as it is then, or as it is after the timeout. A job that is being
    /// killed returns at once. The error of a cancelled wait is a [`ToolCallError`].
    pub async fn wait(&self, id: &str, options: WaitOptions) -> Result<JobSnapshot> {
        let job = self.known(id)?;
        let WaitOptions { timeout_ms, cancel, kill_on_cancel, tool_name } = options;
        if timeout_ms == Some(0) || lock(&job.state).status == JobStatus::Killed || job.progress.borrow().finished {
            return Ok(job.snapshot());
        }
        let mut guard = KillOnDrop { jobs: self, job: kill_on_cancel.then(|| job.clone()) };
        if !cancel.is_cancelled() {
            progress(&job, |progress| progress.finished, timeout_ms, &cancel).await;
        }
        if kill_on_cancel && cancel.is_cancelled() {
            // Dropping the guard kills it, if it still runs.
            return Err(ToolCallError::cancelled(tool_name.as_deref().unwrap_or(TERMINAL_TOOL_NAME), "Terminal command cancelled").into());
        }
        guard.job = None;
        Ok(job.snapshot())
    }

    /// Waits for new output, the end of the job, the timeout or the token, whichever is first.
    pub async fn wait_output(&self, id: &str, options: WaitOutputOptions) -> Result<JobSnapshot> {
        let job = self.known(id)?;
        let since = options.since_byte.unwrap_or_else(|| lock(&job.state).read_cursor);
        let timeout = options.timeout_ms.unwrap_or(DEFAULT_OUTPUT_TIMEOUT_MS);
        if timeout > 0 && job.running() && !options.cancel.is_cancelled() {
            progress(&job, |progress| progress.bytes > since || progress.finished, Some(timeout), &options.cancel).await;
        }
        Ok(job.snapshot())
    }
}

/// Builds and emulators, which go to the background unless the model asked to wait.
pub fn is_long_running_command(command: &str) -> bool {
    static LONG_RUNNING: LazyLock<Regex> = LazyLock::new(|| {
        js::regex(
            r"(?i)(?:^|[\s;|&])(?:make|gmake|ninja|cmake\s+--build|\.\/configure|meson\s+compile|qemu-system-[\w-]+|cargo(?:\s+\+\S+)?\s+(?:check|build|test|clippy|nextest|bench|doc|miri))\b",
        )
    });
    LONG_RUNNING.is_match(command)
}

/// How long the terminal tool waits before the command goes to the background. `explicit_wait`: the model gave
/// `block_until_ms` itself.
pub fn resolve_terminal_wait_ms(command: &str, background: bool, explicit_wait: bool, block_until_ms: u64) -> u64 {
    if background || (!explicit_wait && is_long_running_command(command)) { 0 } else { resolve_wait_ms(block_until_ms) }
}

/// 0 asks for the longest wait there is.
pub fn resolve_wait_ms(block_until_ms: u64) -> u64 {
    if block_until_ms == 0 { SHELL_WAIT_HARD_CAP_MS } else { block_until_ms.min(SHELL_WAIT_HARD_CAP_MS) }
}

/// `block_until_ms` as models send it: a number, or a string with one. Anything else is the default.
pub fn parse_block_until_ms(value: Option<&Value>) -> u64 {
    let number = match value {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) if text.is_empty() => None,
        // `Number(" ")` is 0.
        Some(Value::String(text)) if js::trim(text).is_empty() => Some(0.0),
        Some(Value::String(text)) => js::trim(text).parse().ok(),
        Some(Value::Bool(value)) => Some(f64::from(u8::from(*value))),
        _ => None,
    };
    number.filter(|number| number.is_finite() && *number >= 0.0).map_or(DEFAULT_BLOCK_UNTIL_MS, |number| number as u64)
}
