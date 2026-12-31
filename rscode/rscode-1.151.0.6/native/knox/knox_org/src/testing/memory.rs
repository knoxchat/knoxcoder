// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Trees that are only in memory: the user's, the copies that the queue verifies in, and the checkouts of tickets.

use crate::changes::CapturedChange;
use crate::patch::diff_hash;
use crate::ports::*;
use crate::store::OrgStore;
use crate::trees::{FileVersion, FileVersions, TicketTree, TicketTrees};
use crate::types::*;
use anyhow::{Context, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

pub type Files = BTreeMap<String, String>;

fn put(files: &mut Files, writes: &Writes) {
    for (path, bytes) in writes.files().unwrap() {
        match bytes {
            Some(bytes) => drop(files.insert(path.into(), String::from_utf8(bytes.to_vec()).unwrap())),
            None => drop(files.remove(path)),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Saved {
    pub files: Files,
    pub description: String,
    pub tags: Vec<String>,
}

type Copies = Arc<Mutex<BTreeMap<PathBuf, Files>>>;
type Check = Box<dyn Fn(&Files, &VerifyTarget) -> Option<bool> + Send + Sync>;
type OnVerify = Box<dyn Fn(&UserTree, usize) + Send + Sync>;

/// The user's tree. The verifier says yes to every tree, unless a test sets `check`.
#[derive(Default)]
pub struct UserTree {
    pub files: Mutex<Files>,
    pub is_full: AtomicBool,
    /// By their place: the first is `cp-1`.
    pub checkpoints: Mutex<Vec<Saved>>,
    pub restores: Mutex<Vec<String>>,
    /// The labels of the queue trees that were made.
    pub queue_trees: Mutex<Vec<String>>,
    /// Those that are there.
    copies: Copies,
    /// Each verification, and what it said.
    pub verifies: Mutex<Vec<(VerifyPurpose, Option<bool>)>>,
    pub check: Mutex<Option<Check>>,
    /// Called before each verification, with its number from 1.
    pub on_verify: Mutex<Option<OnVerify>>,
}

impl UserTree {
    pub fn get(&self, path: &str) -> Option<String> {
        self.files.lock().get(path).cloned()
    }

    pub fn set(&self, path: &str, text: Option<&str>) {
        put(&mut self.files.lock(), &Writes::from(FileContents::from([(path.to_string(), text.map(str::to_string))])));
    }

    /// No tree with this file verifies.
    pub fn is_red_with(&self, path: &'static str) {
        *self.check.lock() = Some(Box::new(move |files, _| Some(!files.contains_key(path))));
    }

    pub fn verdicts(&self) -> Vec<Option<bool>> {
        self.verifies.lock().iter().map(|(_, verdict)| *verdict).collect()
    }

    pub fn has_no_copies(&self) -> bool {
        self.copies.lock().is_empty()
    }
}

struct Copy {
    root: PathBuf,
    copies: Copies,
}

#[async_trait]
impl QueueTree for Copy {
    fn target(&self) -> VerifyTarget {
        VerifyTarget { root: self.root.clone(), purpose: VerifyPurpose::Integrated, note: None }
    }

    async fn write(&self, writes: &Writes) -> Result<()> {
        put(self.copies.lock().get_mut(&self.root).context("the queue tree is gone")?, writes);
        Ok(())
    }

    async fn dispose(&self) {
        self.copies.lock().remove(&self.root);
    }
}

#[async_trait]
impl OrgLander for UserTree {
    async fn checkpoint(&self, description: &str, _paths: &[String], tags: &[String]) -> std::result::Result<String, NotWritten> {
        let mut checkpoints = self.checkpoints.lock();
        checkpoints.push(Saved { files: self.files.lock().clone(), description: description.into(), tags: tags.to_vec() });
        Ok(format!("cp-{}", checkpoints.len()))
    }

    async fn read(&self, path: &str) -> Result<Option<String>> {
        Ok(self.get(path))
    }

    async fn write(&self, writes: &Writes) -> Written {
        if self.is_full.load(Ordering::Relaxed) {
            return Err(NotWritten("disk full".into()));
        }
        put(&mut self.files.lock(), writes);
        Ok(())
    }

    async fn queue_tree(&self, label: &str) -> Result<Arc<dyn QueueTree>> {
        let mut labels = self.queue_trees.lock();
        labels.push(label.into());
        let root = PathBuf::from(format!("/tmp/knox-fixture/queue/{}", labels.len()));
        self.copies.lock().insert(root.clone(), self.files.lock().clone());
        Ok(Arc::new(Copy { root, copies: self.copies.clone() }))
    }

    async fn restore(&self, checkpoint_id: &str, files: &[WrittenFile]) -> Written {
        self.restores.lock().push(checkpoint_id.into());
        for file in files {
            if file.is_own_write(self.get(&file.path).as_deref()) {
                self.set(&file.path, file.before.as_deref());
            }
        }
        Ok(())
    }

    fn target(&self) -> VerifyTarget {
        VerifyTarget { root: "/tmp/knox-fixture/user".into(), purpose: VerifyPurpose::Integrated, note: None }
    }
}

#[async_trait]
impl OrgVerifier for UserTree {
    async fn verify(&self, target: &VerifyTarget) -> Result<VerifyResult> {
        let count = self.verifies.lock().len() + 1;
        if let Some(on_verify) = &*self.on_verify.lock() {
            on_verify(self, count);
        }
        let files = self.copies.lock().get(&target.root).cloned().unwrap_or_else(|| self.files.lock().clone());
        let verdict = self.check.lock().as_ref().map_or(Some(true), |check| check(&files, target));
        self.verifies.lock().push((target.purpose, verdict));
        let command = Some("npm test".to_string());
        let oracle = verdict.map(|passed| SoulOracle { kind: OracleKind::Test, passed, command: command.clone(), signature: None });
        let output = match verdict {
            Some(true) => "ok",
            Some(false) => "1 failing",
            None => "no answer",
        };
        Ok(VerifyResult { oracle, output: output.into(), command })
    }
}

#[derive(Default)]
struct Checkout {
    base: Files,
    files: Files,
    tree: TicketTree,
}

/// The checkouts of tickets.
#[derive(Default)]
pub struct MemoryTrees {
    user: Weak<UserTree>,
    checkouts: Mutex<BTreeMap<String, Checkout>>,
    pub rebases: Mutex<Vec<String>>,
}

impl MemoryTrees {
    pub fn new(user: &Arc<UserTree>) -> Self {
        Self { user: Arc::downgrade(user), ..Self::default() }
    }

    pub fn get(&self, ticket_id: &str, path: &str) -> Option<String> {
        self.checkouts.lock().get(ticket_id)?.files.get(path).cloned()
    }

    pub fn set(&self, ticket_id: &str, path: &str, text: Option<&str>) {
        let writes = Writes::from(FileContents::from([(path.to_string(), text.map(str::to_string))]));
        put(&mut self.checkouts.lock().get_mut(ticket_id).unwrap().files, &writes);
    }

    fn user_files(&self) -> Files {
        self.user.upgrade().map(|user| user.files.lock().clone()).unwrap_or_default()
    }

    fn with<T>(&self, tree: &TicketTree, work: impl FnOnce(&mut Checkout) -> T) -> Result<T> {
        self.checkouts.lock().get_mut(&tree.ticket_id).map(work).with_context(|| format!("no checkout of {}", tree.ticket_id))
    }
}

#[async_trait]
impl TicketTrees for MemoryTrees {
    async fn open(&self, ticket: &Ticket) -> Result<TicketTree> {
        let files = self.user_files();
        let mut checkouts = self.checkouts.lock();
        if let Some(checkout) = checkouts.get(&ticket.id) {
            return Ok(TicketTree { reused: true, ..checkout.tree.clone() });
        }
        let tree = TicketTree {
            ticket_id: ticket.id.clone(),
            branch: format!("knox/{}", ticket.id.to_lowercase()),
            path: format!("/tmp/knox-fixture/worktrees/{}", ticket.id.to_lowercase()).into(),
            base_commit: diff_hash(&format!("{files:?}")),
            ..TicketTree::default()
        };
        checkouts.insert(ticket.id.clone(), Checkout { base: files.clone(), files, tree: tree.clone() });
        Ok(tree)
    }

    async fn capture(&self, tree: &TicketTree) -> Result<CapturedChange> {
        self.with(tree, |checkout| {
            let Checkout { base, files, .. } = checkout;
            let mut paths: Vec<String> = base.keys().chain(files.keys()).filter(|path| base.get(*path) != files.get(*path)).cloned().collect();
            paths.sort();
            paths.dedup();
            let patch: String = paths.iter().map(|path| format!("{path}: {:?} -> {:?}\n", base.get(path), files.get(path))).collect();
            let diffstat = paths.iter().map(|path| (path.clone(), Diffstat { added: 1, removed: 0 })).collect();
            CapturedChange { diff_hash: diff_hash(&patch), patch, files: paths, diffstat }
        })
    }

    async fn versions(&self, tree: &TicketTree, paths: &[String]) -> Result<FileVersions> {
        self.with(tree, |checkout| {
            let side = |files: &Files, path: &String| files.get(path).map(|text| (text.clone().into_bytes(), false));
            paths.iter().map(|path| (path.clone(), FileVersion::of(side(&checkout.base, path), side(&checkout.files, path)))).collect()
        })
    }

    async fn write(&self, tree: &TicketTree, writes: &Writes) -> Result<()> {
        self.with(tree, |checkout| put(&mut checkout.files, writes))
    }

    async fn rebase(&self, tree: &TicketTree, writes: &Writes) -> Result<TicketTree> {
        let base = self.user_files();
        let mut files = base.clone();
        put(&mut files, writes);
        let tree = TicketTree { base_commit: diff_hash(&format!("{base:?}")), reused: true, ..tree.clone() };
        self.with(&tree, |checkout| *checkout = Checkout { base, files, tree: tree.clone() })?;
        self.rebases.lock().push(tree.ticket_id.clone());
        Ok(tree)
    }

    async fn release(&self, ticket_id: &str) -> Result<()> {
        self.checkouts.lock().remove(ticket_id);
        Ok(())
    }

    async fn fingerprint(&self) -> Result<Option<String>, String> {
        Ok(Some(diff_hash(&format!("{:?}", self.user_files()))))
    }

    async fn collect(&self, store: &OrgStore) -> Result<Vec<String>> {
        let finished = store.in_states::<Ticket>(&["done", "cancelled"])?;
        let mut checkouts = self.checkouts.lock();
        Ok(finished.into_iter().map(|ticket| ticket.id).filter(|id| checkouts.remove(id).is_some()).collect())
    }
}
