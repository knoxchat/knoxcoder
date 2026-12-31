// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Children that write each work in a git worktree of their own (K-025, `isolation.ts`).
//!
//! A worktree starts at `HEAD` with the uncommitted changes of the parent on top, committed as its base, so the child sees the files as
//! they are and its patch holds only its own changes. When the child is done, the patch is applied to the workspace, one child after the
//! other. A patch that does not fit any more, because another child changed the same lines, is a conflict: it stays on disk and nothing of
//! it is applied.
//!
//! The Department uses the same steps for its tickets: [`seed`], [`capture`] and [`merge`].

use super::pool::{PriorityGate, WorkKind, WorkRequest};
use crate::context::{CallOptions, ToolContext};
use crate::staged::StagedEdits;
use crate::worktree::{self, EnterOptions, Ran, Worktree};
use crate::write::{self, Step};
use anyhow::{Context as _, Result, anyhow, bail};
use knox_config::tool_names;
use knox_types::{CancellationToken, Ide};
use knox_util::log::Logger;
use knox_util::{js, uri};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tempfile::{Builder, NamedTempFile, TempDir};
use tokio::sync::oneshot;
use tokio::task::spawn_blocking;

const LOG: Logger = Logger("Subagent");

/// A patch that git can apply and that [`capture`] can read, whatever the user has set for `git diff`.
const PLAIN_PATCH: [&str; 6] = ["--no-ext-diff", "--no-textconv", "--no-color", "--src-prefix=a/", "--dst-prefix=b/", "--submodule=short"];

/// What `git` prints; the error is what it says.
async fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let Ran { stdout, stderr, ok } = worktree::git(dir, args).await;
    if ok { Ok(stdout) } else { Err(anyhow!(stderr)) }
}

async fn git_apply(dir: &Path, patch: &Path, options: &[&str]) -> Result<String> {
    git(dir, &[&["apply"], options, &[&*patch.to_string_lossy()]].concat()).await
}

/// Whether only some folders are checked out.
async fn is_sparse(dir: &Path) -> bool {
    git(dir, &["config", "--type=bool", "--get", "core.sparseCheckout"]).await.is_ok_and(|value| js::trim(&value) == "true")
}

/// Puts the files as they are now in the index of a worktree. In one with only some folders, git asks before it takes a file of another.
pub async fn stage_all(dir: &Path) -> Result<()> {
    let args: &[&str] = if is_sparse(dir).await { &["add", "--sparse", "-A"] } else { &["add", "-A"] };
    git(dir, args).await.map(drop)
}

/// What git says first.
fn first_line(error: &anyhow::Error) -> String {
    js::trim(&error.to_string()).split('\n').next().unwrap_or_default().to_string()
}

fn new_patch_file(label: &str, patch: &str) -> std::io::Result<NamedTempFile> {
    let dir = std::env::temp_dir().join("knox-subagent-patches");
    fs::create_dir_all(&dir)?;
    // Labels repeat: two workspaces both have a ticket "KX-1".
    let name = format!("{}-{}-", re!(r"[^a-zA-Z0-9_-]").replace_all(label, "_"), std::process::id());
    let file = Builder::new().prefix(&name).suffix(".patch").rand_bytes(8).tempfile_in(dir)?;
    let end = if patch.ends_with('\n') { "" } else { "\n" };
    fs::write(file.path(), format!("{patch}{end}"))?;
    Ok(file)
}

/// Copies files that git does not know. A folder is another repository, and sockets and pipes cannot be copied.
fn copy_untracked(from: &Path, to: &Path, files: &[String]) -> std::io::Result<()> {
    for file in files {
        let (source, target) = (from.join(file), to.join(file));
        let Ok(kind) = fs::symlink_metadata(&source).map(|data| data.file_type()) else { continue };
        if !kind.is_file() && !kind.is_symlink() {
            continue;
        }
        if let Some(folder) = target.parent() {
            fs::create_dir_all(folder)?;
        }
        if kind.is_symlink() {
            let link = fs::read_link(&source)?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(link, &target)?;
            #[cfg(windows)]
            std::os::windows::fs::symlink_file(link, &target)?;
        } else {
            fs::copy(&source, &target)?;
        }
    }
    Ok(())
}

/// Files that wait for the user's review: the child goes on from them, as its parent does.
fn copy_staged(staged: &StagedEdits, worktree: &Worktree) -> std::io::Result<usize> {
    let (workspace, mut count) = (worktree.workspace(), 0);
    for file in staged.list() {
        let path = uri::to_path(&file.file_uri);
        let (Ok(relative), Some(staged)) = (path.strip_prefix(&workspace), staged.get(&file.file_uri)) else { continue };
        let target = worktree.path().join(relative);
        match staged.after {
            Some(text) => {
                if let Some(folder) = target.parent() {
                    fs::create_dir_all(folder)?;
                }
                fs::write(target, text)?;
            }
            None => match fs::remove_file(target) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
                _ => {}
            },
        }
        count += 1;
    }
    Ok(count)
}

/// Brings the changes that the user has not committed into a new worktree and commits them there; how many there were
/// (`seedWorktreeWithLocalChanges`). An error says what could not be read or copied: the worktree is then not what the user sees (ORG-150).
pub async fn seed(worktree: &Worktree, staged: Option<Arc<StagedEdits>>) -> Result<usize> {
    let workspace = worktree.workspace();
    let tracked = git(&workspace, &[&["diff"], &PLAIN_PATCH[..], &["--binary", "HEAD"]].concat()).await;
    let others = git(&workspace, &["ls-files", "--others", "--exclude-standard", "-z"]).await;
    let (tracked, others) = match (tracked, others) {
        (Ok(tracked), Ok(others)) => (tracked, others),
        (Err(error), _) | (_, Err(error)) => bail!("could not read uncommitted edits: {}", first_line(&error)),
    };
    let untracked: Vec<String> = others.split('\0').filter(|file| !file.is_empty() && !file.contains("..")).map(str::to_string).collect();
    let mut count = untracked.len();
    let failed = |error: &dyn std::fmt::Display| anyhow!("could not seed worktree: {error}");
    let is_sparse = is_sparse(worktree.path()).await;
    if !js::trim(&tracked).is_empty() {
        count += 1;
        let patch = spawn_blocking(move || new_patch_file("seed", &tracked)).await.map_err(|error| failed(&error))?.map_err(|error| failed(&error))?;
        // Through the index, which also has the files of the folders that are not checked out.
        let options = if is_sparse { &["--whitespace=nowarn", "--index"][..] } else { &["--whitespace=nowarn"] };
        let applied = git_apply(worktree.path(), patch.path(), options).await;
        applied.map_err(|error| anyhow!("could not copy uncommitted edits into the worktree: {}", first_line(&error)))?;
    }
    let copied = spawn_blocking({
        let worktree = worktree.clone();
        move || {
            copy_untracked(&workspace, worktree.path(), &untracked)?;
            staged.map_or(Ok(0), |staged| copy_staged(&staged, &worktree))
        }
    });
    count += copied.await.map_err(|error| failed(&error))?.map_err(|error| failed(&error))?;
    if count == 0 {
        return Ok(0);
    }
    let identity = ["-c", "core.hooksPath=/dev/null", "-c", "user.name=knox", "-c", "user.email=knox@localhost", "-c", "commit.gpgsign=false"];
    let commit = [&identity[..], &["commit", "-q", "--no-verify", "--allow-empty", "-m", "knox-seed"]].concat();
    let baseline = async {
        stage_all(worktree.path()).await?;
        git(worktree.path(), &commit).await?;
        if is_sparse {
            git(worktree.path(), &["sparse-checkout", "reapply"]).await?;
        }
        anyhow::Ok(())
    };
    baseline.await.map_err(|error| anyhow!("could not baseline uncommitted edits: {}", first_line(&error)))?;
    Ok(count)
}

/// The changes of a worktree.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Patch {
    pub text: String,
    /// Relative to the root of the repository.
    pub files: Vec<String>,
}

/// Everything that changed since `base`, new and deleted files too (`captureWorktreePatch`). `None`: since `HEAD`; with a commit, work that
/// the child committed itself is in it. Paths in `exclude` are not. Fails when git does: a change that cannot be read is not an empty one.
pub async fn capture(worktree: &Worktree, base: Option<&str>, exclude: &[String]) -> Result<Patch> {
    let base = base.unwrap_or("HEAD");
    if base.starts_with('-') {
        bail!("\"{base}\" is not a git revision: it starts with a dash.");
    }
    let excluded: Vec<String> = exclude.iter().map(|path| format!(":(exclude,literal){path}")).collect();
    let mut paths = vec!["--"];
    if !excluded.is_empty() {
        paths.push(".");
        paths.extend(excluded.iter().map(String::as_str));
    }
    let failed = |command: &str, error: anyhow::Error| anyhow!("could not capture the worktree change (git {command}): {}", first_line(&error));
    let run = async |args: &[&str]| git(worktree.path(), args).await.map_err(|error| failed("diff", error));
    // `git add` refuses an exclude that names an ignored path; the diffs do not.
    stage_all(worktree.path()).await.map_err(|error| failed("add", error))?;
    let names = run(&[&["diff", "--cached", "--no-renames", "--name-only", "-z", base], &*paths].concat()).await?;
    let files: Vec<String> = names.split('\0').filter(|file| !file.is_empty()).map(str::to_string).collect();
    if files.is_empty() {
        return Ok(Patch::default());
    }
    let diff = [&["-c", "core.quotePath=false", "diff", "--cached"], &PLAIN_PATCH[..], &["--no-renames", "--binary", base]].concat();
    let text = run(&[&diff[..], &*paths].concat()).await?;
    if js::trim(&text).is_empty() {
        bail!("could not capture the worktree change: empty diff for {} changed file(s)", files.len());
    }
    Ok(Patch { text, files })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MergeStatus {
    Applied,
    /// The patch does not fit, and nothing of it is applied.
    Conflict,
    NoChanges,
    /// The child did not get to its end.
    Skipped,
    Error,
}

/// What became of a patch (`SubagentMergeResult`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Merge {
    pub status: MergeStatus,
    pub files: Vec<String>,
    /// Where a patch is that was not applied.
    pub patch_path: Option<PathBuf>,
    pub message: Option<String>,
}

impl Merge {
    fn new(status: MergeStatus, files: Vec<String>, message: Option<String>) -> Self {
        Self { status, files, patch_path: None, message }
    }

    /// What the parent reads (`formatMergeResult`).
    pub fn to_text(&self) -> String {
        let files = if self.files.is_empty() { "(none)".into() } else { self.files.join(", ") };
        let path = self.patch_path.as_deref().map(Path::to_string_lossy);
        let message = self.message.as_deref();
        match self.status {
            MergeStatus::Applied => format!("Merge: applied to workspace ({files})."),
            MergeStatus::NoChanges => "Merge: child made no file changes.".into(),
            MergeStatus::Skipped => {
                let reason = message.filter(|message| !message.is_empty()).map(|message| format!(" ({message})")).unwrap_or_default();
                format!("Merge: skipped{reason}.")
            }
            MergeStatus::Conflict => format!(
                "Merge: CONFLICT — patch not applied ({files}). Patch kept at {}. Reason:\n{}",
                path.unwrap_or_default(),
                message.unwrap_or("overlapping edits")
            ),
            MergeStatus::Error => {
                let path = path.map(|path| format!(" (patch at {path})")).unwrap_or_default();
                format!("Merge: ERROR {}{path}", message.unwrap_or_default())
            }
        }
    }
}

/// Why a patch was not applied.
enum Refusal {
    Conflict(String),
    Error(String),
}

impl<E: std::fmt::Display> From<E> for Refusal {
    fn from(error: E) -> Self {
        Self::Error(error.to_string())
    }
}

fn conflict(error: &anyhow::Error) -> Refusal {
    Refusal::Conflict(js::trim(&error.to_string()).split('\n').take(6).collect::<Vec<_>>().join("\n"))
}

/// Applies a patch of text through the editor, so that it fits the text of an open file that is not saved, and the file shows the result.
async fn merge_text(ide: &dyn Ide, root: &Path, patch: &Path, files: &[String]) -> Result<(), Refusal> {
    let mut steps = Vec::new();
    for file in files {
        let uri = uri::from_path(&root.join(file));
        // It cannot be read: it is new, or the patch will not fit.
        let before = ide.read_file(&uri).await.ok();
        steps.push(Step { uri, before, after: None });
    }
    let (scratch, mut steps) = spawn_blocking({
        let files = files.to_vec();
        move || -> std::io::Result<(TempDir, Vec<Step>)> {
            let scratch = Builder::new().prefix("knox-merge-").tempdir()?;
            for (file, step) in files.iter().zip(&steps) {
                if let Some(text) = &step.before {
                    let copy = scratch.path().join(file);
                    fs::create_dir_all(copy.parent().unwrap_or(scratch.path()))?;
                    fs::write(copy, text)?;
                }
            }
            Ok((scratch, steps))
        }
    })
    .await??;
    git_apply(scratch.path(), patch, &["--check"]).await.map_err(|error| conflict(&error))?;
    git_apply(scratch.path(), patch, &[]).await.map_err(|error| js::trim(&error.to_string()).to_string())?;
    for (file, step) in files.iter().zip(&mut steps) {
        step.after = match fs::read_to_string(scratch.path().join(file)) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            text => Some(text?),
        };
    }
    steps.retain(|step| step.before.is_some() || step.after.is_some());
    write::write_all(ide, &steps, &CancellationToken::new()).await?;
    Ok(())
}

/// Applies a patch with git, straight to the files.
async fn merge_on_disk(root: &Path, patch: &Path) -> Result<(), Refusal> {
    git_apply(root, patch, &["--check"]).await.map_err(|error| conflict(&error))?;
    git_apply(root, patch, &[]).await.map_err(|error| js::trim(&error.to_string()).to_string())?;
    Ok(())
}

/// Bytes, modes and links have no text that an editor could write.
fn needs_git(patch: &str) -> bool {
    re!(r"(?m)^(?:GIT binary patch|(?:old|new) mode |(?:new|deleted) file mode 120000|index [0-9a-f.]+ 120000)").is_match(patch)
}

/// Applies a patch to the files under `root`, all of it or nothing (`mergePatchIntoWorkspace`). `turns` lets one merge run at a time. One
/// that has begun goes on to its end when the caller is dropped.
pub async fn merge(ide: Arc<dyn Ide>, turns: &PriorityGate, root: PathBuf, patch: Patch, label: &str) -> Merge {
    if js::trim(&patch.text).is_empty() {
        return Merge::new(MergeStatus::NoChanges, Vec::new(), None);
    }
    let files = patch.files.clone();
    let turn = match turns.acquire(WorkRequest::new(WorkKind::Task, 0, label), &CancellationToken::new()).await {
        Ok(turn) => turn,
        Err(stopped) => return Merge::new(MergeStatus::Error, files, Some(stopped.to_string())),
    };
    let label = label.to_string();
    let merging = tokio::spawn(async move {
        let _turn = turn;
        let is_text = !needs_git(&patch.text);
        let file = match spawn_blocking(move || new_patch_file(&label, &patch.text)).await.map_err(Into::into).and_then(|file| file) {
            Ok(file) => file,
            Err(error) => return Merge::new(MergeStatus::Error, patch.files, Some(error.to_string())),
        };
        let applied = if is_text { merge_text(&*ide, &root, file.path(), &patch.files).await } else { merge_on_disk(&root, file.path()).await };
        let (status, message) = match applied {
            Ok(()) => return Merge::new(MergeStatus::Applied, patch.files, None),
            Err(Refusal::Conflict(message)) => (MergeStatus::Conflict, message),
            Err(Refusal::Error(message)) => (MergeStatus::Error, message),
        };
        // The work of the child is only in the patch now.
        let patch_path = match file.keep() {
            Ok((_, path)) => Some(path),
            Err(error) => {
                LOG.error(format_args!("A patch that was not applied is lost: {error}"));
                None
            }
        };
        Merge { patch_path, ..Merge::new(status, patch.files, Some(message)) }
    });
    merging.await.unwrap_or_else(|error| Merge::new(MergeStatus::Error, files, Some(error.to_string())))
}

/// The policy of the parent about the files of a patch, by their paths in the workspace: in the worktree, a rule with an absolute path did
/// not see them, and a command may have written what the tools may not.
async fn check_targets(cx: &ToolContext, root: &Path, files: &[String]) -> Result<()> {
    let dirs = match &cx.options.workspace_dirs {
        Some(dirs) => dirs.clone(),
        None => cx.ide.workspace_dirs().await?,
    };
    for file in files {
        write::check_place(cx, tool_names::APPLY_PATCH, &uri::from_path(&root.join(file)), &dirs)?;
    }
    Ok(())
}

/// The context of a child in a worktree. What it writes there is not staged: the merge is.
async fn child_context(cx: &ToolContext, worktree: &Worktree) -> Result<ToolContext> {
    let parent_dirs = match &cx.options.workspace_dirs {
        Some(dirs) => dirs.clone(),
        None => cx.ide.workspace_dirs().await?,
    };
    // Its own folder comes first: relative paths mean that one. Rules know a file by its path in either.
    let dirs = std::iter::once(worktree.worktree_uri.clone()).chain(parent_dirs).collect();
    let options = CallOptions { workspace_dirs: Some(dirs), ..(*cx.options).clone() };
    let ide = worktree.unseen_ide(Arc::clone(cx.unstaged.as_ref().unwrap_or(&cx.ide)));
    Ok(ToolContext { ide, options: Arc::new(options), staged: None, unstaged: None, ..cx.clone() })
}

/// Runs `work` in a worktree of its own and merges what it changed (`runInWorktree`). When `is_done` says that the work did not get to its
/// end, nothing is merged. The worktree goes away in the end, also when the future is dropped; it stays when its changes cannot be read.
pub async fn run_in_worktree<T, F: Future<Output = T>>(
    cx: &ToolContext,
    label: &str,
    work: impl FnOnce(ToolContext) -> F,
    is_done: impl FnOnce(&T) -> bool,
) -> Result<(T, Merge)> {
    let subagents = &cx.services.subagents;
    let unique = format!("{:08x}", fastrand::u32(..));
    let session = format!("{unique}{}", cx.soul.session_id.as_deref().unwrap_or("session"));

    // The keeper removes the worktree once it hears that it is not needed any more, or hears nothing because this future is gone.
    let (entered, enters) = oneshot::channel();
    let (keep, kept) = oneshot::channel::<bool>();
    let keeper = tokio::spawn({
        let ide = Arc::clone(&cx.ide);
        async move {
            let worktree = match Worktree::enter(&*ide, &session, None, EnterOptions::default()).await {
                Ok(worktree) => worktree,
                Err(error) => return drop(entered.send(Err(error))),
            };
            drop(entered.send(Ok(worktree.clone())));
            if kept.await.unwrap_or(false) {
                return;
            }
            if let Err(error) = worktree.discard().await {
                LOG.warn(format_args!("The worktree {} was not removed: {error:#}", worktree.worktree_path));
            }
        }
    });
    let worktree = enters.await.context("the worktree was not made")??;

    let seeded = seed(&worktree, cx.staged.clone()).await;
    let result = work(child_context(cx, &worktree).await?).await;
    let mut must_stay = false;
    let merged = if !is_done(&result) {
        Merge::new(MergeStatus::Skipped, Vec::new(), Some("child did not complete".into()))
    } else {
        match capture(&worktree, None, &[]).await {
            Err(error) => {
                must_stay = true;
                Merge::new(MergeStatus::Error, Vec::new(), Some(format!("{error}. The worktree is kept at {}.", worktree.worktree_path)))
            }
            Ok(patch) => {
                let label = format!("{label}-{unique}");
                let mut merged = match check_targets(cx, &worktree.workspace(), &patch.files).await {
                    Ok(()) => merge(Arc::clone(&cx.ide), &subagents.merges, worktree.workspace(), patch, &label).await,
                    Err(refused) => refuse(patch, &label, &refused),
                };
                if let Err(warning) = seeded {
                    LOG.warn(format_args!("A child did not see all changes of the workspace: {warning}"));
                    let parts = [merged.message.take(), Some(warning.to_string())];
                    merged.message = Some(parts.into_iter().flatten().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n"));
                }
                merged
            }
        }
    };
    // A keeper that is gone has nothing to remove.
    let _ = keep.send(must_stay);
    if let Err(error) = keeper.await {
        LOG.warn(format_args!("The worktree {} was not removed: {error}", worktree.worktree_path));
    }
    Ok((result, merged))
}

/// Keeps the patch that the policy does not allow, for the user.
fn refuse(patch: Patch, label: &str, reason: &anyhow::Error) -> Merge {
    let kept = new_patch_file(label, &patch.text).map_err(anyhow::Error::from).and_then(|file| Ok(file.keep()?.1));
    let patch_path = kept.inspect_err(|error| LOG.error(format_args!("A patch that was not applied is lost: {error}"))).ok();
    Merge { patch_path, ..Merge::new(MergeStatus::Error, patch.files, Some(reason.to_string())) }
}

#[cfg(test)]
mod tests;
