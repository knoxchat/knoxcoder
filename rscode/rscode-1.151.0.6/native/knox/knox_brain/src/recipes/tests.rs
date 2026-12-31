// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Help for the tests of recipes, and the long ones.

mod channel;
mod fixtures;
mod properties;
mod soak;

use super::adapt::{Adapter, PatchOp};
use super::capture::{Changes, FileChange, Source};
use super::memory_link::Memories;
use super::ports::{Blobs, Files, Tools};
use super::preconditions::Workspace;
use super::{Oracle, OracleKind, Recipe, Status, Step, StepKind};
use crate::brain::Brain;
use crate::store::{Db, graph, reconcile};
use crate::types::{AddEdgeInput, AddEntityInput, StoreInput};
use anyhow::{Result, bail};
use async_trait::async_trait;
use knox_util::crypto::sha256_hex;
use parking_lot::Mutex;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};

/// A verified recipe of the project `p1`. Its id is that of the request.
pub fn recipe(intent: &str) -> Recipe {
    Recipe {
        id: sha256_hex(intent),
        project_id: "p1".into(),
        status: Status::Verified,
        title: intent.into(),
        intent_text: intent.into(),
        intent_fingerprint: super::intent::fingerprint(intent).key,
        oracle: Some(Oracle { kind: OracleKind::Build, passed_at: "2026-01-01T00:00:00.000Z".into(), command: None }),
        capture_count: 1,
        ..Recipe::default()
    }
}

pub fn write(path: &str, blob: &str) -> Step {
    let checkpoint_id = Some("cp".into());
    Step { kind: StepKind::WriteFile, path: Some(path.into()), blob_hash: Some(blob.into()), checkpoint_id, ..Step::default() }
}

/// A part of the command guard.
pub fn guard(command: &str) -> Option<String> {
    let blocked = [("| sh", "pipes a download into a shell"), ("rm -rf", "deletes recursively")];
    blocked.into_iter().find(|(part, _)| command.contains(part)).map(|(_, reason)| reason.into())
}

/// A workspace in memory, with its checkpoints and what was done to it.
#[derive(Default)]
pub struct Folder {
    files: Mutex<BTreeMap<String, Vec<u8>>>,
    blobs: Mutex<HashMap<String, Vec<u8>>>,
    checkpoints: Mutex<Vec<BTreeMap<String, Vec<u8>>>>,
    log: Mutex<Vec<String>>,
    failing: Vec<(String, String)>,
    linked: Vec<String>,
    dirty: Vec<String>,
    has_no_git: bool,
    is_broken: bool,
    reads: AtomicUsize,
    changes: Option<Vec<FileChange>>,
}

impl Folder {
    pub fn of(files: &[(&str, &str)]) -> Self {
        let files = files.iter().map(|(path, text)| (path.to_string(), text.as_bytes().to_vec())).collect();
        Self { files: Mutex::new(files), ..Self::default() }
    }

    pub fn with_blobs(self, texts: &[&str]) -> Self {
        for text in texts {
            self.add_blob(text);
        }
        self
    }

    /// Returns the hash.
    pub fn add_blob(&self, text: &str) -> String {
        let hash = sha256_hex(text);
        self.blobs.lock().insert(hash.clone(), text.as_bytes().to_vec());
        hash
    }

    /// A step that changes a file from one text into another.
    pub fn step(path: &str, before: Option<&str>, after: &str) -> Step {
        Step { base_blob_hash: before.map(sha256_hex), ..write(path, &sha256_hex(after)) }
    }

    /// An operation that fails: `checkpoint`, `restore`, `verify`, `write <path>`, `delete <path>` or `run <command>`.
    pub fn failing(mut self, operation: &str, message: &str) -> Self {
        self.failing.push((operation.into(), message.into()));
        self
    }

    /// A path that leads out of the workspace through a link.
    pub fn linked(mut self, path: &str) -> Self {
        self.linked.push(path.into());
        self
    }

    pub fn dirty(mut self, paths: &[&str]) -> Self {
        self.dirty = paths.iter().map(|path| path.to_string()).collect();
        self
    }

    pub fn without_git(mut self) -> Self {
        self.has_no_git = true;
        self
    }

    pub fn broken(mut self) -> Self {
        self.is_broken = true;
        self
    }

    /// What the turn changed, for a capture.
    pub fn changed(mut self, changes: Vec<FileChange>) -> Self {
        self.changes = Some(changes);
        self
    }

    pub fn put(&self, path: &str, text: &str) {
        self.files.lock().insert(path.into(), text.into());
    }

    pub fn text(&self, path: &str) -> Option<String> {
        self.files.lock().get(path).map(|bytes| String::from_utf8(bytes.clone()).unwrap())
    }

    pub fn files(&self) -> BTreeMap<String, String> {
        self.files.lock().iter().map(|(path, bytes)| (path.clone(), String::from_utf8(bytes.clone()).unwrap())).collect()
    }

    /// What changed the folder, in order.
    pub fn log(&self) -> Vec<String> {
        self.log.lock().clone()
    }

    /// How often the checks of preconditions looked at it.
    pub fn reads(&self) -> usize {
        self.reads.load(Ordering::Relaxed)
    }

    fn read(&self) {
        self.reads.fetch_add(1, Ordering::Relaxed);
    }

    fn act(&self, operation: &str, detail: &str) -> Result<()> {
        self.log.lock().push(if detail.is_empty() { operation.into() } else { format!("{operation} {detail}") });
        match self.failing.iter().find(|(failing, _)| failing == operation) {
            Some((_, message)) => bail!(message.clone()),
            None => Ok(()),
        }
    }
}

#[async_trait]
impl Workspace for Folder {
    async fn root_entries(&self) -> Result<Vec<String>> {
        self.read();
        let names: BTreeSet<String> = self.files.lock().keys().map(|path| path.split('/').next().unwrap().to_owned()).collect();
        Ok(names.into_iter().collect())
    }

    async fn read_text(&self, path: &str) -> Result<Option<String>> {
        self.read();
        Ok(self.text(path))
    }

    async fn exists(&self, path: &str) -> Result<bool> {
        self.read();
        if self.is_broken {
            bail!("EIO");
        }
        let folder = format!("{path}/");
        Ok(self.files.lock().keys().any(|known| known == path || known.starts_with(&folder)))
    }

    async fn dirty_paths(&self, paths: &[&str]) -> Result<Option<Vec<String>>> {
        self.read();
        Ok((!self.has_no_git).then(|| self.dirty.iter().filter(|dirty| paths.contains(&dirty.as_str())).cloned().collect()))
    }

    fn kind(&self, root_entries: &[String]) -> Option<String> {
        let kinds = [("Cargo.toml", "cargo"), ("package.json", "node"), ("requirements.txt", "python")];
        kinds.into_iter().find(|(file, _)| root_entries.iter().any(|entry| entry == file)).map(|(_, kind)| kind.into())
    }
}

#[async_trait]
impl Blobs for Folder {
    async fn read_blob(&self, hash: &str) -> Result<Option<Vec<u8>>> {
        Ok(self.blobs.lock().get(hash).cloned())
    }
}

#[async_trait]
impl Files for Folder {
    async fn current_hash(&self, path: &str) -> Result<Option<String>> {
        Ok(self.files.lock().get(path).map(sha256_hex))
    }

    async fn read_current(&self, path: &str) -> Result<Option<String>> {
        Ok(self.files.lock().get(path).cloned().map(super::text_of))
    }

    async fn stays_inside(&self, path: &str) -> bool {
        !self.linked.iter().any(|linked| linked == path)
    }

    fn danger(&self, command: &str) -> Option<String> {
        guard(command)
    }
}

#[async_trait]
impl Tools for Folder {
    async fn create_checkpoint(&self, label: &str) -> Result<String> {
        self.act("checkpoint", label)?;
        let mut checkpoints = self.checkpoints.lock();
        checkpoints.push(self.files.lock().clone());
        Ok(format!("cp-{}", checkpoints.len()))
    }

    async fn restore_checkpoint(&self, id: &str) -> Result<()> {
        self.act("restore", "")?;
        let at: usize = id.strip_prefix("cp-").unwrap().parse()?;
        *self.files.lock() = self.checkpoints.lock()[at - 1].clone();
        Ok(())
    }

    async fn write_file(&self, path: &str, content: &[u8]) -> Result<()> {
        self.act(&format!("write {path}"), "")?;
        self.files.lock().insert(path.into(), content.to_vec());
        Ok(())
    }

    async fn delete_file(&self, path: &str) -> Result<()> {
        self.act(&format!("delete {path}"), "")?;
        self.files.lock().remove(path);
        Ok(())
    }

    async fn run_command(&self, command: &str) -> Result<()> {
        self.act(&format!("run {command}"), "")
    }

    async fn verify(&self, _recipe: &Recipe) -> Result<()> {
        self.act("verify", "")
    }
}

#[async_trait]
impl Source for Folder {
    async fn changes_since(&self, checkpoint_id: &str) -> Result<Option<Changes>> {
        self.act("changes since", checkpoint_id)?;
        Ok(self.changes.clone().map(|files| Changes { checkpoint_id: "cp_after".into(), files }))
    }

    fn writes_files(&self, tool: &str) -> bool {
        matches!(tool, "builtin_edit_file" | "builtin_apply_patch")
    }

    fn patch_paths(&self, patch: &str) -> Vec<String> {
        patch.lines().filter_map(|line| line.split_once(" File: ")).map(|(_, path)| path.into()).collect()
    }

    fn danger(&self, command: &str) -> Option<String> {
        guard(command)
    }
}

/// A model that always gives the same answer. Its patches have one hunk for each file, and no line numbers.
pub struct Reply {
    pub text: String,
    pub prompts: Mutex<Vec<String>>,
}

impl Reply {
    pub fn new(text: &str) -> Self {
        Self { text: text.into(), prompts: Mutex::default() }
    }
}

#[async_trait]
impl Adapter for Reply {
    async fn complete(&self, prompt: &str) -> Result<String> {
        self.prompts.lock().push(prompt.into());
        Ok(self.text.clone())
    }

    fn parse_patch(&self, reply: &str) -> Result<Vec<PatchOp>> {
        let Some((_, body)) = reply.split_once("*** Begin Patch\n") else { bail!("no patch") };
        let body = body.split_once("*** End Patch").map_or(body, |(body, _)| body);
        let mut out = Vec::new();
        for part in body.split("*** ").filter(|part| !part.is_empty()) {
            let (head, lines) = part.split_once('\n').unwrap_or((part, ""));
            let (kind, path) = head.split_once(": ").unwrap();
            let path = path.to_owned();
            // `@@ …` and the context lines, as the text before and the text after.
            let side = |sign: char| -> String {
                let is_kept = |line: &&str| line.starts_with([' ', sign]);
                lines.lines().filter(is_kept).map(|line| format!("{}\n", &line[1..])).collect()
            };
            match kind {
                "Add File" => out.push(PatchOp::Add { path, content: side('+') }),
                "Delete File" => out.push(PatchOp::Delete { path }),
                "Update File" => {
                    let (before, after) = (side('-'), side('+'));
                    let edit = move |text: &str| match text.contains(&before) {
                        true => Ok(text.replacen(&before, &after, 1)),
                        false => bail!("the hunk does not match"),
                    };
                    out.push(PatchOp::Update { path, moves: false, edit: Box::new(edit) });
                }
                "Move to" => {
                    if let Some(PatchOp::Update { moves, .. }) = out.last_mut() {
                        *moves = true;
                    }
                }
                _ => bail!("unknown operation {kind}"),
            }
        }
        Ok(out)
    }
}

/// Stores facts and entities as they are.
pub struct Facts<'a>(pub &'a Brain);

#[async_trait]
impl Memories for Facts<'_> {
    async fn store(&self, fact: StoreInput) -> Result<i64> {
        Ok(reconcile::store(&*self.0.db()?, &fact)?.id)
    }

    fn add_entity(&self, db: &Db, entity: &AddEntityInput) -> Result<i64> {
        graph::add_entity(db, entity)
    }

    fn add_edge(&self, db: &Db, edge: &AddEdgeInput) -> Result<i64> {
        graph::add_edge(db, edge)
    }
}
