// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Runs the commands of the settings: verification and setup (`nodeCommandRunner` of `ports.ts`).

use crate::ports::{CommandRun, CommandRunner};
use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use knox_shell::process::{self, Signal, Utf8Decoder};
use knox_types::CancellationToken;
use knox_util::js;
use parking_lot::Mutex;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::time::{sleep, timeout};

/// How much of the output is kept, in UTF-16 units. Older text goes, and is never a reason to fail the command.
const KEEP: usize = 256 * 1024;
/// How long to wait for the end of a command that was killed. A program that has left its group may hold the pipes open.
const AFTER_KILL: Duration = Duration::from_secs(2);

/// What a program prints, which runs without a shell, input or a prompt for a password. `name` is for the errors: they have what the program
/// says.
pub(crate) async fn output_of(mut command: Command, name: &str, limit: Duration) -> Result<Vec<u8>> {
    command.env("GIT_TERMINAL_PROMPT", "0").env("LANGUAGE", "en").env("PATH", process::job_path());
    let output = match timeout(limit, process::output(command)).await {
        Err(_) => bail!("{name} took longer than {} s", limit.as_secs()),
        Ok(output) => output.with_context(|| format!("{name} does not start"))?,
    };
    if output.status.success() {
        return Ok(output.stdout);
    }
    let said = [output.stderr, output.stdout].map(|text| js::trim(&String::from_utf8_lossy(&text)).to_string());
    match said.into_iter().find(|text| !text.is_empty()) {
        Some(said) => Err(anyhow!(said)),
        None => bail!("{name} failed ({})", output.status),
    }
}

/// Runs a command in the shell, in a process group of its own, so that the end of the time or of the run also stops what it started.
#[derive(Clone, Default)]
pub struct ShellRunner {
    /// Ends the run of the Department.
    pub stop: CancellationToken,
}

/// Kills the group when the command is dropped before its end.
struct Group(Option<u32>);

impl Group {
    fn kill(&mut self) {
        if let Some(leader) = self.0.take() {
            process::kill_tree(leader, Signal::Kill);
        }
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.kill();
    }
}

async fn collect(pipe: Option<impl AsyncRead + Unpin>, output: Arc<Mutex<String>>) {
    let Some(mut pipe) = pipe else { return };
    let (mut buffer, mut decoder) = (vec![0; 16 * 1024], Utf8Decoder::default());
    while let Ok(count @ 1..) = pipe.read(&mut buffer).await {
        let text = decoder.push(&buffer[..count]);
        let mut output = output.lock();
        output.push_str(&text);
        if output.len() > KEEP * 2 && js::len(&output) > KEEP * 2 {
            *output = js::slice(&output, -(KEEP as isize), None).into();
        }
    }
    output.lock().push_str(&decoder.finish());
}

/// The name of the signal that ended a program.
fn signal_of(status: ExitStatus) -> Option<String> {
    #[cfg(unix)]
    {
        let signal = std::os::unix::process::ExitStatusExt::signal(&status)?;
        let name = match signal {
            1 => "SIGHUP",
            2 => "SIGINT",
            3 => "SIGQUIT",
            4 => "SIGILL",
            5 => "SIGTRAP",
            6 => "SIGABRT",
            7 | 10 => "SIGBUS",
            8 => "SIGFPE",
            9 => "SIGKILL",
            11 => "SIGSEGV",
            13 => "SIGPIPE",
            15 => "SIGTERM",
            _ => return Some(format!("signal {signal}")),
        };
        Some(name.into())
    }
    #[cfg(not(unix))]
    {
        let _ = status;
        None
    }
}

#[async_trait]
impl CommandRunner for ShellRunner {
    async fn run(&self, command: &str, cwd: &Path, limit: Duration) -> CommandRun {
        let failed = |output: String, reason: String| CommandRun { exit_code: None, output, reason: Some(reason) };
        if self.is_stopped() {
            return failed(String::new(), "stopped".into());
        }
        let mut shell = process::shell_command(command);
        shell.env("PATH", process::job_path());
        shell.current_dir(cwd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = match shell.spawn() {
            Ok(child) => child,
            Err(error) => return failed(String::new(), error.to_string()),
        };
        let mut group = Group(child.id());
        let output = Arc::new(Mutex::new(String::new()));
        let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
        let mut work = Box::pin(async {
            // To the end of both: a program that goes on in the background is part of the command.
            tokio::join!(collect(stdout, Arc::clone(&output)), collect(stderr, Arc::clone(&output)));
            child.wait().await
        });
        let why = tokio::select! {
            status = &mut work => {
                // Nothing is left to kill, and the number may belong to another program soon.
                group.0 = None;
                let output = output.lock().clone();
                return match status {
                    Err(error) => failed(output, error.to_string()),
                    Ok(status) => match (status.code(), signal_of(status)) {
                        (Some(code), _) => CommandRun { exit_code: Some(code), output, reason: None },
                        // Somebody else ended it, or the memory was full: that says nothing about the change.
                        (None, Some(signal)) if signal == "SIGKILL" || signal == "SIGTERM" => failed(output, format!("killed ({signal})")),
                        // The tests crashed, and that is red.
                        (None, Some(signal)) => CommandRun { exit_code: Some(1), output: format!("{output}\ncrashed ({signal})"), reason: None },
                        (None, None) => failed(output, "it did not finish".into()),
                    },
                };
            }
            () = sleep(limit) => format!("timed out after {} s", limit.as_secs_f64().round()),
            () = self.stop.cancelled() => "stopped".into(),
        };
        group.kill();
        // For the last output, and so that the folder is free.
        let _ = timeout(AFTER_KILL, &mut work).await;
        let output = output.lock().clone();
        failed(output, why)
    }

    fn is_stopped(&self) -> bool {
        self.stop.is_cancelled()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_util::testing::TempDir;
    use std::fs;

    #[cfg(unix)]
    async fn run(command: &str, limit: Duration) -> CommandRun {
        ShellRunner::default().run(command, &std::env::temp_dir(), limit).await
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_exit_code_is_an_answer_and_a_kill_is_none() {
        const LIMIT: Duration = Duration::from_secs(20);
        let answer =
            |exit_code: Option<i32>, output: &str, reason: Option<&str>| CommandRun { exit_code, output: output.into(), reason: reason.map(str::to_string) };
        for (command, expected) in [
            ("printf out; exit 3", answer(Some(3), "out", None)),
            ("printf err >&2", answer(Some(0), "err", None)),
            ("kill -ABRT $$", answer(Some(1), "\ncrashed (SIGABRT)", None)),
            ("kill -KILL $$", answer(None, "", Some("killed (SIGKILL)"))),
            ("kill -TERM $$", answer(None, "", Some("killed (SIGTERM)"))),
            ("read x; echo \"$x.\"", answer(Some(0), ".\n", None)),
        ] {
            assert_eq!(run(command, LIMIT).await, expected, "{command}");
        }
        let nowhere = ShellRunner::default().run("true", Path::new("/no/such/folder"), LIMIT).await;
        assert!(nowhere.exit_code.is_none() && nowhere.reason.is_some());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_end_of_the_time_stops_what_the_command_started() {
        let dir = TempDir::new("org-runner");
        let command = "(sleep 1; touch late) & echo begun; sleep 30";
        let run = ShellRunner::default().run(command, dir.path(), Duration::from_millis(300)).await;
        assert_eq!((run.exit_code, run.output.as_str(), run.reason.as_deref()), (None, "begun\n", Some("timed out after 0 s")));
        let runner = ShellRunner::default();
        let stop = runner.stop.clone();
        let (stopped, ()) = tokio::join!(runner.run(command, dir.path(), Duration::from_secs(20)), async {
            sleep(Duration::from_millis(200)).await;
            stop.cancel();
        });
        assert_eq!(stopped.reason.as_deref(), Some("stopped"));
        assert_eq!(runner.run("touch late", dir.path(), Duration::from_secs(20)).await.reason.as_deref(), Some("stopped"));
        // One whose caller has gone.
        let _ = timeout(Duration::from_millis(200), ShellRunner::default().run(command, dir.path(), Duration::from_secs(20))).await;
        sleep(Duration::from_millis(1_300)).await;
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn commands_of_windows_answer_and_are_stopped() {
        let dir = TempDir::new("org-runner");
        let run = async |command: &str, ms: u64| {
            let run = ShellRunner::default().run(command, dir.path(), Duration::from_millis(ms)).await;
            (run.exit_code, run.output, run.reason)
        };
        assert_eq!(run("echo out& exit 3", 20_000).await, (Some(3), "out\r\n".into(), None));
        assert_eq!(run("echo err>&2", 20_000).await, (Some(0), "err\r\n".into(), None));
        let stopped = run("echo begun& ping -n 3 127.0.0.1 >nul & echo late> late", 1_000).await;
        assert_eq!(stopped, (None, "begun\r\n".into(), Some("timed out after 1 s".into())));
        sleep(Duration::from_millis(2_500)).await;
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn only_the_end_of_a_long_output_is_kept() {
        let run = run("yes 0123456789 | head -c 3000000; echo; echo the end", Duration::from_secs(30)).await;
        assert_eq!(run.exit_code, Some(0));
        assert!(run.output.ends_with("\nthe end\n") && (KEEP..=KEEP * 2).contains(&run.output.len()), "{}", run.output.len());
    }
}
