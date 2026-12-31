// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The trees that tickets are worked on in, and those where the queue verifies a change (`worktrees.ts`, `ticketTrees.ts`).
//!
//! A ticket has one checkout, `<org dir>/worktrees/kx-<n>` (contract I-9), which starts as the tree of the user with everything that is
//! not committed. Every session of the ticket works in it, and its change is what differs from that start: the hash of the change moves
//! exactly when the work does. There are two kinds: a worktree of git ([`git`], ORG-021) on the branch `knox/kx-<n>-<slug>`, and a copy
//! from the [store](store) that needs no repository ([`checkpoint`], ORG-190). A ticket keeps the kind that it began with.
//!
//! What a checkout needs to outlive the process is in `kx-<n>.json` beside it, where no seat can write. A checkout without that file was
//! not finished, and is made again.

mod checkpoint;
pub mod diff;
mod git;
pub mod ignore;
mod queue_tree;
mod setup;
pub mod store;
mod threads;

use crate::changes::CapturedChange;
use crate::chart::TreeSetup;
use crate::department::LOG;
use crate::files;
use crate::ports::{CommandRunner, QueueTree, VerifyPurpose, VerifyTarget, Writes};
use crate::preflight;
use crate::store::{OrgStore, org_root, project_id};
use crate::types::{Ticket, TicketState, TreeSource};
use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use indexmap::IndexMap;
use knox_tools::worktree::Worktree;
use knox_types::{Ide, WorkspaceCheckpoints};
use knox_util::{clock, js};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Weak};
use store::{TreeBase, TreeStore, look};
use tokio::sync::OwnedMutexGuard;
use tokio::task::spawn_blocking;
use unicode_normalization::UnicodeNormalization;

/// Above this many files, a checkout has only the folders of the scope.
const MANY_FILES: usize = 20_000;

/// The checkout of a ticket (`TicketWorktree`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TicketTree {
    pub ticket_id: String,
    pub branch: String,
    pub path: PathBuf,
    /// What the change is taken against: a commit, or the hash of a tree.
    pub base_commit: String,
    /// `None` is git.
    pub source: Option<TreeSource>,
    /// It was there already.
    pub reused: bool,
    /// Why it may not be runnable.
    pub warning: Option<String>,
    /// Links into the tree of the user, which are never part of the change (ORG-151).
    pub linked: Vec<String>,
}

impl TicketTree {
    /// The editor for the seats that work here: files and commands of the workspace are those of the checkout.
    pub fn editor(&self, workspace: &Path, editor: Arc<dyn Ide>) -> Arc<dyn Ide> {
        self.worktree(workspace).ide(editor)
    }

    /// What to verify for the author of the change (`worktree`) or for QA (`tests`).
    pub fn target(&self, purpose: VerifyPurpose) -> VerifyTarget {
        VerifyTarget { root: self.path.clone(), purpose, note: self.warning.clone() }
    }

    fn worktree(&self, workspace: &Path) -> Worktree {
        Worktree::at(workspace, &self.path, &format!("org-{}", self.ticket_id), &self.branch)
    }
}

/// One file of a change, exactly (ORG-189); `None` is absent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileVersion {
    pub base: Option<String>,
    pub result: Option<String>,
    /// One of the two is no text: both are a [token](crate::ports::binary_token), and are never merged.
    pub is_binary: bool,
    /// Of a binary file. A round of 2.x does not have them.
    pub base_bytes: Option<Vec<u8>>,
    /// What lands of a binary file.
    pub bytes: Option<Vec<u8>>,
    pub was_exec: bool,
    pub is_exec: bool,
}

impl FileVersion {
    /// From the bytes of both sides and whether each is executable.
    pub(crate) fn of(base: Option<(Vec<u8>, bool)>, result: Option<(Vec<u8>, bool)>) -> Self {
        let [was_exec, is_exec] = [&base, &result].map(|side| side.as_ref().is_some_and(|(_, exec)| *exec));
        let is_text = |side: &Option<(Vec<u8>, bool)>| side.as_ref().is_none_or(|(bytes, _)| diff::exact_text(bytes).is_some());
        if !is_text(&base) || !is_text(&result) {
            let token = |side: &Option<(Vec<u8>, bool)>| side.as_ref().map(|(bytes, _)| crate::ports::binary_token(&knox_util::crypto::sha256_hex(bytes)));
            let (before, after) = (token(&base), token(&result));
            let [base_bytes, bytes] = [base, result].map(|side| side.map(|(bytes, _)| bytes));
            return Self { base: before, result: after, is_binary: true, base_bytes, bytes, was_exec, is_exec };
        }
        let text = |side: Option<(Vec<u8>, bool)>| side.and_then(|(bytes, _)| String::from_utf8(bytes).ok());
        Self { base: text(base), result: text(result), was_exec, is_exec, ..Self::default() }
    }

    /// The change makes it executable, or no longer.
    pub fn new_mode(&self) -> Option<bool> {
        (self.result.is_some() && self.is_exec != self.was_exec).then_some(self.is_exec)
    }

    pub fn base_contents(&self) -> Option<&[u8]> {
        if self.is_binary { self.base_bytes.as_deref() } else { self.base.as_deref().map(str::as_bytes) }
    }

    pub fn contents(&self) -> Option<&[u8]> {
        if self.is_binary { self.bytes.as_deref() } else { self.result.as_deref().map(str::as_bytes) }
    }
}

pub type FileVersions = IndexMap<String, FileVersion>;

/// The change as it was made, for a tree that has the same base.
impl From<&FileVersions> for Writes {
    fn from(versions: &FileVersions) -> Self {
        let mut writes = Self::default();
        for (path, version) in versions {
            match version.is_binary {
                true => drop(writes.bytes.insert(path.clone(), version.bytes.clone())),
                false => drop(writes.texts.insert(path.clone(), version.result.clone())),
            }
            writes.modes.extend(version.new_mode().map(|is_exec| (path.clone(), is_exec)));
        }
        writes
    }
}

/// The checkouts of the tickets of one repo (`TicketWorktreeManager`).
#[async_trait]
pub trait TicketTrees: Send + Sync {
    /// The checkout of a ticket, a new one when it has none.
    async fn open(&self, ticket: &Ticket) -> Result<TicketTree>;
    /// Its change as it is now. An error when it has something that no change can: a link, or another repository.
    async fn capture(&self, tree: &TicketTree) -> Result<CapturedChange>;
    /// These files before the change and now.
    async fn versions(&self, tree: &TicketTree, paths: &[String]) -> Result<FileVersions>;
    /// Puts files into a checkout, never through a link or outside of it. An error may leave some of them written.
    async fn write(&self, tree: &TicketTree, writes: &Writes) -> Result<()>;
    /// Starts the checkout again from the tree of the user as it is now, with `writes` as the change (ORG-061): after a conflict or a red
    /// integration the author works on what is really there.
    async fn rebase(&self, tree: &TicketTree, writes: &Writes) -> Result<TicketTree>;
    /// Removes the checkout of a ticket, if there is one.
    async fn release(&self, ticket_id: &str) -> Result<()>;
    /// The state of the user's tree, as a hash of what a new checkout would have; `None` when it is not known. The error says for people why
    /// there can be no checkouts here.
    async fn fingerprint(&self) -> Result<Option<String>, String>;
    /// Removes the checkouts of tickets that are done or cancelled, and what a crash left; the ids of the tickets.
    async fn collect(&self, store: &OrgStore) -> Result<Vec<String>>;
}

// Names

/// The part of a title that is in the name of the branch.
fn slug(title: &str) -> String {
    let plain: String = title.to_lowercase().nfkd().collect();
    let words = re!(r"[^a-z0-9]+").replace_all(&plain, "-");
    let words = words.trim_matches('-');
    // Only ASCII is left.
    let cut = words[..words.len().min(32)].trim_end_matches('-');
    if cut.is_empty() { "ticket".into() } else { cut.into() }
}

fn number_of(ticket_id: &str) -> Result<&str> {
    let number = re!(r"^KX-([1-9]\d{0,8})$").captures(ticket_id).and_then(|parts| parts.get(1));
    Ok(number.with_context(|| format!("not a ticket id: {ticket_id}"))?.as_str())
}

/// `knox/kx-12-add-verbose-flag`.
pub fn branch_name(ticket_id: &str, title: &str) -> Result<String> {
    Ok(format!("knox/kx-{}-{}", number_of(ticket_id)?, slug(title)))
}

/// The folders to check out for a scope: the literal ones at the start of each glob. `None` when a glob has none (`**`, `*.ts`), as the
/// checkout would then hide files that the ticket may touch.
fn cone_of(scope: &[String]) -> Option<Vec<String>> {
    let mut dirs = BTreeSet::new();
    for glob in scope {
        let folders = glob.rsplit_once('/').map_or("", |(folders, _)| folders);
        let literal: Vec<&str> = folders.split('/').take_while(|part| !part.contains(['*', '?', '[', ']', '{', '}'])).collect();
        dirs.insert(Some(literal.join("/")).filter(|dir| !dir.is_empty())?);
    }
    let is_covered = |dir: &String| dir.match_indices('/').any(|(at, _)| dirs.contains(&dir[..at]));
    let mut dirs: Vec<String> = dirs.iter().filter(|dir| !is_covered(dir)).cloned().collect();
    dirs.sort_by(|a, b| js::compare(a, b));
    // Git would take a dash for an option.
    Some(dirs).filter(|dirs| !dirs.is_empty() && !dirs.iter().any(|dir| dir.starts_with('-')))
}

/// Whether `path` is a plain path below a tree.
pub fn is_tree_path(path: &str) -> bool {
    is_tree_path_on(path, cfg!(windows))
}

fn is_tree_path_on(path: &str, is_windows: bool) -> bool {
    let has_drive = path.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) && path.as_bytes().get(1) == Some(&b':');
    // Windows ignores dots and spaces at the end, and has short names and streams.
    let is_git = |part: &str| {
        let part = if is_windows { part.trim_end_matches(['.', ' ']) } else { part };
        part.eq_ignore_ascii_case(".git") || is_windows && (part.eq_ignore_ascii_case("git~1") || part.contains(':'))
    };
    path.encode_utf16().count() <= 4_096
        && !has_drive
        && !path.contains(['\0', '\n', '\r', '\\'])
        && path.split('/').all(|part| !matches!(part, "" | "." | "..") && !is_git(part))
}

// Files

/// Where a path of a tree is. Refuses one that a link leads somewhere else.
pub fn place(root: &Path, path: &str) -> Result<PathBuf> {
    ensure!(is_tree_path(path), "not a path in the tree: {path}");
    let mut at = root.to_path_buf();
    for part in path.split('/') {
        at.push(part);
        ensure!(!look(&at)?.is_some_and(|data| data.is_symlink()), "{path} goes through a symlink");
    }
    Ok(at)
}

/// Makes the folder of a file, and removes an empty one that is in its place.
pub(crate) fn make_room(at: &Path) -> Result<()> {
    if let Some(folder) = at.parent() {
        fs::create_dir_all(folder)?;
    }
    if at.is_dir() {
        fs::remove_dir(at)?;
    }
    Ok(())
}

pub(crate) fn set_executable(at: &Path, is_exec: bool) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::symlink_metadata(at)?.permissions().mode() & 0o777;
        fs::set_permissions(at, fs::Permissions::from_mode(if is_exec { mode | 0o111 } else { mode & !0o111 }))?;
    }
    #[cfg(not(unix))]
    let _ = (at, is_exec);
    Ok(())
}

/// Puts a change on a checkout.
fn write_files(root: &Path, writes: &Writes) -> Result<()> {
    for (path, bytes) in writes.files()? {
        let at = place(root, path)?;
        match bytes {
            None => files::remove(&at)?,
            Some(bytes) => make_room(&at).and_then(|()| Ok(fs::write(&at, bytes)?)).with_context(|| format!("cannot write {path}"))?,
        }
    }
    for (path, is_exec) in &writes.modes {
        set_executable(&place(root, path)?, *is_exec)?;
    }
    Ok(())
}

/// The file beside a checkout that says what it is. A checkout of git has only `base` and `linked`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Sidecar {
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<TreeSource>,
    base: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sparse: Option<Vec<String>>,
    #[serde(default)]
    linked: Vec<String>,
}

impl Sidecar {
    fn file(checkout: &Path) -> PathBuf {
        let mut name = checkout.as_os_str().to_owned();
        name.push(".json");
        name.into()
    }

    /// `None` when there is none, or it makes no sense.
    fn read(checkout: &Path) -> Option<Self> {
        let mut sidecar = files::read_json::<Self>(&Self::file(checkout)).unwrap_or_else(|error| {
            LOG.warn(format_args!("{error:#}"));
            None
        })?;
        let is_sound = re!(r"^[0-9a-f]{7,64}$").is_match(&sidecar.base) && (sidecar.source != Some(TreeSource::Checkpoint) || sidecar.branch.is_some());
        let is_inside = |path: &String| is_tree_path(path.trim_end_matches('/'));
        sidecar.linked.retain(is_inside);
        if let Some(cone) = &mut sidecar.sparse {
            cone.retain(is_inside);
        }
        is_sound.then_some(sidecar)
    }

    fn write(&self, checkout: &Path) -> Result<()> {
        files::write_json(&Self::file(checkout), self)
    }
}

// The checkouts of a project

type Turn = Arc<tokio::sync::Mutex<()>>;

/// The folder of the checkouts of a project, with the store of their contents. Everything in this process that works with a project has
/// the same one, so that the cleaning knows what the others are using.
pub struct Checkouts {
    dir: PathBuf,
    store: Arc<TreeStore>,
    /// Trees that are made or verified now, with the hash of what they are made of. The cleaning leaves both.
    in_use: Mutex<HashMap<PathBuf, Option<String>>>,
    turns: Mutex<HashMap<String, Turn>>,
}

impl Checkouts {
    pub fn of(workspace: &Path, checkpoints: Option<Arc<dyn WorkspaceCheckpoints>>) -> Arc<Self> {
        static ALL: LazyLock<Mutex<HashMap<PathBuf, Weak<Checkouts>>>> = LazyLock::new(Default::default);
        let project = org_root().join(project_id(&workspace.to_string_lossy()));
        let mut all = ALL.lock();
        all.retain(|_, checkouts| checkouts.strong_count() > 0);
        if let Some(checkouts) = all.get(&project).and_then(Weak::upgrade) {
            return checkouts;
        }
        let dir = project.join("worktrees");
        // The folder may be inside a repository, such as one of the home folder. A `git` in a checkout must not find that.
        knox_util::git::add_ceiling(&dir);
        let store = Arc::new(TreeStore::new(project.join("trees"), checkpoints));
        let checkouts = Arc::new(Self { dir, store, in_use: Mutex::default(), turns: Mutex::default() });
        all.insert(project, Arc::downgrade(&checkouts));
        checkouts
    }

    /// The contents of trees and rounds.
    pub fn store(&self) -> &Arc<TreeStore> {
        &self.store
    }

    fn of_ticket(&self, ticket_id: &str) -> Result<PathBuf> {
        Ok(self.dir.join(format!("kx-{}", number_of(ticket_id)?)))
    }

    /// Waits until nobody else works on the checkout of the ticket itself.
    async fn turn(&self, ticket_id: &str) -> OwnedMutexGuard<()> {
        let turn = {
            let mut turns = self.turns.lock();
            turns.retain(|_, turn| Arc::strong_count(turn) > 1);
            Arc::clone(turns.entry(ticket_id.into()).or_default())
        };
        turn.lock_owned().await
    }

    fn hold(self: &Arc<Self>, path: &Path) -> InUse {
        self.in_use.lock().insert(path.into(), None);
        InUse { checkouts: Arc::clone(self), path: path.into() }
    }

    fn names(&self) -> Result<Vec<String>> {
        let entries = match fs::read_dir(&self.dir) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            entries => entries.with_context(|| format!("cannot read {}", self.dir.display()))?,
        };
        entries.map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned())).collect()
    }

    /// The hashes of the trees that a checkout is compared with, or will be.
    fn bases(&self) -> Result<HashSet<String>> {
        let mut bases: HashSet<String> = self.in_use.lock().values().flatten().cloned().collect();
        let names = self.names()?;
        let checkouts = names.iter().filter(|name| !name.ends_with(".stat.json")).filter_map(|name| name.strip_suffix(".json"));
        bases.extend(checkouts.filter_map(|name| Some(Sidecar::read(&self.dir.join(name))?.base)));
        Ok(bases)
    }
}

/// Keeps the cleaning away from a tree.
struct InUse {
    checkouts: Arc<Checkouts>,
    path: PathBuf,
}

impl InUse {
    fn is_made_of(&self, base: &TreeBase) {
        self.checkouts.in_use.lock().insert(self.path.clone(), Some(base.hash.clone()));
    }
}

impl Drop for InUse {
    fn drop(&mut self) {
        self.checkouts.in_use.lock().remove(&self.path);
    }
}

/// What trees are made from and how.
#[derive(Clone)]
pub struct TreeOptions {
    /// The root of the repo: the folder of the user.
    pub workspace: PathBuf,
    pub editor: Arc<dyn Ide>,
    pub setup: TreeSetup,
    pub runner: Arc<dyn CommandRunner>,
    /// Above this many files, a checkout has only the folders of the scope.
    pub sparse_above: usize,
}

impl TreeOptions {
    pub fn new(workspace: PathBuf, editor: Arc<dyn Ide>, setup: TreeSetup, runner: Arc<dyn CommandRunner>) -> Self {
        Self { workspace, editor, setup, runner, sparse_above: MANY_FILES }
    }
}

struct Live {
    tree: TicketTree,
    /// Of a tree from the store.
    base: Option<Arc<TreeBase>>,
}

/// The trees of a repo on the disk, of both kinds. A copy is the same.
#[derive(Clone)]
pub struct Trees {
    options: Arc<TreeOptions>,
    checkouts: Arc<Checkouts>,
    /// The checkouts that this one has opened. Their setup command does not run again.
    live: Arc<Mutex<HashMap<String, Live>>>,
}

impl Trees {
    pub fn new(options: TreeOptions) -> Self {
        let checkouts = Checkouts::of(&options.workspace, options.editor.checkpoints());
        Self { options: Arc::new(options), checkouts, live: Arc::default() }
    }

    pub fn checkouts(&self) -> &Arc<Checkouts> {
        &self.checkouts
    }

    fn source(&self) -> TreeSource {
        self.options.setup.trees.unwrap_or(TreeSource::Git)
    }

    /// Works on the checkout of a ticket, after the work before that. It goes on to its end when the caller is dropped, so that no checkout is
    /// left half done and no `git` leaves its lock.
    async fn in_turn<T: Send + 'static, F: Future<Output = Result<T>> + Send + 'static>(&self, ticket_id: &str, work: impl FnOnce(Self) -> F) -> Result<T> {
        let turn = self.checkouts.turn(ticket_id).await;
        let work = work(self.clone());
        tokio::spawn(async move {
            let _turn = turn;
            work.await
        })
        .await?
    }

    async fn open_now(&self, ticket: &Ticket) -> Result<TicketTree> {
        if let Some(live) = self.live.lock().get(&ticket.id).filter(|live| live.tree.path.is_dir()) {
            return Ok(TicketTree { reused: true, ..live.tree.clone() });
        }
        let path = self.checkouts.of_ticket(&ticket.id)?;
        let sidecar = Sidecar::read(&path).filter(|_| path.is_dir());
        match sidecar.as_ref().map_or(self.source(), |sidecar| sidecar.source.unwrap_or(TreeSource::Git)) {
            TreeSource::Git => self.open_worktree(ticket, path, sidecar).await,
            TreeSource::Checkpoint => self.open_copy(ticket, path, sidecar).await,
        }
    }

    async fn rebase_now(&self, tree: &TicketTree, writes: &Writes) -> Result<TicketTree> {
        // What it was made of is wrong from here on, also when this fails.
        self.live.lock().remove(&tree.ticket_id);
        match tree.source {
            Some(TreeSource::Checkpoint) => self.rebase_copy(tree, writes).await,
            _ => self.rebase_worktree(tree, writes).await,
        }
    }

    async fn release_now(&self, ticket_id: &str) -> Result<()> {
        let path = self.checkouts.of_ticket(ticket_id)?;
        let live = self.live.lock().remove(ticket_id);
        let sidecar = Sidecar::read(&path);
        let is_copy = sidecar.as_ref().is_some_and(|sidecar| sidecar.source == Some(TreeSource::Checkpoint));
        let linked = live.map(|live| live.tree.linked).or(sidecar.map(|sidecar| sidecar.linked)).unwrap_or_default();
        if is_copy {
            return self.checkouts.remove_copy(path, linked).await;
        }
        git::remove_worktree(&self.options.workspace, &path, linked, &format!("knox/kx-{}-", number_of(ticket_id)?)).await
    }

    /// Links what the checkout needs to run, writes down what it is, and runs the setup command. `known` is what the tree of the user has.
    async fn furnish(&self, mut tree: TicketTree, sidecar: Sidecar, base: Option<Arc<TreeBase>>, known: Vec<String>) -> Result<TicketTree> {
        let (workspace, path, config) = (self.options.workspace.clone(), tree.path.clone(), self.options.setup.clone());
        let setup::Links { linked, mut problems } = spawn_blocking(move || {
            let links = setup::link(&workspace, &path, &config, &known);
            let mut linked = sidecar.linked.clone();
            linked.extend(links.linked.into_iter().filter(|path| !sidecar.linked.contains(path)));
            // Before anything of the ticket runs, and only when all of the above is there.
            Sidecar { linked: linked.clone(), ..sidecar }.write(&path)?;
            anyhow::Ok(setup::Links { linked, problems: links.problems })
        })
        .await??;
        problems.extend(setup::run(&tree.path, &self.options.setup, &*self.options.runner).await);
        problems.splice(0..0, tree.warning.take());
        tree.warning = Some(problems.join("\n")).filter(|warning| !warning.is_empty());
        tree.linked = linked;
        self.live.lock().insert(tree.ticket_id.clone(), Live { tree: tree.clone(), base });
        Ok(tree)
    }

    /// A tree for the queue, with what the user's tree has now.
    pub async fn queue_tree(&self, label: &str) -> Result<Arc<dyn QueueTree>> {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let label: String = re!(r"[^a-zA-Z0-9_-]").replace_all(label, "_").chars().take(40).collect();
        let count = COUNT.fetch_add(1, Ordering::Relaxed) + 1;
        let kind = if self.source() == TreeSource::Checkpoint { "ckqueue" } else { "queue" };
        let name = format!("{kind}-{label}-{}-{}", base36(clock::now_ms().unsigned_abs()), base36(count as u64));
        let mut tree = queue_tree::Tree::new(&self.options, &self.checkouts, &name);
        match self.source() {
            TreeSource::Git => tree.check_out_git().await,
            TreeSource::Checkpoint => tree.check_out_copy().await,
        }?;
        Ok(Arc::new(tree))
    }
}

fn base36(mut number: u64) -> String {
    let mut digits = Vec::new();
    loop {
        digits.extend(char::from_digit((number % 36) as u32, 36));
        number /= 36;
        if number == 0 {
            return digits.into_iter().rev().collect();
        }
    }
}

#[async_trait]
impl TicketTrees for Trees {
    async fn open(&self, ticket: &Ticket) -> Result<TicketTree> {
        let given = ticket.clone();
        let opened = self.in_turn(&ticket.id, |trees| async move { trees.open_now(&given).await }).await;
        opened.with_context(|| format!("ticket {}", ticket.id))
    }

    async fn capture(&self, tree: &TicketTree) -> Result<CapturedChange> {
        let given = tree.clone();
        let capture = |trees: Self| async move {
            match given.source {
                Some(TreeSource::Checkpoint) => trees.capture_copy(&given).await,
                _ => trees.capture_worktree(&given).await,
            }
        };
        self.in_turn(&tree.ticket_id, capture).await
    }

    async fn versions(&self, tree: &TicketTree, paths: &[String]) -> Result<FileVersions> {
        let (given, paths) = (tree.clone(), paths.to_vec());
        let read = |trees: Self| async move {
            match given.source {
                Some(TreeSource::Checkpoint) => trees.versions_of_copy(&given, &paths).await,
                _ => trees.versions_of_worktree(&given, &paths).await,
            }
        };
        self.in_turn(&tree.ticket_id, read).await
    }

    async fn write(&self, tree: &TicketTree, writes: &Writes) -> Result<()> {
        let (path, writes) = (tree.path.clone(), writes.clone());
        self.in_turn(&tree.ticket_id, |_| async move { spawn_blocking(move || write_files(&path, &writes)).await? }).await
    }

    async fn rebase(&self, tree: &TicketTree, writes: &Writes) -> Result<TicketTree> {
        let (given, writes) = (tree.clone(), writes.clone());
        let rebased = self.in_turn(&tree.ticket_id, |trees| async move { trees.rebase_now(&given, &writes).await }).await;
        rebased.with_context(|| format!("cannot rebase {}", tree.ticket_id))
    }

    async fn release(&self, ticket_id: &str) -> Result<()> {
        let given = ticket_id.to_string();
        self.in_turn(ticket_id, |trees| async move { trees.release_now(&given).await }).await
    }

    async fn fingerprint(&self) -> Result<Option<String>, String> {
        let workspace = &self.options.workspace;
        let found = match self.source() {
            // ORG-191: a copy needs a folder and no repository.
            TreeSource::Checkpoint => self.checkouts.fingerprint(workspace).await,
            TreeSource::Git => match preflight::repo_problem(workspace).await {
                Some(problem) => return Err(problem),
                None => git::fingerprint(workspace).await,
            },
        };
        Ok(found.inspect_err(|error| LOG.warn(format_args!("the state of {} is not known: {error:#}", workspace.display()))).ok())
    }

    async fn collect(&self, store: &OrgStore) -> Result<Vec<String>> {
        let finished = store.in_states::<Ticket>(&[TicketState::Done.as_str(), TicketState::Cancelled.as_str()])?;
        let names = self.checkouts.names()?;
        let mut released = Vec::new();
        for ticket in finished {
            let name = format!("kx-{}", number_of(&ticket.id)?);
            if names.contains(&name) || names.contains(&format!("{name}.json")) {
                self.release(&ticket.id).await?;
                released.push(ticket.id);
            }
        }
        for name in names.iter().filter(|name| re!(r"^(?:ck)?queue-[A-Za-z0-9_-]+$").is_match(name)) {
            let path = self.checkouts.dir.join(name);
            if self.checkouts.in_use.lock().contains_key(&path) {
                continue;
            }
            let removed = match name.starts_with("ck") {
                true => self.checkouts.remove_copy(path, Vec::new()).await,
                false => git::remove_worktree(&self.options.workspace, &path, Vec::new(), &format!("knox/{name}")).await,
            };
            if let Err(error) = removed {
                LOG.warn(format_args!("{name} is not removed: {error:#}"));
            }
        }
        if let Err(error) = self.checkouts.collect_contents().await {
            LOG.warn(format_args!("old contents of trees are not removed: {error:#}"));
        }
        released.sort_by(|a, b| js::compare(a, b));
        Ok(released)
    }
}

#[cfg(test)]
mod exchange;
#[cfg(test)]
mod tests;
