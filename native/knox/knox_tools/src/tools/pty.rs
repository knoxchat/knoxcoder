// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Interactive programs: `builtin_pty_start`, `builtin_pty_send` and `builtin_pty_read` (`implementations/pty.ts`).

use crate::context::ToolContext;
use crate::folders::{Folders, display};
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Effect, Spec, text, wait_limit};
use crate::tools::await_shell::{KILL_WAIT_MS, count, is_set};
use crate::tools::terminal::is_local;
use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use knox_config::tool_names;
use knox_shell::jobs::{JobSnapshot, WaitOptions, WaitOutputOptions, parse_block_until_ms};
use knox_shell::pty_session::PtyInput;
use knox_shell::session::{ShellSessions, TerminalResult};
use knox_types::protocol::jobs::JobStatus;
use knox_types::{ContextItem, ToolCallError};
use knox_util::i18n::t_with;
use serde_json::json;
use std::time::Duration;

pub struct PtyStart;

#[async_trait]
impl BuiltinTool for PtyStart {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::PTY_START,
            titles: ["ptyStart", "wouldLikeToPtyStart", "isStartingPty", "hasStartedPty"],
            readonly: false,
            group: BUILT_IN_GROUP,
            description: "Start an interactive session (QEMU serial, gdb, kgdb, menuconfig, login prompts). Returns a job_id immediately. Write stdin with builtin_pty_send; read new output with builtin_pty_read (timeout is per-read, the process keeps running). Prefer this over builtin_run_terminal_command when the program needs stdin after start.".into(),
            parameters: json!({
                "type": "object",
                "required": ["command"],
                "properties": {
                    "command": {"type": "string", "description": "Command to run with stdin attached (e.g. qemu-system-x86_64 ..., gdb, cat)."},
                    "working_directory": {"type": "string", "description": "Optional cwd (absolute or workspace-relative)."},
                },
            }),
        }
    }

    fn effect(&self) -> Effect {
        Effect::RunsPrograms
    }

    fn aliases(&self) -> &'static [(&'static str, &'static [&'static str])] {
        &[("command", &["cmd", "shell"]), ("working_directory", &["cwd", "directory", "path"])]
    }

    fn timeout(&self, _args: &Args) -> Option<Duration> {
        Some(Duration::from_secs(30))
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let command = text(&args, "command").and_then(|_| args.get("command")?.as_str());
        let command = command.ok_or_else(|| anyhow!(t_with("missingRequiredParam", &[("param", &"command")])))?;
        Ok(vec![start(command, text(&args, "working_directory"), cx).await?])
    }
}

pub struct PtySend;

#[async_trait]
impl BuiltinTool for PtySend {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::PTY_SEND,
            titles: ["ptySend", "wouldLikeToPtySend", "isSendingPty", "hasSentPty"],
            readonly: false,
            group: BUILT_IN_GROUP,
            description: "Write to an interactive job started by builtin_pty_start. data is the exact bytes to send (include a trailing newline for line-oriented programs). \\x03 or ctrl_c=true sends Ctrl-C (SIGINT). \\x04 or eof=true closes stdin.".into(),
            parameters: json!({
                "type": "object",
                "required": ["job_id"],
                "properties": {
                    "job_id": {"type": "string", "description": "Job id from builtin_pty_start."},
                    "data": {"type": "string", "description": "Bytes to write. Use \\n for newline, \\x03 for Ctrl-C."},
                    "ctrl_c": {"type": "boolean", "description": "If true, send SIGINT (Ctrl-C) to the process group."},
                    "eof": {"type": "boolean", "description": "If true, close stdin (EOF / Ctrl-D)."},
                },
            }),
        }
    }

    fn effect(&self) -> Effect {
        Effect::Acts
    }

    fn aliases(&self) -> &'static [(&'static str, &'static [&'static str])] {
        &[
            ("job_id", &["jobId", "id"]),
            ("timeout_ms", &["timeout", "block_until_ms"]),
            ("since_byte", &["sinceByte", "offset"]),
            ("tail_lines", &["tailLines", "tail"]),
        ]
    }

    fn timeout(&self, _args: &Args) -> Option<Duration> {
        Some(Duration::from_secs(15))
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let id = text(&args, "job_id").unwrap_or_default();
        let data = ["data", "keys", "input"].iter().find_map(|key| args.get(*key).filter(|data| !data.is_null()));
        let input = PtyInput::new(data, args.get("eof"), args.get("ctrl_c").or_else(|| args.get("ctrlC")));
        Ok(vec![send(id, &input, cx)])
    }
}

pub struct PtyRead;

#[async_trait]
impl BuiltinTool for PtyRead {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::PTY_READ,
            titles: ["ptyRead", "wouldLikeToPtyRead", "isReadingPty", "hasReadPty"],
            readonly: true,
            group: BUILT_IN_GROUP,
            description: "Read new output from an interactive job since the last read (or since_byte). Waits up to timeout_ms for data; the process is not killed when the wait ends. kill=true SIGTERMs the job.".into(),
            parameters: json!({
                "type": "object",
                "required": ["job_id"],
                "properties": {
                    "job_id": {"type": "string", "description": "Job id from builtin_pty_start."},
                    "timeout_ms": {"type": "number", "description": "How long to wait for new output (default 5000). 0 = return immediately."},
                    "since_byte": {"type": "number", "description": "Byte offset into the job log. Omit to continue from the last builtin_pty_read."},
                    "kill": {"type": "boolean", "description": "If true, stop the job (SIGTERM, then SIGKILL)."},
                },
            }),
        }
    }

    fn aliases(&self) -> &'static [(&'static str, &'static [&'static str])] {
        &[
            ("job_id", &["jobId", "id"]),
            ("timeout_ms", &["timeout", "block_until_ms"]),
            ("since_byte", &["sinceByte", "offset"]),
            ("tail_lines", &["tailLines", "tail"]),
        ]
    }

    fn timeout(&self, args: &Args) -> Option<Duration> {
        Some(wait_limit(args, Duration::from_secs(30), 5_000))
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let id = text(&args, "job_id").unwrap_or_default();
        if is_set(&args, &["kill"]) {
            return Ok(vec![kill(id, cx).await?]);
        }
        let timeout = args.get("timeout_ms").filter(|timeout| !timeout.is_null());
        let since_byte = args.get("since_byte").filter(|since| since.is_number());
        Ok(vec![read(id, timeout.map_or(READ_WAIT_MS, |timeout| parse_block_until_ms(Some(timeout))), count(since_byte), cx).await?])
    }
}

pub(crate) const READ_WAIT_MS: u64 = 5_000;

fn unknown(id: &str) -> ContextItem {
    let id = if id.is_empty() { "(missing job_id)" } else { id };
    ContextItem::new("PTY", "Unknown PTY job", format!("Unknown interactive job: {id}. Start one with builtin_pty_start."))
}

fn session(job: JobSnapshot, body: String, next_byte: u64) -> ContextItem {
    let description = if job.status == JobStatus::Running {
        format!("Interactive session running ({})", job.id)
    } else {
        format!("Interactive session exited {}", job.exit_code.unwrap_or(1))
    };
    let result = TerminalResult { body: Some(body), next_byte: Some(next_byte), pty: true, ..TerminalResult::new(job) };
    ContextItem::new("PTY", description, result.format())
}

/// Starts a session, which goes on after the turn.
pub(crate) async fn start(command: &str, folder: Option<&str>, cx: &ToolContext) -> Result<ContextItem> {
    if cx.cancel.is_cancelled() {
        return Err(ToolCallError::cancelled(tool_names::PTY_START, "PTY start cancelled").into());
    }
    if !is_local(cx).await? {
        let text = "Interactive sessions are only available in local development environments, not SSH remotes.";
        return Ok(ContextItem::new("PTY", "unavailable", text));
    }
    let folders = Folders::of(&*cx.ide).await?;
    let sessions = ShellSessions::global();
    let cwd = match folder {
        Some(folder) => folders.resolve(folder),
        None => sessions.cwd(folders.key(), &display(folders.root())),
    };
    if !folders.holds(&cwd) {
        bail!("PTY cwd must stay inside the workspace (got \"{cwd}\").");
    }
    sessions.set_cwd(folders.key(), &*cwd);
    let jobs = cx.services.shell_jobs();
    let id = jobs.start_pty(command, &cwd);
    Ok(jobs.get(&id).map_or_else(|| unknown(&id), |job| session(job, String::new(), 0)))
}

pub(crate) fn send(id: &str, input: &PtyInput, cx: &ToolContext) -> ContextItem {
    let jobs = cx.services.shell_jobs();
    let (Some(before), Some(written)) = (jobs.get(id), jobs.send_pty(id, input)) else { return unknown(id) };
    let job = jobs.get(id).unwrap_or(before);
    let keys = [(input.interrupt, ", SIGINT"), (input.eof, ", EOF")].map(|(sent, key)| if sent { key } else { "" });
    let note = format!("(sent: {}{})\nUse builtin_pty_read to collect output.", if written { "wrote stdin" } else { "no stdin bytes" }, keys.concat());
    let next_byte = job.output_bytes;
    session(job, note, next_byte)
}

pub(crate) async fn kill(id: &str, cx: &ToolContext) -> Result<ContextItem> {
    let jobs = cx.services.shell_jobs();
    if jobs.kill(id).is_none() {
        return Ok(unknown(id));
    }
    let wait = WaitOptions { timeout_ms: Some(KILL_WAIT_MS), cancel: cx.cancel.clone(), kill_on_cancel: false, tool_name: None };
    let job = jobs.wait(id, wait).await?;
    let (body, next_byte) = (format!("{}{}", job.stdout, job.stderr), job.output_bytes);
    Ok(session(job, body, next_byte))
}

/// What came after `since_byte`, or after what was read last.
pub(crate) async fn read(id: &str, timeout_ms: u64, since_byte: Option<u64>, cx: &ToolContext) -> Result<ContextItem> {
    let jobs = cx.services.shell_jobs();
    if jobs.get(id).is_none() {
        return Ok(unknown(id));
    }
    let read = jobs.read_pty(id, WaitOutputOptions { since_byte, timeout_ms: Some(timeout_ms), cancel: cx.cancel.clone() }).await?;
    Ok(session(read.snapshot, read.body, read.next_byte))
}

#[cfg(test)]
mod tests;
