// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_await_shell` (`implementations/awaitShell.ts`).

use crate::context::ToolContext;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Spec, wait_limit};
use crate::tools::not_ported;
use anyhow::Result;
use async_trait::async_trait;
use knox_config::tool_names;
use knox_shell::jobs::ShellJobs;
use knox_types::ContextItem;
use serde_json::json;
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

    async fn run(&self, _args: Args, _cx: &ToolContext) -> Result<Vec<ContextItem>> {
        Err(not_ported(self.spec().name))
    }
}
