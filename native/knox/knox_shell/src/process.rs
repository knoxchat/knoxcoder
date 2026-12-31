// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Shell commands, and the end of everything they started.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;
use std::{env, io};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::oneshot;
use tokio::time::{sleep, timeout};

/// The most that [`output`] keeps of a stream: `git diff --binary` of a real repository is big (ORG-150).
const MAX_OUTPUT: u64 = 128 * 1024 * 1024;
/// From SIGTERM to SIGKILL.
const FORCE_KILL: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    Interrupt,
    Terminate,
    Kill,
}

/// The program that runs shell commands.
pub fn shell() -> OsString {
    #[cfg(unix)]
    return "/bin/sh".into();
    #[cfg(not(unix))]
    return env::var_os("ComSpec").unwrap_or_else(|| "cmd.exe".into());
}

/// `command` in the shell, as Node's `shell: true` starts it. It leads its own process group, so that [`kill_tree`] stops
/// a whole pipeline (cargo | grep) and not only sh.
pub fn shell_command(command: &str) -> Command {
    let mut shell = Command::new(shell());
    #[cfg(unix)]
    shell.arg("-c").arg(command).process_group(0);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        // One raw string: quoting it as an argument would escape the quotes of the command, which cmd does not undo.
        shell.raw_arg(format!("/d /s /c \"{command}\"")).creation_flags(CREATE_NO_WINDOW);
    }
    shell.envs(knox_util::git::ceilings().map(|dirs| ("GIT_CEILING_DIRECTORIES", dirs)));
    shell
}

/// Signals the process group that `leader` leads (`killProcessTree`). It returns when the signal is sent, on Windows
/// when the tree is dead: until then its working folder cannot be deleted.
#[cfg(unix)]
pub fn kill_tree(leader: u32, signal: Signal) {
    let signal = match signal {
        Signal::Interrupt => rustix::process::Signal::INT,
        Signal::Terminate => rustix::process::Signal::TERM,
        Signal::Kill => rustix::process::Signal::KILL,
    };
    if let Some(group) = group_of(leader) {
        // It fails when the group is gone, which is the goal.
        let _ = rustix::process::kill_process_group(group, signal);
    }
}

#[cfg(windows)]
pub fn kill_tree(leader: u32, _signal: Signal) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut kill = std::process::Command::new("taskkill");
    kill.args(["/pid", &leader.to_string(), "/T", "/F"]).creation_flags(CREATE_NO_WINDOW);
    kill.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    if let Err(error) = kill.status() {
        knox_util::log::Logger("shell").warn(format!("taskkill does not start: {error}"));
    }
}

/// Whether anything of the group is left.
#[cfg(unix)]
pub(crate) fn tree_alive(leader: u32) -> bool {
    group_of(leader).is_some_and(|group| rustix::process::test_kill_process_group(group).is_ok())
}

/// `taskkill` ends the whole tree at once.
#[cfg(windows)]
pub(crate) fn tree_alive(_leader: u32) -> bool {
    false
}

/// Group 1 is refused: `kill(-1)` signals every process of the user.
#[cfg(unix)]
fn group_of(leader: u32) -> Option<rustix::process::Pid> {
    i32::try_from(leader).ok().filter(|pid| *pid > 1).and_then(rustix::process::Pid::from_raw)
}

/// Folders of the user's own programs.
fn extra_path_dirs(home: &Path) -> [PathBuf; 6] {
    [
        home.join(".cargo").join("bin"),
        home.join("go").join("bin"),
        home.join(".local").join("bin"),
        "/opt/homebrew/bin".into(),
        "/opt/homebrew/sbin".into(),
        "/usr/local/bin".into(),
    ]
}

/// `path` with the folders in front that exist and are missing from it (`buildShellEnv`): an editor started from the
/// desktop often has a short PATH without cargo, brew and go.
pub fn shell_path(path: &OsStr, home: &Path) -> OsString {
    let parts: Vec<PathBuf> = env::split_paths(path).filter(|part| !part.as_os_str().is_empty()).collect();
    let known: HashSet<&PathBuf> = parts.iter().collect();
    let extra: Vec<PathBuf> = extra_path_dirs(home).into_iter().filter(|dir| !known.contains(dir) && dir.exists()).collect();
    if extra.is_empty() {
        return path.to_owned();
    }
    env::join_paths(extra.iter().chain(&parts)).unwrap_or_else(|_| path.to_owned())
}

/// The PATH of every job.
pub fn job_path() -> OsString {
    let path = env::var_os("PATH").unwrap_or_default();
    env::home_dir().map_or_else(|| path.clone(), |home| shell_path(&path, &home))
}

/// A program on the PATH of the jobs.
pub fn find_program(name: &str) -> Option<PathBuf> {
    find_in(&job_path(), name)
}

fn find_in(path: &OsStr, name: &str) -> Option<PathBuf> {
    // Windows starts `cargo.exe` for `cargo`, and a name that has its extension as it is.
    let extensions = if cfg!(windows) { env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into()) } else { String::new() };
    let extensions = extensions.to_lowercase();
    let names: Vec<String> = std::iter::once("").chain(extensions.split(';').filter(|end| !end.is_empty())).map(|end| format!("{name}{end}")).collect();
    env::split_paths(path).filter(|dir| dir.is_absolute()).flat_map(|dir| names.iter().map(move |name| dir.join(name))).find(|file| is_program(file))
}

fn is_program(file: &Path) -> bool {
    #[cfg(unix)]
    let may_run = |file: &std::fs::Metadata| std::os::unix::fs::PermissionsExt::mode(&file.permissions()) & 0o111 != 0;
    #[cfg(not(unix))]
    let may_run = |_: &std::fs::Metadata| file.extension().is_some();
    std::fs::metadata(file).is_ok_and(|file| file.is_file() && may_run(&file))
}

/// Runs a program without input to its end and collects what it prints. Dropping the future ends it with everything it started, and gives
/// it a moment for that: git removes its lock files.
pub async fn output(mut command: Command) -> io::Result<Output> {
    async fn read(pipe: Option<impl AsyncRead + Unpin>, name: &str) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        if let Some(pipe) = pipe {
            pipe.take(MAX_OUTPUT + 1).read_to_end(&mut bytes).await?;
        }
        if bytes.len() as u64 > MAX_OUTPUT { Err(io::Error::other(format!("{name} maxBuffer length exceeded"))) } else { Ok(bytes) }
    }

    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command.spawn()?;
    let leader = child.id();
    let (caller, dropped) = oneshot::channel::<()>();
    // In a task of its own, because a program that is asked to end still needs its pipes: a closed one kills it before it has tidied up.
    let running = tokio::spawn(async move {
        let mut leftovers = KillTree(leader);
        let mut work = Box::pin(async {
            let (stdout, stderr) = tokio::try_join!(read(child.stdout.take(), "stdout"), read(child.stderr.take(), "stderr"))?;
            Ok(Output { status: child.wait().await?, stdout, stderr })
        });
        let result = tokio::select! {
            result = &mut work => result,
            _ = dropped => {
                leftovers.end(async { drop(work.await) }).await;
                return Err(io::ErrorKind::Interrupted.into());
            }
        };
        match &result {
            Ok(_) => leftovers.0 = None,
            Err(_) => leftovers.end(async {}).await,
        }
        result
    });
    let result = running.await.unwrap_or_else(|error| Err(io::Error::other(error)));
    drop(caller);
    result
}

/// Kills a tree that has not ended when this is dropped, also because the runtime ends.
struct KillTree(Option<u32>);

impl KillTree {
    /// Asks the tree to end, and waits for that as long as it may take.
    async fn end(&mut self, program: impl Future<Output = ()>) {
        let Some(leader) = self.0 else { return };
        kill_tree(leader, Signal::Terminate);
        let ended = async {
            program.await;
            while tree_alive(leader) {
                sleep(Duration::from_millis(20)).await;
            }
        };
        if timeout(FORCE_KILL, ended).await.is_ok() {
            self.0 = None;
        }
    }
}

impl Drop for KillTree {
    fn drop(&mut self) {
        if let Some(leader) = self.0 {
            kill_tree(leader, Signal::Kill);
        }
    }
}

/// One argument for the shell: single quotes on Unix, double quotes on Windows.
pub fn shell_quote(value: &str) -> String {
    if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"_@%+=:,./\\-".contains(&byte)) {
        value.to_string()
    } else {
        quoted(value)
    }
}

/// [`shell_quote`] with quotes also when `value` does not need them.
pub fn quoted(value: &str) -> String {
    if cfg!(windows) { quoted_for_cmd(value) } else { format!("'{}'", value.replace('\'', "'\\''")) }
}

/// `""` is a quote for `cmd` and for the program. With `\"` the quotes end for `cmd`, and what follows could be a command. The
/// program reads `\\` before a quote as one, and a line break would end the command.
fn quoted_for_cmd(value: &str) -> String {
    let mut quoted = String::from("\"");
    let mut backslashes = 0;
    for char in value.chars() {
        match char {
            '"' => {
                quoted.extend(std::iter::repeat_n('\\', backslashes));
                quoted.push_str("\"\"");
            }
            '\r' | '\n' => quoted.push(' '),
            char => quoted.push(char),
        }
        backslashes = if char == '\\' { backslashes + 1 } else { 0 };
    }
    quoted.extend(std::iter::repeat_n('\\', backslashes));
    quoted + "\""
}

/// What makes `arguments` more than arguments when they are put into a command line as they are: another command, a redirection or a
/// substitution, or a quote that is left open. Models write `$(nproc)` and `2>&1`, which do no harm.
pub fn shell_operator(arguments: &str) -> Option<char> {
    let arguments = arguments.replace("$(nproc)", "").replace("2>&1", "");
    let mut quote = None;
    let mut chars = arguments.chars().peekable();
    while let Some(char) = chars.next() {
        let is_active = match (char, quote) {
            ('\n' | '\r', _) => cfg!(windows) || quote.is_none(),
            _ if cfg!(windows) => match char {
                '"' => {
                    quote = if quote.is_some() { None } else { Some('"') };
                    false
                }
                _ => quote.is_none() && matches!(char, '&' | '|' | '<' | '>' | '^'),
            },
            ('\'', Some('\'')) | ('"', Some('"')) => {
                quote = None;
                false
            }
            (_, Some('\'')) => false,
            ('\\', _) => {
                chars.next();
                false
            }
            ('`', _) => true,
            ('$', _) => chars.peek() == Some(&'('),
            ('\'' | '"', None) => {
                quote = Some(char);
                false
            }
            (_, None) => matches!(char, ';' | '&' | '|' | '<' | '>' | '(' | ')'),
            _ => false,
        };
        if is_active {
            return Some(char);
        }
    }
    quote
}

/// Text from bytes that arrive in pieces: a character cut by the end of a piece waits for the rest of it.
#[derive(Default)]
pub struct Utf8Decoder {
    unfinished: Vec<u8>,
}

impl Utf8Decoder {
    /// The text of `bytes`, U+FFFD for what is not UTF-8.
    pub fn push(&mut self, bytes: &[u8]) -> String {
        let mut input = std::mem::take(&mut self.unfinished);
        input.extend_from_slice(bytes);
        let mut text = String::with_capacity(input.len());
        let mut rest = input.as_slice();
        loop {
            let error = match std::str::from_utf8(rest) {
                Ok(valid) => {
                    text.push_str(valid);
                    return text;
                }
                Err(error) => error,
            };
            let (valid, after) = rest.split_at(error.valid_up_to());
            text.push_str(&String::from_utf8_lossy(valid));
            let Some(invalid) = error.error_len() else {
                self.unfinished = after.to_vec();
                return text;
            };
            text.push(char::REPLACEMENT_CHARACTER);
            rest = &after[invalid..];
        }
    }

    /// What is left when nothing more comes.
    pub fn finish(&mut self) -> String {
        String::from_utf8_lossy(&std::mem::take(&mut self.unfinished)).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_util::testing::TempDir;

    #[test]
    fn existing_folders_go_in_front_of_the_path() {
        let home = TempDir::new("shell-env");
        let cargo = home.path().join(".cargo").join("bin");
        std::fs::create_dir_all(&cargo).unwrap();
        let path = env::join_paths(["/usr/bin", "/usr/local/bin"]).unwrap();
        let parts: Vec<PathBuf> = env::split_paths(&shell_path(&path, home.path())).collect();
        assert_eq!(parts[0], cargo);
        assert_eq!(parts[parts.len() - 2..], [PathBuf::from("/usr/bin"), PathBuf::from("/usr/local/bin")]);
        // A folder that is there already stays where it is.
        let again = shell_path(&shell_path(&path, home.path()), home.path());
        assert_eq!(env::split_paths(&again).filter(|part| *part == cargo).count(), 1);
    }

    #[test]
    fn arguments_with_an_operator_are_more_than_arguments() {
        for (arguments, operator) in [
            ("", None),
            ("--features \"a b\" -- --nocapture", None),
            ("net/ipv4/ drivers/net/", None),
            ("-j$(nproc) 2>&1", None),
            ("x; echo y", if cfg!(windows) { None } else { Some(';') }),
            ("x && echo y", Some('&')),
            ("2>&1 | tail -5", Some('|')),
            ("> log", Some('>')),
            ("x\necho y", Some('\n')),
            ("\"open", Some('"')),
        ] {
            assert_eq!(shell_operator(arguments), operator, "{arguments:?}");
        }
        #[cfg(unix)]
        for (arguments, operator) in [
            (r"-append 'console=ttyS0; x | y' \; $HOME", None),
            ("$(date)", Some('$')),
            ("\"$(date)\"", Some('$')),
            ("`date`", Some('`')),
            ("'`date`'", None),
            ("\"a;b\"", None),
            (r#""a\" ; b""#, None),
            ("'open", Some('\'')),
        ] {
            assert_eq!(shell_operator(arguments), operator, "{arguments:?}");
        }
    }

    #[test]
    fn programs_are_found_on_the_path() {
        let dir = TempDir::new("find-program");
        let (first, second) = (dir.path().join("first"), dir.path().join("second"));
        let name = if cfg!(windows) { "tool.exe" } else { "tool" };
        for folder in [&first, &second] {
            std::fs::create_dir_all(folder).unwrap();
            std::fs::write(folder.join(name), "").unwrap();
        }
        #[cfg(unix)]
        std::fs::set_permissions(second.join(name), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let path = env::join_paths([Path::new("relative"), &first, &second]).unwrap();
        // A file that may not run is no program.
        assert_eq!(find_in(&path, "tool"), Some(if cfg!(windows) { &first } else { &second }.join(name)));
        assert_eq!(find_in(&path, "other"), None);
    }

    /// They need a POSIX shell.
    #[cfg(unix)]
    mod programs {
        use super::*;
        use std::time::Instant;

        #[tokio::test]
        async fn output_of_a_program() {
            let output = output(shell_command("echo out; echo err >&2; cat; exit 3")).await.unwrap();
            assert_eq!((output.status.code(), &*output.stdout, &*output.stderr), (Some(3), &b"out\n"[..], &b"err\n"[..]));
            assert!(super::super::output(Command::new("/no/such/program")).await.is_err());
        }

        /// The first child ends by itself when it is asked to, and tidies up; the second does not listen.
        #[tokio::test]
        async fn a_dropped_program_ends_with_its_children() {
            let dir = TempDir::new("process-output");
            for (name, trap) in [("polite", "trap 'echo tidy > tidy; exit' TERM"), ("deaf", "trap '' TERM")] {
                let mut command = shell_command(&format!("({trap}; echo $$ > {name}; while :; do sleep 0.05; done) & wait"));
                command.current_dir(dir.path());
                let leader = {
                    let run = output(command);
                    tokio::pin!(run);
                    loop {
                        tokio::select! {
                            _ = &mut run => panic!("{name} ended by itself"),
                            () = sleep(Duration::from_millis(10)) => {}
                        }
                        if let Some(pid) = std::fs::read_to_string(dir.path().join(name)).ok().and_then(|pid| pid.trim().parse().ok()) {
                            break pid;
                        }
                    }
                };
                let dropped = Instant::now();
                while tree_alive(leader) {
                    assert!(dropped.elapsed() < Duration::from_secs(10), "{name} is still there");
                    sleep(Duration::from_millis(10)).await;
                }
                assert_eq!(dropped.elapsed() >= FORCE_KILL, name == "deaf", "{name}");
            }
            assert!(dir.path().join("tidy").exists());
        }
    }

    #[test]
    fn characters_survive_the_borders_of_chunks() {
        let text = "a€😀é";
        for size in 1..=text.len() {
            let mut decoder = Utf8Decoder::default();
            let decoded: String = text.as_bytes().chunks(size).map(|chunk| decoder.push(chunk)).collect();
            assert_eq!((decoded.as_str(), decoder.finish().as_str()), (text, ""), "chunks of {size}");
        }
        let mut decoder = Utf8Decoder::default();
        assert_eq!(decoder.push(b"a\xffb\xe2\x82"), "a\u{fffd}b");
        assert_eq!(decoder.push(b"x"), "\u{fffd}x");
        assert_eq!((decoder.push(b"\xf0\x9f"), decoder.finish()), (String::new(), "\u{fffd}".to_string()));
    }

    #[test]
    fn arguments_are_quoted_when_they_need_it() {
        assert_eq!(shell_quote("plain-name_1.ts"), "plain-name_1.ts");
        assert_eq!(shell_quote("it's"), if cfg!(windows) { "\"it's\"" } else { "'it'\\''s'" });
        assert_eq!(shell_quote(""), if cfg!(windows) { "\"\"" } else { "''" });
        for (value, expected) in
            [(r#"a" & echo b"#, r#""a"" & echo b""#), (r"C:\my dir\", r#""C:\my dir\\""#), (r#"a\"b\c"#, r#""a\\""b\c""#), ("a\nb", "\"a b\"")]
        {
            assert_eq!(quoted_for_cmd(value), expected);
        }
    }
}
