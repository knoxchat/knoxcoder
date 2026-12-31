// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Git, read and commit (`implementations/git.ts`).

use crate::context::ToolContext;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Effect, Spec, flag, number, text};
use crate::tools::terminal::quoted;
use anyhow::{Context as _, Result, anyhow, bail};
use async_trait::async_trait;
use knox_config::tool_names;
use knox_shell::process;
use knox_types::{ContextItem, Ide};
use knox_util::i18n::{t, t_with};
use knox_util::log::Logger;
use knox_util::{js, uri};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use tokio::process::Command;

const LOG: Logger = Logger("Git tools");

/// What a program printed. As from the editor in 2.x, one that failed has no output, and its error is what it said on standard error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ran {
    pub stdout: String,
    pub stderr: String,
    pub ok: bool,
}

impl Ran {
    /// `shown` is the command line for the error of a program that failed in silence.
    pub async fn of(mut command: Command, shown: &str) -> Self {
        let decode = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        let failed = |stderr: String| Self { stdout: String::new(), stderr, ok: false };
        match process::output({
            command.env("PATH", process::job_path());
            command
        })
        .await
        {
            Ok(output) if output.status.success() => Self { stdout: decode(&output.stdout), stderr: decode(&output.stderr), ok: true },
            Ok(output) => failed(match js::trim(&decode(&output.stderr)) {
                "" => format!("Command failed: {shown}"),
                error => error.into(),
            }),
            Err(error) => failed(format!("{shown}: {error}")),
        }
    }

    /// The result for the model (`formatGitResult`).
    pub fn report(&self, title: &str) -> String {
        let (stdout, stderr) = (js::trim(&self.stdout), js::trim(&self.stderr));
        let mut parts = vec![title.to_string(), if stdout.is_empty() { "(empty)" } else { stdout }.into()];
        if !stderr.is_empty() {
            parts.push(format!("stderr:\n{stderr}"));
        }
        if !self.ok {
            parts.push("git exited with an error.".into());
        }
        parts.join("\n\n")
    }
}

/// The repository of the first workspace folder, or that folder when it is in none.
pub(crate) struct Repository {
    pub root: PathBuf,
}

impl Repository {
    pub async fn of(ide: &dyn Ide) -> Result<Self> {
        let dirs = ide.workspace_dirs().await?;
        let dir = dirs.first().with_context(|| t("gitNoWorkspace"))?;
        let root = ide.git_root_path(dir).await.unwrap_or_else(|error| {
            LOG.warn(format_args!("the root of {dir} is not known: {error}"));
            None
        });
        Ok(Self { root: uri::to_path(root.as_deref().unwrap_or(dir)) })
    }

    pub async fn git(&self, args: &[&str], shown: &str) -> Ran {
        git_as(&self.root, args, shown).await
    }
}

/// `git` with these arguments. Its messages are English, as the model and `git_bisect` read them. Dropping the future ends it.
async fn git_as(dir: &Path, args: &[&str], shown: &str) -> Ran {
    let mut command = knox_util::git::command(dir);
    command.args(args).env("LANGUAGE", "en");
    Ran::of(command, shown).await
}

/// `git` in a folder.
pub async fn git(dir: &Path, args: &[&str]) -> Ran {
    git_as(dir, args, &format!("git {}", args.join(" "))).await
}

/// A revision from an argument: git takes one that starts with `-` for an option.
pub(crate) fn revision(text: &str) -> Result<&str> {
    if text.starts_with('-') {
        bail!("\"{text}\" is not a git revision: it starts with a dash.");
    }
    Ok(text)
}

fn item(name: &str, description: impl Into<String>, content: String) -> Vec<ContextItem> {
    vec![ContextItem::new(name, description, content)]
}

/// The model of the editor is faster, but git itself knows as much.
fn from_editor<T>(answer: Result<Option<T>>) -> Option<T> {
    answer.unwrap_or_else(|error| {
        LOG.warn(format_args!("the editor does not know the state of the repository: {error}"));
        None
    })
}

/// A count of at least one; anything else is the default.
fn count(args: &Args, keys: [&str; 2], default: u32, max: u32) -> u32 {
    let given = keys.iter().find_map(|key| number(args, key)).filter(|count| *count > 0.0);
    given.map_or(default, |count| count.min(f64::from(max)) as u32)
}

fn first<'a>(args: &'a Args, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| text(args, key))
}

/// The first `max` lines, and `footer` when there are more.
fn cap_lines(text: &str, max: usize, footer: &str) -> String {
    let text = text.trim_end_matches('\n');
    if text.split('\n').count() <= max {
        return text.into();
    }
    let lines: Vec<&str> = text.split('\n').take(max).map(|line| line.strip_suffix('\r').unwrap_or(line)).collect();
    format!("{}\n\n{footer}", lines.join("\n"))
}

/// A path is a pattern for git. `*` in one stays in its folder, as with the shell that 2.x gave it to.
const PATTERNS: &str = "--glob-pathspecs";
/// Reading must not hold the lock that a commit of the user needs.
const NO_LOCK: &str = "--no-optional-locks";

pub struct GitStatus;

#[async_trait]
impl BuiltinTool for GitStatus {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::GIT_STATUS,
            titles: ["gitStatus", "wouldLikeToGitStatus", "isGettingGitStatus", "hasGotGitStatus"],
            readonly: true,
            group: BUILT_IN_GROUP,
            description: "Show git status (branch + porcelain). Prefer this over shell `git status`.".into(),
            parameters: json!({"type": "object", "properties": {}}),
        }
    }

    async fn run(&self, _args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        const TITLE: &str = "git status --porcelain=v1 -b";
        if let Some(stdout) = from_editor(cx.ide.git_status_porcelain().await) {
            return Ok(item("git status", "git status", Ran { stdout, stderr: String::new(), ok: true }.report(TITLE)));
        }
        let ran = Repository::of(&*cx.ide).await?.git(&[NO_LOCK, "status", "--porcelain=v1", "-b"], TITLE).await;
        Ok(item("git status", if ran.ok { "git status" } else { "git status failed" }, ran.report(TITLE)))
    }
}

pub struct GitDiff;

#[async_trait]
impl BuiltinTool for GitDiff {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::GIT_DIFF,
            titles: ["gitDiff", "wouldLikeToGitDiff", "isGettingGitDiff", "hasGotGitDiff"],
            readonly: true,
            group: BUILT_IN_GROUP,
            description: "Show git diff. staged=true for index only; omit for unstaged (or both if both=true). Prefer this over shell `git diff`.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "staged": {"type": "boolean", "description": "If true, only `git diff --cached`."},
                    "both": {"type": "boolean", "description": "If true, include unstaged and staged diffs."},
                    "path": {"type": "string", "description": "Optional pathspec to limit the diff."},
                },
            }),
        }
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let (path, is_both, is_staged) = (text(&args, "path"), flag(&args, "both") == Some(true), flag(&args, "staged") == Some(true));
        let mut diffs = Vec::new();
        for (cached, title) in [(false, "git diff (unstaged)"), (true, "git diff --cached (staged)")] {
            if is_both || cached == is_staged {
                diffs.push(diff(cached, path, cx).await?.report(title));
            }
        }
        Ok(item("git diff", "git diff", diffs.join("\n\n---\n\n")))
    }
}

/// The staged changes or the others. Only git itself can limit them to a path.
async fn diff(cached: bool, path: Option<&str>, cx: &ToolContext) -> Result<Ran> {
    if path.is_none()
        && let Some(diffs) = from_editor(cx.ide.git_diff_cached(cached).await)
    {
        let diffs: Vec<String> = diffs.into_iter().filter(|diff| !diff.is_empty()).collect();
        return Ok(Ran { stdout: diffs.join("\n"), stderr: String::new(), ok: true });
    }
    let mut args = vec![NO_LOCK, PATTERNS, "diff"];
    args.extend(cached.then_some("--cached"));
    args.push("--");
    args.extend(path);
    Ok(Repository::of(&*cx.ide).await?.git(&args, "git diff").await)
}

const DEFAULT_LOG_COUNT: u32 = 20;
const MAX_LOG_COUNT: u32 = 50;

pub struct GitLog;

#[async_trait]
impl BuiltinTool for GitLog {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::GIT_LOG,
            titles: ["gitLog", "wouldLikeToGitLog", "isGettingGitLog", "hasGotGitLog"],
            readonly: true,
            group: BUILT_IN_GROUP,
            description: "Show recent git commits (oneline). search= pickaxe `git log -S` (commits that added/removed that string). regex= `git log -G`. Prefer this over shell `git log`.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "max_count": {"type": "number", "description": "Number of commits (default 20, max 50)."},
                    "path": {"type": "string", "description": "Optional pathspec."},
                    "search": {
                        "type": "string",
                        "description": "Pickaxe string (`git log -S`). Commits that changed the number of occurrences of this string.",
                    },
                    "regex": {"type": "string", "description": "Pickaxe regex (`git log -G`)."},
                    "all": {"type": "boolean", "description": "If true, pass `--all`."},
                },
            }),
        }
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let count = format!("-n{}", count(&args, ["max_count", "maxCount"], DEFAULT_LOG_COUNT, MAX_LOG_COUNT));
        let (string, regex) = (first(&args, &["search", "pickaxe", "S"]), first(&args, &["regex", "G"]));
        if string.is_some() && regex.is_some() {
            return Ok(item("git log", "invalid pickaxe", "Pass search (-S, pickaxe string) or regex (-G), not both.".into()));
        }
        let mut title = format!("git log {count} --oneline");
        let mut git_args = vec![PATTERNS.to_string(), "log".into(), count.clone(), "--oneline".into(), "--decorate".into()];
        for (option, value) in [("-S", string), ("-G", regex)] {
            if let Some(value) = value {
                title += &format!(" {option} {value}");
                git_args.push(format!("{option}{value}"));
            }
        }
        if flag(&args, "all") == Some(true) {
            title += " --all";
            git_args.push("--all".into());
        }
        if let Some(path) = text(&args, "path") {
            git_args.extend(["--".into(), path.into()]);
        }
        let git_args: Vec<&str> = git_args.iter().map(String::as_str).collect();
        let ran = Repository::of(&*cx.ide).await?.git(&git_args, &title).await;
        let description = match (ran.ok, string.or(regex)) {
            (false, _) => "git log failed".into(),
            (true, Some(_)) => format!("pickaxe last {}", &count[2..]),
            (true, None) => format!("last {}", &count[2..]),
        };
        Ok(item("git log", description, ran.report(&title)))
    }
}

const DEFAULT_BLAME_LINES: u32 = 200;
const MAX_BLAME_LINES: u32 = 1000;

pub struct GitBlame;

#[async_trait]
impl BuiltinTool for GitBlame {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::GIT_BLAME,
            titles: ["gitBlame", "wouldLikeToGitBlame", "isGettingGitBlame", "hasGotGitBlame"],
            readonly: true,
            group: BUILT_IN_GROUP,
            description: "Show git blame for a file (who last touched each line). Pass start_line/end_line on large files (default cap 200 lines). Prefer this over shell `git blame`.".into(),
            parameters: json!({
                "type": "object",
                "required": ["filepath"],
                "properties": {
                    "filepath": {"type": "string", "description": "File to blame (workspace-relative)."},
                    "start_line": {"type": "number", "description": "1-based start line (`git blame -L`)."},
                    "end_line": {"type": "number", "description": "1-based end line."},
                    "max_lines": {"type": "number", "description": "Cap blame lines in the tool result (default 200, max 1000)."},
                    "rev": {"type": "string", "description": "Optional revision to blame (default working tree / HEAD)."},
                },
            }),
        }
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let file = first(&args, &["filepath", "file", "path"]).ok_or_else(|| anyhow!(t_with("missingRequiredParam", &[("param", &"filepath")])))?;
        let line = |keys| count(&args, keys, 0, 1_000_000);
        let max = count(&args, ["max_lines", "maxLines"], DEFAULT_BLAME_LINES, MAX_BLAME_LINES);
        let range = match (line(["start_line", "startLine"]), line(["end_line", "endLine"])) {
            (0, 0) => None,
            (0, end) => Some(format!("-L1,{end}")),
            (start, 0) => Some(format!("-L{start},{}", start + max - 1)),
            (start, end) => Some(format!("-L{},{}", start.min(end), start.max(end))),
        };
        let mut git_args = vec!["blame", "--date=short"];
        git_args.extend(range.as_deref());
        if let Some(commit) = first(&args, &["rev", "revision", "commit"]) {
            git_args.push(revision(commit)?);
        }
        git_args.extend(["--", file]);
        let title = format!("git blame {file}");
        let mut ran = Repository::of(&*cx.ide).await?.git(&git_args, &title).await;
        ran.stdout = cap_lines(&ran.stdout, max as usize, &format!("truncated at {max} lines; pass start_line/end_line (or max_lines)."));
        Ok(item("git blame", if ran.ok { file } else { "git blame failed" }, ran.report(&title)))
    }
}

pub struct GitCommit;

#[async_trait]
impl BuiltinTool for GitCommit {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::GIT_COMMIT,
            titles: ["gitCommit", "wouldLikeToGitCommit", "isGitCommitting", "hasGitCommitted"],
            readonly: false,
            group: BUILT_IN_GROUP,
            description: r#"Create a git commit from the current index (staged files).

Does not push, force, amend, or rebase. Prefer this over shell `git commit`.
If nothing is staged, set add_all=true to `git add -A` first, or add specific paths."#
                .into(),
            parameters: json!({
                "type": "object",
                "required": ["message"],
                "properties": {
                    "message": {"type": "string", "description": "Commit message."},
                    "add_all": {"type": "boolean", "description": "If true, run `git add -A` before commit."},
                    "paths": {"type": "array", "items": {"type": "string"}, "description": "Optional paths to `git add` before commit."},
                },
            }),
        }
    }

    fn effect(&self) -> Effect {
        Effect::RunsPrograms
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        if ["amend", "force", "push"].iter().any(|key| flag(&args, key) == Some(true)) {
            bail!("builtin_git_commit never pushes, force-pushes, or amends.");
        }
        let message = text(&args, "message").ok_or_else(|| anyhow!(t_with("missingRequiredParam", &[("param", &"message")])))?;
        let repository = Repository::of(&*cx.ide).await?;
        let paths = args.get("paths").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(js::trim);
        let paths: Vec<&str> = paths.filter(|path| !path.is_empty()).collect();
        if flag(&args, "add_all").or_else(|| flag(&args, "addAll")) == Some(true) {
            let added = repository.git(&["add", "-A"], "git add -A").await;
            if !added.ok {
                return Ok(item("git commit", "git add -A failed", added.report("git add -A")));
            }
        } else if !paths.is_empty() {
            let added = repository.git(&[&[PATTERNS, "add", "--"], &*paths].concat(), "git add").await;
            if !added.ok {
                return Ok(item("git commit", "git add failed", added.report("git add")));
            }
        }
        let title = format!("git commit -m {}", quoted(message));
        let ran = repository.git(&["commit", "-m", message], &title).await;
        Ok(item("git commit", if ran.ok { "committed" } else { "git commit failed" }, ran.report(&title)))
    }
}

#[cfg(test)]
mod tests;
