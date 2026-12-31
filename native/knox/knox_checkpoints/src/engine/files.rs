// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Changes files of the workspace for merges, picks, stashes and patches: all of them or none.
//!
//! 2.x wrote one file after another, and left the workspace half changed when one of them failed.

use super::Engine;
use super::capture::is_uncovered;
use super::merge::all_paths;
use super::replay::{FileState, Tree};
use super::scan::is_left_out;

use crate::model::{CaptureMode, ChangeType, Checkpoint, FileSnapshot, Manifest};
use crate::store::audit;
use crate::store::encryption::Key;
use crate::store::lock::with_store_lock;
use crate::time::Time;
use crate::{events::Event, id, parallel};
use anyhow::{Context, ensure};
use knox_util::{clock, crypto};
use std::collections::HashMap;
use std::fs::{self, Permissions};
use std::io::ErrorKind;
use std::path::Path;

/// What a file becomes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum New {
    Blob(FileState),
    Bytes(Vec<u8>),
    Gone,
}

/// A file before it was changed; `None` when it was not there.
type Before = Option<(Vec<u8>, Permissions)>;

/// Files that were changed, and how they were before.
#[derive(Debug, Default)]
pub(super) struct Written {
    pub written: Vec<String>,
    pub removed: Vec<String>,
    before: Vec<(String, Before)>,
}

/// The files that differ between two trees.
fn changes(from: &Tree, to: &Tree) -> Vec<(String, New)> {
    let changed = all_paths(&[from, to]).into_iter().filter(|path| !same(from, to, path));
    changed.map(|path| (path.to_owned(), to.get(path).map_or(New::Gone, |file| New::Blob(file.clone())))).collect()
}

/// Whether two trees have the same file at `path`, or both have none.
pub(super) fn same(a: &Tree, b: &Tree, path: &str) -> bool {
    a.get(path).map(|file| &file.hash) == b.get(path).map(|file| &file.hash)
}

/// The changes between two trees as a checkpoint has them. `renames` has the old path for a new one (`deltaSnapshots`).
pub(super) fn snapshots(from: &Tree, to: &Tree, renames: &HashMap<String, String>) -> Vec<FileSnapshot> {
    let now = Time::now();
    let snapshot = |path: &str| {
        let (old, new) = (from.get(path), to.get(path));
        FileSnapshot {
            relative_path: path.into(),
            hash: new.and_then(|file| file.hash.clone()),
            encoding: new.or(old).map_or_else(|| "utf8".into(), |file| file.encoding.clone()),
            last_modified: now,
            size: new.map_or(0, |file| file.size),
            deleted: new.is_none(),
            change_type: Some(match (old, new) {
                (_, None) => ChangeType::Deleted,
                (None, _) => ChangeType::Created,
                _ => ChangeType::Modified,
            }),
            renamed_from: renames.get(path).filter(|_| old.is_none() && new.is_some()).cloned(),
            copied_from: None,
            content: None,
        }
    };
    all_paths(&[from, to]).into_iter().filter(|path| !same(from, to, path)).map(snapshot).collect()
}

/// `None` when there is no such file, also when a file is where its folder should be.
fn read_there(full: &Path) -> anyhow::Result<Before> {
    let read = || Ok((fs::read(full)?, fs::metadata(full)?.permissions()));
    match fs::symlink_metadata(full) {
        Ok(data) => {
            ensure!(!data.is_symlink(), "{} is a link", full.display());
            let file: std::io::Result<_> = read();
            Ok(Some(file.with_context(|| format!("cannot read {}", full.display()))?))
        }
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(None),
        Err(error) => Err(error).with_context(|| format!("cannot read {}", full.display())),
    }
}

impl Engine {
    /// The bytes of a workspace file, or `None` without one.
    pub(super) fn live(&self, path: &str) -> anyhow::Result<Option<Vec<u8>>> {
        Ok(read_there(&self.writable(path).with_context(|| format!("unsafe path {path}"))?)?.map(|(bytes, _)| bytes))
    }

    /// What makes the files of the workspace those of the tree `to`. Nothing is deleted that checkpoints leave out by now: an old
    /// checkpoint may still have such a file, and a newer one lacks it although it is there.
    pub(super) fn file_changes(&self, from: &Tree, to: &Tree) -> Vec<(String, New)> {
        let mut changed = changes(from, to);
        self.keep_left_out(&mut changed);
        changed
    }

    pub(super) fn keep_left_out(&self, changed: &mut Vec<(String, New)>) {
        if changed.iter().any(|(_, new)| *new == New::Gone) {
            let (settings, ignore) = (self.settings(), self.ignore_filter());
            changed.retain(|(path, new)| *new != New::Gone || !is_left_out(path, &settings.tracking, &ignore));
        }
    }

    /// Changes all of `files`, or none when one of them fails. The blobs are checked before the first file changes.
    pub(super) fn write_files(&self, files: &[(String, New)]) -> anyhow::Result<Written> {
        let key = self.read_key()?;
        let checked = parallel::map(files, |(path, new)| {
            self.writable(path).with_context(|| format!("unsafe path {path}"))?;
            match new {
                New::Blob(file) => file.bytes(&self.store, key.as_ref()).map(drop).with_context(|| format!("cannot read the contents of {path}")),
                _ => Ok(()),
            }
        });
        checked.into_iter().collect::<anyhow::Result<()>>()?;
        let mut done = Written::default();
        // Deleting comes first, because a file can take the place of a folder, or a folder that of a file.
        let (gone, new): (Vec<_>, Vec<_>) = files.iter().partition(|(_, new)| *new == New::Gone);
        for (path, new) in gone.into_iter().chain(new) {
            if let Err(error) = self.write_one(path, new, key.as_ref(), &mut done) {
                self.put_back(done)?;
                return Err(error.context(format!("cannot change {path}")));
            }
        }
        self.note_changes(done.written.iter().chain(&done.removed));
        Ok(done)
    }

    fn write_one(&self, path: &str, new: &New, key: Option<&Key>, done: &mut Written) -> anyhow::Result<()> {
        let full = self.writable(path)?;
        let before = read_there(&full)?;
        let bytes = match new {
            New::Gone => {
                if before.is_some() {
                    done.before.push((path.into(), before));
                    fs::remove_file(&full)?;
                    self.remove_empty_folders(&full);
                    done.removed.push(path.into());
                }
                return Ok(());
            }
            New::Bytes(bytes) => bytes.clone(),
            New::Blob(file) => file.bytes(&self.store, key)?,
        };
        if before.as_ref().is_some_and(|(before, _)| *before == bytes) {
            return Ok(());
        }
        let permissions = before.as_ref().map(|(_, permissions)| permissions.clone());
        done.before.push((path.into(), before));
        self.replace_file(&full, &bytes, |temporary| permissions.map_or(Ok(()), |permissions| fs::set_permissions(temporary, permissions)))?;
        done.written.push(path.into());
        Ok(())
    }

    /// Undoes [`Self::write_files`]. It goes on after a failure: each file that is back is one less that is lost.
    pub(super) fn put_back(&self, done: Written) -> anyhow::Result<()> {
        let mut failed = Vec::new();
        for (path, before) in done.before.iter().rev() {
            let put_back = || -> anyhow::Result<()> {
                let full = self.writable(path)?;
                match before {
                    Some((bytes, permissions)) => {
                        self.replace_file(&full, bytes, |temporary| fs::set_permissions(temporary, permissions.clone()))?;
                    }
                    None if full.exists() => {
                        fs::remove_file(&full)?;
                        self.remove_empty_folders(&full);
                    }
                    None => {}
                }
                Ok(())
            };
            if let Err(error) = put_back() {
                failed.push(format!("{path}: {error:#}"));
            }
        }
        self.note_changes(done.before.iter().map(|(path, _)| path));
        ensure!(failed.is_empty(), "cannot put files back: {}", failed.join("; "));
        Ok(())
    }

    /// Those of `paths` whose files are as in none of the trees: the user changed them, and no checkpoint has them
    /// (`overlappingDirtyConflicts`).
    pub(super) fn overlapping(&self, paths: &[&str], trees: &[&Tree]) -> Vec<String> {
        let is_known = |path: &&str| match self.live(path) {
            Ok(live) => {
                let live = live.map(crypto::sha256_hex);
                trees.iter().any(|tree| tree.get(*path).and_then(|file| file.hash.clone()) == live)
            }
            // 2.x took a file that it could not read for a missing one.
            Err(_) => false,
        };
        let known = parallel::map(paths, is_known);
        paths.iter().zip(known).filter(|(_, known)| !known).map(|(path, _)| (*path).to_owned()).collect()
    }

    /// The files among `paths` that no checkpoint and no stash can hold: ignored, too large, unreadable or binary ones. Once
    /// they are overwritten or deleted, they are gone.
    pub(super) fn unsavable(&self, paths: &[&String]) -> Vec<String> {
        let (settings, ignore) = (self.settings(), self.ignore_filter());
        let is_unsavable = |path: &&String| {
            is_uncovered(self.root_path(), path, &settings, &ignore)
                || match self.live(path) {
                    Ok(Some(bytes)) => settings.tracking.classify(path, &bytes).is_none(),
                    Ok(None) => false,
                    Err(_) => true,
                }
        };
        let unsavable = parallel::map(paths, is_unsavable);
        paths.iter().zip(unsavable).filter(|(_, unsavable)| *unsavable).map(|(path, _)| (*path).clone()).collect()
    }

    /// The [`Self::unsavable`] files that going from `head` to `tree` would overwrite.
    pub(super) fn irreplaceable(&self, tree: &Tree, head: &Tree) -> Vec<String> {
        let entries: Vec<(&String, &FileState)> = tree.iter().collect();
        let differs = |(path, file): &(&String, &FileState)| match self.live(path) {
            Ok(Some(bytes)) => !file.is(&bytes) && !head.get(*path).is_some_and(|file| file.is(&bytes)),
            Ok(None) => false,
            Err(_) => true,
        };
        let differ = parallel::map(&entries, differs);
        let differing: Vec<&String> = entries.into_iter().zip(differ).filter(|(_, differs)| *differs).map(|((path, _), _)| path).collect();
        self.unsavable(&differing)
    }

    /// [`Self::commit`], which puts the files back when it fails.
    pub(super) fn commit_written(
        &self,
        written: Written,
        info: Checkpoint,
        files: Vec<FileSnapshot>,
        tree: &Tree,
        event: audit::Event,
    ) -> anyhow::Result<(String, Written)> {
        match self.commit(info, files, tree, event) {
            Ok(id) => Ok((id, written)),
            Err(error) => {
                self.put_back(written)?;
                Err(error)
            }
        }
    }

    /// Saves the checkpoint of a merge, a pick or the like, whose files are in the workspace already, and tells everybody.
    /// `info` has what is special about it; `files` are its changes and `tree` all of its files.
    pub(super) fn commit(&self, info: Checkpoint, files: Vec<FileSnapshot>, tree: &Tree, event: audit::Event) -> anyhow::Result<String> {
        self.prepare_store()?;
        let started = clock::now_ms();
        let mut manifest = Manifest {
            info: Checkpoint {
                id: id::new_checkpoint_id(),
                created: self.next_time(started),
                workspace_path: Some(self.root.clone()),
                workspace_key: Some(self.key.clone()),
                capture_mode: Some(CaptureMode::Delta),
                skipped_files: Some(Vec::new()),
                changed_paths: Some(super::create::changed_paths(&files)),
                ..info
            },
            file_snapshots: files,
            file_inventory: Some(all_paths(&[tree]).into_iter().map(String::from).collect()),
            landing_files: None,
        };
        with_store_lock(&self.store, || {
            self.keep_blobs(&manifest.file_snapshots)?;
            self.add(&mut manifest)
        })??;
        let id = manifest.info.id;
        self.push_undo(&id);
        self.shared.events.fire(&Event::Created { checkpoint_id: id.clone() });
        self.history_changed();
        self.audit(event.resource(&id).count("files", manifest.file_snapshots.len()));
        self.audit_storage();
        self.enforce_retention();
        Ok(id)
    }
}
