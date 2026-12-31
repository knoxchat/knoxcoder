// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_run_terminal_command` (`implementations/runTerminalCommand.ts`), and the way for other tools to run a command as it does.

use crate::context::ToolContext;
use crate::folders::{Folders, display};
use crate::rust_defaults::rewrite_cargo_new;
use crate::rust_project::{self, NewCrate};
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Effect, Spec, text};
use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use knox_config::permissions::turn_writes;
use knox_config::policy::{self, PolicyInput};
use knox_config::tool_names;
use knox_shell::jobs::{JobSnapshot, ShellJobs, StartJob, WaitOptions, parse_block_until_ms, resolve_terminal_wait_ms};
use knox_shell::process::shell_operator;
use knox_shell::session::{SHELL_META_MARKER, ShellSessions, TerminalResult, parse_shell_meta, wrap_posix_command};
use knox_types::protocol::jobs::JobStatus;
use knox_types::{ContextItem, TerminalOptions, ToolCallError, Unsupported};
use knox_util::i18n::t_with;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

pub struct RunTerminalCommand;

#[async_trait]
impl BuiltinTool for RunTerminalCommand {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::RUN_TERMINAL_COMMAND,
            titles: ["runTerminalCommand", "wouldLikeToRunCommand", "isRunningCommand", "hasRunCommand"],
            readonly: false,
            group: BUILT_IN_GROUP,
            description: "Run a terminal command. The workspace shell remembers cwd across calls (cd persists). Prefer builtin_edit_file / builtin_write_file / builtin_apply_patch for file edits — do not write files with cat/echo/heredoc. Do not perform operations that require administrator permissions. Return the command's full output — do not pipe to grep/head to filter errors (grep exits 1 when there are no matches and looks like a failed job). make/ninja/gcc/qemu/cargo check|build|test|clippy logs are compacted to parsed errors + last 80 lines; the full log path is in the result. make/ninja/cmake --build/meson compile/./configure/qemu-system-*/cargo check|build|test|clippy|nextest|bench|doc|miri start in the background immediately — poll with builtin_await_shell (default wait 10 min per call). Do not background cargo metadata, cargo tree, or cargo fmt --check. Other long tests/servers: set background=true, or wait — after ~30s the command is backgrounded and you get a job_id. Interactive programs (QEMU monitor, gdb, menuconfig): use builtin_pty_start / builtin_pty_send / builtin_pty_read.".into(),
            parameters: json!({
                "type": "object",
                "required": ["command"],
                "properties": {
                    "command": {"type": "string", "description": "The command to run in the persistent workspace shell."},
                    "working_directory": {
                        "type": "string",
                        "description": "Optional cwd for this command (absolute or workspace-relative). Updates the session cwd.",
                    },
                    "background": {
                        "type": "boolean",
                        "description": "If true, start the command and return a job_id immediately (servers, watchers, long tests).",
                    },
                    "block_until_ms": {
                        "type": "number",
                        "description": "Wait this many ms for the command to exit before backgrounding (default 30000). 0 waits until the hard cap (~110s) then backgrounds.",
                    },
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
        // It goes to the background before this.
        Some(Duration::from_secs(120))
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let given = |key: &str| args.get(key).filter(|value| !value.is_null());
        // Not trimmed: a here document may end with an empty line.
        let command = text(&args, "command").and_then(|_| args.get("command")?.as_str());
        let command = rewrite_cargo_new(command.ok_or_else(|| anyhow!(t_with("missingRequiredParam", &[("param", &"command")])))?);
        let background = given("background").or_else(|| given("run_in_background"));
        let wait = given("block_until_ms").or_else(|| given("timeout_ms")).or_else(|| given("timeout"));
        let is_background = background.is_some_and(is_true);
        let wait_ms = resolve_terminal_wait_ms(&command, is_background, background.is_some() || wait.is_some(), parse_block_until_ms(wait));
        let label = Label { tool: tool_names::RUN_TERMINAL_COMMAND, item: "Terminal" };
        let run = Run { command: &command, folder: text(&args, "working_directory"), wait_ms, is_background, label };
        Ok(run.start(cx).await?.items)
    }
}

/// Models also send a flag as a text or a number.
fn is_true(value: &Value) -> bool {
    match value {
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64() == Some(1.0),
        Value::String(text) => matches!(text.trim().to_lowercase().as_str(), "true" | "1" | "yes"),
        _ => false,
    }
}

/// The workspace is on this machine. On another one a command goes to the terminal of the editor, and nobody sees its output.
pub(crate) async fn is_local(cx: &ToolContext) -> Result<bool> {
    Ok(matches!(cx.ide.ide_info().await?.remote_name.as_str(), "local" | ""))
}

/// Whose command it is.
#[derive(Clone, Copy)]
pub(crate) struct Label {
    pub tool: &'static str,
    /// The name of its items.
    pub item: &'static str,
}

pub(crate) fn cancelled(label: Label) -> ToolCallError {
    ToolCallError::cancelled(label.tool, "Terminal command cancelled")
}

/// Refuses text for arguments that would start another command. 2.x let it through.
pub(crate) fn only_arguments(name: &str, arguments: &str) -> Result<()> {
    match shell_operator(arguments) {
        Some(operator) => bail!("{name} takes arguments only, and {operator:?} in it is more than that. Pass the whole command line as command instead."),
        None => Ok(()),
    }
}

/// The policy for a command line that a tool made of its arguments, which nobody has checked. The scope of a Department seat was asked
/// about the tool itself: a seat may build though it has no terminal.
pub(crate) async fn check_policy(command: &str, folder: Option<&str>, cx: &ToolContext) -> Result<()> {
    let dirs = match &cx.options.workspace_dirs {
        Some(dirs) => dirs.clone(),
        None => cx.ide.workspace_dirs().await?,
    };
    let mut args = json!({ "command": command });
    if let Some(folder) = folder {
        args["working_directory"] = folder.into();
    }
    Ok(policy::assert_allowed(&PolicyInput {
        tool_name: tool_names::RUN_TERMINAL_COMMAND,
        args: Some(&args),
        policy: cx.options.policy.as_ref(),
        workspace_dirs: &dirs,
        recent_writes: &turn_writes::recent(cx.soul.session_id.as_deref()),
        ..PolicyInput::default()
    })?)
}

/// A command for the terminal of the workspace.
pub(crate) struct Run<'a> {
    pub command: &'a str,
    /// Where it runs, as an argument names it; `None`: where the last command ended.
    pub folder: Option<&'a str>,
    /// After this it goes on in the background; 0: at once.
    pub wait_ms: u64,
    /// It was started for the background, so the end of the turn does not stop it.
    pub is_background: bool,
    pub label: Label,
}

pub(crate) struct Outcome {
    /// The output first, then notes.
    pub items: Vec<ContextItem>,
    pub is_running: bool,
}

impl Outcome {
    /// Everything the model reads, which is what verdicts are made from.
    pub fn log(&self) -> String {
        self.items.iter().map(|item| item.content.as_str()).collect::<Vec<_>>().join("\n")
    }
}

/// The shell of a job reports where it ended, which cmd cannot.
const WRAPS: bool = !cfg!(windows);

/// A job of a terminal as the user sees it: without the line that reports the folder. 2.x showed that line to a model that waited for a
/// job with `builtin_await_shell`.
pub(crate) fn view(mut job: JobSnapshot) -> JobSnapshot {
    if WRAPS && job.stderr.contains(SHELL_META_MARKER) {
        let meta = parse_shell_meta(&job.stderr);
        job.exit_code = meta.exit_code.or(job.exit_code);
        job.cwd = meta.cwd.unwrap_or(job.cwd);
        job.stderr = meta.stderr.into();
    }
    job
}

pub(crate) fn item(name: &str, result: &TerminalResult) -> ContextItem {
    let job = &result.job;
    let description = if job.status == JobStatus::Running {
        format!("Terminal command running ({})", job.id)
    } else {
        format!("Terminal command exited {}", job.exit_code.unwrap_or(1))
    };
    ContextItem::new(name, description, result.format())
}

/// `shellQuote`: one argument of a command line, which has quotes also when it does not need them.
pub(crate) fn quoted(value: &str) -> String {
    if cfg!(windows) { format!("\"{}\"", value.replace('"', "\\\"")) } else { format!("'{}'", value.replace('\'', r"'\''")) }
}

/// What the model reads when the command did not start.
fn refusal(command: &str, reason: &str) -> String {
    let job = JobSnapshot {
        id: String::new(),
        command: command.into(),
        cwd: String::new(),
        started_at: 0,
        ended_at: Some(0),
        stdout: "".into(),
        stderr: format!("Error: {reason}").into(),
        exit_code: Some(1),
        status: JobStatus::Exited,
        truncated: false,
        log_path: None,
        output_bytes: 0,
        stdin: false,
        pty_native: false,
    };
    TerminalResult::new(job).format()
}

impl Run<'_> {
    pub async fn start(&self, cx: &ToolContext) -> Result<Outcome> {
        if cx.cancel.is_cancelled() {
            return Err(cancelled(self.label).into());
        }
        let text = if !is_local(cx).await? {
            match cx.ide.run_command(self.command, TerminalOptions::default()).await {
                Err(error) if error.is::<Unsupported>() => bail!("Terminal runCommand is unavailable on this host."),
                sent => sent?,
            }
            "[Terminal output unavailable! This is only available in local development environments and not in SSH environments.]".into()
        } else {
            match self.run(cx).await {
                Err(error) if error.downcast_ref::<ToolCallError>().is_none() => refusal(self.command, &error.to_string()),
                result => return result,
            }
        };
        Ok(Outcome { items: vec![ContextItem::new(self.label.item, "Terminal command output", text)], is_running: false })
    }

    async fn run(&self, cx: &ToolContext) -> Result<Outcome> {
        let Self { command, label, .. } = *self;
        let (jobs, sessions) = (ShellJobs::global(), ShellSessions::global());
        let folders = Folders::of(&*cx.ide).await?;
        let (key, root) = (folders.key().to_string(), folders.root());
        let cwd = match self.folder {
            Some(folder) => folders.resolve(folder),
            None => sessions.cwd(&key, &display(root)),
        };
        if !folders.holds(&cwd) {
            bail!("Terminal cwd must stay inside the workspace (got \"{cwd}\").");
        }
        sessions.set_cwd(&key, &*cwd);

        // Before the command, which may be `cargo build && git add -A`.
        let new_crate = NewCrate::plan(command, Path::new(&cwd), root);
        let runs_cargo = rust_project::runs_cargo(command);
        if runs_cargo {
            rust_project::ignore_target([Path::new(&cwd)], root);
        }

        let (line, folder) = if WRAPS { (wrap_posix_command(command, &cwd), display(root)) } else { (command.into(), cwd.clone()) };
        let show = cx.on_partial_output.as_ref().map(|show| {
            let (show, cwd) = (Arc::clone(show), cwd.clone());
            let show = move |job: &JobSnapshot| {
                let job = view(JobSnapshot { cwd: cwd.clone(), ..job.clone() });
                show(vec![item(label.item, &TerminalResult::new(job))]);
            };
            Box::new(show) as Box<dyn FnMut(&JobSnapshot) + Send>
        });
        // A job that was killed says nothing, and the terminal may be elsewhere by then.
        let ended = move |job: &JobSnapshot| {
            if let Some(cwd) = parse_shell_meta(&job.stderr).cwd {
                sessions.set_cwd(&key, cwd);
            }
        };
        let id =
            jobs.start(StartJob { display_command: Some(command.into()), on_output: show, on_complete: Some(Box::new(ended)), ..StartJob::new(line, folder) });
        let wait = WaitOptions {
            // The check after an edit has to see the end of the build.
            timeout_ms: (cx.options.has_time_limit || self.is_background).then_some(self.wait_ms),
            cancel: cx.cancel.clone(),
            kill_on_cancel: !self.is_background,
            tool_name: Some(label.tool.into()),
        };
        let job = jobs.wait(&id, wait).await?;
        let job = view(JobSnapshot { cwd: cwd.clone(), ..job });
        let is_running = job.status == JobStatus::Running;
        let ended_in = job.cwd.clone();
        let is_done = !is_running && job.exit_code == Some(0);
        let mut items = vec![item(label.item, &TerminalResult::new(job))];
        if let Some(pins) = new_crate.as_ref().filter(|_| is_done).and_then(NewCrate::pin) {
            items.push(ContextItem::new("Rust new crate", "pinned rust-version / toolchain", pins));
        }
        if runs_cargo {
            // Again: `cargo new` has made the crate only now, and `cd x && cargo build` may have led into one.
            let folders = [Some(Path::new(&cwd)), Some(Path::new(&ended_in)), new_crate.as_ref().map(|new| &*new.dir)];
            if let Some(note) = rust_project::ignore_target(folders.into_iter().flatten(), root) {
                items.push(ContextItem::new("Rust target ignore", "target/ added to .gitignore", note));
            }
        }
        Ok(Outcome { items, is_running })
    }
}

#[cfg(test)]
mod tests;
