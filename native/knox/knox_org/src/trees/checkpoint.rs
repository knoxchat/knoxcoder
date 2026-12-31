// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Checkouts without git (`checkpointTrees.ts`, ORG-190): a copy of the user's folder from the [store](super::store), whose change is what
//! differs from the tree that it was copied from. `git` is asked, when it is there, only for the files that it tracks despite an ignore
//! rule.

use super::diff::patch;
use super::git::git;
use super::store::{OpenStore, TreeBase, TreeEntry, is_in_cone, stat_file};
use super::{Checkouts, FileVersion, FileVersions, InUse, Sidecar, TicketTree, Trees, branch_name, cone_of, is_tree_path, setup, write_files};
use crate::changes::CapturedChange;
use crate::department::LOG;
use crate::files;
use crate::patch::{diff_hash, diffstat};
use crate::ports::Writes;
use crate::rounds::needed_contents;
use crate::types::{Ticket, TreeSource};
use anyhow::{Context, Result, ensure};
use knox_util::atomic;
use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::timeout;

/// The files that git tracks though a rule excludes them; none without git.
async fn tracked_but_ignored(workspace: &Path) -> Vec<String> {
    const LIMIT: Duration = Duration::from_secs(30);
    if !workspace.join(".git").exists() {
        return Vec::new();
    }
    let listed = timeout(LIMIT, git(workspace, &["ls-files", "-z", "-c", "-i", "--exclude-standard"])).await;
    let listed = listed.unwrap_or_else(|_| Err(anyhow::anyhow!("git did not answer"))).unwrap_or_else(|error| {
        LOG.warn(format_args!("tracked files that a rule ignores are not in the tree: {error}"));
        String::new()
    });
    listed.split_terminator('\0').filter(|path| is_tree_path(path)).map(str::to_string).collect()
}

/// Removes a copy with what is beside it. The file that says what it is goes first.
fn remove(path: &Path, linked: &[String]) -> Result<()> {
    files::remove(&Sidecar::file(path))?;
    setup::unlink(path, linked);
    files::remove(&stat_file(path))?;
    match atomic::remove_folder(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error).with_context(|| format!("cannot remove {}", path.display())),
        _ => Ok(()),
    }
}

/// Which folders a copy of a tree has.
pub(super) enum Folders {
    All,
    Cone(Option<Vec<String>>),
    /// Those of a scope, when the tree has more files than this.
    Scope(Vec<String>, usize),
}

impl Checkouts {
    /// Copies the tree of the user as it is now to `held`, in the place of what is there. `held` keeps the contents until the copy has its
    /// sidecar.
    pub(super) async fn copy(
        self: &Arc<Self>,
        workspace: &Path,
        held: Arc<InUse>,
        linked: Vec<String>,
        folders: Folders,
    ) -> Result<(Arc<TreeBase>, Option<Vec<String>>)> {
        let include = tracked_but_ignored(workspace).await;
        let workspace = workspace.to_path_buf();
        self.store
            .work(move |store| {
                remove(&held.path, &linked)?;
                let base = store.freeze(&workspace, &include)?;
                held.is_made_of(&base);
                let cone = match folders {
                    Folders::All => None,
                    Folders::Cone(cone) => cone,
                    Folders::Scope(scope, limit) => cone_of(&scope).filter(|_| base.files.len() > limit),
                };
                store.checkout(&base, &held.path, &workspace, cone.as_deref())?;
                Ok((Arc::new(base), cone))
            })
            .await
    }

    /// The hash of the tree that a copy would have now.
    pub(super) async fn fingerprint(&self, workspace: &Path) -> Result<String> {
        let include = tracked_but_ignored(workspace).await;
        let workspace = workspace.to_path_buf();
        self.store.work(move |store| Ok(store.freeze(&workspace, &include)?.hash)).await
    }

    /// Removes a copy, after the work on it that goes on.
    pub(super) async fn remove_copy(&self, path: PathBuf, linked: Vec<String>) -> Result<()> {
        self.store.work(move |_| remove(&path, &linked)).await
    }

    /// Deletes trees and contents that no checkout and no round needs.
    pub(super) async fn collect_contents(self: &Arc<Self>) -> Result<()> {
        if !self.store.dir().exists() {
            return Ok(());
        }
        let checkouts = Arc::clone(self);
        let work = move |store: &OpenStore| store.collect(&checkouts.bases()?, || needed_contents(checkouts.store.dir()));
        let (trees, contents) = self.store.work(work).await?;
        if trees + contents > 0 {
            LOG.info(format_args!("removed {trees} old tree(s) and {contents} file content(s)"));
        }
        Ok(())
    }
}

fn paths_of(base: &TreeBase) -> Vec<String> {
    base.files.keys().cloned().collect()
}

impl Trees {
    pub(super) async fn open_copy(&self, ticket: &Ticket, path: PathBuf, sidecar: Option<Sidecar>) -> Result<TicketTree> {
        let mut tree = TicketTree { ticket_id: ticket.id.clone(), path, source: Some(TreeSource::Checkpoint), ..TicketTree::default() };
        if let Some(sidecar) = sidecar {
            let hash = sidecar.base.clone();
            if let Some(base) = self.checkouts.store.work(move |store| Ok(store.load(&hash))).await? {
                tree.branch = sidecar.branch.clone().unwrap_or_default();
                (tree.base_commit, tree.reused) = (sidecar.base.clone(), true);
                let known = paths_of(&base);
                return self.furnish(tree, sidecar, Some(Arc::new(base)), known).await;
            }
        }
        tree.branch = branch_name(&ticket.id, &ticket.title)?;
        let linked = Sidecar::read(&tree.path).map(|sidecar| sidecar.linked).unwrap_or_default();
        let folders = Folders::Scope(ticket.scope.clone(), self.options.sparse_above);
        self.copy_again(tree, linked, folders, None).await
    }

    /// Makes the checkout from the user's tree, with `writes` on top.
    async fn copy_again(&self, mut tree: TicketTree, linked: Vec<String>, folders: Folders, writes: Option<Writes>) -> Result<TicketTree> {
        let held = Arc::new(self.checkouts.hold(&tree.path));
        let (base, sparse) = self.checkouts.copy(&self.options.workspace, Arc::clone(&held), linked, folders).await?;
        let sidecar = Sidecar { source: tree.source, base: base.hash.clone(), branch: Some(tree.branch.clone()), sparse, linked: Vec::new() };
        if let Some(writes) = writes {
            let (path, sidecar) = (tree.path.clone(), sidecar.clone());
            // The base is on the disk before the change is put on top of it.
            tokio::task::spawn_blocking(move || sidecar.write(&path).and_then(|()| write_files(&path, &writes))).await??;
        }
        tree.base_commit.clone_from(&base.hash);
        let known = paths_of(&base);
        self.furnish(tree, sidecar, Some(base), known).await
    }

    /// The tree that a checkout was copied from, and the folders that it has.
    async fn origin(&self, tree: &TicketTree) -> Result<(Arc<TreeBase>, Option<Vec<String>>)> {
        let sidecar =
            Sidecar::read(&tree.path).filter(|sidecar| sidecar.base == tree.base_commit).with_context(|| format!("no checkout for {}", tree.ticket_id))?;
        let known = self.live.lock().get(&tree.ticket_id).and_then(|live| live.base.clone()).filter(|base| base.hash == sidecar.base);
        let base = match known {
            Some(base) => base,
            None => {
                let hash = sidecar.base.clone();
                let base = self.checkouts.store.work(move |store| Ok(store.load(&hash))).await?;
                Arc::new(base.with_context(|| format!("the tree that the checkout of {} is made of is gone", tree.ticket_id))?)
            }
        };
        Ok((base, sidecar.sparse))
    }

    pub(super) async fn capture_copy(&self, tree: &TicketTree) -> Result<CapturedChange> {
        let (base, cone) = self.origin(tree).await?;
        let (path, linked) = (tree.path.clone(), tree.linked.clone());
        let work = move |store: &OpenStore| {
            let changes = store.changes(&base, &path, &linked, cone.as_deref())?;
            Ok((patch(store, &changes)?, changes))
        };
        let (patch, changes) = self.checkouts.store.work(work).await?;
        let mut lines = diffstat(&patch);
        let files: Vec<String> = changes.into_iter().map(|change| change.path).collect();
        let diffstat = files.iter().map(|path| (path.clone(), lines.swap_remove(path).unwrap_or_default())).collect();
        Ok(CapturedChange { diff_hash: diff_hash(&patch), patch, files, diffstat })
    }

    pub(super) async fn versions_of_copy(&self, tree: &TicketTree, paths: &[String]) -> Result<FileVersions> {
        let (base, cone) = self.origin(tree).await?;
        let (path, linked, paths) = (tree.path.clone(), tree.linked.clone(), paths.to_vec());
        let work = move |store: &OpenStore| {
            let changes = store.changes(&base, &path, &linked, cone.as_deref())?;
            let changed: HashMap<&str, Option<&TreeEntry>> = changes.iter().map(|change| (change.path.as_str(), change.after.as_ref())).collect();
            let mut versions = FileVersions::new();
            for path in &paths {
                ensure!(is_in_cone(path, cone.as_deref()), "{path} is not in the checkout");
                let before = base.files.get(path);
                let after = changed.get(path.as_str()).copied().unwrap_or(before);
                let read = |entry: Option<&TreeEntry>| -> Result<Option<(Vec<u8>, bool)>> {
                    let Some(entry) = entry else { return Ok(None) };
                    ensure!(!entry.is_on_disk(), "{path} is too large for a change");
                    Ok(Some((store.read(&entry.sha)?, entry.is_exec())))
                };
                versions.insert(path.clone(), FileVersion::of(read(before)?, read(after)?));
            }
            Ok(versions)
        };
        self.checkouts.store.work(work).await
    }

    pub(super) async fn rebase_copy(&self, tree: &TicketTree, writes: &Writes) -> Result<TicketTree> {
        let sidecar = Sidecar::read(&tree.path).with_context(|| format!("no checkout for {}", tree.ticket_id))?;
        let linked = [tree.linked.clone(), sidecar.linked].concat();
        let tree = TicketTree { reused: true, warning: None, linked: Vec::new(), ..tree.clone() };
        self.copy_again(tree, linked, Folders::Cone(sidecar.sparse), Some(writes.clone())).await
    }
}
