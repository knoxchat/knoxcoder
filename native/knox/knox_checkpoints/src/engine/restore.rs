// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Puts the files of a checkpoint back into the workspace (`restore.ts`). These are files of the user, so:
//!
//! - a checkpoint of the current files is made first, and without it nothing is restored;
//! - nothing is written unless every blob is there and intact;
//! - a path never leads out of the workspace;
//! - a file is replaced in one step, and a journal tells the next start that a restore was cut off;
//! - when one file fails or the user cancels, everything goes back to how it was;
//! - files that are not in the checkpoint are deleted only after every write succeeded.

use super::capture::is_uncovered;
use super::create::CreateOptions;
use super::journal::{Journal, Phase, remove_temp, temp_path};
use super::manifest::LoadError;
use super::replay::{FileState, Tree};
use super::scan::ancestors;
use super::{Engine, LOG, wait};
use crate::TEXTS;
use crate::host::{Progress, Question};
use crate::model::{LandingFileState, Manifest};
use crate::store::atomic;
use crate::store::audit::{self, Action, Outcome};
use crate::store::encryption::{EncryptionError, Key};
use crate::{parallel, sandbox};
use anyhow::{Context, anyhow};
use indexmap::IndexSet;
use knox_types::checkpoint::FailedFile;
use knox_util::clock;
use std::collections::HashSet;
use std::io::{self, ErrorKind};
use std::path::Path;
use std::{fs, mem};

/// What happens to a file that is not as the checkpoint has it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OnConflict {
    #[default]
    Overwrite,
    Skip,
    Ask,
}

/// `RestoreCheckpointOptions`.
#[derive(Clone, Debug)]
pub struct RestoreOptions {
    /// Makes a checkpoint of the current files first, and goes back to it when the restore fails.
    pub backup: bool,
    pub on_conflict: OnConflict,
    /// Only these files.
    pub include: Option<Vec<String>>,
    pub exclude: Vec<String>,
    /// Deletes the files that the checkpoint does not have.
    pub delete_extra: bool,
    /// The checkpoint that the workspace is at. A failed or cut-off restore goes back to it, so there is no backup. Files
    /// that checkpoints leave out stay as they are.
    pub back_to: Option<String>,
}

impl Default for RestoreOptions {
    fn default() -> Self {
        Self { backup: true, on_conflict: OnConflict::default(), include: None, exclude: Vec::new(), delete_extra: true, back_to: None }
    }
}

impl RestoreOptions {
    fn wants(&self, path: &String) -> bool {
        self.include.as_ref().is_none_or(|include| include.contains(path)) && !self.exclude.contains(path)
    }
}

/// `RestoreCheckpointResult`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Restored {
    pub success: bool,
    pub restored: Vec<String>,
    pub failed: Vec<FailedFile>,
    /// Files that were not as in the checkpoint.
    pub conflicts: Vec<String>,
    pub removed: Vec<String>,
}

/// `RestoreFilesResult`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FilesRestored {
    pub success: bool,
    pub restored: Vec<String>,
    pub failed: Vec<FailedFile>,
}

impl FilesRestored {
    pub fn failed(path: &str, error: String) -> Self {
        Self { failed: vec![failed(path, error)], ..Self::default() }
    }
}

fn failed(path: &str, error: impl ToString) -> FailedFile {
    FailedFile { path: path.into(), error: error.to_string() }
}

fn outside(path: &str) -> FailedFile {
    failed(path, TEXTS.t_with("checkpoint.error.sandbox", &[("path", &path)]))
}

/// One file of the workspace beside the checkpoint.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Current {
    Outside,
    Missing,
    Same,
    Different,
}

/// A restore that wrote something.
struct Attempt {
    result: Restored,
    cancelled: bool,
    backup: Option<Manifest>,
    tree: Tree,
}

impl Engine {
    /// Restores the workspace to a checkpoint. Files that failed are in the result, and then nothing changed; an error
    /// means that nothing was even tried.
    pub fn restore(&self, id: &str, options: &RestoreOptions) -> anyhow::Result<Restored> {
        self.audited(id, || {
            let mut journal = Journal::new(id);
            let attempt = self.attempt(id, options, Some(&mut journal))?;
            let complete = !attempt.cancelled && attempt.result.failed.is_empty();
            let Some(backup) = attempt.backup.filter(|_| !complete) else {
                self.clear_journal();
                self.enforce_retention();
                return Ok(attempt.result);
            };
            LOG.warn(format!("The restore of {id} did not complete; going back to {}", backup.info.id));
            journal.status = Phase::RollingBack;
            self.write_journal(&journal)?;
            self.roll_back(&backup, &attempt.tree, journal.checkout)?;
            self.clear_journal();
            Ok(Restored { success: false, restored: Vec::new(), removed: Vec::new(), ..attempt.result })
        })
    }

    /// Records how a restore went. A missing or wrong key is a failure of all files and no error: the page explains it.
    fn audited(&self, id: &str, restore: impl FnOnce() -> anyhow::Result<Restored>) -> anyhow::Result<Restored> {
        let started = clock::now_ms();
        let result = restore().or_else(|error| {
            let text = match error.downcast_ref::<EncryptionError>() {
                Some(EncryptionError::MissingKey(_)) => "checkpoint.encrypt.missingKey",
                Some(_) => "checkpoint.encrypt.decryptFailed",
                None => return Err(error),
            };
            Ok(Restored { failed: vec![failed("*", TEXTS.t(text))], ..Restored::default() })
        });
        let outcome = |success| audit::Event::new(Action::Restore, if success { Outcome::Success } else { Outcome::Failure });
        let mut event = match &result {
            Ok(result) => audit::Event {
                error: result.failed.first().map(|file| file.error.clone()),
                ..outcome(result.success).count("filesRestored", result.restored.len()).count("filesFailed", result.failed.len())
            },
            Err(error) => {
                LOG.error(format!("Cannot restore checkpoint {id}: {error:#}"));
                audit::Event { error: Some(format!("{error:#}")), ..outcome(false).count("filesRestored", 0).count("filesFailed", 0) }
            }
        };
        event = event.resource(id).since(started);
        self.audit(event);
        if let Ok(result) = &result {
            LOG.info(format!("Restored {id}: {} files restored, {} failed", result.restored.len(), result.failed.len()));
            self.history_changed();
        }
        result
    }

    fn compare(&self, path: &str, state: &FileState) -> Current {
        let Ok(full) = self.writable(path) else { return Current::Outside };
        match fs::read(full) {
            Ok(bytes) if state.is(&bytes) => Current::Same,
            Ok(_) => Current::Different,
            Err(_) => Current::Missing,
        }
    }

    fn attempt(&self, id: &str, options: &RestoreOptions, journal: Option<&mut Journal>) -> anyhow::Result<Attempt> {
        if self.find(id).is_none() {
            return Err(anyhow!("Checkpoint {id} not found"));
        }
        let manifest = self.load(id).map_err(|error| match error {
            LoadError::NotFound => anyhow!(TEXTS.t_with("checkpoint.dataNotFound", &[("id", &id)])),
            LoadError::Corrupt(reason) => anyhow!(TEXTS.t_with("checkpoint.corrupt", &[("id", &id), ("reason", &reason)])),
        })?;
        let tree = self.state_at(id).ok().flatten().ok_or_else(|| anyhow!(TEXTS.t_with("checkpoint.error.reconstruct", &[("id", &id)])))?;
        // The checkpoint did not read these, so what an older one has of them is not their state.
        let skipped: HashSet<&str> = manifest.info.skipped_files.iter().flatten().map(|file| file.path.as_str()).collect();
        let entries: Vec<(&String, &FileState)> = tree.iter().filter(|(path, _)| options.wants(path) && !skipped.contains(path.as_str())).collect();
        // ORG-181: paths that a landing wrote and a checkpoint may leave out.
        let landing = manifest.landing_files.iter().flatten().filter(|state| options.back_to.is_none() && options.wants(&state.path));
        let landing: Vec<&LandingFileState> = landing.collect();

        let progress = self.shared.host.progress(&TEXTS.t("checkpoint.restoreProgress.title"));
        progress.report(0.0, &TEXTS.t("checkpoint.restoreProgress.preparing"));
        let current = parallel::map(&entries, |(path, state)| self.compare(path, state));
        let key = self.read_key()?;
        self.check_blobs(
            id,
            entries.iter().zip(&current).filter(|(_, current)| matches!(current, Current::Missing | Current::Different)).map(|((_, state), _)| *state),
            key.as_ref(),
        )?;

        let mut backup = options.back_to.as_ref().map(|head| self.way_back(head)).transpose()?;
        if options.backup && backup.is_none() {
            progress.report(10.0, &TEXTS.t("checkpoint.restoreProgress.backup"));
            backup = Some(self.back_up(id, &entries, &landing).inspect_err(|error| LOG.error(format!("No safety checkpoint: {error:#}")))?);
        }
        // The way back is not cancelled, or the workspace would stay half restored.
        let may_cancel = journal.is_some();
        if let Some(journal) = journal {
            journal.backup_checkpoint_id = backup.as_ref().map(|backup| backup.info.id.clone());
            journal.checkout = options.back_to.is_some();
            journal.started_at = clock::now_iso();
            journal.planned_writes = entries.iter().map(|(path, _)| (*path).clone()).collect();
            journal.planned_deletes = manifest.file_inventory.clone().unwrap_or_default();
            self.write_journal(journal)?;
        }

        let mut result = Restored::default();
        let cancelled = self.write_all(&entries, &current, options.on_conflict, key.as_ref(), (&*progress, may_cancel), &mut result);
        if !cancelled && options.on_conflict != OnConflict::Skip {
            for state in &landing {
                if let Err(error) = self.write_landing(state, key.as_ref()) {
                    result.failed.push(failed(&state.path, format!("{error:#}")));
                }
            }
        }
        if cancelled || !result.failed.is_empty() {
            LOG.warn("Files that are not in the checkpoint stay, because not every file could be restored");
        } else if options.delete_extra {
            self.delete_extra(&manifest, &entries, &landing, options.on_conflict, &*progress, &mut result);
        }
        progress.report(100.0, &TEXTS.t(if cancelled { "checkpoint.restoreProgress.cancelled" } else { "checkpoint.restorationComplete" }));

        self.note_changes(result.restored.iter().chain(&result.removed));
        result.success = result.failed.is_empty() && (!result.restored.is_empty() || tree.is_empty());
        Ok(Attempt { result, cancelled, backup, tree })
    }

    /// Reads every blob before the first file is written.
    fn check_blobs<'a>(&self, id: &str, files: impl Iterator<Item = &'a FileState>, key: Option<&Key>) -> anyhow::Result<()> {
        let files: Vec<&FileState> = files.collect();
        for checked in parallel::map(&files, |file| file.bytes(&self.store, key).map(drop)) {
            checked.map_err(|error| match error.is::<EncryptionError>() {
                true => error,
                false => anyhow!(TEXTS.t_with("checkpoint.corrupt", &[("id", &id), ("reason", &format!("{error:#}"))])),
            })?;
        }
        Ok(())
    }

    /// The checkpoint that a failed restore goes back to. It also has the files that a restore overwrites and a checkpoint
    /// leaves out, because they are ignored or too large by now.
    fn back_up(&self, id: &str, entries: &[(&String, &FileState)], landing: &[&LandingFileState]) -> anyhow::Result<Manifest> {
        let (settings, ignore) = (self.settings(), self.ignore_filter());
        let mut paths: Vec<String> = landing.iter().map(|state| state.path.clone()).collect();
        let uncovered = entries.iter().map(|(path, _)| *path).filter(|path| is_uncovered(self.root_path(), path, &settings, &ignore));
        paths.extend(uncovered.filter(|path| matches!(self.probe(path), Ok((_, Some(_))))).cloned());
        let options = CreateOptions {
            description: Some(format!("Pre-restore backup for {id}")),
            allow_empty: true,
            force_baseline: true,
            landing_paths: Some(paths),
            // Making room could delete the checkpoint that is about to be restored.
            keep_all: true,
            ..CreateOptions::default()
        };
        let backup = self.create(&options).and_then(|created| Ok(self.load(&created.context("there is no checkpoint")?)?));
        backup.map_err(|error| error.context(TEXTS.t("checkpoint.error.noBackup")))
    }

    /// Writes the files of the checkpoint. Returns whether the user cancelled.
    fn write_all(
        &self,
        entries: &[(&String, &FileState)],
        current: &[Current],
        mut on_conflict: OnConflict,
        key: Option<&Key>,
        (progress, may_cancel): (&dyn Progress, bool),
        result: &mut Restored,
    ) -> bool {
        progress.report(20.0, &TEXTS.t("checkpoint.restoreProgress.files"));
        for (at, ((path, state), current)) in entries.iter().zip(current).enumerate() {
            if may_cancel && progress.is_cancelled() {
                result.failed.push(failed(path, "cancelled"));
                return true;
            }
            match current {
                Current::Outside => {
                    result.failed.push(outside(path));
                    continue;
                }
                // 2.x wrote it again.
                Current::Same => {
                    result.restored.push((*path).clone());
                    continue;
                }
                Current::Missing => {}
                Current::Different => {
                    result.conflicts.push((*path).clone());
                    if on_conflict == OnConflict::Skip || on_conflict == OnConflict::Ask && !self.may_overwrite(path, &mut on_conflict) {
                        continue;
                    }
                }
            }
            progress.report(20.0 + (at + 1) as f64 / entries.len() as f64 * 70.0, &TEXTS.t_with("checkpoint.restoringFile", &[("path", path)]));
            match self.write_file(path, state, key) {
                Ok(()) => result.restored.push((*path).clone()),
                Err(error) => result.failed.push(failed(path, format!("{error:#}"))),
            }
        }
        false
    }

    /// Asks before a changed file is replaced. The safety checkpoint has it, so a closed question is a yes.
    fn may_overwrite(&self, path: &str, on_conflict: &mut OnConflict) -> bool {
        let answer = wait(self.shared.host.ask(Question {
            text: TEXTS.t_with("checkpoint.fileModified", &[("path", &path)]),
            modal: false,
            buttons: ["checkpoint.yes", "checkpoint.no", "checkpoint.yesToAll"].map(|key| TEXTS.t(key).to_string()).into(),
        }));
        if answer == Some(2) {
            *on_conflict = OnConflict::Overwrite;
        }
        answer != Some(1)
    }

    fn write_file(&self, path: &str, state: &FileState, key: Option<&Key>) -> anyhow::Result<()> {
        let full = self.writable(path)?;
        let bytes = state.bytes(&self.store, key)?;
        // A checkpoint has no permissions, so a script stays executable only because its file is there.
        let permissions = fs::metadata(&full).ok().map(|data| data.permissions());
        self.replace_file(&full, &bytes, |temporary| permissions.map_or(Ok(()), |permissions| fs::set_permissions(temporary, permissions)))
    }

    /// Replaces a file in one step, so that it is never half written.
    pub(super) fn replace_file(&self, full: &Path, bytes: &[u8], prepare: impl FnOnce(&Path) -> io::Result<()>) -> anyhow::Result<()> {
        if let Some(folder) = full.parent() {
            fs::create_dir_all(folder).with_context(|| format!("cannot create {}", folder.display()))?;
        }
        let temporary = temp_path(full);
        let written = fs::write(&temporary, bytes).and_then(|()| prepare(&temporary)).and_then(|()| atomic::move_over(&temporary, full));
        written.map_err(|error| {
            remove_temp(full);
            anyhow!(error).context(format!("cannot write {}", full.display()))
        })
    }

    /// Deletes the folders above `file` that are empty now, but never the workspace itself.
    pub(super) fn remove_empty_folders(&self, file: &Path) {
        for folder in file.ancestors().skip(1).take_while(|folder| folder.starts_with(self.root_path()) && *folder != self.root_path()) {
            // It fails when something is in it.
            if fs::remove_dir(folder).is_err() {
                break;
            }
        }
    }

    /// The next checkpoint looks at these files, also when the watcher is late.
    pub(super) fn note_changes<'a>(&self, paths: impl IntoIterator<Item = &'a String>) {
        for path in paths {
            let gone = fs::symlink_metadata(self.root_path().join(path)).is_err();
            self.note_change(path, gone);
        }
    }

    fn delete_extra(
        &self,
        manifest: &Manifest,
        entries: &[(&String, &FileState)],
        landing: &[&LandingFileState],
        on_conflict: OnConflict,
        progress: &dyn Progress,
        result: &mut Restored,
    ) {
        let scan = match self.scan() {
            Ok(scan) => scan,
            Err(error) => return LOG.error(format!("Cannot look for extra files: {error:#}")),
        };
        let is_known = manifest.file_inventory.is_some();
        let mut keep: HashSet<&str> = manifest.info.skipped_files.iter().flatten().map(|file| file.path.as_str()).collect();
        keep.extend(landing.iter().filter(|state| !state.absent).map(|state| state.path.as_str()));
        match &manifest.file_inventory {
            Some(files) => keep.extend(files.iter().map(String::as_str)),
            None => keep.extend(entries.iter().map(|(path, _)| path.as_str())),
        }
        progress.report(90.0, &TEXTS.t(if is_known { "checkpoint.removingExtraFiles" } else { "checkpoint.cleaningUp" }));
        // A folder that could not be read is skipped as a whole.
        let extra: Vec<String> = scan.inventory().into_iter().filter(|path| !ancestors(path).any(|path| keep.contains(path))).collect();
        // The way back does not have these. 2.x deleted a large file that was made after the checkpoint.
        let unsavable: HashSet<String> = self.unsavable(&extra.iter().collect::<Vec<_>>()).into_iter().collect();
        let extra: Vec<String> = extra.into_iter().filter(|path| !unsavable.contains(path)).collect();
        if !unsavable.is_empty() {
            LOG.warn(format!("Keeping {} files that no checkpoint can hold", unsavable.len()));
        }
        if extra.is_empty() || !is_known && on_conflict == OnConflict::Ask && !self.may_delete(&extra) {
            return;
        }
        LOG.info(format!("Deleting {} files that are not in the checkpoint", extra.len()));
        for path in extra {
            let Ok(full) = self.writable(&path) else {
                result.failed.push(outside(&path));
                continue;
            };
            match fs::remove_file(&full) {
                Ok(()) => {
                    self.remove_empty_folders(&full);
                    result.removed.push(path);
                }
                Err(error) => result.failed.push(failed(&path, format!("Failed to remove: {error}"))),
            }
        }
    }

    /// Asks before files are deleted that an old checkpoint may only not have listed.
    fn may_delete(&self, extra: &[String]) -> bool {
        let ask = |text: String, buttons: &[&str]| {
            let buttons = buttons.iter().map(|key| TEXTS.t(key).to_string()).collect();
            wait(self.shared.host.ask(Question { text, modal: true, buttons }))
        };
        let (yes, no, show) = ("checkpoint.yesRemoveAll", "checkpoint.noKeepFiles", "checkpoint.showFiles");
        match ask(TEXTS.t_with("checkpoint.filesNotInCheckpoint", &[("count", &extra.len())]), &[yes, no, show]) {
            Some(0) => true,
            Some(2) => {
                let more = extra.len().checked_sub(10).filter(|more| *more > 0).map(|more| format!("\n... and {more} more")).unwrap_or_default();
                let list = extra[..extra.len().min(10)].join("\n") + &more;
                ask(TEXTS.t_with("checkpoint.filesToBeRemoved", &[("fileList", &list)]), &[yes, no]) == Some(0)
            }
            _ => false,
        }
    }

    /// The checkpoint `head`, which the workspace is at, in the place of a backup.
    fn way_back(&self, head: &str) -> anyhow::Result<Manifest> {
        let mut manifest = self.load(head)?;
        // Without it, going back would delete files that were there before.
        if manifest.file_inventory.is_none() {
            manifest.file_inventory = Some(self.state_at(head)?.unwrap_or_default().into_keys().collect());
        }
        manifest.landing_files = None;
        Ok(manifest)
    }

    /// Goes back to the safety checkpoint after a restore of `tree` that did not complete.
    fn roll_back(&self, backup: &Manifest, tree: &Tree, is_checkout: bool) -> anyhow::Result<()> {
        let id = &backup.info.id;
        let options = RestoreOptions { backup: false, delete_extra: false, back_to: is_checkout.then(|| id.clone()), ..RestoreOptions::default() };
        let result = self.audited(id, || Ok(self.attempt(id, &options, None)?.result))?;
        if let Some(file) = result.failed.first() {
            return Err(anyhow!("cannot go back to checkpoint {id}: {}: {}", file.path, file.error));
        }
        // Files that only the restore created. 2.x left them.
        let kept = backup.info.skipped_files.iter().flatten().map(|file| &file.path);
        let kept = kept.chain(backup.file_inventory.iter().flatten()).chain(backup.landing_files.iter().flatten().map(|state| &state.path));
        let kept: HashSet<&String> = kept.collect();
        for (path, state) in tree.iter().filter(|(path, _)| !ancestors(path).any(|path| kept.contains(&path.to_owned()))) {
            let Ok(full) = self.writable(path) else { continue };
            if fs::read(&full).is_ok_and(|bytes| state.is(&bytes)) {
                fs::remove_file(&full).with_context(|| format!("cannot delete {path}"))?;
                self.remove_empty_folders(&full);
                self.note_change(path, true);
            }
        }
        Ok(())
    }

    /// Finishes a restore that was cut off: the workspace goes back to the safety checkpoint. The journal stays when that
    /// fails, so that the next start tries again.
    pub fn recover_restore(&self) {
        let Some(mut journal) = self.journal() else { return };
        let id = mem::take(&mut journal.checkpoint_id);
        journal.checkpoint_id.clone_from(&id);
        LOG.warn(format!("A restore of {id} was cut off; going back to {:?}", journal.backup_checkpoint_id));
        journal.status = Phase::RollingBack;
        let undo = || -> anyhow::Result<()> {
            self.write_journal(&journal)?;
            let Some(backup) = journal.backup_checkpoint_id.as_deref().filter(|id| !id.is_empty()) else { return Ok(()) };
            // Only what the restore was about to write: a journal of 2.x may name a checkpoint that is gone.
            let mut tree = self.state_at(&id).ok().flatten().unwrap_or_default();
            let planned: HashSet<&String> = journal.planned_writes.iter().collect();
            tree.retain(|path, _| planned.contains(path));
            let backup = if journal.checkout { self.way_back(backup)? } else { self.load(backup)? };
            self.roll_back(&backup, &tree, journal.checkout)
        };
        if let Err(error) = undo() {
            LOG.error(format!("Cannot undo the restore of {id}: {error:#}"));
            return;
        }
        for path in &journal.planned_writes {
            if let Ok(full) = sandbox::resolve(self.root_path(), path) {
                remove_temp(&full);
            }
        }
        self.clear_journal();
        LOG.info(format!("Undid the restore of {id}"));
    }

    /// Restores single files (`restoreCheckpointFiles`). A file that the checkpoint does not have is deleted.
    pub fn restore_files(&self, id: &str, paths: &[String]) -> anyhow::Result<FilesRestored> {
        let tree = self.state_at(id).map_err(|error| anyhow!(TEXTS.t_with("checkpoint.corrupt", &[("id", &id), ("reason", &error)])))?;
        let tree = tree.ok_or_else(|| anyhow!("Checkpoint data not found or corrupted for {id}"))?;
        let skipped = self.load(id).ok().and_then(|manifest| manifest.info.skipped_files).unwrap_or_default();
        let result = self.audited(id, || {
            let key = self.read_key()?;
            let mut result = Restored::default();
            for path in paths.iter().collect::<IndexSet<_>>() {
                let Ok(full) = self.writable(path) else {
                    result.failed.push(outside(path));
                    continue;
                };
                let restored = match (tree.get(path), skipped.iter().find(|file| file.path == *path)) {
                    // 2.x deleted it, although it only was too large for the checkpoint.
                    (_, Some(file)) => Err(anyhow!("the checkpoint does not have this file ({})", file.reason.as_str())),
                    (Some(state), None) => self.write_file(path, state, key.as_ref()),
                    (None, None) => match fs::remove_file(&full) {
                        Err(error) if error.kind() != ErrorKind::NotFound => Err(error.into()),
                        _ => {
                            self.remove_empty_folders(&full);
                            Ok(())
                        }
                    },
                };
                match restored {
                    Ok(()) => result.restored.push(path.clone()),
                    Err(error) => result.failed.push(failed(path, format!("{error:#}"))),
                }
            }
            self.note_changes(&result.restored);
            result.success = result.failed.is_empty() && !result.restored.is_empty();
            Ok(result)
        })?;
        Ok(FilesRestored { success: result.success, restored: result.restored, failed: result.failed })
    }
}
