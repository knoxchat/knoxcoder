// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `index.json`: the history without the files, so that it opens at once (`persistence.ts`). It can always be made again
//! from the manifests, except for the names of branches.

use super::branch::{self, lineage};
use super::filter::posix;
use super::manifest::BATCH;
use super::{Engine, Known, KnownFiles, LOG, State};
use crate::json;
use crate::model::{Branch, Checkpoint, Detached, FileSnapshot, IdMap, Manifest};
use crate::store::encoding::Encoding;
use crate::store::lock::with_store_lock;
use crate::store::{atomic, blobs, workspace};
use anyhow::Context;
use knox_util::{clock, crypto, js, schema};
use serde::Serialize;
use serde_json::Value;
use serde_with::skip_serializing_none;
use std::collections::HashSet;
use std::io::ErrorKind;
use std::path::Path;
use std::sync::{MutexGuard, PoisonError};
use std::time::SystemTime;
use std::{fs, mem};

pub const VERSION: u32 = 1;
pub const FILENAME: &str = "index.json";

#[skip_serializing_none]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct IndexFile<'a> {
    index_version: u32,
    message_checkpoints: &'a IdMap,
    stable_id_checkpoints: &'a IdMap,
    checkpoint_history: &'a [Checkpoint],
    branches: &'a [Branch],
    active_branch_id: Option<&'a str>,
    detached_from: Option<&'a Detached>,
    last_updated: String,
}

/// Tells an index file from the one before: every write makes a new file.
#[derive(PartialEq, Eq)]
pub(super) struct Stamp {
    modified: Option<SystemTime>,
    size: u64,
    #[cfg(unix)]
    file: u64,
}

impl Stamp {
    /// `None` when there is no file.
    fn of(file: &Path) -> Option<Self> {
        let data = fs::metadata(file).ok()?;
        Some(Self {
            modified: data.modified().ok(),
            size: data.len(),
            #[cfg(unix)]
            file: std::os::unix::fs::MetadataExt::ino(&data),
        })
    }
}

/// An index as it was read.
struct Index {
    messages: IdMap,
    stable_ids: IdMap,
    history: Vec<Checkpoint>,
    branches: Vec<Branch>,
    active_branch: Option<String>,
    detached: Option<Detached>,
    /// Set for a file of another version, or one with the files in it.
    outdated: Option<String>,
}

fn id_map(value: Option<&Value>) -> IdMap {
    value.and_then(Value::as_object).into_iter().flatten().filter_map(|(key, id)| Some((key.clone(), id.as_str()?.into()))).collect()
}

fn parse(index: &Value) -> Index {
    let mut heavy = false;
    let mut history = Vec::new();
    for entry in index["checkpointHistory"].as_array().into_iter().flatten() {
        match Manifest::deserialize_lenient(entry) {
            Ok(manifest) => {
                heavy |= !manifest.file_snapshots.is_empty() || manifest.file_inventory.as_ref().is_some_and(|files| !files.is_empty());
                history.push(manifest.index_record());
            }
            Err(error) => LOG.warn(format!("Left out a checkpoint of the index that cannot be read: {error}")),
        }
    }
    let version = &index["indexVersion"];
    Index {
        messages: id_map(index.get("messageCheckpoints")),
        stable_ids: id_map(index.get("stableIdCheckpoints")),
        history,
        branches: branch::parse_all(index.get("branches")),
        active_branch: index["activeBranchId"].as_str().filter(|id| !js::trim(id).is_empty()).map(String::from),
        detached: branch::parse_detached(index.get("detachedFrom")),
        outdated: (heavy || *version != VERSION).then(|| if version.is_null() { "0".into() } else { version.to_string() }),
    }
}

impl Manifest {
    fn deserialize_lenient(value: &Value) -> serde_json::Result<Self> {
        serde::Deserialize::deserialize(value)
    }
}

/// `None` when there is none, an error when it is damaged.
fn read(file: &Path) -> anyhow::Result<Option<Index>> {
    match fs::read(file) {
        Ok(bytes) => {
            let value: Value = json::parse(&bytes).with_context(|| format!("{} is damaged", file.display()))?;
            Ok(Some(parse(&value)))
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("cannot read {}", file.display())),
    }
}

fn read_or_warn(file: &Path) -> Option<Index> {
    read(file).unwrap_or_else(|error| {
        LOG.warn(format!("{error:#}"));
        None
    })
}

/// The blob of a snapshot; the ones of schema 1 have their content instead.
fn hash_of(snapshot: &FileSnapshot) -> Option<String> {
    let inline = || snapshot.content.as_ref().map(|content| crypto::sha256_hex(Encoding::parse(&snapshot.encoding).encode(content)));
    snapshot.hash.clone().filter(|hash| !hash.is_empty()).or_else(inline)
}

/// Brings the known files to the state after a checkpoint.
pub fn apply_known(files: &mut KnownFiles, snapshots: &[FileSnapshot]) {
    for snapshot in snapshots {
        let path = posix(&snapshot.relative_path);
        if snapshot.is_deleted() {
            files.shift_remove(&path);
        } else if let Some(hash) = hash_of(snapshot) {
            files.insert(path, Known { hash, modified: snapshot.last_modified, size: snapshot.size });
        }
    }
}

impl State {
    fn take_over(&mut self, index: Index) {
        let first = index.branches.first().map(|branch| branch.id.clone());
        let known = index.active_branch.filter(|id| index.branches.iter().any(|branch| branch.id == *id));
        (self.messages, self.stable_ids, self.history) = (index.messages, index.stable_ids, index.history);
        (self.branches, self.active_branch, self.detached) = (index.branches, known.or(first), index.detached);
        if self.stable_ids.is_empty() {
            self.stable_ids = self.history.iter().filter_map(|checkpoint| Some((checkpoint.stable_id.clone()?, checkpoint.id.clone()))).collect();
        }
    }

    /// Takes in the checkpoints that another window added to the index, so that saving ours does not drop them.
    fn merge(&mut self, index: Index, exists: impl Fn(&str) -> bool) -> usize {
        let known: HashSet<String> = self.history.iter().map(|checkpoint| checkpoint.id.clone()).collect();
        let is_new = |checkpoint: &Checkpoint| !known.contains(&checkpoint.id) && !self.removed.contains(&checkpoint.id) && exists(&checkpoint.id);
        let new: Vec<Checkpoint> = index.history.into_iter().filter(is_new).collect();
        let added = new.len();
        if added == 0 {
            return 0;
        }
        for checkpoint in new {
            for (map, key) in [(&mut self.messages, &checkpoint.message_id), (&mut self.stable_ids, &checkpoint.stable_id)] {
                if let Some(key) = key.as_ref().filter(|key| !key.is_empty()) {
                    map.entry(key.clone()).or_insert_with(|| checkpoint.id.clone());
                }
            }
            self.history.push(checkpoint);
        }
        let branches: HashSet<String> = self.branches.iter().map(|branch| branch.id.clone()).collect();
        self.branches.extend(index.branches.into_iter().filter(|branch| !branches.contains(&branch.id) && !self.removed.contains(&branch.id)));
        self.active_branch = self.active_branch.take().or(index.active_branch);
        self.detached = self.detached.take().or(index.detached);
        self.history.sort_by_key(|checkpoint| checkpoint.created);
        added
    }
}

impl Engine {
    /// Reads the index, or makes one from the manifests or from what old versions left.
    pub(super) fn load_history(&self) {
        let file = self.store.join(FILENAME);
        if let Err(error) = self.migrate_common_store(&file) {
            LOG.warn(format!("Cannot take over the checkpoints of the common store: {error:#}"));
        }
        match read(&file) {
            Ok(Some(index)) => {
                let outdated = index.outdated.clone();
                self.state().take_over(index);
                if let Some(version) = outdated {
                    schema::backup_once(&file, version);
                    self.save_index();
                }
            }
            Ok(None) if self.take_over_legacy_history() => self.save_index(),
            missing_or_damaged => {
                if let Err(error) = missing_or_damaged {
                    LOG.error(format!("The checkpoint index is made again from the manifests: {error:#}"));
                }
                self.rebuild_index();
                return;
            }
        }
        self.rebuild_known();
    }

    /// The history from before there were stores for each folder, in the storage of the extension. It is one for all
    /// folders, so only the checkpoints of this one count.
    fn take_over_legacy_history(&self) -> bool {
        let Some(mut index) = self.shared.host.legacy_history().as_ref().map(parse) else { return false };
        index.history.retain(|checkpoint| self.owns(checkpoint) && self.manifest_path(&checkpoint.id).exists());
        if index.history.is_empty() {
            return false;
        }
        index.keep_named_ids();
        self.state().take_over(index);
        true
    }

    /// Copies the checkpoints of this folder out of the store that all folders shared before CP-10.
    fn migrate_common_store(&self, index_file: &Path) -> anyhow::Result<()> {
        let common = &self.shared.common;
        if index_file.exists() || self.store == *common {
            return Ok(());
        }
        let Some(mut index) = read_or_warn(&common.join(FILENAME)) else { return Ok(()) };
        index.history.retain(|checkpoint| self.owns(checkpoint));
        if index.history.is_empty() {
            return Ok(());
        }
        fs::create_dir_all(&self.store)?;
        for checkpoint in &index.history {
            let from = common.join(format!("{}.json", checkpoint.id));
            if let Err(error) = fs::copy(&from, self.manifest_path(&checkpoint.id)) {
                LOG.warn(format!("Cannot copy {}: {error}", from.display()));
                continue;
            }
            for hash in self.load(&checkpoint.id).iter().flat_map(Manifest::blob_hashes) {
                blobs::copy(common, &self.store, hash).with_context(|| format!("cannot copy blob {hash}"))?;
            }
        }
        LOG.info(format!("Took over {} checkpoints from the common store", index.history.len()));
        index.keep_named_ids();
        self.state().take_over(index);
        self.save_index();
        Ok(())
    }

    /// Makes the index from the manifests. Returns how many checkpoints it has.
    pub fn rebuild_index(&self) -> Option<usize> {
        let ids = self.manifest_ids().map_err(|error| LOG.error(format!("Cannot list the checkpoints: {error}"))).ok()?;
        let mut history = Vec::with_capacity(ids.len());
        for batch in ids.chunks(BATCH) {
            for (id, loaded) in batch.iter().zip(self.load_all(batch)) {
                match loaded {
                    Ok(manifest) => history.push(manifest.index_record()),
                    Err(error) => LOG.error(format!("Checkpoint {id} is corrupt: {error}")),
                }
            }
        }
        history.sort_by_key(|checkpoint| checkpoint.created);
        let count = history.len();
        {
            let mut state = self.state();
            let named = |key: fn(&Checkpoint) -> &Option<String>| {
                let ids = history.iter().filter_map(|checkpoint| Some((key(checkpoint).clone().filter(|key| !key.is_empty())?, checkpoint.id.clone())));
                ids.collect::<IdMap>()
            };
            (state.messages, state.stable_ids) = (named(|checkpoint| &checkpoint.message_id), named(|checkpoint| &checkpoint.stable_id));
            state.branches = branch::from_history(&history);
            state.active_branch = branch::default_branch(&state.branches).map(|branch| branch.id.clone());
            (state.detached, state.history) = (None, history);
        }
        // The index has the checkpoints whose manifest cannot be read.
        *self.merged() = None;
        self.save_index();
        self.rebuild_known();
        LOG.info(format!("Made the checkpoint index from {count} manifests"));
        Some(count)
    }

    /// The files at the head, from the manifests of its line.
    pub fn rebuild_known(&self) {
        let (head, line) = {
            let state = self.state();
            let branch = state.active_branch.as_ref().and_then(|id| state.branches.iter().find(|branch| branch.id == *id));
            let newest = || state.history.iter().max_by_key(|checkpoint| checkpoint.created).map(|checkpoint| checkpoint.id.clone());
            let head = state.detached.as_ref().map(|detached| detached.checkpoint_id.clone());
            let head = head.or_else(|| state.active_branch.as_ref().map_or_else(newest, |_| branch.map(|branch| branch.head_checkpoint_id.clone())));
            let ids = |line: Vec<&Checkpoint>| line.into_iter().map(|checkpoint| checkpoint.id.clone()).collect::<Vec<_>>();
            let line = head.as_ref().and_then(|head| lineage(&state.history, head)).map(ids);
            let line = line.unwrap_or_else(|| {
                let mut all: Vec<&Checkpoint> = state.history.iter().collect();
                all.sort_by_key(|checkpoint| checkpoint.created);
                ids(all)
            });
            (head, line)
        };
        let mut known = KnownFiles::new();
        for batch in line.chunks(BATCH) {
            for manifest in self.load_all(batch).into_iter().flatten() {
                apply_known(&mut known, &manifest.file_snapshots);
            }
        }
        let mut state = self.state();
        state.known = known;
        let created = head.and_then(|head| state.find(&head).map(|checkpoint| checkpoint.created.0));
        state.last_capture = created.unwrap_or(state.last_capture);
    }

    fn merged(&self) -> MutexGuard<'_, Option<Stamp>> {
        self.merged.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes in what other windows added since the index was read. It is read again only when another window wrote it: with many
    /// checkpoints that takes longer than making one. The caller has the lock of the store.
    pub(super) fn merge_foreign(&self) {
        let file = self.store.join(FILENAME);
        let stamp = Stamp::of(&file);
        if stamp.is_none() || *self.merged() == stamp {
            return;
        }
        let Some(index) = read_or_warn(&file) else { return };
        let added = self.state().merge(index, |id| self.manifest_path(id).exists());
        *self.merged() = stamp;
        if added > 0 {
            LOG.info(format!("Took over {added} checkpoints of another window"));
        }
    }

    /// Writes the index. A failure is only logged: the manifests are what counts.
    pub fn save_index(&self) {
        let save = || -> anyhow::Result<()> {
            self.merge_foreign();
            let text = {
                let state = self.state();
                js::stringify_pretty(&IndexFile {
                    index_version: VERSION,
                    message_checkpoints: &state.messages,
                    stable_id_checkpoints: &state.stable_ids,
                    checkpoint_history: &state.history,
                    branches: &state.branches,
                    active_branch_id: state.active_branch.as_deref(),
                    detached_from: state.detached.as_ref(),
                    last_updated: clock::now_iso(),
                })?
            };
            let file = self.store.join(FILENAME);
            atomic::write(&file, text.as_bytes())?;
            *self.merged() = Stamp::of(&file);
            Ok(())
        };
        if let Err(error) = with_store_lock(&self.store, save).and_then(|saved| saved) {
            LOG.error(format!("Cannot save the checkpoint history: {error:#}"));
        }
    }

    /// Creates the folders of the store.
    pub(super) fn prepare_store(&self) -> anyhow::Result<()> {
        let objects = blobs::objects_dir(&self.store);
        fs::create_dir_all(&objects).with_context(|| format!("cannot create {}", objects.display()))?;
        // The store of a development build is in the workspace, where git would find it.
        if let Some(debug) = self.store.ancestors().find(|folder| folder.ends_with(".knox-debug")) {
            let ignore = debug.join(".gitignore");
            if !ignore.exists() {
                fs::write(&ignore, workspace::DEBUG_GITIGNORE).with_context(|| format!("cannot write {}", ignore.display()))?;
            }
        }
        Ok(())
    }
}

impl Index {
    /// Leaves out the names of checkpoints that it does not have.
    fn keep_named_ids(&mut self) {
        let ids: HashSet<&str> = self.history.iter().map(|checkpoint| checkpoint.id.as_str()).collect();
        for map in [&mut self.messages, &mut self.stable_ids] {
            *map = mem::take(map).into_iter().filter(|(_, id)| ids.contains(id.as_str())).collect();
        }
        self.branches.retain(|branch| ids.contains(branch.head_checkpoint_id.as_str()));
    }
}
