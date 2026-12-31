// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Starts the process of a job, on pipes or in a pseudo terminal, and turns what it does into [`Event`]s.

use crate::process::{job_path, shell, shell_command};
use anyhow::{Context, Result, ensure};
use knox_util::log::Logger;
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use std::ffi::OsStr;
use std::io::{ErrorKind, Read, Write};
use std::path::Path;
use std::process::Stdio;
use std::{env, thread};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

const LOG: Logger = Logger("shell");
const CHUNK: usize = 64 * 1024;
/// Chunks read ahead of the job; after that the process waits, as it does for any slow reader.
const QUEUE: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stream {
    Stdout,
    Stderr,
}

pub(super) enum Event {
    Output(Stream, Vec<u8>),
    /// The process ended; without a code when a signal ended it.
    Exited(Option<i32>),
}

pub(super) struct Spawned {
    pub pid: u32,
    /// Closes when the process has ended and nobody has its output open any more (Node's `close`).
    pub events: mpsc::Receiver<Event>,
    /// Keys and text for the process. Dropping it closes a pipe; a terminal needs `^D`.
    pub input: Option<mpsc::UnboundedSender<Vec<u8>>>,
}

/// Runs `command` on pipes. The error is Node's message.
pub(super) fn piped(command: &str, cwd: &str, stdin: bool) -> Result<Spawned, String> {
    let mut process = shell_command(command);
    process.current_dir(cwd).env("PATH", job_path());
    process.stdin(if stdin { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = process.spawn().map_err(|error| {
        let reason = match error.kind() {
            ErrorKind::NotFound => "ENOENT".to_string(),
            // The working folder does not exist.
            ErrorKind::NotADirectory if cfg!(windows) => "ENOENT".to_string(),
            ErrorKind::PermissionDenied => "EACCES".to_string(),
            ErrorKind::NotADirectory => "ENOTDIR".to_string(),
            _ => error.to_string(),
        };
        format!("spawn {} {reason}", shell().to_string_lossy())
    })?;
    let pid = child.id().unwrap_or_default();
    let (sender, events) = mpsc::channel(QUEUE);
    if let Some(stdout) = child.stdout.take() {
        tokio::spawn(forward(stdout, Stream::Stdout, sender.clone()));
    }
    if let Some(stderr) = child.stderr.take() {
        tokio::spawn(forward(stderr, Stream::Stderr, sender.clone()));
    }
    let input = child.stdin.take().map(|mut stdin| {
        let (input, mut writes) = mpsc::unbounded_channel::<Vec<u8>>();
        tokio::spawn(async move {
            while let Some(bytes) = writes.recv().await {
                if stdin.write_all(&bytes).await.is_err() {
                    // The process closed its input; later writes report that.
                    return;
                }
            }
        });
        input
    });
    tokio::spawn(async move {
        let code = child.wait().await.ok().and_then(|status| status.code());
        // Nobody listens any more: the job is over.
        let _ = sender.send(Event::Exited(code)).await;
    });
    Ok(Spawned { pid, events, input })
}

async fn forward(mut pipe: impl AsyncRead + Unpin, stream: Stream, events: mpsc::Sender<Event>) {
    let mut buffer = vec![0; CHUNK];
    loop {
        let read = tokio::select! {
            read = pipe.read(&mut buffer) => read,
            // A process outside the group may keep the pipe open for ever.
            () = events.closed() => return,
        };
        match read {
            Ok(0) => return,
            Ok(length) => {
                if events.send(Event::Output(stream, buffer[..length].to_vec())).await.is_err() {
                    return;
                }
            }
            Err(error) => return LOG.warn(format!("reading a job failed: {error}")),
        }
    }
}

/// Runs `command` in a pseudo terminal of 80 by 24, in a login shell (`nativePty.ts`).
pub(super) fn in_pty(command: &str, cwd: &str) -> Result<Spawned> {
    // `portable-pty` would silently run it in the home folder.
    ensure!(Path::new(cwd).is_dir(), "{cwd} is not a folder");
    let pair = native_pty_system().openpty(PtySize { rows: 24, cols: 80, pixel_width: 0, pixel_height: 0 })?;
    #[cfg(unix)]
    if let Some(terminal) = pair.master.tty_name() {
        erase_whole_characters(&terminal).context("cannot set up the terminal")?;
    }
    let mut shell = pty_command(command);
    shell.env("PATH", job_path());
    shell.env("TERM", "xterm-256color");
    // The shell then shows the path as given, not the one its links lead to.
    shell.env("PWD", cwd);
    shell.cwd(cwd);

    let mut reader = pair.master.try_clone_reader()?;
    let mut writer = pair.master.take_writer()?;
    let mut child = pair.slave.spawn_command(shell)?;
    drop(pair.slave);
    let master = pair.master;
    let pid = child.process_id().context("the process has no id")?;
    let (sender, events) = mpsc::channel(QUEUE);
    let output = sender.clone();
    let (input, mut writes) = mpsc::unbounded_channel::<Vec<u8>>();

    // Threads, because reads and writes of a terminal block. Each ends with the job: reading and writing fail when the
    // process is gone, and `events` or `input` is closed.
    let start = |name: &str, work: Box<dyn FnOnce() + Send>| thread::Builder::new().name(name.into()).spawn(work);
    let started = start(
        "pty-read",
        Box::new(move || {
            let mut buffer = vec![0; CHUNK];
            let mut beginning = cfg!(windows).then(Vec::new);
            let mut is_heard = true;
            let send = |bytes: Vec<u8>| bytes.is_empty() || output.blocking_send(Event::Output(Stream::Stdout, bytes)).is_ok();
            loop {
                match reader.read(&mut buffer) {
                    Err(error) if error.kind() == ErrorKind::Interrupted => {}
                    Ok(0) | Err(_) => {
                        send(without_question(&beginning.unwrap_or_default()));
                        return;
                    }
                    Ok(length) if is_heard => {
                        is_heard = send(if cfg!(windows) { console_output(&mut beginning, &buffer[..length]) } else { buffer[..length].to_vec() });
                    }
                    // A pseudo console of Windows does not close before somebody has read all of it.
                    Ok(_) if cfg!(windows) => {}
                    Ok(_) => return,
                }
            }
        }),
    )
    .and_then(|_| {
        start(
            "pty-write",
            Box::new(move || {
                // The pseudo console asks where the cursor is and shows nothing before it knows.
                if cfg!(windows) && writer.write_all(b"\x1b[1;1R").is_err() {
                    return;
                }
                while let Some(bytes) = writes.blocking_recv() {
                    if writer.write_all(&bytes).and_then(|()| writer.flush()).is_err() {
                        return;
                    }
                }
            }),
        )
    })
    .and_then(|_| {
        start(
            "pty-wait",
            Box::new(move || {
                let code = child.wait().ok().map(|status| status.exit_code().cast_signed());
                // On Windows the output ends when the console closes, not when the process does.
                drop(master);
                let _ = sender.blocking_send(Event::Exited(code));
            }),
        )
    });
    if let Err(error) = started {
        crate::process::kill_tree(pid, crate::process::Signal::Kill);
        return Err(error).context("no thread for the terminal");
    }
    Ok(Spawned { pid, events, input: Some(input) })
}

/// What a pseudo console of Windows said, for whoever waits for output of the program. It begins with sequences of its own (modes, the
/// title, the cursor): `beginning` holds them back until there is text, and is `None` from then on.
fn console_output(beginning: &mut Option<Vec<u8>>, output: &[u8]) -> Vec<u8> {
    let Some(mut held) = beginning.take() else { return without_question(output) };
    held.extend_from_slice(output);
    if has_text(&held) || held.len() > CHUNK {
        return without_question(&held);
    }
    *beginning = Some(held);
    Vec::new()
}

/// Whether anything in `output` can be read. A sequence that is not complete yet cannot.
fn has_text(output: &[u8]) -> bool {
    let mut bytes = output.iter().copied();
    while let Some(byte) = bytes.next() {
        match byte {
            b'\x1b' => match bytes.next() {
                Some(b'[') => while bytes.next().is_some_and(|byte| !(0x40..=0x7e).contains(&byte)) {},
                // The title ends with BEL or `ESC \`.
                Some(b']') => {
                    if bytes.find(|byte| [0x07, 0x1b].contains(byte)) == Some(0x1b) {
                        bytes.next();
                    }
                }
                _ => {}
            },
            byte if byte > b' ' && byte != 0x7f => return true,
            _ => {}
        }
    }
    false
}

/// Output of a pseudo console without its own question where the cursor is, which is not output of the program.
fn without_question(output: &[u8]) -> Vec<u8> {
    const QUESTION: &[u8] = b"\x1b[6n";
    let mut rest = output;
    let mut kept = Vec::with_capacity(output.len());
    while let Some(at) = rest.windows(QUESTION.len()).position(|bytes| bytes == QUESTION) {
        kept.extend_from_slice(&rest[..at]);
        rest = &rest[at + QUESTION.len()..];
    }
    kept.extend_from_slice(rest);
    kept
}

/// `program` with the environment of this process: the builder would add what the registry of Windows has.
fn with_environment(program: impl AsRef<OsStr>) -> CommandBuilder {
    let mut builder = CommandBuilder::new(program);
    builder.env_clear();
    for (name, value) in env::vars_os() {
        builder.env(name, value);
    }
    builder
}

#[cfg(unix)]
fn pty_command(command: &str) -> CommandBuilder {
    let shell = env::var_os("SHELL").filter(|shell| !shell.is_empty()).unwrap_or_else(|| "/bin/sh".into());
    let mut builder = with_environment(shell);
    builder.args(["-lc", command]);
    builder
}

/// `cmd /d /s /c "command"`. The builder escapes quotes in an argument, which cmd does not undo, so a command with
/// quotes comes from a variable that cmd expands before it reads the line.
#[cfg(windows)]
fn pty_command(command: &str) -> CommandBuilder {
    const VARIABLE: &str = "KNOX_PTY_COMMAND";
    let mut builder = with_environment(shell());
    builder.args(["/d", "/s", "/c"]);
    if command.contains('"') {
        builder.arg(format!("%{VARIABLE}%"));
        builder.env(VARIABLE, expand_variables(command));
    } else {
        builder.arg(command);
    }
    builder
}

/// `%NAME%` replaced as cmd does it on a command line: an unknown name stays. cmd expands a line once, so what comes out
/// of a variable is not expanded again.
#[cfg(any(windows, test))]
fn expand_variables(command: &str) -> String {
    let mut out = String::with_capacity(command.len());
    let mut rest = command;
    while let Some(open) = rest.find('%') {
        let value = rest[open + 1..].find('%').and_then(|length| Some((env::var(&rest[open + 1..open + 1 + length]).ok()?, length)));
        out.push_str(&rest[..open]);
        match value {
            Some((value, length)) => {
                out.push_str(&value);
                rest = &rest[open + length + 2..];
            }
            None => {
                out.push('%');
                rest = &rest[open + 1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// `IUTF8`, as node-pty sets it: erasing in the line editor removes a character, not one byte of it.
#[cfg(unix)]
fn erase_whole_characters(terminal: &Path) -> Result<()> {
    use rustix::termios::{InputModes, OptionalActions, tcgetattr, tcsetattr};
    use std::os::unix::fs::OpenOptionsExt;
    let no_controlling_terminal = rustix::fs::OFlags::NOCTTY.bits().cast_signed();
    let terminal = std::fs::OpenOptions::new().read(true).write(true).custom_flags(no_controlling_terminal).open(terminal)?;
    let mut modes = tcgetattr(&terminal)?;
    modes.input_modes |= InputModes::IUTF8;
    tcsetattr(&terminal, OptionalActions::Now, &modes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_question_of_the_console_is_no_output() {
        assert_eq!(without_question(b"\x1b[6n"), b"");
        assert_eq!(without_question(b"\x1b[?9001h\x1b[6n\x1b[2Jhello\x1b[6"), b"\x1b[?9001h\x1b[2Jhello\x1b[6");
    }

    #[test]
    fn a_console_says_nothing_before_the_program() {
        let mut beginning = Some(Vec::new());
        for sequences in [&b"\x1b[?9001h\x1b[?1004h"[..], b"\x1b[6", b"n\x1b[2J\x1b[m\x1b[H\x1b]0;C:\\Windows\\sys", b"tem32\\cmd.exe\x07\x1b[?25h\r\n"] {
            assert_eq!(console_output(&mut beginning, sequences), b"", "{}", sequences.escape_ascii());
        }
        let first = b"\x1b[?9001h\x1b[?1004h\x1b[2J\x1b[m\x1b[H\x1b]0;C:\\Windows\\system32\\cmd.exe\x07\x1b[?25h\r\nhi";
        assert_eq!(console_output(&mut beginning, b"hi").escape_ascii().to_string(), first.escape_ascii().to_string());
        // Later it is output of the program.
        assert_eq!(console_output(&mut beginning, b"\x1b[2J"), b"\x1b[2J");
        assert!(has_text(b"\x1b]0;title\x1b\\x") && has_text("\x1b[31m\u{e9}".as_bytes()));
    }

    #[test]
    fn known_variables_are_expanded() {
        let path = env::var("PATH").unwrap();
        assert_eq!(expand_variables("echo \"%PATH%\" 100% %NO_SUCH_VARIABLE%"), format!("echo \"{path}\" 100% %NO_SUCH_VARIABLE%"));
        assert_eq!(expand_variables("50%%PATH%"), format!("50%{path}"));
    }
}
