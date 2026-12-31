// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_await_shell` (`implementations/awaitShell.ts`).

use crate::context::ToolContext;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Spec, text, wait_limit};
use crate::tools::terminal::{item, view};
use anyhow::Result;
use async_trait::async_trait;
use knox_config::tool_names;
use knox_shell::build::shell_log::JobOutputFilters;
use knox_shell::jobs::{JobSnapshot, ShellJobs, WaitOptions, job_output_since, parse_block_until_ms};
use knox_shell::session::TerminalResult;
use knox_types::ContextItem;
use knox_types::protocol::jobs::JobStatus;
use knox_util::{clock, js};
use serde_json::{Value, json};
use std::time::Duration;

pub struct AwaitShell;

#[async_trait]
impl BuiltinTool for AwaitShell {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::AWAIT_SHELL,
            titles: ["awaitShell", "wouldLikeToAwaitShell", "isAwaitingShell", "hasAwaitedShell"],
            readonly: true,
            group: BUILT_IN_GROUP,
            description: "Poll, wait for, or kill a background shell job started by builtin_run_terminal_command or builtin_pty_start. Omit job_id to list jobs. timeout_ms=0 returns current output immediately; default waits up to 10 minutes. Jobs survive the parent LLM turn — keep awaiting until exit. Optional tail_lines, grep, since_byte, errors_only (parsed compiler/QEMU errors). Set kill=true to SIGTERM the job.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "job_id": {
                        "type": "string",
                        "description": "Job id from a background / timed-out builtin_run_terminal_command result (e.g. sh_1_ab12cd).",
                    },
                    "timeout_ms": {
                        "type": "number",
                        "description": "How long to wait for the job to exit (default 600000 = 10 min). 0 = poll current output without waiting. Repeat until Status: exited, or abort.",
                    },
                    "kill": {"type": "boolean", "description": "If true, stop the job (SIGTERM, then SIGKILL)."},
                    "tail_lines": {"type": "number", "description": "Return only the last N lines of the job log."},
                    "grep": {"type": "string", "description": "Filter log lines matching this regex (e.g. error:)."},
                    "since_byte": {"type": "number", "description": "Return log bytes after this offset (from Full log / Next byte)."},
                    "errors_only": {"type": "boolean", "description": "Return parsed compiler/linker/QEMU errors plus a short tail."},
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
        Some(wait_limit(args, Duration::from_secs(600), ShellJobs::global().await_timeout_ms()))
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let jobs = cx.services.shell_jobs();
        let Some(id) = text(&args, "job_id") else {
            let jobs = jobs.list();
            let description = if jobs.is_empty() { "No shell jobs".into() } else { format!("{} shell job(s)", jobs.len()) };
            return Ok(vec![ContextItem::new("Terminal", description, list(&jobs))]);
        };
        let kills = is_set(&args, &["kill"]);
        let known = if kills { jobs.kill(id) } else { jobs.get(id) };
        if known.is_none() {
            let content = format!("Unknown shell job: {id}. Omit job_id to list jobs.");
            return Ok(vec![ContextItem::new("Terminal", "Unknown shell job", content)]);
        }
        let timeout_ms = match args.get("timeout_ms").filter(|timeout| !timeout.is_null()) {
            _ if kills => KILL_WAIT_MS,
            None => jobs.await_timeout_ms(),
            timeout => parse_block_until_ms(timeout),
        };
        // The end of the turn ends the wait and not the job.
        let wait = WaitOptions { timeout_ms: Some(timeout_ms), cancel: cx.cancel.clone(), kill_on_cancel: false, tool_name: None };
        Ok(vec![item("Terminal", &result(jobs.wait(id, wait).await?, &args))])
    }
}

/// How long the end of a killed job is waited for.
pub(crate) const KILL_WAIT_MS: u64 = 2_000;

pub(crate) fn is_set(args: &Args, keys: &[&str]) -> bool {
    keys.iter().any(|key| args.get(*key).is_some_and(|flag| *flag == true || *flag == "true"))
}

fn list(jobs: &[JobSnapshot]) -> String {
    if jobs.is_empty() {
        return "No shell jobs. Start one with builtin_run_terminal_command (set background: true for servers / long tests) or builtin_pty_start.".into();
    }
    let line = |job: &JobSnapshot| {
        let kind = if job.stdin { "pty" } else { "shell" };
        let (status, exit) = match (job.status, job.exit_code) {
            (JobStatus::Running, _) => ("running", "running".into()),
            (status, code) => {
                (if status == JobStatus::Killed { "killed" } else { "exited" }, format!("exit {}", code.map_or("?".into(), |code| code.to_string())))
            }
        };
        let duration = job.ended_at.unwrap_or_else(clock::now_ms) - job.started_at;
        format!("{}\t{kind}\t{status}\t{exit}\t{duration}ms\t{}", job.id, job.command)
    };
    jobs.iter().map(line).collect::<Vec<_>>().join("\n")
}

/// A whole number that is not negative, which may be a text.
pub(crate) fn count(value: Option<&Value>) -> Option<u64> {
    let number = match value? {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) => js::trim(text).parse().ok()?,
        _ => return None,
    };
    (number.is_finite() && number >= 0.0).then_some(number as u64)
}

/// The job, or the part of its log that the filters choose.
fn result(job: JobSnapshot, args: &Args) -> TerminalResult {
    let since = count(args.get("since_byte")).unwrap_or(0);
    let pattern = |key: &str| args.get(key).and_then(Value::as_str).filter(|pattern| !pattern.is_empty()).map(str::to_string);
    let filters = JobOutputFilters {
        tail_lines: count(args.get("tail_lines")).map(|lines| usize::try_from(lines).unwrap_or(usize::MAX)),
        grep: pattern("grep").or_else(|| pattern("pattern")),
        errors_only: is_set(args, &["errors_only", "errorsOnly"]),
    };
    let is_part = since > 0 || filters.tail_lines.is_some() || filters.grep.is_some() || filters.errors_only;
    // Without the line that reports the folder, as in the two streams.
    let body = is_part.then(|| re!(r"\n?__KNOX_META__\t-?\d+\t[^\n]*(?:\n|$)").replace_all(&job_output_since(&job, since), "").into_owned());
    let next_byte = Some(job.output_bytes);
    TerminalResult { next_byte, filters, body, ..TerminalResult::new(view(job)) }
}

#[cfg(test)]
mod tests;
