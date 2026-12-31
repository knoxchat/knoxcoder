// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Interactive sessions (HL-13, `ptySession.ts`): a job in a pseudo terminal that the model types to and reads from in
//! separate calls, so the time limit is one of a read and not of the program.

use crate::jobs::{JobSnapshot, ShellJobs, StartJob, WaitOutputOptions, job_output_since};
use crate::process::Signal;
use anyhow::Result;
use knox_util::js;
use serde_json::Value;

/// The escapes that models write out in the text they send: `\n`, `\x1b`, `\e`.
pub fn unescape_input(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some((before, escape)) = rest.split_once('\\') {
        out.push_str(before);
        let hex = escape.strip_prefix('x').and_then(|digits| digits.get(..2)).filter(|digits| digits.bytes().all(|byte| byte.is_ascii_hexdigit()));
        if let Some(byte) = hex.and_then(|digits| u8::from_str_radix(digits, 16).ok()) {
            out.push(char::from(byte));
            rest = &escape[3..];
            continue;
        }
        let plain = match escape.bytes().next() {
            Some(b'n') => '\n',
            Some(b'r') => '\r',
            Some(b't') => '\t',
            Some(b'e') => '\x1b',
            Some(b'\\') => '\\',
            _ => {
                out.push('\\');
                rest = escape;
                continue;
            }
        };
        out.push(plain);
        rest = &escape[1..];
    }
    out + rest
}

/// What `builtin_pty_send` is asked to do.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PtyInput {
    pub text: String,
    /// Ctrl-C.
    pub interrupt: bool,
    /// Ctrl-D.
    pub eof: bool,
}

impl PtyInput {
    /// From the arguments of the model: the keys may be in the text, as a character or by name, or flags of their own.
    pub fn new(data: Option<&Value>, eof: Option<&Value>, ctrl_c: Option<&Value>) -> Self {
        let text = data.and_then(Value::as_str).map(unescape_input).unwrap_or_default();
        let is_set = |flag: Option<&Value>| flag.is_some_and(|flag| *flag == true || *flag == "true");
        let name = js::trim(&text).to_lowercase();
        let (named_interrupt, named_eof) = (matches!(name.as_str(), "^c" | "ctrl-c" | "ctrl+c"), name == "^d");
        Self {
            interrupt: is_set(ctrl_c) || named_interrupt || text.contains('\x03'),
            eof: is_set(eof) || named_eof || text.contains('\x04'),
            // The name of a key is not typed: after `^d` as text, Ctrl-D would not end the input.
            text: if named_interrupt || named_eof { String::new() } else { text.replace(['\x03', '\x04'], "") },
        }
    }
}

/// New output of a session.
#[derive(Clone, Debug)]
pub struct PtyRead {
    pub snapshot: JobSnapshot,
    pub body: String,
    /// Where the next read starts.
    pub next_byte: u64,
}

impl ShellJobs {
    /// Starts a program in a pseudo terminal, or on pipes when the system has none.
    pub fn start_pty(&self, command: &str, cwd: &str) -> String {
        self.start(StartJob { stdin: true, pty: true, ..StartJob::new(command, cwd) })
    }

    /// Types into a session; true when text was written. None: no such job.
    pub fn send_pty(&self, id: &str, input: &PtyInput) -> Option<bool> {
        self.get(id)?;
        let written = !input.text.is_empty() && self.write_stdin(id, &input.text);
        if input.interrupt {
            self.signal(id, Signal::Interrupt);
        }
        if input.eof {
            self.close_stdin(id);
        }
        Some(written)
    }

    /// Waits for output that was not read yet, and returns it.
    pub async fn read_pty(&self, id: &str, mut options: WaitOutputOptions) -> Result<PtyRead> {
        let since = *options.since_byte.get_or_insert_with(|| self.read_cursor(id));
        let snapshot = self.wait_output(id, options).await?;
        let next_byte = snapshot.output_bytes;
        self.set_read_cursor(id, next_byte);
        Ok(PtyRead { body: job_output_since(&snapshot, since), next_byte, snapshot })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn input(text: &str, interrupt: bool, eof: bool) -> PtyInput {
        PtyInput { text: text.into(), interrupt, eof }
    }

    #[test]
    fn escapes_and_keys_are_decoded() {
        for (raw, text) in [
            (r"hello\n", "hello\n"),
            (r"\x1b[A\e[B\t\r", "\x1b[A\x1b[B\t\r"),
            (r"\xe9\xzz\q", "é\\xzz\\q"),
            (r#"printf "a\\n""#, r#"printf "a\n""#),
            ("\\x4\u{e9}", "\\x4\u{e9}"),
            ("end\\", "end\\"),
        ] {
            assert_eq!(unescape_input(raw), text, "{raw}");
        }
        for (raw, expected) in [
            (r"\x03", input("", true, false)),
            ("\x04", input("", false, true)),
            (r"quit\n\x04", input("quit\n", false, true)),
            (" Ctrl-C ", input("", true, false)),
            ("^d", input("", false, true)),
            ("x^c", input("x^c", false, false)),
        ] {
            assert_eq!(PtyInput::new(Some(&json!(raw)), None, None), expected, "{raw:?}");
        }
        let flags = PtyInput::new(None, Some(&json!("true")), Some(&json!(true)));
        assert_eq!(flags, input("", true, true));
        assert_eq!(PtyInput::new(Some(&json!(5)), Some(&json!(false)), Some(&json!("no"))), PtyInput::default());
    }

    /// They need a POSIX shell.
    #[cfg(unix)]
    mod programs {
        use super::*;
        use crate::jobs::JobsOptions;
        use knox_types::protocol::jobs::JobStatus;
        use knox_util::testing::TempDir;

        fn jobs(dir: &TempDir, jobs: ShellJobs) -> ShellJobs {
            jobs.configure(JobsOptions { log_dir: Some(dir.path().to_string_lossy().into_owned()), await_timeout_ms: None });
            jobs
        }

        /// Reads until `text` was there.
        async fn read_until(jobs: &ShellJobs, id: &str, text: &str) -> String {
            let mut seen = String::new();
            while !seen.contains(text) {
                let read = jobs.read_pty(id, WaitOutputOptions::default()).await.unwrap();
                assert!(!read.body.is_empty() || read.snapshot.status == JobStatus::Running, "ended without {text:?}: {seen}");
                seen.push_str(&read.body);
            }
            seen
        }

        #[tokio::test]
        async fn a_session_is_typed_to_and_read() {
            let dir = TempDir::new("pty-session");
            for (jobs, native) in [(jobs(&dir, ShellJobs::new()), true), (jobs(&dir, ShellJobs::without_ptys()), false)] {
                let id = jobs.start_pty("echo ready; while read -r line; do echo \"got $line\"; done; echo bye", &dir.path().to_string_lossy());
                assert_eq!(jobs.get(&id).unwrap().pty_native, native);
                read_until(&jobs, &id, "ready").await;
                assert_eq!(jobs.send_pty(&id, &input("hello\n", false, false)), Some(true));
                let seen = read_until(&jobs, &id, "got hello").await;
                assert!(!seen.contains("ready"), "a read starts where the last one ended: {seen}");
                // Nothing new: it returns after its own time limit, and the program goes on.
                let read = jobs.read_pty(&id, WaitOutputOptions { timeout_ms: Some(1), ..WaitOutputOptions::default() }).await.unwrap();
                assert_eq!((js::trim(&read.body), read.snapshot.status), ("", JobStatus::Running));
                assert_eq!(jobs.send_pty(&id, &input("", false, true)), Some(false));
                read_until(&jobs, &id, "bye").await;
                let all = jobs.read_pty(&id, WaitOutputOptions { since_byte: Some(0), ..WaitOutputOptions::default() }).await.unwrap();
                assert!(all.body.contains("ready") && all.body.contains("bye") && all.next_byte == all.snapshot.output_bytes);
            }
            let jobs = jobs(&dir, ShellJobs::new());
            assert_eq!(jobs.send_pty("pty_none", &PtyInput::default()), None);
            assert!(jobs.read_pty("pty_none", WaitOutputOptions::default()).await.is_err());
        }

        /// The key goes to what runs in the terminal, and the shell around it goes on.
        #[tokio::test]
        async fn ctrl_c_interrupts_the_program() {
            let dir = TempDir::new("pty-interrupt");
            let jobs = jobs(&dir, ShellJobs::new());
            let id = jobs.start_pty("trap 'echo caught; exit 130' INT; echo ready; while :; do sleep 0.05; done", &dir.path().to_string_lossy());
            read_until(&jobs, &id, "ready").await;
            assert_eq!(jobs.send_pty(&id, &input("", true, false)), Some(false));
            read_until(&jobs, &id, "caught").await;
            let job = jobs.wait(&id, Default::default()).await.unwrap();
            assert_eq!((job.status, job.exit_code), (JobStatus::Exited, Some(130)));
        }
    }
}
