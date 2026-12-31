// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The terminal of a workspace as the model sees it (`shellSession.ts`): `cd` lasts from one command to the next though
//! each has a shell of its own, and every result has the same head of `Command:`, `Exit:`, `Cwd:` and so on.

use crate::build::shell_log::{JobOutputFilters, apply_job_output_filters, compact_shell_body, is_verbose_build_command};
use crate::jobs::JobSnapshot;
use knox_types::protocol::jobs::JobStatus;
use knox_util::{clock, js};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

/// Starts the line in which a wrapped command reports its exit code and folder.
pub const SHELL_META_MARKER: &str = "__KNOX_META__";

/// The current folder of each workspace.
#[derive(Default)]
pub struct ShellSessions(Mutex<HashMap<String, String>>);

impl ShellSessions {
    pub fn global() -> &'static Self {
        static SESSIONS: LazyLock<ShellSessions> = LazyLock::new(ShellSessions::default);
        &SESSIONS
    }

    fn folders(&self) -> MutexGuard<'_, HashMap<String, String>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The folder of a workspace; a new one starts in `default`.
    pub fn cwd(&self, workspace: &str, default: &str) -> String {
        self.folders().entry(workspace.to_string()).or_insert_with(|| default.to_string()).clone()
    }

    pub fn set_cwd(&self, workspace: &str, cwd: impl Into<String>) {
        self.folders().insert(workspace.to_string(), cwd.into());
    }

    pub fn reset(&self, workspace: &str) {
        self.folders().remove(workspace);
    }

    pub fn reset_all(&self) {
        self.folders().clear();
    }
}

/// The key of a workspace in [`ShellSessions`].
pub fn workspace_key(workspace_dirs: &[String]) -> &str {
    workspace_dirs.first().filter(|dir| !dir.is_empty()).map_or("default", String::as_str)
}

/// Runs `command` in `cwd` and reports on stderr where it ended, for [`parse_shell_meta`]. For a POSIX shell only.
pub fn wrap_posix_command(command: &str, cwd: &str) -> String {
    let cwd = cwd.replace('\'', r"'\''");
    format!(
        "cd '{cwd}' || exit 1\n{command}\n__knox_status=$?\nprintf '\\n{SHELL_META_MARKER}\\t%d\\t%s\\n' \"$__knox_status\" \"$(pwd)\" >&2\nexit $__knox_status"
    )
}

/// What a wrapped command reported.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShellMeta {
    /// None: it ended before it could report, as `exit 1` does.
    pub exit_code: Option<i32>,
    pub cwd: Option<String>,
    /// The other lines.
    pub stderr: String,
}

pub fn parse_shell_meta(stderr: &str) -> ShellMeta {
    let mut meta = ShellMeta::default();
    let mut kept = Vec::new();
    for line in stderr.split('\n') {
        if !line.starts_with(SHELL_META_MARKER) {
            kept.push(line);
            continue;
        }
        let mut parts = line.split('\t').skip(1);
        meta.exit_code = parts.next().and_then(|code| js::trim(code).parse().ok()).or(meta.exit_code);
        meta.cwd = parts.next().filter(|cwd| !cwd.is_empty()).map(|cwd| js::trim(cwd).to_string()).or(meta.cwd);
    }
    meta.stderr = kept.join("\n").trim_end_matches('\n').to_string();
    meta
}

/// What the model reads of a command.
#[derive(Clone, Debug)]
pub struct TerminalResult {
    pub job: JobSnapshot,
    /// From this byte of the output on the model can read more.
    pub next_byte: Option<u64>,
    pub filters: JobOutputFilters,
    /// A part of the log, shown in place of the two streams (HL-13, HL-15).
    pub body: Option<String>,
    /// It is an interactive session, and the hint names the tools for that.
    pub pty: bool,
}

impl TerminalResult {
    pub fn new(job: JobSnapshot) -> Self {
        Self { job, next_byte: None, filters: JobOutputFilters::default(), body: None, pty: false }
    }

    pub fn format(&self) -> String {
        let job = &self.job;
        let running = job.status == JobStatus::Running;
        let status = match job.status {
            JobStatus::Running => "running",
            JobStatus::Killed => "killed",
            _ => "exited",
        };
        let compact = self.body.is_none() && (job.truncated || is_verbose_build_command(&job.command));
        let log_path = job.log_path.as_ref().map(|path| path.to_string_lossy());
        let or_empty = |text: String| if text.is_empty() { "(empty)".to_string() } else { text };

        let mut lines = vec![format!("Command: {}", job.command), format!("Status: {status}")];
        if !job.id.is_empty() {
            lines.push(format!("Job: {}", job.id));
        }
        if self.pty {
            lines.push(format!("TTY: {}", if job.pty_native { "native" } else { "pipe" }));
        }
        if !running {
            lines.push(format!("Exit: {}", job.exit_code.unwrap_or(1)));
        }
        lines.push(format!("Duration: {}ms", job.ended_at.unwrap_or_else(clock::now_ms) - job.started_at));
        lines.push(format!("Cwd: {}", job.cwd));
        lines.extend(self.next_byte.map(|next| format!("Next byte: {next}")));
        if !compact {
            lines.extend(log_path.as_ref().map(|path| format!("Full log: {path}")));
        }
        if let Some(body) = &self.body {
            lines.extend(["--- output ---".into(), or_empty(apply_job_output_filters(body, &self.filters))]);
        } else if compact {
            lines.push(compact_shell_body(&job.stdout, &job.stderr, log_path.as_deref()));
        } else {
            lines.extend(["--- stdout ---".into(), or_empty(apply_job_output_filters(&job.stdout, &self.filters))]);
            let stderr = if job.stderr.is_empty() { String::new() } else { apply_job_output_filters(&job.stderr, &self.filters) };
            if !stderr.is_empty() {
                lines.extend(["--- stderr ---".into(), stderr]);
            }
        }
        if running && !job.id.is_empty() {
            let id = &job.id;
            lines.push(if self.pty {
                format!(
                    "---\nStill running. Use builtin_pty_read with job_id \"{id}\" (timeout is per-read). builtin_pty_send writes stdin; send \\x03 for Ctrl-C."
                )
            } else {
                format!("---\nStill running. Use builtin_await_shell with job_id \"{id}\" to poll or wait. Pass kill: true to stop it.")
            });
        }
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(command: &str, status: JobStatus, exit_code: Option<i32>) -> JobSnapshot {
        JobSnapshot {
            id: "sh_1_abc".into(),
            command: command.into(),
            cwd: "/tmp/ws".into(),
            started_at: 1_000,
            ended_at: Some(1_012),
            stdout: "hi\n".into(),
            stderr: "".into(),
            exit_code,
            status,
            truncated: false,
            log_path: None,
            output_bytes: 3,
            stdin: false,
            pty_native: false,
        }
    }

    #[test]
    fn the_folder_lasts_per_workspace() {
        let sessions = ShellSessions::default();
        assert_eq!(sessions.cwd("ws", "/tmp/a"), "/tmp/a");
        sessions.set_cwd("ws", "/tmp/b");
        assert_eq!((sessions.cwd("ws", "/tmp/a"), sessions.cwd("other", "/tmp/c")), ("/tmp/b".into(), "/tmp/c".into()));
        sessions.reset("ws");
        assert_eq!((sessions.cwd("ws", "/tmp/a"), sessions.cwd("other", "/tmp/d")), ("/tmp/a".into(), "/tmp/c".into()));
        sessions.reset_all();
        assert_eq!(sessions.cwd("other", "/tmp/d"), "/tmp/d");
        assert_eq!((workspace_key(&["/a".into(), "/b".into()]), workspace_key(&[])), ("/a", "default"));
    }

    #[test]
    fn the_report_is_taken_out_of_stderr() {
        let meta = parse_shell_meta("warn\n\n__KNOX_META__\t3\t/tmp/my proj\n");
        assert_eq!(meta, ShellMeta { exit_code: Some(3), cwd: Some("/tmp/my proj".into()), stderr: "warn".into() });
        assert_eq!(parse_shell_meta("a\n__KNOX_META__"), ShellMeta { stderr: "a".into(), ..ShellMeta::default() });
        assert_eq!(parse_shell_meta(""), ShellMeta::default());
    }

    #[test]
    fn a_wrapped_command_starts_in_its_folder() {
        let wrapped = wrap_posix_command("echo hi", "/tmp/it's");
        assert!(wrapped.starts_with("cd '/tmp/it'\\''s' || exit 1\necho hi\n") && wrapped.contains("printf '\\n__KNOX_META__\\t%d\\t%s\\n'"), "{wrapped}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_wrapped_command_reports_its_exit_code_and_folder() {
        let dir = knox_util::testing::TempDir::new("shell-session");
        std::fs::create_dir_all(dir.path().join("it's/sub")).unwrap();
        let cwd = knox_util::paths::real(dir.path()).unwrap().join("it's");
        let run = async |command: &str| {
            let wrapped = wrap_posix_command(command, &cwd.to_string_lossy());
            let output = crate::process::shell_command(&wrapped).output().await.unwrap();
            (output.status.code(), parse_shell_meta(&String::from_utf8(output.stderr).unwrap()))
        };
        let (exit_code, meta) = run("cd sub; echo oops >&2; (exit 7)").await;
        let sub = cwd.join("sub").to_string_lossy().into_owned();
        assert_eq!((exit_code, meta), (Some(7), ShellMeta { exit_code: Some(7), cwd: Some(sub), stderr: "oops".into() }));
        assert_eq!(run("exit 4").await, (Some(4), ShellMeta::default()));
    }

    #[test]
    fn a_result_has_a_head_and_both_streams() {
        let mut result = TerminalResult::new(job("echo hi", JobStatus::Exited, Some(0)));
        assert_eq!(result.format(), "Command: echo hi\nStatus: exited\nJob: sh_1_abc\nExit: 0\nDuration: 12ms\nCwd: /tmp/ws\n--- stdout ---\nhi\n");
        result.job = JobSnapshot { stdout: "".into(), stderr: "no\n".into(), log_path: Some("/logs/x.log".into()), ..job("false", JobStatus::Killed, None) };
        result.next_byte = Some(3);
        let text = "Command: false\nStatus: killed\nJob: sh_1_abc\nExit: 1\nDuration: 12ms\nCwd: /tmp/ws\nNext byte: 3\nFull log: /logs/x.log\n--- stdout ---\n(empty)\n--- stderr ---\nno\n";
        assert_eq!(result.format(), text);
    }

    #[test]
    fn a_running_job_says_how_to_go_on() {
        let mut result = TerminalResult::new(job("npm test", JobStatus::Running, None));
        let text = result.format();
        assert!(text.contains("Status: running\nJob: sh_1_abc\nDuration") && text.contains("builtin_await_shell with job_id \"sh_1_abc\""), "{text}");
        result.pty = true;
        result.body = Some(String::new());
        let text = result.format();
        assert!(text.contains("TTY: pipe") && text.contains("--- output ---\n(empty)\n---\nStill running. Use builtin_pty_read"), "{text}");
    }

    #[test]
    fn a_build_becomes_its_errors_and_a_tail() {
        let spam: String = (0..120).map(|file| format!("  CC  f{file}.o\n")).collect();
        let mut result = TerminalResult::new(JobSnapshot {
            stdout: format!("{spam}mm/foo.c:10:1: error: boom\n").into(),
            stderr: "make: *** [mm/foo] Error 1\n".into(),
            log_path: Some("/tmp/.knoxcoder/jobs/sh_make.log".into()),
            ..job("make -j8", JobStatus::Exited, Some(2))
        });
        let text = result.format();
        assert!(text.contains("mm/foo.c:10:1") && !text.contains("  CC  f0.o") && js::len(&text) < 4_000);
        assert_eq!(text.matches("Full log: /tmp/.knoxcoder/jobs/sh_make.log").count(), 1);
        // The part that the model asked for is not made shorter.
        result.body = Some(spam);
        result.filters.grep = Some("f1?0\\.o".into());
        assert!(result.format().ends_with("Full log: /tmp/.knoxcoder/jobs/sh_make.log\n--- output ---\n  CC  f0.o\n  CC  f10.o"));
    }
}
