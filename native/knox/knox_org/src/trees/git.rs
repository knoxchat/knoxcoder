// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Checkouts that are worktrees of the user's repository (`worktrees.ts`, ORG-021). They start at `HEAD` with a commit of what the user has
//! not committed; that commit is only on the branch of the ticket. The branch, index, stash and hooks of the user are not touched.

use super::store::look;
use super::{FileVersion, FileVersions, Sidecar, TicketTree, Trees, branch_name, cone_of, is_tree_path, number_of, place, setup, write_files};
use crate::changes::CapturedChange;
use crate::department::LOG;
use crate::files;
use crate::patch::{diff_hash, diffstat};
use crate::ports::Writes;
use crate::runner::output_of;
use crate::types::Ticket;
use anyhow::{Context, Result, bail, ensure};
use indexmap::IndexMap;
use knox_tools::subagent::isolation;
use knox_tools::worktree::{EnterOptions, Worktree};
use knox_util::{atomic, js};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};
use tokio::task::spawn_blocking;
use tokio::time::timeout;

/// For one `git`. It copies whole repositories, and may wait for a file system that does not answer.
const GIT_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// What `git` prints. The hooks of the user are for the work of the user, and do not run.
pub(crate) async fn git_bytes(dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let mut command = knox_util::git::command(dir);
    command.args(["-c", "core.hooksPath=/dev/null"]).args(args);
    let name = args.iter().find(|arg| !arg.starts_with('-')).unwrap_or(&"");
    output_of(command, &format!("git {name}"), GIT_TIMEOUT).await
}

pub(crate) async fn git(dir: &Path, args: &[&str]) -> Result<String> {
    Ok(String::from_utf8_lossy(&git_bytes(dir, args).await?).into_owned())
}

async fn head_of(dir: &Path) -> Result<String> {
    let head = git(dir, &["rev-parse", "HEAD"]).await?;
    let head = js::trim(&head);
    ensure!(re!(r"^[0-9a-f]{7,64}$").is_match(head), "there is no commit");
    Ok(head.into())
}

/// Everything that a new worktree gets from the user's tree: the commit, the changes to it, and the names, sizes and times of new files.
pub(super) async fn fingerprint(workspace: &Path) -> Result<String> {
    let head = head_of(workspace).await?;
    let changes = git_bytes(workspace, &["--no-optional-locks", "diff", "--no-ext-diff", "--no-textconv", "--binary", "HEAD"]).await?;
    let others = git(workspace, &["ls-files", "--others", "--exclude-standard", "-z"]).await?;
    let workspace = workspace.to_path_buf();
    let hash = move || {
        let mut hash = Sha256::new();
        hash.update(head);
        hash.update([0]);
        hash.update(changes);
        for path in others.split_terminator('\0') {
            hash.update(format!("\0{path}"));
            if let Ok(data) = fs::symlink_metadata(workspace.join(path)) {
                let time = data.modified().ok().and_then(|time| time.duration_since(UNIX_EPOCH).ok()).unwrap_or_default();
                hash.update(format!(":{}:{}", data.len(), time.as_nanos()));
            }
        }
        hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
    };
    Ok(spawn_blocking(hash).await?)
}

/// The files that git tracks.
pub(super) async fn tracked(workspace: &Path) -> Result<Vec<String>> {
    Ok(git(workspace, &["ls-files", "-z"]).await?.split_terminator('\0').map(str::to_string).collect())
}

/// A new worktree with what the user has not committed; the commit that a change in it is taken against. No hook of the user runs.
pub(super) async fn check_out(trees: &super::TreeOptions, session: &str, options: EnterOptions) -> Result<(Worktree, String)> {
    let make = async {
        let worktree = Worktree::enter(&*trees.editor, session, None, EnterOptions { without_hooks: true, ..options }).await?;
        // Without the edits of the user it would be the wrong tree.
        let made = match isolation::seed(&worktree, None).await {
            Ok(_) => head_of(worktree.path()).await,
            Err(error) => Err(error),
        };
        match made {
            Ok(base) => Ok((worktree, base)),
            Err(error) => {
                worktree.discard().await?;
                Err(error)
            }
        }
    };
    timeout(GIT_TIMEOUT, make).await.unwrap_or_else(|_| bail!("the checkout took longer than {} s", GIT_TIMEOUT.as_secs()))
}

/// Removes a worktree, and its branch when that starts with `ours`.
pub(super) async fn remove_worktree(workspace: &Path, path: &Path, linked: Vec<String>, ours: &str) -> Result<()> {
    let checkout = path.to_path_buf();
    let is_there = spawn_blocking(move || {
        setup::unlink(&checkout, &linked);
        // First, so that a removal which is cut short leaves no checkout that somebody goes on with.
        files::remove(&Sidecar::file(&checkout))?;
        look(&checkout).map(|data| data.is_some())
    })
    .await??;
    if !is_there {
        return Ok(());
    }
    let branch = git(path, &["symbolic-ref", "--short", "-q", "HEAD"]).await.unwrap_or_default();
    let by_git = async || git(workspace, &["worktree", "remove", "--force", "--force", "--", &path.to_string_lossy()]).await.is_ok();
    // On Windows the folder goes first: git takes a junction for a folder, and would delete what is behind one that could not be unlinked.
    let is_removed = cfg!(unix) && path.join(".git").exists() && by_git().await;
    if !is_removed || path.exists() {
        let folder = path.to_path_buf();
        match spawn_blocking(move || atomic::remove_folder(&folder)).await? {
            Err(error) if error.kind() != ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
        if cfg!(windows) {
            // `prune` leaves one that git was still making when it was killed.
            by_git().await;
        }
        if let Err(error) = git(workspace, &["worktree", "prune"]).await {
            LOG.info(format_args!("the worktrees are not pruned: {error}"));
        }
    }
    let branch = js::trim(&branch);
    if branch.starts_with(ours)
        && let Err(error) = git(workspace, &["branch", "-D", "--", branch]).await
    {
        LOG.info(format_args!("{branch} is not deleted: {error}"));
    }
    Ok(())
}

/// The modes of a changed file before and now, as git has them.
type Modes = (String, String);

fn is_exec(mode: &str) -> bool {
    mode == "100755"
}

/// What the worktree has changed. A link or a repository in it is refused: the pipeline reads and writes plain files, and would follow the
/// one and lose the other.
async fn changed(tree: &TicketTree) -> Result<IndexMap<String, Modes>> {
    isolation::stage_all(&tree.path).await.context("could not capture the worktree change (git add)")?;
    let excluded: Vec<String> = tree.linked.iter().map(|path| format!(":(exclude,literal){path}")).collect();
    let mut args = vec!["diff", "--cached", "--raw", "--no-abbrev", "--no-renames", "--ignore-submodules=none", "-z", &tree.base_commit, "--", "."];
    args.extend(excluded.iter().map(String::as_str));
    let raw = git(&tree.path, &args).await.context("could not capture the worktree change (git diff)")?;
    let mut changes = IndexMap::new();
    let mut fields = raw.split_terminator('\0');
    while let (Some(numbers), Some(path)) = (fields.next(), fields.next()) {
        // `:100644 100755 <sha> <sha> M`
        let mut numbers = numbers.trim_start_matches(':').split(' ');
        let (before, after) = (numbers.next().unwrap_or_default(), numbers.next().unwrap_or_default());
        ensure!(is_tree_path(path) && !path.contains('\u{fffd}'), "{path:?} is no name that a change can have");
        for mode in [before, after] {
            match mode {
                "120000" => bail!("{path} is a symlink; a change cannot add or alter one"),
                "160000" => bail!("{path} is a repository of its own; a change cannot add or alter one"),
                _ => {}
            }
        }
        changes.insert(path.to_string(), (before.to_string(), after.to_string()));
    }
    Ok(changes)
}

impl Trees {
    pub(super) async fn open_worktree(&self, ticket: &Ticket, path: PathBuf, sidecar: Option<Sidecar>) -> Result<TicketTree> {
        let workspace = &self.options.workspace;
        let known = tracked(workspace).await.unwrap_or_else(|error| {
            LOG.warn(format_args!("the files of {} are not known, so nothing is linked: {error}", workspace.display()));
            Vec::new()
        });
        let branch = branch_name(&ticket.id, &ticket.title)?;
        let mut tree = TicketTree { ticket_id: ticket.id.clone(), branch, path, ..TicketTree::default() };
        if let Some(sidecar) = sidecar
            && tree.path.join(".git").exists()
            && git(&tree.path, &["cat-file", "-e", &format!("{}^{{commit}}", sidecar.base)]).await.is_ok()
        {
            // The title may have changed since.
            let branch = git(&tree.path, &["symbolic-ref", "--short", "-q", "HEAD"]).await.unwrap_or_default();
            if js::trim(&branch).starts_with(&format!("knox/kx-{}-", number_of(&ticket.id)?)) {
                tree.branch = js::trim(&branch).into();
            }
            (tree.base_commit, tree.reused) = (sidecar.base.clone(), true);
            return self.furnish(tree, sidecar, None, known).await;
        }
        files::remove(&Sidecar::file(&tree.path))?;
        let sparse_paths = if known.len() > self.options.sparse_above { cone_of(&ticket.scope).unwrap_or_default() } else { Vec::new() };
        let options = EnterOptions {
            sparse_paths,
            path: Some(tree.path.clone()),
            branch: Some(tree.branch.clone()),
            root: Some(workspace.clone()),
            ..EnterOptions::default()
        };
        let (worktree, base) = check_out(&self.options, &format!("org-{}", ticket.id), options).await?;
        (tree.warning, tree.base_commit) = (worktree.warning, base.clone());
        self.furnish(tree, Sidecar { source: None, base, branch: None, sparse: None, linked: Vec::new() }, None, known).await
    }

    pub(super) async fn capture_worktree(&self, tree: &TicketTree) -> Result<CapturedChange> {
        let changes = changed(tree).await?;
        let patch = isolation::capture(&tree.worktree(&self.options.workspace), Some(&tree.base_commit), &tree.linked).await?;
        ensure!(patch.files.iter().all(|path| changes.contains_key(path)), "the worktree changed while its change was captured");
        Ok(CapturedChange { diffstat: diffstat(&patch.text), diff_hash: diff_hash(&patch.text), patch: patch.text, files: patch.files })
    }

    pub(super) async fn versions_of_worktree(&self, tree: &TicketTree, paths: &[String]) -> Result<FileVersions> {
        let changes = changed(tree).await?;
        let args = ["--literal-pathspecs", "ls-tree", "-z", &tree.base_commit, "--"];
        let paths_of_base = if paths.is_empty() {
            String::new()
        } else {
            git(&tree.path, &[&args[..], &paths.iter().map(String::as_str).collect::<Vec<_>>()].concat()).await?
        };
        // `100644 blob <sha>\t<path>`
        let modes: IndexMap<&str, &str> =
            paths_of_base.split_terminator('\0').filter_map(|entry| Some((entry.split_once('\t')?.1, entry.split_once(' ')?.0))).collect();
        let mut versions = FileVersions::new();
        for path in paths {
            let base = match modes.get(path.as_str()) {
                None => None,
                // As a checkout writes it: with the line ends that the user's settings ask for.
                Some(mode) => {
                    let bytes = git_bytes(&tree.path, &["cat-file", "--filters", &format!("{}:{path}", tree.base_commit)]).await?;
                    Some((bytes, is_exec(mode)))
                }
            };
            let at = place(&tree.path, path)?;
            let result = match spawn_blocking(move || fs::read(at)).await? {
                Err(error) if error.kind() == ErrorKind::NotFound => None,
                bytes => {
                    let mode = changes.get(path).map(|(_, mode)| mode.as_str()).or(modes.get(path.as_str()).copied());
                    Some((bytes.with_context(|| format!("cannot read {path}"))?, mode.is_some_and(is_exec)))
                }
            };
            versions.insert(path.clone(), FileVersion::of(base, result));
        }
        Ok(versions)
    }

    pub(super) async fn rebase_worktree(&self, tree: &TicketTree, writes: &Writes) -> Result<TicketTree> {
        let workspace = &self.options.workspace;
        let head = head_of(workspace).await.context("the workspace has no HEAD")?;
        let known = tracked(workspace).await?;
        let (path, linked) = (tree.path.clone(), tree.linked.clone());
        spawn_blocking(move || {
            setup::unlink(&path, &linked);
            // The old base is wrong now. A crash makes the checkout again, and never compares it with that.
            files::remove(&Sidecar::file(&path))
        })
        .await??;
        git(&tree.path, &["reset", "--hard", "-q", &head]).await?;
        // Also repositories that somebody made in it.
        git(&tree.path, &["clean", "-ffdq"]).await?;
        isolation::seed(&tree.worktree(workspace), None).await?;
        let base = head_of(&tree.path).await?;
        let sidecar = Sidecar { source: None, base: base.clone(), branch: None, sparse: None, linked: Vec::new() };
        let (path, record, writes) = (tree.path.clone(), sidecar.clone(), writes.clone());
        spawn_blocking(move || {
            // The base is on the disk before the change is put on top of it.
            record.write(&path)?;
            write_files(&path, &writes)
        })
        .await??;
        let tree = TicketTree { base_commit: base, reused: true, warning: None, linked: Vec::new(), ..tree.clone() };
        self.furnish(tree, sidecar, None, known).await
    }
}
