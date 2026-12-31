// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_qemu` (`implementations/qemu.ts`).

use crate::context::ToolContext;
use crate::folders::display;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Effect, Spec, text, wait_limit};
use crate::tools::await_shell::{count, is_set};
use crate::tools::pty::{self, READ_WAIT_MS};
use crate::tools::terminal::{check_policy, only_arguments, quoted};
use anyhow::{Context as _, Result, anyhow};
use async_trait::async_trait;
use knox_config::tool_names;
use knox_shell::build::oops::{format_oops, parse_oops};
use knox_shell::build::qemu_monitor::{format_qemu_monitor, parse_qemu_monitor};
use knox_shell::jobs::{ShellJobs, parse_block_until_ms};
use knox_shell::process::shell_quote;
use knox_shell::pty_session::PtyInput;
use knox_types::ContextItem;
use knox_util::clock;
use knox_util::i18n::t_with;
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

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let action = first(&args, &["action", "op"]).map(str::to_lowercase);
        let action = action.ok_or_else(|| anyhow!(t_with("missingRequiredParam", &[("param", &"action")])))?;
        if action == "start" {
            return Ok(vec![start(&args, cx).await?]);
        }
        let Some(id) = first(&args, &["job_id", "jobId"]) else {
            let text = "stop/status/monitor need job_id from builtin_qemu start (or the Job: line from builtin_pty_start).";
            return Ok(vec![item("missing job_id", text)]);
        };
        let timeout = ["timeout_ms", "timeout"].iter().find_map(|key| args.get(*key).filter(|timeout| !timeout.is_null()));
        let wait_ms = |default: u64| timeout.map_or(default, |timeout| parse_block_until_ms(Some(timeout)));
        let since = count(["since_byte", "sinceByte"].iter().find_map(|key| args.get(*key).filter(|since| since.is_number())));
        let output = match &*action {
            "stop" => pty::kill(id, cx).await?,
            "status" | "read" => pty::read(id, wait_ms(READ_WAIT_MS), since, cx).await?,
            "monitor" => {
                let Some(command) = first(&args, &["command", "monitor_command", "input"]) else {
                    let text = "monitor needs command= (e.g. info status, info registers, x/i $pc, system_reset).";
                    return Ok(vec![item("missing monitor command", text)]);
                };
                pty::send(id, &PtyInput::new(Some(&format!("{command}\n").into()), None, None));
                pty::read(id, wait_ms(3_000), since, cx).await?
            }
            _ => return Ok(vec![item("unknown action", format!("Unknown action \"{action}\". Use start, stop, status, or monitor."))]),
        };
        Ok(vec![explained(output)])
    }
}

fn item(description: &str, text: impl Into<String>) -> ContextItem {
    ContextItem::new("QEMU", description, text)
}

fn first<'a>(args: &'a Args, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| text(args, key))
}

async fn start(args: &Args, cx: &ToolContext) -> Result<ContextItem> {
    // The monitor has the terminal, so what the guest prints goes to a file.
    let serial = is_set(args, &["monitor"]).then(|| display(&ShellJobs::global().log_dir().join(format!("qemu-serial-{}.log", clock::now_ms()))));
    let command = command(args, serial.as_deref())?;
    let folder = first(args, &["working_directory", "cwd"]);
    check_policy(&command, folder, cx).await?;
    let started = pty::start(&command, folder, cx).await?;
    let mut head = vec![format!("argv: {command}")];
    if let Some(serial) = serial {
        head.extend([format!("serial file: {serial}"), "monitor: stdio (use action=monitor or builtin_pty_send)".into()]);
    }
    let content = format!("{}\n\n{}", head.join("\n"), started.content);
    Ok(ContextItem { name: "QEMU".into(), content, ..started })
}

/// `buildQemuCommand`: with a `serial` file, the monitor is on the terminal.
fn command(args: &Args, serial: Option<&str>) -> Result<String> {
    if let Some(command) = text(args, "command") {
        return Ok(command.into());
    }
    let kernel = text(args, "kernel").context("QEMU start needs kernel= (or command= to override the argv).")?;
    let arch = text(args, "arch").unwrap_or("x86_64");
    let binary = if arch.starts_with("qemu-system-") { arch.into() } else { format!("qemu-system-{arch}") };
    let mut line = format!("{} -kernel {}", shell_quote(&binary), quoted(kernel));
    for (option, keys) in [("-initrd", &["initrd"][..]), ("-machine", &["machine"]), ("-m", &["memory", "m"])] {
        if let Some(value) = first(args, keys) {
            line += &format!(" {option} {}", quoted(value));
        }
    }
    line += match serial {
        Some(_) => " -monitor stdio -display none -nographic",
        None => " -serial stdio -display none -nographic",
    };
    if let Some(serial) = serial {
        line += &format!(" -serial file:{}", quoted(serial));
    }
    if is_set(args, &["gdb"]) {
        line += " -s -S";
    }
    if let Some(extra) = first(args, &["extra_args", "extraArgs"]) {
        // Several arguments, with quotes of their own.
        only_arguments("extra_args", extra)?;
        line += &format!(" {extra}");
    }
    Ok(line)
}

/// What the output says of a crash of the guest, and what the monitor answered, before the output.
fn explained(output: ContextItem) -> ContextItem {
    let oops = parse_oops(&output.content).map(|oops| format_oops(&oops));
    let monitor = parse_qemu_monitor(&output.content).map(|monitor| format_qemu_monitor(&monitor));
    let content = oops.into_iter().chain(monitor).chain([output.content]).collect::<Vec<_>>().join("\n\n");
    ContextItem { name: "QEMU".into(), content, ..output }
}

#[cfg(test)]
mod tests;
