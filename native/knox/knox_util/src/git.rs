// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the editor tells the agent about Git repositories (`host/util/ideUtils.ts`), from the `git` program. The
//! TypeScript version asked the Git extension and kept fallbacks for when it was not ready.

use crate::log::Logger;
use crate::{js, uri};
use anyhow::{Result, bail};
use indexmap::IndexMap;
use knox_types::GitChangedFile;
use std::collections::{BTreeSet, HashMap};
use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, PoisonError};
use tokio::process::Command;

/// The tree without files: what a repository without commits is compared with.
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

const LOG: Logger = Logger("git");

static CEILINGS: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

/// From now on, a `git` that this process starts below `dir` finds no repository that `dir` itself is in (`setGitCeiling`, ORG-190).
pub fn add_ceiling(dir: &Path) {
    CEILINGS.lock().unwrap_or_else(PoisonError::into_inner).insert(dir.into());
}

/// `GIT_CEILING_DIRECTORIES` for a new process; `None` leaves the variable alone.
pub fn ceilings() -> Option<OsString> {
    let known = CEILINGS.lock().unwrap_or_else(PoisonError::into_inner);
    if known.is_empty() {
        return None;
    }
    let given = env::var_os("GIT_CEILING_DIRECTORIES").unwrap_or_default();
    env::join_paths(env::split_paths(&given).filter(|dir| !dir.as_os_str().is_empty()).chain(known.iter().cloned())).ok()
}

/// `git` in `dir`: no input, no prompt for a password and no window.
pub fn command(dir: &Path) -> Command {
    let mut command = Command::new("git");
    command.current_dir(dir).env("GIT_TERMINAL_PROMPT", "0").stdin(Stdio::null());
    command.envs(ceilings().map(|dirs| ("GIT_CEILING_DIRECTORIES", dirs)));
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    command
}

/// The output of a `git` that only reads. Dropping the future ends it.
async fn git(dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let mut command = command(dir);
    // Reading must not hold the lock that a commit of the user needs.
    command.arg("--no-optional-locks").args(args).env("LC_ALL", "C.UTF-8").kill_on_drop(true);
    let output = command.output().await?;
    if !output.status.success() {
        bail!("git {} failed: {}", args.first().unwrap_or(&""), String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(output.stdout)
}

async fn git_text(dir: &Path, args: &[&str]) -> Result<String> {
    Ok(String::from_utf8_lossy(&git(dir, args).await?).into_owned())
}

/// One line of output; `None` when git fails or says nothing.
async fn git_line(dir: &Path, args: &[&str]) -> Option<String> {
    git_text(dir, args).await.ok().map(|text| text.trim().to_string()).filter(|text| !text.is_empty())
}

/// The root of the repository that holds `dir`.
pub async fn root(dir: &Path) -> Option<PathBuf> {
    let root = git_line(dir, &["rev-parse", "--show-toplevel"]).await.map(PathBuf::from)?;
    // As the editor has it: git writes `C:/repo`.
    Some(if cfg!(windows) { uri::to_path(&uri::editor_uri(&root)) } else { root })
}

/// The repositories of the folders, each once.
pub async fn roots(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for dir in dirs {
        if let Some(root) = root(dir).await.filter(|root| !roots.contains(root)) {
            roots.push(root);
        }
    }
    roots
}

/// The last commit; `None` before the first one, and outside a repository.
pub async fn head(dir: &Path) -> Option<String> {
    git_line(dir, &["rev-parse", "--verify", "--quiet", "HEAD"]).await
}

/// The branch, also before its first commit; `HEAD` when detached, `NONE` outside a repository.
pub async fn branch(dir: &Path) -> String {
    if let Some(branch) = git_line(dir, &["symbolic-ref", "--short", "--quiet", "HEAD"]).await {
        return branch;
    }
    git_line(dir, &["rev-parse", "--abbrev-ref", "HEAD"]).await.unwrap_or_else(|| "NONE".into())
}

/// `owner/repo` of the remote `origin`, else of the first remote.
pub async fn repo_name(dir: &Path) -> Option<String> {
    let remotes = git_line(dir, &["remote"]).await?;
    let remote = remotes.lines().find(|name| *name == "origin").or(remotes.lines().next())?;
    let url = git_line(dir, &["remote", "get-url", remote]).await?;
    Some(owner_and_repo(&url))
}

fn owner_and_repo(url: &str) -> String {
    let url = url.trim_end_matches('/');
    let url = url.strip_suffix(".git").unwrap_or(url);
    // `git@host:owner/repo`
    let path = match url.split_once(':') {
        Some((_, path)) if !url.contains("://") => path,
        _ => url,
    };
    let parts: Vec<&str> = path.split('/').collect();
    parts[parts.len().saturating_sub(2)..].join("/")
}

/// The address of the remote `origin`.
pub async fn origin_url(dir: &Path) -> Option<String> {
    git_line(dir, &["remote", "get-url", "origin"]).await
}

/// Readable names and fixed prefixes in patches, whatever the configuration of the user.
const PLAIN_PATCH: [&str; 8] = ["-c", "core.quotePath=false", "-c", "diff.noprefix=false", "-c", "diff.mnemonicPrefix=false", "-c", "log.showSignature=false"];
/// No program that the configuration names for a patch.
const NO_PROGRAMS: [&str; 3] = ["--no-ext-diff", "--no-textconv", "--no-color"];

/// `git diff` or `git diff --cached` of a repository.
pub async fn diff(root: &Path, cached: bool) -> Result<String> {
    let mut args = PLAIN_PATCH.to_vec();
    args.extend(["diff", "--no-ext-diff", "--no-color"]);
    args.extend(cached.then_some("--cached"));
    git_text(root, &args).await
}

/// A commit or a range that a person or a model wrote. Git would take one with a dash in front for an option, and some write files.
fn revision(text: &str) -> Result<&str> {
    if text.is_empty() || text.starts_with('-') || text.contains(['\0', '\n']) {
        bail!("Not a git revision: {text}");
    }
    Ok(text)
}

/// Which commits [`log`] lists, from new to old.
#[derive(Clone, Copy, Debug, Default)]
pub struct LogOptions<'a> {
    /// For example `main..HEAD`; the history of `HEAD` without it.
    pub range: Option<&'a str>,
    pub count: Option<usize>,
    pub without_merges: bool,
    pub with_patch: bool,
}

/// `git log` with each commit in `format`, as `--pretty` takes it.
pub async fn log(dir: &Path, format: &str, options: LogOptions<'_>) -> Result<String> {
    let (format, count) = (format!("--pretty=format:{format}"), options.count.map(|count| format!("--max-count={count}")));
    let mut args = PLAIN_PATCH.to_vec();
    args.extend(["log", &format]);
    args.extend(NO_PROGRAMS);
    args.extend(count.as_deref());
    args.extend(options.without_merges.then_some("--no-merges"));
    args.extend(options.with_patch.then_some("--patch"));
    args.extend(options.range.map(revision).transpose()?);
    args.push("--");
    git_text(dir, &args).await
}

/// `git show` of one commit.
pub async fn show(dir: &Path, commit: &str, format: &str) -> Result<String> {
    let format = format!("--pretty=format:{format}");
    let mut args = PLAIN_PATCH.to_vec();
    args.extend(["show", &format]);
    args.extend(NO_PROGRAMS);
    args.extend([revision(commit)?, "--"]);
    git_text(dir, &args).await
}

/// The changes of a range such as `main...HEAD`, as a patch or as `--stat`.
pub async fn diff_range(dir: &Path, range: &str, stat: bool) -> Result<String> {
    let mut args = PLAIN_PATCH.to_vec();
    args.push("diff");
    args.extend(NO_PROGRAMS);
    args.extend(stat.then_some("--stat"));
    args.extend([revision(range)?, "--"]);
    git_text(dir, &args).await
}

/// The staged changes of every repository, and the unstaged ones, a text per file.
pub async fn file_diffs(roots: &[PathBuf], include_unstaged: bool) -> Vec<String> {
    let mut diffs = Vec::new();
    for root in roots {
        for cached in [true, false] {
            if !cached && !include_unstaged {
                continue;
            }
            match diff(root, cached).await {
                Ok(text) => diffs.extend(split_diff(&text).into_iter().map(str::to_string)),
                // A broken repository, whose .git was removed while it was open, must not hide the others.
                Err(error) => LOG.warn(format!("no diff of {}: {error}", root.display())),
            }
        }
    }
    diffs
}

/// Splits where a line starts a file. Lines of the files themselves start with a space, `+` or `-`.
fn split_diff(diff: &str) -> Vec<&str> {
    const HEADER: &str = "diff --git ";
    let mut starts: Vec<usize> = diff.starts_with(HEADER).then_some(0).into_iter().collect();
    starts.extend(diff.match_indices("\ndiff --git ").map(|(at, _)| at + 1));
    starts.iter().enumerate().map(|(index, start)| &diff[*start..starts.get(index + 1).copied().unwrap_or(diff.len())]).collect()
}

/// A path of `git status`: the state in the index and in the working tree.
#[derive(Debug, PartialEq, Eq)]
struct Entry {
    index: char,
    tree: char,
    path: String,
}

impl Entry {
    fn is_unmerged(&self) -> bool {
        matches!((self.index, self.tree), ('U', _) | (_, 'U') | ('A', 'A') | ('D', 'D'))
    }
}

/// The branch line without `## `, and the entries, of `git status --porcelain=v1 -b -z`.
fn parse_status(output: &str) -> (String, Vec<Entry>) {
    let mut branch = String::new();
    let mut entries = Vec::new();
    let mut records = output.split('\0');
    while let Some(record) = records.next() {
        if let Some(line) = record.strip_prefix("## ") {
            branch = line.strip_prefix("No commits yet on ").unwrap_or(line).to_string();
            continue;
        }
        let mut chars = record.chars();
        let (Some(index), Some(tree), Some(' ')) = (chars.next(), chars.next(), chars.next()) else { continue };
        if matches!(index, 'R' | 'C') || matches!(tree, 'R' | 'C') {
            // The path it had before is a record of its own.
            records.next();
        }
        entries.push(Entry { index, tree, path: chars.as_str().to_string() });
    }
    (branch, entries)
}

async fn status(root: &Path) -> Result<(String, Vec<Entry>)> {
    Ok(parse_status(&git_text(root, &["status", "--porcelain=v1", "--branch", "--untracked-files=all", "-z"]).await?))
}

/// Those of `paths`, relative to `dir`, that are or hold files with changes that are not committed.
pub async fn dirty(dir: &Path, paths: &[&str]) -> Result<Vec<String>> {
    // Git names files from the root of the repository, also when `dir` is a folder in it.
    let prefix = git_text(dir, &["rev-parse", "--show-prefix"]).await?;
    let prefix = prefix.trim_end_matches(['\r', '\n']);
    let mut args = vec!["--literal-pathspecs", "status", "--porcelain=v1", "--untracked-files=all", "--no-renames", "-z", "--"];
    args.extend(paths);
    let (_, changed) = parse_status(&git_text(dir, &args).await?);
    let changed: Vec<&str> = changed.iter().filter_map(|entry| entry.path.strip_prefix(prefix)).collect();
    let is_dirty = |path: &str| changed.iter().any(|changed| changed.strip_prefix(path).is_some_and(|rest| rest.is_empty() || rest.starts_with('/')));
    Ok(paths.iter().filter(|path| is_dirty(path)).map(|path| path.to_string()).collect())
}

/// `git status --porcelain -b` of every repository, sorted by path; `None` without one.
pub async fn status_porcelain(roots: &[PathBuf]) -> Result<Option<String>> {
    let mut texts = Vec::new();
    for root in roots {
        let (branch, mut entries) = status(root).await?;
        entries.sort_by(|a, b| js::compare(&a.path, &b.path));
        let lines = entries.iter().map(|entry| format!("{}{} {}", entry.index, entry.tree, entry.path));
        texts.push(std::iter::once(format!("## {branch}")).chain(lines).collect::<Vec<_>>().join("\n"));
    }
    Ok((!texts.is_empty()).then(|| texts.join("\n")))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct LineCounts {
    additions: u32,
    deletions: u32,
    is_binary: bool,
}

/// `git diff --numstat -z` by new path.
fn parse_numstat(output: &str) -> HashMap<String, LineCounts> {
    let mut counts = HashMap::new();
    let mut records = output.split('\0');
    while let Some(record) = records.next() {
        let mut fields = record.splitn(3, '\t');
        let (Some(additions), Some(deletions), Some(path)) = (fields.next(), fields.next(), fields.next()) else { continue };
        // An empty path: the old and the new path of a rename follow.
        let path = if path.is_empty() { records.nth(1).unwrap_or_default() } else { path };
        let count = LineCounts { additions: additions.parse().unwrap_or(0), deletions: deletions.parse().unwrap_or(0), is_binary: additions == "-" };
        counts.insert(path.to_string(), count);
    }
    counts
}

async fn line_counts(root: &Path) -> Result<HashMap<String, LineCounts>> {
    let base = if head(root).await.is_some() { "HEAD" } else { EMPTY_TREE };
    Ok(parse_numstat(&git_text(root, &["diff", "--no-ext-diff", "--numstat", "-z", base, "--"]).await?))
}

/// The lines of a file as git counts them.
async fn count_lines(path: PathBuf) -> u32 {
    let count = tokio::task::spawn_blocking(move || {
        let bytes = std::fs::read(path).ok()?;
        let ends = bytes.iter().filter(|byte| **byte == b'\n').count();
        u32::try_from(ends + usize::from(bytes.last().is_some_and(|byte| *byte != b'\n'))).ok()
    });
    count.await.ok().flatten().unwrap_or(0)
}

fn staged_status(state: char) -> &'static str {
    match state {
        'A' | 'C' => "added",
        'D' => "deleted",
        'R' => "renamed",
        _ => "modified",
    }
}

fn tree_status(state: char) -> &'static str {
    match state {
        'D' => "deleted",
        '?' => "untracked",
        'A' => "added",
        _ => "modified",
    }
}

/// The changed files of every repository with their line counts, sorted by path. A file with staged and unstaged changes
/// shows as unstaged. Paths are relative to the workspace folder that holds them.
pub async fn changed_files(roots: &[PathBuf], workspace_dirs: &[String]) -> Vec<GitChangedFile> {
    let mut files: IndexMap<String, GitChangedFile> = IndexMap::new();
    for root in roots {
        let (entries, counts) = match tokio::try_join!(status(root), line_counts(root)) {
            Ok(((_, entries), counts)) => (entries, counts),
            Err(error) => {
                LOG.warn(format!("no changed files of {}: {error}", root.display()));
                continue;
            }
        };
        for entry in entries {
            let staged = entry.tree == ' ' && !entry.is_unmerged();
            let status = match (entry.is_unmerged(), staged) {
                (true, _) => "modified",
                (_, true) => staged_status(entry.index),
                _ => tree_status(entry.tree),
            };
            let path = root.join(&entry.path);
            let uri = uri::from_path(&path);
            let filepath = uri::find_in_dirs(&uri, workspace_dirs).map_or_else(|_| entry.path.clone(), |found| found.relative_path_or_basename);
            let count = match counts.get(&entry.path) {
                Some(count) => *count,
                None if matches!(status, "added" | "untracked") => LineCounts { additions: count_lines(path).await, ..LineCounts::default() },
                None => LineCounts::default(),
            };
            let file = GitChangedFile {
                filepath: filepath.clone(),
                uri,
                status: status.into(),
                staged,
                additions: Some(count.additions),
                deletions: Some(count.deletions),
                is_binary: count.is_binary.then_some(true),
            };
            files.insert(filepath, file);
        }
    }
    let mut files: Vec<_> = files.into_values().collect();
    files.sort_by(|a, b| js::locale_compare(&a.filepath, &b.filepath));
    files
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    async fn run(dir: &Path, args: &[&str]) {
        let identity = ["-c", "user.name=Knox Test", "-c", "user.email=test@example.invalid", "-c", "commit.gpgsign=false", "-c", "init.defaultBranch=main"];
        git(dir, &[&identity[..], args].concat()).await.unwrap();
    }

    fn write(dir: &TempDir, name: &str, text: impl AsRef<[u8]>) {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[tokio::test]
    async fn a_repository_with_every_kind_of_change() {
        let dir = TempDir::new("git");
        for (name, text) in [("both.txt", "1\n2\n"), ("gone.txt", "1\n"), ("old name.txt", "1\n2\n3\n4\n5\n"), ("bin", "\0")] {
            write(&dir, name, text);
        }
        run(dir.path(), &["init", "--quiet"]).await;
        assert_eq!(branch(dir.path()).await, "main", "before the first commit");
        write(&dir, "first.txt", "a\nb");
        let dirs = [uri::from_path(dir.path())];
        let roots = roots(&[dir.path().to_path_buf(), dir.path().to_path_buf()]).await;
        assert_eq!(roots, [dir.path()]);
        let first = changed_files(&roots, &dirs).await;
        assert_eq!(first.iter().find(|file| file.filepath == "first.txt").unwrap().additions, Some(2));

        run(dir.path(), &["add", "--all"]).await;
        run(dir.path(), &["commit", "--quiet", "--message", "first"]).await;
        assert_eq!(status_porcelain(&roots).await.unwrap().unwrap(), "## main");

        write(&dir, "both.txt", "1\nx\n");
        run(dir.path(), &["add", "both.txt"]).await;
        write(&dir, "both.txt", "1\nx\ny\n");
        run(dir.path(), &["rm", "--quiet", "gone.txt"]).await;
        run(dir.path(), &["mv", "old name.txt", "new name.txt"]).await;
        write(&dir, "bin", "\0\0");
        write(&dir, "sub/größe.txt", "diff --git a/x b/y\n");

        let files = changed_files(&roots, &dirs).await;
        let short: Vec<_> = files
            .iter()
            .map(|file| (file.filepath.as_str(), file.status.as_str(), file.staged, file.additions.unwrap(), file.deletions.unwrap(), file.is_binary))
            .collect();
        assert_eq!(
            short,
            [
                ("bin", "modified", false, 0, 0, Some(true)),
                ("both.txt", "modified", false, 2, 1, None),
                ("gone.txt", "deleted", true, 0, 1, None),
                ("new name.txt", "renamed", true, 0, 0, None),
                ("sub/größe.txt", "untracked", false, 1, 0, None),
            ]
        );
        assert_eq!(files[4].uri, format!("{}/sub/gr%C3%B6%C3%9Fe.txt", dirs[0]));
        assert_eq!(status_porcelain(&roots).await.unwrap().unwrap(), "## main\n M bin\nMM both.txt\nD  gone.txt\nR  new name.txt\n?? sub/größe.txt");

        run(dir.path(), &["add", "sub"]).await;
        let staged = file_diffs(&roots, false).await;
        assert_eq!(staged.len(), 4, "a header in the text of a file starts no file: {staged:#?}");
        assert!(staged.iter().all(|diff| diff.starts_with("diff --git a/")));
        assert_eq!(file_diffs(&roots, true).await.len(), 6);
    }

    #[tokio::test]
    async fn files_with_changes_are_named_from_the_folder() {
        let dir = TempDir::new("git-dirty");
        run(dir.path(), &["init", "-q"]).await;
        for name in ["app/a.ts", "app/b [1].ts", "app/lib/c.ts", "a.ts"] {
            write(&dir, name, "1\n");
        }
        run(dir.path(), &["add", "--all"]).await;
        run(dir.path(), &["commit", "-q", "-m", "first"]).await;
        let app = dir.path().join("app");
        let paths = ["a.ts", "b [1].ts", "lib", "new.ts", "moved.ts"];
        assert!(dirty(&app, &paths).await.unwrap().is_empty());
        // Only the file of the same name outside of the folder.
        write(&dir, "a.ts", "2\n");
        assert!(dirty(&app, &paths).await.unwrap().is_empty());
        for name in ["app/b [1].ts", "app/lib/c.ts", "app/new.ts"] {
            write(&dir, name, "2\n");
        }
        run(dir.path(), &["mv", "app/a.ts", "app/moved.ts"]).await;
        assert_eq!(dirty(&app, &paths).await.unwrap(), paths);
        assert!(dirty(TempDir::new("git-dirty-none").path(), &paths).await.is_err());
    }

    #[tokio::test]
    async fn outside_a_repository() {
        let dir = TempDir::new("no-git");
        assert_eq!((root(dir.path()).await, branch(dir.path()).await.as_str(), repo_name(dir.path()).await), (None, "NONE", None));
        assert_eq!(status_porcelain(&[]).await.unwrap(), None);
        let broken = [dir.path().to_path_buf()];
        assert!(file_diffs(&broken, true).await.is_empty() && changed_files(&broken, &[]).await.is_empty());
    }

    #[tokio::test]
    async fn commits_and_ranges() {
        let dir = TempDir::new("git-range");
        run(dir.path(), &["init", "-q"]).await;
        for (name, text) in [("a.txt", "1\n"), ("größe.txt", "2\n")] {
            write(&dir, name, text);
            run(dir.path(), &["add", "."]).await;
            run(dir.path(), &["commit", "-q", "-m", &format!("Add {name}")]).await;
        }
        run(dir.path(), &["remote", "add", "origin", "https://example.com/o/r.git"]).await;
        let options = |range, count| LogOptions { range, count, ..LogOptions::default() };
        assert_eq!(log(dir.path(), "%s", options(None, None)).await.unwrap(), "Add größe.txt\nAdd a.txt");
        assert_eq!(log(dir.path(), "%s", options(Some("HEAD~1..HEAD"), None)).await.unwrap(), "Add größe.txt");
        let last = log(dir.path(), "%s", LogOptions { with_patch: true, without_merges: true, ..options(None, Some(1)) }).await.unwrap();
        assert!(last.starts_with("Add größe.txt\ndiff --git a/größe.txt b/größe.txt") && last.ends_with("+2\n"), "{last}");
        assert_eq!(show(dir.path(), "HEAD", "%s").await.unwrap(), last);
        assert!(diff_range(dir.path(), "HEAD~1...HEAD", false).await.unwrap().ends_with("+2\n"));
        assert!(diff_range(dir.path(), "HEAD~1...HEAD", true).await.unwrap().contains("1 file changed"));
        assert_eq!(origin_url(dir.path()).await.as_deref(), Some("https://example.com/o/r.git"));

        let target = dir.path().join("written");
        let option = format!("--output={}", target.display());
        assert!(show(dir.path(), &option, "%s").await.is_err());
        assert!(diff_range(dir.path(), &option, false).await.is_err());
        assert!(log(dir.path(), "%s", options(Some(&option), None)).await.is_err());
        assert!(show(dir.path(), "", "%s").await.is_err() && show(dir.path(), "none", "%s").await.is_err());
        assert!(!target.exists());
    }

    #[test]
    fn branch_lines_and_conflicts() {
        assert_eq!(parse_status("## No commits yet on topic\0").0, "topic");
        let (branch, entries) = parse_status("## main...origin/main [ahead 1]\0UU a\0AA b\0 A c\0");
        assert_eq!(branch, "main...origin/main [ahead 1]");
        assert_eq!(entries.iter().map(Entry::is_unmerged).collect::<Vec<_>>(), [true, true, false]);
    }

    #[test]
    fn the_name_of_a_remote() {
        for url in [
            "https://github.com/knoxchat/knoxcoder.git",
            "https://www.github.com/knoxchat/knoxcoder/",
            "git@github.com:knoxchat/knoxcoder.git",
            "ssh://git@host:22/knoxchat/knoxcoder",
        ] {
            assert_eq!(owner_and_repo(url), "knoxchat/knoxcoder", "{url}");
        }
    }
}
