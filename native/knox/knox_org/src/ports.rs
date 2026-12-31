// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The side effects that the pipeline needs, as traits: the host has the real ones, and the evaluation keeps them in memory
//! (ORG-032).
//!
//! - [`OrgVerifier`] runs a command on a tree and says what it showed. No command, or one that the policy refuses, is "not
//!   verified" and never a pass (contract I-2). Code chooses the command, never a model.
//! - [`OrgLander`] is the tree of the user: checkpoint, write, undo.

use crate::types::SoulOracle;
use anyhow::{Result, ensure};
use async_trait::async_trait;
use indexmap::IndexMap;
use knox_config::policy::{self, PolicyInput};
use knox_config::tool_names::RUN_TERMINAL_COMMAND;
use knox_util::{crypto, js};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

// Commands

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandRun {
    /// `None`: it did not run to an answer, and `reason` says why.
    pub exit_code: Option<i32>,
    pub output: String,
    pub reason: Option<String>,
}

/// Runs a shell command in a folder and waits for it (`CommandRunner`). A runner stops what it started when the time is over, or
/// when the run of the Department is stopped.
#[async_trait]
pub trait CommandRunner: Send + Sync {
    async fn run(&self, command: &str, cwd: &Path, timeout: Duration) -> CommandRun;

    /// Whether the run of the Department was stopped.
    fn is_stopped(&self) -> bool {
        false
    }
}

/// Why the policy of the tools refuses a command of the settings in this folder (contract I-4).
pub(crate) fn refused_by_policy(command: &str, root: &Path) -> Option<String> {
    let root = root.to_string_lossy().into_owned();
    let args = json!({"command": command, "cwd": root});
    let decision = policy::evaluate(&PolicyInput { tool_name: RUN_TERMINAL_COMMAND, args: Some(&args), workspace_dirs: &[root], ..PolicyInput::default() });
    decision.is_denied().then_some(decision.reason)
}

/// Why a command never ran, by its exit code: not executable, not found, or killed from outside.
///
/// `cmd /c` ends with 1 for a command that does not exist, as for one that fails, so on Windows its message decides. That must be
/// the end of the output, because a test may print it, too.
pub fn why_did_not_run(exit_code: i32, output: &str, is_windows: bool) -> Option<&'static str> {
    const NOT_FOUND: &str = "a command was not found";
    if is_windows && exit_code == 1 {
        let is_noise = |line: &&str| js::trim(line).is_empty() || re!(r"(?i)^npm (ERR!|error)").is_match(line);
        let lines: Vec<&str> = output.lines().filter(|line| !is_noise(line)).collect();
        if let [.., first, second] = lines[..]
            && first.ends_with(" is not recognized as an internal or external command,")
            && second.trim_end() == "operable program or batch file."
        {
            return Some(NOT_FOUND);
        }
    }
    match exit_code {
        126 => Some("the command is not executable"),
        127 | 9009 => Some(NOT_FOUND),
        137 => Some("the command was killed (out of memory?)"),
        143 => Some("the command was terminated"),
        _ => None,
    }
}

// Verification

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerifyPurpose {
    /// The worktree of a ticket.
    Worktree,
    /// The tests, for QA.
    Tests,
    /// The change on top of the tree of the user.
    Integrated,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifyTarget {
    pub root: PathBuf,
    pub purpose: VerifyPurpose,
    /// Why this checkout may not be runnable (ORG-151); it is said with the output.
    pub note: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct VerifyResult {
    /// `None`: not verified.
    pub oracle: Option<SoulOracle>,
    /// The end of the output, for the next seat.
    pub output: String,
    pub command: Option<String>,
}

#[async_trait]
pub trait OrgVerifier: Send + Sync {
    /// An error only when the run was stopped: a verification that was killed says nothing about a change.
    async fn verify(&self, target: &VerifyTarget) -> Result<VerifyResult>;
}

/// The test command of a tree: `npm test`, `cargo test`, `go test` or `make test`, the first that fits.
pub fn detect_verify_command(root: &Path) -> Option<&'static str> {
    let read = |name: &str| fs::read_to_string(root.join(name)).ok();
    let package: Option<Value> = read("package.json").and_then(|text| serde_json::from_str(&text).ok());
    let has_test = |script: &str| !script.is_empty() && !script.contains("no test specified");
    if package.is_some_and(|package| package["scripts"]["test"].as_str().is_some_and(has_test)) {
        Some("npm test --silent")
    } else if root.join("Cargo.toml").exists() {
        Some("cargo test --quiet")
    } else if root.join("go.mod").exists() {
        Some("go test ./...")
    } else {
        read("Makefile").is_some_and(|text| re!(r"(?m)^test:").is_match(&text)).then_some("make test")
    }
}

/// Verifies with a command: exit code 0 passes, another one is red, and a command that did not run is not verified.
pub struct CommandVerifier {
    pub runner: Arc<dyn CommandRunner>,
    /// `None`: what [`detect_verify_command`] finds.
    pub command: Option<String>,
    /// For [`VerifyPurpose::Tests`]; `None` is the same command.
    pub test_command: Option<String>,
    pub timeout: Duration,
}

impl CommandVerifier {
    pub fn new(runner: Arc<dyn CommandRunner>) -> Self {
        Self { runner, command: None, test_command: None, timeout: Duration::from_secs(15 * 60) }
    }
}

fn tail(text: &str) -> String {
    const KEEP: usize = 8_000;
    if js::len(text) <= KEEP { text.into() } else { format!("…{}", js::slice(text, -(KEEP as isize), None)) }
}

#[async_trait]
impl OrgVerifier for CommandVerifier {
    async fn verify(&self, target: &VerifyTarget) -> Result<VerifyResult> {
        let for_tests = self.test_command.as_ref().filter(|_| target.purpose == VerifyPurpose::Tests);
        let detected = || detect_verify_command(&target.root).map(str::to_string);
        let Some(command) = for_tests.or(self.command.as_ref()).cloned().or_else(detected) else {
            let output = "No verify command configured or detected; the tree is not verified.".into();
            return Ok(VerifyResult { output, ..VerifyResult::default() });
        };
        if let Some(reason) = refused_by_policy(&command, &target.root) {
            let output = format!("Verify command refused by policy: {reason}");
            return Ok(VerifyResult { oracle: None, output, command: Some(command) });
        }
        let stopped = || if self.runner.is_stopped() { Err(anyhow::anyhow!("the department run was stopped")) } else { Ok(()) };
        stopped()?;
        let CommandRun { exit_code, output, reason } = self.runner.run(&command, &target.root, self.timeout).await;
        stopped()?;
        let note = target.note.as_ref().map(|note| format!("\n\nAbout this checkout (from code): {note}")).unwrap_or_default();
        let did_not_run = match exit_code {
            None => Some(reason.unwrap_or_else(|| "it did not finish".into())),
            Some(code) => why_did_not_run(code, &output, cfg!(windows)).map(str::to_string),
        };
        if let Some(why) = did_not_run {
            let output = tail(&format!("Not verified: {why}.\n{output}")) + &note;
            return Ok(VerifyResult { oracle: None, output, command: Some(command) });
        }
        let passed = exit_code == Some(0);
        let oracle = SoulOracle { kind: SoulOracle::kind_of(&command), passed, command: Some(command.clone()), signature: None };
        Ok(VerifyResult { oracle: Some(oracle), output: tail(&output) + if passed { "" } else { &note }, command: Some(command) })
    }
}

// Trees

/// The texts of whole files by their path in the workspace; `None` deletes one. For a file that is no text there is a [`binary_token`].
pub type FileContents = IndexMap<String, Option<String>>;
/// The same as bytes, for what text cannot carry.
pub type FileBytes = IndexMap<String, Option<Vec<u8>>>;
/// Whether files are executable.
pub type FileModes = IndexMap<String, bool>;

const BINARY: &str = "\0sha256:";

/// What stands for a file that is no text where the pipeline compares and records texts: its exact bytes, as a hash (ORG-189).
pub fn binary_token(sha: &str) -> String {
    format!("{BINARY}{sha}")
}

pub fn is_binary_token(text: &str) -> bool {
    text.starts_with(BINARY)
}

/// What a change puts on a tree.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Writes {
    pub texts: FileContents,
    /// Files that are no text.
    pub bytes: FileBytes,
    pub modes: FileModes,
}

impl From<FileContents> for Writes {
    fn from(texts: FileContents) -> Self {
        Self { texts, ..Self::default() }
    }
}

impl Writes {
    /// Every file with its new bytes, those that go first: on some disks `Readme` and `README` are one file. An error for a file that
    /// only its hash is known of.
    pub fn files(&self) -> Result<Vec<(&str, Option<&[u8]>)>> {
        let known = self.texts.iter().find(|(_, text)| text.as_deref().is_some_and(is_binary_token));
        ensure!(known.is_none(), "the bytes of {} are not known", known.map_or("", |(path, _)| path));
        let texts = self.texts.iter().map(|(path, text)| (path.as_str(), text.as_deref().map(str::as_bytes)));
        let mut files: Vec<_> = texts.chain(self.bytes.iter().map(|(path, bytes)| (path.as_str(), bytes.as_deref()))).collect();
        files.sort_by_key(|(_, bytes)| bytes.is_some());
        Ok(files)
    }
}

/// A change that was not written, and why. People read the message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotWritten(pub String);

impl std::fmt::Display for NotWritten {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NotWritten {}

pub type Written = std::result::Result<(), NotWritten>;

/// A copy of the user's tree that is thrown away: the merge queue puts a change on it and verifies it there, so a red one never
/// reaches the files of the user (ORG-061).
#[async_trait]
pub trait QueueTree: Send + Sync {
    /// Asked for after the last write: its note may be about that.
    fn target(&self) -> VerifyTarget;
    async fn write(&self, writes: &Writes) -> Result<()>;
    /// Removes it. One that is dropped without it is removed later.
    async fn dispose(&self);
}

/// One file of a write, before and after; `None` is absent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WrittenFile {
    pub path: String,
    pub before: Option<String>,
    pub after: Option<String>,
    /// Its texts are a [`binary_token`].
    pub binary: bool,
}

impl WrittenFile {
    /// Whether `now` is what this write put there, whole or cut short by a full disk. Only such a file may be undone.
    pub fn is_own_write(&self, now: Option<&str>) -> bool {
        let is_cut_short = || now.zip(self.after.as_deref()).is_some_and(|(now, after)| after.starts_with(now));
        now != self.before.as_deref() && (now == self.after.as_deref() || is_cut_short())
    }
}

/// The tree of the user.
#[async_trait]
pub trait OrgLander: Send + Sync {
    /// The id of a checkpoint that can undo a write to every one of `paths`. Without one nothing may be written.
    async fn checkpoint(&self, description: &str, paths: &[String], tags: &[String]) -> std::result::Result<String, NotWritten>;
    /// The text of a file, with what the user has not saved yet; for one that is no text its [`binary_token`], and `None` when it does
    /// not exist.
    async fn read(&self, path: &str) -> Result<Option<String>>;
    /// Writes whole files. The caller has a checkpoint and restores it when this fails.
    async fn write(&self, writes: &Writes) -> Written;
    /// A new tree with what the user's tree has now.
    async fn queue_tree(&self, label: &str) -> Result<Arc<dyn QueueTree>>;
    /// Undoes a write that failed half way: only `files`, and only where the tree has what this write put there. The rest stays and
    /// is in the message.
    async fn restore(&self, checkpoint_id: &str, files: &[WrittenFile]) -> Written;
    /// Removes what a write that a crash cut short has left beside these files.
    async fn clean(&self, _paths: &[String]) {}
    fn target(&self) -> VerifyTarget;
}

impl dyn OrgLander {
    /// A file as the versions of a change name it: with `is_binary`, a text is a [`binary_token`], too.
    pub async fn read_as(&self, path: &str, is_binary: bool) -> Result<Option<String>> {
        let is_other = |text: &String| is_binary && !is_binary_token(text);
        Ok(self.read(path).await?.map(|text| if is_other(&text) { binary_token(&crypto::sha256_hex(&text)) } else { text }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::OracleKind;
    use knox_util::testing::TempDir;

    struct Answer(CommandRun);

    #[async_trait]
    impl CommandRunner for Answer {
        async fn run(&self, _command: &str, _cwd: &Path, _timeout: Duration) -> CommandRun {
            self.0.clone()
        }

        fn is_stopped(&self) -> bool {
            self.0.reason.as_deref() == Some("stopped")
        }
    }

    fn verifier(exit_code: Option<i32>, output: &str, reason: Option<&str>) -> CommandVerifier {
        CommandVerifier::new(Arc::new(Answer(CommandRun { exit_code, output: output.into(), reason: reason.map(str::to_string) })))
    }

    #[test]
    fn the_command_comes_from_the_files_of_the_tree() {
        let tree = TempDir::new("org-detect");
        assert_eq!(detect_verify_command(tree.path()), None);
        for (file, text, command) in [
            ("Makefile", "all:\n", None),
            ("Makefile", "all:\ntest: all\n", Some("make test")),
            ("go.mod", "", Some("go test ./...")),
            ("Cargo.toml", "", Some("cargo test --quiet")),
            ("package.json", "{\"scripts\":{\"test\":\"echo \\\"Error: no test specified\\\" && exit 1\"}}", Some("cargo test --quiet")),
            ("package.json", "{\"scripts\":{\"test\":\"vitest run\"}}", Some("npm test --silent")),
            ("package.json", "{broken", Some("cargo test --quiet")),
        ] {
            fs::write(tree.path().join(file), text).unwrap();
            assert_eq!(detect_verify_command(tree.path()), command, "{file} {text}");
        }
    }

    /// Contract I-2: what did not run is neither red nor a pass.
    #[tokio::test]
    async fn only_an_exit_code_is_a_verdict() {
        let tree = TempDir::new("org-verify");
        let target = VerifyTarget { root: tree.path().into(), purpose: VerifyPurpose::Worktree, note: Some("no node_modules".into()) };
        let nothing = verifier(Some(0), "", None).verify(&target).await.unwrap();
        assert_eq!((nothing.oracle, nothing.command), (None, None));
        fs::write(tree.path().join("Cargo.toml"), "").unwrap();
        for (exit_code, output, reason, passed, expected) in [
            (Some(0), "ok", None, Some(true), "ok"),
            (Some(1), "bad", None, Some(false), "bad\n\nAbout this checkout (from code): no node_modules"),
            (Some(127), "", None, None, "Not verified: a command was not found.\n\n\nAbout this checkout (from code): no node_modules"),
            (None, "", Some("timed out after 1 s"), None, "Not verified: timed out after 1 s.\n\n\nAbout this checkout (from code): no node_modules"),
        ] {
            let result = verifier(exit_code, output, reason).verify(&target).await.unwrap();
            assert_eq!(result.oracle.map(|oracle| (oracle.kind, oracle.passed)), passed.map(|passed| (OracleKind::Test, passed)));
            assert_eq!(result.output, expected);
        }
        assert!(verifier(None, "", Some("stopped")).verify(&target).await.is_err());
        let refused = CommandVerifier { command: Some("rm -rf /".into()), ..verifier(Some(0), "", None) };
        let refused = refused.verify(&target).await.unwrap();
        assert!(refused.oracle.is_none() && refused.output.starts_with("Verify command refused by policy: "));
    }

    #[test]
    fn on_windows_the_message_says_that_a_command_is_missing() {
        let missing = "'cargo' is not recognized as an internal or external command,\r\noperable program or batch file.\r\nnpm ERR! code 1\r\n";
        assert_eq!(why_did_not_run(1, missing, true), Some("a command was not found"));
        assert_eq!(why_did_not_run(1, missing, false), None);
        assert_eq!(why_did_not_run(1, &format!("{missing}1 test failed\r\n"), true), None);
        assert_eq!(why_did_not_run(137, "", false), Some("the command was killed (out of memory?)"));
    }

    #[test]
    fn only_an_own_write_may_be_undone() {
        let file = WrittenFile { path: "a".into(), before: Some("old".into()), after: Some("new text".into()), binary: false };
        for (now, is_own) in [(Some("old"), false), (Some("new text"), true), (Some("new"), true), (Some("edited"), false), (None, false)] {
            assert_eq!(file.is_own_write(now), is_own, "{now:?}");
        }
        assert!(WrittenFile { after: None, ..file }.is_own_write(None));
    }
}
