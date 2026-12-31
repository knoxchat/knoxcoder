// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Parks changes that no checkpoint has, and brings them back (CP-38, `stash.ts`).

use super::branch::lineage;
use super::capture::Captured;
use super::files::New;
use super::filter::CaptureFilter;
use super::merge::merge_trees;
use super::merge_state::{conflicts, refused};
use super::replay::{self, Tree};
use super::{Engine, LOG};
use crate::TEXTS;
use crate::model::{CaptureMode, FileSnapshot};
use crate::store::audit::{Action, Event};
use crate::store::lock::with_store_lock;
use crate::store::stash::{self, Entry};
use crate::time::Time;
use anyhow::Context;
use knox_types::checkpoint::{ApplyResult, CheckpointOutcome, StashResult};
use knox_util::{crypto, js};

fn failed(message: impl Into<String>) -> StashResult {
    StashResult { message: Some(message.into()), ..StashResult::default() }
}

impl Engine {
    /// The checkpoint that the workspace is at: the one that is checked out, or the head of the branch (`activeHeadId`).
    pub fn head(&self) -> Option<String> {
        let state = self.state();
        let own = || state.history.iter().filter(|checkpoint| self.owns(checkpoint));
        let named = state.detached.as_ref().map(|detached| &detached.checkpoint_id).or_else(|| state.active().map(|branch| &branch.head_checkpoint_id));
        let head = named.and_then(|id| own().find(|checkpoint| checkpoint.id == *id)).or_else(|| own().max_by_key(|checkpoint| checkpoint.created));
        head.map(|checkpoint| checkpoint.id.clone())
    }

    /// What changed since the head. The next checkpoint still sees it.
    pub(super) fn unsaved(&self) -> anyhow::Result<Captured> {
        self.prepare_store()?;
        let known = self.state().known.clone();
        let mut captured = self.capture(CaptureMode::Delta, &CaptureFilter::default(), &known)?;
        self.note_changes(captured.files.iter().map(|file| &file.relative_path));
        // A checkpoint has no file that is ignored by now, and so lists it as deleted. Bringing that back would delete it.
        captured.files.retain(|file| !file.deleted || !self.root_path().join(&file.relative_path).exists());
        Ok(captured)
    }

    /// The parked changes, the newest first.
    pub fn stashes(&self) -> Vec<Entry> {
        stash::load(&self.store)
    }

    fn change_stashes<T>(&self, change: impl FnOnce(&mut Vec<Entry>) -> T) -> anyhow::Result<T> {
        with_store_lock(&self.store, || {
            let mut entries = stash::load(&self.store);
            let result = change(&mut entries);
            stash::save(&self.store, &entries)?;
            Ok(result)
        })?
    }

    /// Parks what changed since the head, and puts the files back to it (`stashPush`).
    pub fn push_stash(&self, message: Option<&str>) -> anyhow::Result<StashResult> {
        if let Some(message) = self.busy() {
            return Ok(failed(message));
        }
        let captured = self.unsaved()?;
        if captured.files.is_empty() {
            LOG.info("There is nothing to stash");
            return Ok(StashResult { success: true, empty: Some(true), file_count: Some(0), ..StashResult::default() });
        }
        // 2.x saved an entry and left the files as they were.
        let Some(head) = self.head() else { return Ok(failed("There is no checkpoint to go back to. Create a checkpoint first.")) };
        let tree = self.tree(&head)?;
        let lost = self.irreplaceable(&tree, &tree);
        if !lost.is_empty() {
            return Ok(failed(TEXTS.t_with("checkpoint.checkout.notCovered", &[("paths", &lost.join(", "))])));
        }

        let branch_id = self.state().active_branch.clone();
        let bare = |file: &FileSnapshot| FileSnapshot { renamed_from: None, copied_from: None, content: None, ..file.clone() };
        let entry = Entry {
            id: format!("{}{}", stash::ID_PREFIX, crypto::uuid()),
            message: message.map(js::trim).filter(|message| !message.is_empty()).map(String::from),
            created_at: Time::now(),
            base_checkpoint_id: Some(head.clone()),
            branch_id,
            file_snapshots: captured.files.iter().map(bare).collect(),
            skipped_files: (!captured.skipped.is_empty()).then_some(captured.skipped),
        };
        let (id, count) = (entry.id.clone(), entry.file_snapshots.len());
        let back = |file: &FileSnapshot| {
            let path = file.relative_path.clone();
            let new = tree.get(&path).map_or(New::Gone, |file| New::Blob(file.clone()));
            (path, new)
        };
        let files: Vec<(String, New)> = entry.file_snapshots.iter().map(back).collect();
        with_store_lock(&self.store, || {
            self.keep_blobs(&entry.file_snapshots)?;
            self.change_stashes(|entries| entries.insert(0, entry))
        })??;
        if let Err(error) = self.write_files(&files) {
            // The files are as they were, so there is nothing to bring back.
            self.change_stashes(|entries| entries.retain(|entry| entry.id != id))?;
            let error = format!("{error:#}");
            self.audit(Event::failure(Action::Stash, &error).resource(&id).detail("op", "push").detail("baseCheckpointId", head));
            return Ok(failed(error));
        }
        self.audit(Event::success(Action::Stash).resource(&id).count("files", count).detail("op", "push").detail("baseCheckpointId", head));
        self.history_changed();
        LOG.info(format!("Stashed {count} files as {id}"));
        Ok(StashResult { success: true, empty: Some(false), stash_id: Some(id), file_count: u32::try_from(count).ok(), message: None })
    }

    /// Brings parked changes back, those named or the newest, and keeps them parked. With a conflict, nothing changes
    /// (`stashApply`).
    pub fn apply_stash(&self, id: Option<&str>) -> anyhow::Result<ApplyResult> {
        let entries = self.stashes();
        let Some(entry) = id.map_or_else(|| entries.first(), |id| entries.iter().find(|entry| entry.id == id)) else {
            return Ok(match id {
                // 2.x said that there was nothing to bring back.
                Some(id) => refused(format!("Stash {id} not found")),
                None => ApplyResult { success: true, empty: Some(true), ..ApplyResult::default() },
            });
        };
        let id = entry.id.clone();
        let whole = match &entry.base_checkpoint_id {
            Some(base) if lineage(&self.history(), base).is_none() => {
                let message = format!("Stash base checkpoint {base} is no longer reconstructable");
                return Ok(ApplyResult { stash_id: Some(id), ..refused(message) });
            }
            Some(base) => self.tree(base)?,
            None => Tree::new(),
        };
        let paths: Vec<String> = entry.file_snapshots.iter().map(FileSnapshot::posix_path).collect();
        let base: Tree = paths.iter().filter_map(|path| Some((path.clone(), whole.get(path)?.clone()))).collect();
        let mut theirs = base.clone();
        replay::apply(&mut theirs, &entry.file_snapshots);
        let mut ours = Tree::new();
        for path in &paths {
            if let Some(bytes) = self.live(path)? {
                let known = [&base, &theirs].into_iter().filter_map(|tree| tree.get(path)).find(|file| file.is(&bytes));
                let other = || replay::FileState { hash: Some(crypto::sha256_hex(&bytes)), encoding: "utf8".into(), size: bytes.len() as u64, content: None };
                ours.insert(path.clone(), known.cloned().unwrap_or_else(other));
            }
        }
        let (merged, disputed) = merge_trees(&base, &theirs, &ours);
        if !disputed.is_empty() {
            let paths: Vec<String> = disputed.into_iter().map(|conflict| conflict.path).collect();
            let event = Event::failure(Action::Stash, format!("conflicts: {}", paths.join(", "))).resource(&id);
            self.audit(event.detail("op", "apply").detail("conflictCount", paths.len()));
            return Ok(ApplyResult { stash_id: Some(id), conflicts: conflicts(&paths), ..ApplyResult::default() });
        }
        let written = self.write_files(&super::files::changes(&ours, &merged))?;
        let count = written.written.len() + written.removed.len();
        self.audit(Event::success(Action::Stash).resource(&id).count("files", count).detail("op", "apply"));
        Ok(ApplyResult { success: true, stash_id: Some(id), restored_files: written.written, removed_files: written.removed, ..ApplyResult::default() })
    }

    /// Forgets parked changes, those named or the newest.
    pub fn drop_stash(&self, id: Option<&str>) -> anyhow::Result<CheckpointOutcome> {
        let dropped = self.change_stashes(|entries| {
            let at = id.map_or_else(|| (!entries.is_empty()).then_some(0), |id| entries.iter().position(|entry| entry.id == id))?;
            Some(entries.remove(at).id)
        })?;
        match (&dropped, id) {
            (None, Some(id)) => return Ok(CheckpointOutcome { success: false, message: Some(format!("Stash {id} not found")) }),
            (None, None) => {}
            (Some(id), _) => {
                self.audit(Event::success(Action::Stash).resource(id).detail("op", "drop"));
                self.history_changed();
            }
        }
        Ok(CheckpointOutcome { success: true, message: None })
    }

    /// Brings parked changes back and forgets them.
    pub fn pop_stash(&self, id: Option<&str>) -> anyhow::Result<ApplyResult> {
        let applied = self.apply_stash(id)?;
        let Some(id) = applied.stash_id.as_deref().filter(|_| applied.success) else { return Ok(applied) };
        let dropped = self.drop_stash(Some(id)).context("Applied the stash but could not drop it from the stack")?;
        self.audit(Event::success(Action::Stash).resource(id).detail("op", "pop"));
        Ok(ApplyResult { success: dropped.success, message: dropped.message, ..applied })
    }
}
