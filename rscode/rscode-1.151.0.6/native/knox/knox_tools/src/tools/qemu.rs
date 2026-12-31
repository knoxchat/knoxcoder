// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_qemu` (`implementations/qemu.ts`).

use crate::context::ToolContext;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Effect, Spec, wait_limit};
use crate::tools::not_ported;
use anyhow::Result;
use async_trait::async_trait;
use knox_config::tool_names;
use knox_types::ContextItem;
use serde_json::json;
use std::time::Duration;

pub struct Qemu;

#[async_trait]
impl BuiltinTool for Qemu {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::QEMU,
            titles: ["qemu", "wouldLikeToQemu", "isRunningQemu", "hasRunQemu"],
            readonly: false,
            group: BUILT_IN_GROUP,
            description: r#"Start or stop a QEMU session with a recorded argv (kernel, initrd, optional gdbstub -s -S, serial on stdio). Serial is the job log. After start, drive the guest with builtin_pty_send / builtin_pty_read, or action=monitor for the human monitor (info status / info registers). Stop kills the process group.

Prefer this over inventing qemu-system-* flags. Do not embed a kernel/QEMU binary — the command must already be on PATH (or pass command= to run a stub). Set monitor=true on start to put the QEMU monitor on stdio and serial in a job file."#.into(),
            parameters: json!({
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["start", "stop", "status", "monitor"],
                        "description": "start records argv and launches via PTY; stop kills the job; status/read waits for serial; monitor sends a human-monitor command (info status, info registers).",
                    },
                    "kernel": {"type": "string", "description": "Kernel image path (-kernel). Required for start unless command is set."},
                    "initrd": {"type": "string", "description": "Optional initrd (-initrd)."},
                    "arch": {"type": "string", "description": "qemu-system-<arch> (default x86_64)."},
                    "machine": {"type": "string", "description": "Optional -machine."},
                    "memory": {"type": "string", "description": "Optional -m (e.g. 512M)."},
                    "gdb": {"type": "boolean", "description": "If true, add -s -S (gdbstub, wait for gdb)."},
                    "monitor": {
                        "type": "boolean",
                        "description": "If true on start, use -monitor stdio and write guest serial to a file under the jobs log dir. For action=monitor this is ignored.",
                    },
                    "extra_args": {"type": "string", "description": "Extra qemu argv appended after the recipe."},
                    "command": {
                        "type": "string",
                        "description": "Start: override the entire qemu argv (tests / custom qemu-system-* lines). Monitor: the human-monitor command (info status, info registers, x/i $pc).",
                    },
                    "job_id": {"type": "string", "description": "Job id from start (required for stop/status)."},
                    "timeout_ms": {"type": "number", "description": "For status: how long to wait for serial (default 5000)."},
                    "working_directory": {"type": "string", "description": "Cwd for start."},
                },
            }),
        }
    }

    fn effect(&self) -> Effect {
        Effect::RunsPrograms
    }

    fn timeout(&self, args: &Args) -> Option<Duration> {
        Some(wait_limit(args, Duration::from_secs(30), 5_000))
    }

    async fn run(&self, _args: Args, _cx: &ToolContext) -> Result<Vec<ContextItem>> {
        Err(not_ported(self.spec().name))
    }
}
