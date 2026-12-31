// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Interactive programs: `builtin_pty_start`, `builtin_pty_send` and `builtin_pty_read` (`implementations/pty.ts`).

use crate::context::ToolContext;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Effect, Spec, wait_limit};
use crate::tools::not_ported;
use anyhow::Result;
use async_trait::async_trait;
use knox_config::tool_names;
use knox_types::ContextItem;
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

    async fn run(&self, _args: Args, _cx: &ToolContext) -> Result<Vec<ContextItem>> {
        Err(not_ported(self.spec().name))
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

    async fn run(&self, _args: Args, _cx: &ToolContext) -> Result<Vec<ContextItem>> {
        Err(not_ported(self.spec().name))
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

    async fn run(&self, _args: Args, _cx: &ToolContext) -> Result<Vec<ContextItem>> {
        Err(not_ported(self.spec().name))
    }
}
