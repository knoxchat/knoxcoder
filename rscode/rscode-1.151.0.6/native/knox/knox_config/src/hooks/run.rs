// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Runs one hook in the shell.

use knox_shell::process::{Signal, kill_tree, shell_command};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

pub enum End {
    Exit {
        /// None = ended by a signal.
        code: Option<i32>,
        stdout: String,
        stderr: String,
    },
    Timeout,
    NotStarted(std::io::Error),
}

/// Kills what the hook started, unless it is done.
struct KillOnDrop(Option<u32>);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if let Some(leader) = self.0 {
            kill_tree(leader, Signal::Kill);
        }
    }
}

/// Runs `command` with `stdin` until it has ended and closed its output, or the time is over.
pub async fn run(command: &str, stdin: String, cwd: Option<&Path>, timeout: Duration) -> End {
    let mut shell = shell_command(command);
    if let Some(cwd) = cwd {
        shell.current_dir(cwd);
    }
    let mut child = match shell.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn() {
        Ok(child) => child,
        Err(error) => return End::NotStarted(error),
    };
    let mut tree = KillOnDrop(child.id());
    let (input, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let write = async {
        if let Some(mut input) = input {
            // A hook need not read it.
            let _ = input.write_all(stdin.as_bytes()).await;
        }
    };
    let end = async {
        let ((), stdout, stderr) = tokio::join!(write, read(stdout), read(stderr));
        (child.wait().await, stdout, stderr)
    };
    let Ok((status, stdout, stderr)) = tokio::time::timeout(timeout, end).await else { return End::Timeout };
    tree.0 = None;
    match status {
        Ok(status) => End::Exit { code: status.code(), stdout, stderr },
        Err(error) => End::NotStarted(error),
    }
}

async fn read(pipe: Option<impl AsyncRead + Unpin>) -> String {
    let mut bytes = Vec::new();
    if let Some(mut pipe) = pipe {
        // What came before an error counts.
        let _ = pipe.read_to_end(&mut bytes).await;
    }
    String::from_utf8_lossy(&bytes).into_owned()
}
