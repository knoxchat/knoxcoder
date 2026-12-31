// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Shell commands, and the end of everything they started.

use std::collections::HashSet;
use std::env;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use tokio::process::Command;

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
pub(crate) fn job_path() -> OsString {
    let path = env::var_os("PATH").unwrap_or_default();
    env::home_dir().map_or_else(|| path.clone(), |home| shell_path(&path, &home))
}

/// One argument for the shell: single quotes on Unix, double quotes on Windows.
pub fn shell_quote(value: &str) -> String {
    if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"_@%+=:,./\\-".contains(&byte)) {
        value.to_string()
    } else if cfg!(windows) {
        format!("\"{}\"", value.replace('"', "\\\""))
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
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
    }
}
