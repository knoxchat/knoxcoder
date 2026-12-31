// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Deletes checkpoints: the ones that the user names, and the oldest ones when there are too many or they take too much
//! room (`retention.ts`). A checkpoint holds only what changed, so the next one takes over its files first.

use super::branch::{by_creation, predecessor, successors};
use super::format::file_size;
use super::replay::fold;
use super::{Engine, LOG};
use crate::model::{CaptureMode, Checkpoint, Manifest, SkippedFile};
use crate::store::audit::{self, Action};
use crate::store::lock::with_store_lock;
use crate::store::stash;
use crate::time::Time;
use indexmap::IndexMap;
use knox_util::{clock, js};
use serde_json::{Map, Value, json};

const MAX_TAG_LENGTH: usize = 80;
const MAX_LABEL_LENGTH: usize = 120;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

fn merge_skipped(older: Option<Vec<SkippedFile>>, newer: Option<Vec<SkippedFile>>) -> Option<Vec<SkippedFile>> {
    if older.as_ref().is_none_or(Vec::is_empty) && newer.as_ref().is_none_or(Vec::is_empty) {
        return newer.or(older);
    }
    let all = older.into_iter().chain(newer).flatten();
    Some(all.map(|file| (file.path.clone(), file)).collect::<IndexMap<_, _>>().into_values().collect())
}

/// Puts `parent` in the place of `id` among the parents of a checkpoint. 2.x left `parentCheckpointIds`.
fn reparent(checkpoint: &mut Checkpoint, id: &str, parent: Option<&str>) {
    let is_deleted = |own: &Option<String>| own.as_deref() == Some(id);
    if is_deleted(&checkpoint.parent_checkpoint_id) {
        checkpoint.parent_checkpoint_id = parent.map(String::from);
    }
    if let Some(parents) = &mut checkpoint.parent_checkpoint_ids {
        for own in parents.iter_mut().filter(|own| *own == id) {
            *own = parent.unwrap_or_default().into();
        }
        parents.retain(|own| !own.is_empty());
    }
}

impl Engine {
    /// Gives the files that only `id` has to the checkpoints after it (`foldCheckpointIntoSuccessor`). Returns whether
    /// there was something to give: not for the newest one, or one that cannot be read.
    ///
    /// 2.x gave them to the next one by time, which can be on another branch: that one then had files that are not its own,
    /// and the branch of the deleted one lost them.
    fn fold(&self, id: &str) -> anyhow::Result<bool> {
        let history = self.chronological();
        let current = history.iter().find(|checkpoint| checkpoint.id == id);
        let current = current.ok_or_else(|| anyhow::anyhow!("checkpoint {id} is not in the history of this folder"))?;
        let next = successors(&history, current);
        if next.is_empty() {
            return Ok(false);
        }
        let manifest = match self.load(id) {
            Ok(manifest) => manifest,
            Err(error) => {
                LOG.warn(format!("Checkpoint {id} has nothing to fold: {error}"));
                return Ok(false);
            }
        };
        let previous = predecessor(&history, current);
        // A checkpoint without a parent counts everything older. When that has other branches in it, the parent stays the
        // deleted one, which ends the line.
        let parent_of = |child: &Checkpoint| match previous {
            Some(previous) => Some(previous.id.clone()),
            None if history.iter().any(|other| other.id != id && by_creation(other, child).is_lt()) => Some(id.to_owned()),
            None => current.parent_checkpoint_id.clone(),
        };
        let is_whole = previous.is_none() || current.capture_mode == Some(CaptureMode::Baseline);
        let mut folded = Vec::new();
        for next in &next {
            let newer = self.load(&next.id).map_err(|error| anyhow::anyhow!("cannot read the next checkpoint {}: {error}", next.id))?;
            let file_snapshots = fold(manifest.file_snapshots.clone(), newer.file_snapshots);
            let left = || file_snapshots.iter().filter(|file| !file.is_deleted()).map(|file| file.relative_path.clone()).collect();
            let mut merged = Manifest {
                info: Checkpoint {
                    capture_mode: if is_whole { Some(CaptureMode::Baseline) } else { next.capture_mode },
                    skipped_files: merge_skipped(manifest.info.skipped_files.clone(), newer.info.skipped_files),
                    pinned: next.pinned.or(newer.info.pinned),
                    file_stats: None,
                    ..Checkpoint::clone(next)
                },
                file_inventory: newer.file_inventory.filter(|files| !files.is_empty()).or_else(|| Some(left())),
                file_snapshots,
                landing_files: newer.landing_files,
            };
            merged.info.file_stats = Some(merged.file_stats());
            reparent(&mut merged.info, id, parent_of(next).as_deref());
            folded.push(merged);
        }
        for manifest in &mut folded {
            self.save_folded(manifest)?;
            LOG.info(format!("Folded checkpoint {id} into {}", manifest.info.id));
        }
        let mut state = self.state();
        for manifest in folded {
            if let Some(checkpoint) = state.history.iter_mut().find(|checkpoint| checkpoint.id == manifest.info.id) {
                *checkpoint = manifest.index_record();
            }
        }
        Ok(true)
    }

    /// What cannot go on without a checkpoint.
    pub(super) fn needed_by(&self, id: &str) -> Option<&'static str> {
        if stash::base_checkpoint_ids(&self.store).contains(id) {
            Some("is the base of a stash")
        } else if self.merge_checkpoints().any(|needed| needed == id) {
            Some("is needed by the merge in progress")
        } else if self.bisect_checkpoints().any(|needed| needed == id) {
            Some("is needed by the bisect in progress")
        } else {
            None
        }
    }

    /// Whether retention must keep a checkpoint.
    fn is_kept(&self, checkpoint: &Checkpoint) -> bool {
        let id = &checkpoint.id;
        let reason = if checkpoint.is_pinned() {
            "is pinned"
        } else if let Some(reason) = self.needed_by(id) {
            reason
        } else if self.shared.pins.checkpoints().inspect_err(|error| LOG.warn(format!("{error:#}"))).is_ok_and(|ids| !ids.contains(id)) {
            return false;
        } else {
            "is referenced"
        };
        LOG.info(format!("Keeping checkpoint {id}, which {reason}"));
        true
    }

    /// Takes a checkpoint out of the history. The caller holds the store lock and collects the garbage.
    fn take_out(&self, id: &str, for_room: bool) -> bool {
        let Some(checkpoint) = self.find(id) else { return false };
        if for_room && (self.is_kept(&checkpoint) || self.history().len() <= 1) {
            return false;
        }
        let folded = match self.fold(id) {
            Ok(folded) => folded,
            Err(error) if for_room => {
                LOG.error(format!("Keeping checkpoint {id}, which cannot be folded: {error:#}"));
                return false;
            }
            Err(error) => {
                LOG.warn(format!("Checkpoint {id} cannot be folded; deleting it as the user asked: {error:#}"));
                false
            }
        };
        {
            let history = self.history();
            let previous = predecessor(&history, &checkpoint).map(|previous| previous.id.clone());
            let next = successors(&history, &checkpoint).first().map(|next| next.id.clone());
            let mut state = self.state();
            state.messages.retain(|_, checkpoint| checkpoint != id);
            state.stable_ids.retain(|_, checkpoint| checkpoint != id);
            state.history.retain(|checkpoint| checkpoint.id != id);
            state.removed.insert(id.into());
            // 2.x left the start of a branch at the deleted checkpoint, and then never deleted that branch.
            if let Some(base) = previous.as_ref().or(next.as_ref()) {
                for branch in state.branches.iter_mut().filter(|branch| branch.base_checkpoint_id == id) {
                    branch.base_checkpoint_id.clone_from(base);
                }
            }
            if let Some(previous) = previous {
                for branch in state.branches.iter_mut().filter(|branch| branch.head_checkpoint_id == id) {
                    branch.head_checkpoint_id.clone_from(&previous);
                }
                if let Some(detached) = state.detached.as_mut().filter(|detached| detached.checkpoint_id == id) {
                    detached.checkpoint_id = previous;
                }
            }
        }
        self.save_index();
        if let Err(error) = self.delete_manifest(id) {
            LOG.error(format!("{error:#}"));
        }
        if !folded {
            // The next checkpoint is measured against the one that is the newest now. 2.x compared with the deleted one,
            // and so left out what only that one had.
            self.rebuild_known();
            self.forget_scan();
        }
        self.audit(audit::Event::success(Action::Delete).resource(id));
        true
    }

    /// Deletes a checkpoint of the user. `false` when there is none, an error when a stash, a merge or a bisect needs it:
    /// 2.x deleted it, and the stash could not come back.
    pub fn delete(&self, id: &str) -> anyhow::Result<bool> {
        if let Some(reason) = self.needed_by(id).filter(|_| self.find(id).is_some()) {
            anyhow::bail!("Checkpoint {id} {reason}");
        }
        let deleted = with_store_lock(&self.store, || {
            let deleted = self.take_out(id, false);
            if deleted {
                self.collect_garbage();
            }
            deleted
        })?;
        if deleted {
            self.audit_storage();
            self.history_changed();
        }
        Ok(deleted)
    }

    /// Deletes the oldest checkpoints while there are too many, or they take too much room. One window at a time, and on
    /// what all of them made.
    pub fn enforce_retention(&self) {
        let deleted = with_store_lock(&self.store, || {
            self.merge_foreign();
            self.enforce_count() + self.enforce_quota()
        });
        self.after_retention(deleted);
    }

    fn after_retention(&self, deleted: anyhow::Result<usize>) -> usize {
        match deleted {
            Ok(0) => 0,
            Ok(count) => {
                LOG.info(format!("Deleted {count} old checkpoints"));
                self.audit_storage();
                self.history_changed();
                count
            }
            Err(error) => {
                LOG.warn(format!("Cannot delete old checkpoints: {error:#}"));
                0
            }
        }
    }

    fn enforce_count(&self) -> usize {
        let (most, history) = (self.settings().max_checkpoints, self.chronological());
        let surplus = if most == 0 { 0 } else { history.len().saturating_sub(most) };
        let mut deleted = 0;
        for checkpoint in &history {
            if deleted == surplus {
                break;
            }
            deleted += usize::from(self.take_out(&checkpoint.id, true));
        }
        if deleted > 0 {
            self.collect_garbage();
        }
        deleted
    }

    fn enforce_quota(&self) -> usize {
        let quota = self.settings().max_storage_bytes;
        let is_full = || quota > 0 && self.disk_usage() > quota;
        if !is_full() {
            return 0;
        }
        // What failed checkpoints left costs nothing to delete.
        self.collect_garbage();
        let mut deleted = 0;
        for checkpoint in self.chronological() {
            if !is_full() {
                break;
            }
            if self.take_out(&checkpoint.id, true) {
                self.collect_garbage();
                deleted += 1;
            }
        }
        if is_full() {
            LOG.warn(format!(
                "Checkpoints still take {} of {}. The others are pinned or the only one: unpin or delete some, or raise the quota",
                file_size(self.disk_usage()),
                file_size(quota)
            ));
        }
        deleted
    }

    /// Deletes checkpoints older than `days` and returns how many (`cleanupOldCheckpoints`).
    pub fn clean_up(&self, days: u32) -> usize {
        let oldest = Time(clock::now_ms() - i64::from(days) * DAY_MS);
        let deleted = with_store_lock(&self.store, || {
            self.merge_foreign();
            let old = self.chronological().into_iter().filter(|checkpoint| checkpoint.created < oldest);
            let deleted = old.filter(|checkpoint| self.take_out(&checkpoint.id, true)).count();
            if deleted > 0 {
                self.collect_garbage();
            }
            deleted
        });
        self.after_retention(deleted)
    }

    /// Changes fields in the index and in the manifest. Without a manifest only the index changes.
    fn annotate(&self, id: &str, index: impl FnOnce(&mut Checkpoint), manifest: impl FnOnce(&mut Map<String, Value>)) -> anyhow::Result<bool> {
        with_store_lock(&self.store, || {
            let updated = match self.find(id) {
                Some(_) => self.update(id, manifest)?,
                None => return Ok(false),
            };
            if let Some(checkpoint) = self.state().history.iter_mut().find(|checkpoint| checkpoint.id == id) {
                match updated {
                    Some(manifest) => *checkpoint = manifest.index_record(),
                    None => index(checkpoint),
                }
            }
            self.save_index();
            self.history_changed();
            Ok(true)
        })?
    }

    /// Retention never deletes a pinned checkpoint. `false` when there is no such checkpoint.
    pub fn set_pinned(&self, id: &str, pinned: bool) -> anyhow::Result<bool> {
        let done = self.annotate(id, |checkpoint| checkpoint.pinned = Some(pinned), |fields| drop(fields.insert("pinned".into(), pinned.into())))?;
        if done {
            self.audit(audit::Event::success(if pinned { Action::Pin } else { Action::Unpin }).resource(id));
        }
        Ok(done)
    }

    /// Adds or removes a tag. `false` when the tag is empty or too long, or there is nothing to remove.
    pub fn set_tag(&self, id: &str, tag: &str, present: bool) -> anyhow::Result<bool> {
        let (tag, Some(checkpoint)) = (js::trim(tag), self.find(id)) else { return Ok(false) };
        if tag.is_empty() || js::len(tag) > MAX_TAG_LENGTH {
            return Ok(false);
        }
        let mut tags = checkpoint.tags.unwrap_or_default();
        match tags.iter().position(|own| own == tag) {
            Some(_) if present => return Ok(true),
            None if !present => return Ok(false),
            Some(at) => drop(tags.remove(at)),
            None => tags.push(tag.into()),
        }
        let saved = json!(tags);
        self.annotate(id, |checkpoint| checkpoint.tags = Some(tags), |fields| drop(fields.insert("tags".into(), saved)))
    }

    /// MC-60: the summary that lists show instead of the description. `None` removes it.
    pub fn set_label(&self, id: &str, label: Option<&str>) -> anyhow::Result<bool> {
        let Some(checkpoint) = self.find(id) else { return Ok(false) };
        let label = label.map(js::trim).filter(|label| !label.is_empty()).map(|label| js::truncate(label, MAX_LABEL_LENGTH).to_owned());
        if checkpoint.label == label {
            return Ok(true);
        }
        let saved = label.clone();
        self.annotate(
            id,
            |checkpoint| checkpoint.label = label,
            |fields| match saved {
                Some(label) => drop(fields.insert("label".into(), label.into())),
                None => drop(fields.shift_remove("label")),
            },
        )
    }
}
