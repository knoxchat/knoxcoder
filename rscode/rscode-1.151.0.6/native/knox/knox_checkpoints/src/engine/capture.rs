// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Reads the workspace into blobs and says what changed (`capture.ts`, `watcher.ts`).

use super::filter::{self, CaptureFilter};
use super::scan::{Scan, ancestors, is_left_out, is_unreadable, scan};
use super::{Engine, Known, KnownFiles, LOG, ScanMetrics};
use crate::ignore::Filter;
use crate::model::{CaptureMode, ChangeType, FileSnapshot, SkipReason, SkippedFile};
use crate::sandbox;
use crate::settings::Settings;
use crate::store::blobs::{self, PutOptions};
use crate::time::Time;
use crate::{node_path, parallel};
use anyhow::Context;
use indexmap::IndexSet;
use knox_util::clock;
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::{Arc, MutexGuard, PoisonError};

/// Folders whose changes are nothing to look at, even without an ignore file.
const NOISY: [&str; 10] = ["node_modules", ".git", "dist", "build", "out", "target", "coverage", ".knox", ".knox-debug", "__pycache__"];

/// What the watcher of the app saw since the last checkpoint, by path in the folder.
#[derive(Default)]
pub(super) struct Changes {
    modified: IndexSet<String>,
    deleted: IndexSet<String>,
    /// The app watches the folder.
    watched: bool,
    /// The rules of the last walk. While they hold, nothing changed but what the watcher saw.
    complete: Option<(Arc<Settings>, Arc<Filter>)>,
}

/// The files of a new checkpoint.
#[derive(Debug, Default)]
pub struct Captured {
    pub files: Vec<FileSnapshot>,
    pub skipped: Vec<SkippedFile>,
    /// Every file of the workspace, whether it changed or not.
    pub inventory: Vec<String>,
}

enum Taken {
    File(FileSnapshot),
    Skipped(SkippedFile),
    /// As the last checkpoint has it, but perhaps with another time.
    Same(String, Time, u64),
    Nothing,
}

fn deleted(path: &str, known: &Known) -> FileSnapshot {
    FileSnapshot {
        relative_path: path.into(),
        hash: Some(known.hash.clone()),
        encoding: "utf8".into(),
        last_modified: Time::now(),
        size: 0,
        deleted: true,
        change_type: Some(ChangeType::Deleted),
        renamed_from: None,
        copied_from: None,
        content: None,
    }
}

impl Engine {
    fn changes(&self) -> MutexGuard<'_, Changes> {
        self.changes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The app started or stopped to watch the folder. Without a watcher, each checkpoint walks the workspace.
    pub fn set_watched(&self, watched: bool) {
        let mut changes = self.changes();
        (changes.watched, changes.complete) = (watched, None);
    }

    /// A change that the watcher of the app saw. `path` is absolute. Returns whether it is one of a file that counts.
    pub fn file_changed(&self, path: &str, change: ChangeType) -> bool {
        let relative = filter::in_workspace(&self.root, path);
        if relative.is_empty() || filter::is_outside(&relative) || relative.rsplit_once('/').is_some_and(|(folder, _)| folder.split('/').any(is_noisy)) {
            return false;
        }
        if change != ChangeType::Deleted && !self.settings().tracking.tracks(&relative) {
            return false;
        }
        self.note_change(&relative, change == ChangeType::Deleted);
        true
    }

    /// The paths that the watcher saw since the last checkpoint.
    pub(super) fn watched_changes(&self) -> Vec<String> {
        let changes = self.changes();
        changes.modified.iter().chain(&changes.deleted).cloned().collect()
    }

    /// A file that the engine itself wrote or deleted.
    pub(super) fn note_change(&self, path: &str, gone: bool) {
        let mut changes = self.changes();
        if gone {
            changes.modified.shift_remove(path);
            changes.deleted.insert(path.into());
        } else {
            changes.modified.insert(path.into());
        }
    }

    /// Makes the next checkpoint walk the workspace.
    pub(super) fn forget_scan(&self) {
        self.changes().complete = None;
    }

    /// The files written and deleted since the last checkpoint, as the watcher saw it.
    pub fn change_counts(&self) -> (usize, usize) {
        let changes = self.changes();
        (changes.modified.len(), changes.deleted.len())
    }

    fn unsaved_files(&self) -> Vec<String> {
        let files = self.shared.host.unsaved_files();
        files.iter().filter_map(|path| node_path::NATIVE.below(&self.root, path)).filter(|path| !path.is_empty()).collect()
    }

    /// Walks the workspace.
    pub fn scan(&self) -> anyhow::Result<Scan> {
        self.scan_with(&self.settings(), &self.ignore_filter())
    }

    fn scan_with(&self, settings: &Settings, ignore: &Filter) -> anyhow::Result<Scan> {
        let scan = scan(self.root_path(), settings, ignore).with_context(|| format!("cannot read the workspace {}", self.root))?;
        let mut metrics = self.metrics.lock().unwrap_or_else(PoisonError::into_inner);
        let scans = metrics.scans + 1;
        *metrics = ScanMetrics {
            last_ms: scan.duration_ms,
            average_ms: (metrics.average_ms * metrics.scans as f64 + scan.duration_ms) / scans as f64,
            scans,
            files: metrics.files + scan.files_seen,
            last_at: clock::now_ms(),
        };
        LOG.debug(format!(
            "Scanned the workspace: {} tracked files in {} folders, {} folders ignored, {:.0} ms",
            scan.files.len(),
            scan.folders_read,
            scan.folders_ignored,
            scan.duration_ms
        ));
        Ok(scan)
    }

    /// Whether the watcher saw every change since the last walk.
    fn trusts_watcher(&self, changes: &Changes, settings: &Arc<Settings>, ignore: &Arc<Filter>) -> bool {
        let same = changes.complete.as_ref().is_some_and(|(before, filter)| Arc::ptr_eq(before, settings) && Arc::ptr_eq(filter, ignore));
        // The watcher names a new or moved folder, but not always the files in it.
        same && changes.watched && !changes.modified.iter().any(|path| self.root_path().join(path).is_dir())
    }

    /// Stores what changed since `known`. A baseline has every file. Files are read by several threads, and only their
    /// blobs are kept.
    pub(super) fn capture(&self, mode: CaptureMode, filter: &CaptureFilter, known: &KnownFiles) -> anyhow::Result<Captured> {
        let (settings, ignore) = (self.settings(), self.ignore_filter());
        let (modified, removed, trusted) = {
            let mut changes = self.changes();
            let trusted = self.trusts_watcher(&changes, &settings, &ignore);
            (std::mem::take(&mut changes.modified), std::mem::take(&mut changes.deleted), trusted)
        };
        let use_watcher = trusted && mode == CaptureMode::Delta && filter.include.is_empty() && !known.is_empty();
        let captured = self.capture_with(mode, filter, known, &settings, &ignore, use_watcher.then_some((&modified, &removed)));
        // What this checkpoint did not take is still to do. 2.x forgot it.
        let left = |path: &String| captured.is_err() || !filter.wants(path);
        let mut changes = self.changes();
        changes.modified.extend(modified.into_iter().filter(left));
        changes.deleted.extend(removed.into_iter().filter(left));
        if captured.is_ok() && !use_watcher && !filter.is_active() {
            changes.complete = Some((settings, ignore));
        }
        captured
    }

    fn capture_with(
        &self,
        mode: CaptureMode,
        filter: &CaptureFilter,
        known: &KnownFiles,
        settings: &Settings,
        ignore: &Filter,
        watcher: Option<(&IndexSet<String>, &IndexSet<String>)>,
    ) -> anyhow::Result<Captured> {
        let mut captured = Captured::default();
        let mut targets: IndexSet<String> = IndexSet::new();
        let scanned = match watcher {
            Some((modified, _)) => {
                targets.extend(
                    modified.iter().cloned().chain(self.unsaved_files()).filter(|path| filter.wants(path) && !is_left_out(path, &settings.tracking, ignore)),
                );
                false
            }
            None => {
                let scan = self.scan_with(settings, ignore)?;
                captured.inventory = scan.inventory();
                let whole = mode == CaptureMode::Baseline || !filter.include.is_empty();
                let since = self.state().last_capture;
                let changed = if whole { scan.inventory() } else { scan.changed(since, known) };
                targets.extend(changed.into_iter().filter(|path| filter.wants(path)));
                captured.skipped = scan.skipped;
                true
            }
        };
        for path in filter.include.iter().filter(|path| !path.is_empty() && !filter::is_outside(path)) {
            // A file that is named exactly counts even when it is ignored.
            if targets.contains(path) {
                continue;
            }
            match self.writable(path) {
                Err(_) => captured.skipped.push(SkippedFile { path: path.clone(), reason: SkipReason::UnsafePath }),
                Ok(full) if full.is_file() && filter.wants(path) => drop(targets.insert(path.clone())),
                Ok(_) => {}
            }
        }

        let options = self.put_options()?;
        let skip_same = mode == CaptureMode::Delta && filter.include.is_empty();
        let targets: Vec<String> = targets.into_iter().collect();
        let mut same = Vec::new();
        for taken in parallel::map(&targets, |path| self.take(path, known, settings, &options, skip_same)) {
            match taken? {
                Taken::File(file) => captured.files.push(file),
                Taken::Skipped(skipped) => captured.skipped.push(skipped),
                Taken::Same(path, modified, size) => same.push((path, modified, size)),
                Taken::Nothing => {}
            }
        }
        self.remember_times(same);

        let is_there: HashSet<&str> = captured.inventory.iter().chain(&targets).map(String::as_str).collect();
        let unreadable: HashSet<&str> =
            captured.skipped.iter().filter(|skipped| skipped.reason == SkipReason::Unreadable).map(|skipped| skipped.path.as_str()).collect();
        // It has grown too large or is not text any more. The old contents are not what the checkpoint found.
        let dropped = |path: &str| {
            let reasons = [SkipReason::TooLarge, SkipReason::BinaryDisabled];
            captured.skipped.iter().any(|skipped| skipped.path == path && reasons.contains(&skipped.reason))
        };
        let is_gone = |path: &str| match watcher {
            _ if dropped(path) => true,
            None => !is_there.contains(path) && !is_unreadable(&unreadable, path),
            // The watcher names a deleted folder once, and a deleted file can be there again.
            Some((_, removed)) => ancestors(path).any(|path| removed.contains(path)) && !self.root_path().join(path).exists(),
        };
        let gone = known.iter().filter(|(path, _)| is_gone(path) && filter.wants(path) && !sandbox::is_unsafe(path));
        let gone: Vec<FileSnapshot> = gone.map(|(path, known)| deleted(path, known)).collect();
        captured.files.extend(gone);
        if !scanned {
            let removed: HashSet<&str> = captured.files.iter().filter(|file| file.deleted).map(|file| file.relative_path.as_str()).collect();
            let added = captured.files.iter().filter(|file| !file.deleted).map(|file| file.relative_path.as_str());
            let paths: IndexSet<&str> = known.keys().map(String::as_str).filter(|path| !removed.contains(path)).chain(added).collect();
            captured.inventory = paths.into_iter().map(String::from).collect();
        }
        LOG.info(format!("Captured {} of {} files, {} skipped", captured.files.len(), captured.inventory.len(), captured.skipped.len()));
        Ok(captured)
    }

    /// Stores one file (`trySnapshotFile`). A file that cannot be read is skipped; a store that cannot be written is an
    /// error, or the checkpoint would lack every file and still look whole.
    fn take(&self, path: &str, known: &KnownFiles, settings: &Settings, options: &PutOptions, skip_same: bool) -> anyhow::Result<Taken> {
        let skipped = |reason| Ok(Taken::Skipped(SkippedFile { path: path.into(), reason }));
        let Ok(full) = sandbox::resolve(self.root_path(), path) else { return skipped(SkipReason::UnsafePath) };
        let unreadable = |error| {
            LOG.debug(format!("Skipped {path}: {error}"));
            skipped(SkipReason::Unreadable)
        };
        let data = match fs::metadata(&full) {
            Ok(data) => data,
            Err(error) => return unreadable(error),
        };
        if data.len() > settings.max_file_size {
            return skipped(SkipReason::TooLarge);
        }
        if !settings.tracking.tracks(path) {
            return Ok(Taken::Nothing);
        }
        let bytes = match fs::read(&full) {
            Ok(bytes) => bytes,
            Err(error) => return unreadable(error),
        };
        let Some(encoding) = settings.tracking.classify(path, &bytes) else { return skipped(SkipReason::BinaryDisabled) };
        let (modified, size) = (data.modified().map_or_else(|_| Time::now(), Time::from_system), bytes.len() as u64);
        let before = known.get(path);
        if skip_same && before.is_some_and(|known| known.hash == knox_util::crypto::sha256_hex(&bytes)) {
            return Ok(Taken::Same(path.into(), modified, size));
        }
        let hash = blobs::put(&self.store, &bytes, options).with_context(|| format!("cannot store {path}"))?;
        Ok(Taken::File(FileSnapshot {
            relative_path: path.into(),
            hash: Some(hash),
            encoding: encoding.as_str().into(),
            last_modified: modified,
            size,
            deleted: false,
            change_type: Some(if before.is_some() { ChangeType::Modified } else { ChangeType::Created }),
            renamed_from: None,
            copied_from: None,
            content: None,
        }))
    }

    /// Files that were written with the contents they had need no second look.
    fn remember_times(&self, same: Vec<(String, Time, u64)>) {
        let mut state = self.state();
        for (path, modified, size) in same {
            if let Some(known) = state.known.get_mut(&path) {
                (known.modified, known.size) = (modified, size);
            }
        }
    }

    /// Stores a file again whose blob another window deleted before the checkpoint that needs it was saved.
    pub(super) fn keep_blobs(&self, files: &[FileSnapshot]) -> anyhow::Result<()> {
        let missing = parallel::map(files, |file| file.hash.as_deref().is_some_and(|hash| !file.is_deleted() && !blobs::exists(&self.store, hash)));
        for file in files.iter().zip(missing).filter(|(_, missing)| *missing).map(|(file, _)| file) {
            let bytes = fs::read(sandbox::resolve(self.root_path(), &file.relative_path)?)?;
            let hash = blobs::put(&self.store, &bytes, &self.put_options()?)?;
            anyhow::ensure!(file.hash.as_ref() == Some(&hash), "{} changed while the checkpoint was made", file.relative_path);
        }
        Ok(())
    }

    /// A quick look for changes: unsaved files, what the watcher saw, and the files at the top of the workspace.
    pub fn has_changes(&self) -> bool {
        let (settings, ignore) = (self.settings(), self.ignore_filter());
        let (seen, trusted) = {
            let changes = self.changes();
            (!changes.modified.is_empty() || !changes.deleted.is_empty(), self.trusts_watcher(&changes, &settings, &ignore))
        };
        if seen || !self.unsaved_files().is_empty() {
            return true;
        }
        let (known, since) = {
            let state = self.state();
            (state.known.clone(), state.last_capture)
        };
        if trusted && !known.is_empty() {
            return false;
        }
        match scan(self.root_path(), &Settings { max_scan_depth: 1, ..Settings::clone(&settings) }, &ignore) {
            Ok(top) if known.is_empty() => top.files.iter().any(|file| file.modified.0 > since - super::scan::MTIME_SLACK_MS),
            Ok(top) => top.files.iter().any(|file| file.may_differ(since, &known)),
            Err(error) => {
                LOG.debug(format!("Cannot look for changes, so there may be some: {error}"));
                true
            }
        }
    }
}

fn is_noisy(folder: &str) -> bool {
    NOISY.contains(&folder)
}

/// Whether a file that is there would not be in a checkpoint made now.
pub(super) fn is_uncovered(root: &Path, path: &str, settings: &Settings, ignore: &Filter) -> bool {
    is_left_out(path, &settings.tracking, ignore) || fs::metadata(root.join(path)).is_ok_and(|data| data.len() > settings.max_file_size)
}
