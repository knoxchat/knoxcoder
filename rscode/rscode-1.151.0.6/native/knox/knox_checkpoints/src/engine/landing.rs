// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The undo of one Department landing (ORG-181, `landing.ts`).
//!
//! A checkpoint leaves out large files, some extensions and ignored paths, and it trusts the watcher for what changed. A
//! landing must be able to undo every path that it writes, so its checkpoint also has the exact bytes, mode or absence of
//! those paths in `landingFiles`. They are kept apart from the snapshots on purpose: a path that no scan sees would look
//! deleted to the next checkpoint.

use super::create::CreateOptions;
use super::filter::posix;
use super::restore::FilesRestored;
use super::{Engine, LOG};
use crate::model::LandingFileState;
use crate::sandbox;
use crate::store::blobs;
use crate::store::encryption::Key;
use crate::store::lock::with_store_lock;
use anyhow::{Context, anyhow};
use indexmap::IndexSet;
use knox_types::checkpoint::{FailedFile, LandingCheckpointResult};
use knox_util::js;
use std::collections::HashMap;
use std::fs::{self, Metadata};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// The largest file that a landing may overwrite.
pub const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// What checkpoints that something refers to may use above the quota of the user.
pub const HEADROOM_BYTES: u64 = 2 * 1024 * 1024 * 1024;

#[cfg(unix)]
pub(super) fn mode(data: &Metadata) -> u32 {
    std::os::unix::fs::PermissionsExt::mode(&data.permissions()) & 0o777
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode))
}

/// As Node shows and sets the read-only flag.
#[cfg(not(unix))]
pub(super) fn mode(data: &Metadata) -> u32 {
    if data.permissions().readonly() { 0o444 } else { 0o666 }
}

#[cfg(not(unix))]
fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    let mut permissions = fs::metadata(path)?.permissions();
    permissions.set_readonly(mode & 0o200 == 0);
    fs::set_permissions(path, permissions)
}

impl Engine {
    /// A regular file or a free path that nothing can redirect, or what is wrong with it.
    pub(super) fn probe(&self, path: &str) -> Result<(PathBuf, Option<Metadata>), String> {
        let Ok(full) = sandbox::resolve(self.root_path(), path) else { return Err("is outside the workspace".into()) };
        let below = full.strip_prefix(self.root_path()).map_err(|_| "is outside the workspace")?;
        let names: Vec<_> = below.components().collect();
        let mut current = self.root_path().to_path_buf();
        for (at, name) in names.iter().enumerate() {
            current.push(name);
            let data = match fs::symlink_metadata(&current) {
                Ok(data) => data,
                Err(error) if error.kind() == ErrorKind::NotFound => return Ok((full, None)),
                Err(error) => return Err(format!("cannot be read ({error})")),
            };
            // The write would land somewhere else.
            if data.is_symlink() {
                return Err("is or goes through a symlink".into());
            }
            if at + 1 < names.len() {
                if !data.is_dir() {
                    return Err("has a file where a directory is needed".into());
                }
            } else if !data.is_file() {
                return Err("is not a regular file".into());
            } else if data.len() > MAX_FILE_BYTES {
                return Err(format!("is larger than {} MB", MAX_FILE_BYTES / 1024 / 1024));
            } else {
                return Ok((full, Some(data)));
            }
        }
        Err("is not a file".into())
    }

    /// Stores the exact state of `paths`. An error when one of them cannot be stored.
    pub(super) fn capture_landing(&self, paths: &[String]) -> anyhow::Result<Vec<LandingFileState>> {
        let options = self.put_options()?;
        let mut paths: Vec<String> = paths.iter().cloned().collect::<IndexSet<_>>().into_iter().collect();
        paths.sort_by(|a, b| js::compare(a, b));
        let state = |path: String| {
            let path = posix(&path);
            let (full, data) = self.probe(&path).map_err(|problem| anyhow!("{path} {problem}"))?;
            let Some(data) = data else { return Ok(LandingFileState { path, absent: true, ..LandingFileState::default() }) };
            let bytes = fs::read(&full).with_context(|| format!("cannot read {path}"))?;
            let hash = blobs::put(&self.store, &bytes, &options)?;
            Ok(LandingFileState { path, hash: Some(hash), size: Some(bytes.len() as u64), mode: Some(mode(&data)), absent: false })
        };
        paths.into_iter().map(state).collect()
    }

    /// A checkpoint that can undo a write of every path, or the reason why there is none (`createLandingCheckpoint`).
    pub fn create_landing(&self, description: &str, tags: &[String], paths: &[String]) -> LandingCheckpointResult {
        self.try_landing(description, tags, paths)
            .map_or_else(|problem| LandingCheckpointResult { id: None, problem: Some(problem) }, |id| LandingCheckpointResult { id: Some(id), problem: None })
    }

    fn try_landing(&self, description: &str, tags: &[String], paths: &[String]) -> Result<String, String> {
        let unique: IndexSet<String> = paths.iter().map(|path| posix(path)).collect();
        let problems: Vec<String> = unique.iter().filter_map(|path| self.probe(path).err().map(|problem| format!("{path} {problem}"))).collect();
        if !problems.is_empty() {
            let more = problems.len().checked_sub(5).filter(|more| *more > 0).map(|more| format!(" (+{more} more)")).unwrap_or_default();
            return Err(format!("an undo cannot cover it: {}{more}", problems[..problems.len().min(5)].join("; ")));
        }
        let quota = self.settings().max_storage_bytes;
        if quota > 0 && self.disk_usage() > quota + HEADROOM_BYTES {
            return Err("checkpoint storage is full; delete old checkpoints or raise the quota".into());
        }
        // The manifest is saved under the lock that its blobs were written under, so that the garbage collection of another
        // window cannot take them in between.
        let options = CreateOptions {
            description: Some(description.into()),
            tags: tags.to_vec(),
            landing_paths: Some(paths.to_vec()),
            allow_empty: true,
            ..CreateOptions::default()
        };
        let created = with_store_lock(&self.store, || self.create(&options)).and_then(|created| created);
        let Ok(Some(id)) = created else { return Err("could not take a workspace checkpoint".into()) };
        let Some(states) = self.load(&id).ok().and_then(|manifest| manifest.landing_files) else {
            return Err("the workspace checkpoint could not be read back".into());
        };
        match states.iter().find(|state| state.hash.as_ref().is_some_and(|hash| !blobs::exists(&self.store, hash))) {
            Some(state) => Err(format!("the workspace checkpoint is missing the bytes of {}", state.path)),
            None => Ok(id),
        }
    }

    /// Puts one path back: bytes and mode, or absence.
    pub(super) fn write_landing(&self, state: &LandingFileState, key: Option<&Key>) -> anyhow::Result<()> {
        let (full, data) = self.probe(&state.path).map_err(|problem| anyhow!("{} {problem}", state.path))?;
        if state.absent {
            if data.is_some() {
                fs::remove_file(&full)?;
            }
            self.remove_empty_folders(&full);
            return Ok(());
        }
        let hash = state.hash.as_deref().ok_or_else(|| anyhow!("{} has no blob hash", state.path))?;
        let bytes = blobs::get(&self.store, hash, key)?;
        if let Some(data) = data
            && fs::read(&full)? == bytes
        {
            return match state.mode {
                Some(saved) if mode(&data) != saved => Ok(set_mode(&full, saved)?),
                _ => Ok(()),
            };
        }
        self.replace_file(&full, &bytes, |temporary| state.mode.map_or(Ok(()), |mode| set_mode(temporary, mode)))
    }

    /// Puts back only `paths` from a landing checkpoint; nothing else in the workspace changes.
    pub fn restore_landing(&self, id: &str, paths: &[String]) -> FilesRestored {
        let Some(states) = self.load(id).ok().and_then(|manifest| manifest.landing_files) else {
            return FilesRestored::failed("*", format!("{id} is not a readable landing checkpoint"));
        };
        let states: HashMap<&str, &LandingFileState> = states.iter().map(|state| (state.path.as_str(), state)).collect();
        let key = self.read_key();
        let mut result = FilesRestored::default();
        for path in paths.iter().map(|path| posix(path)).collect::<IndexSet<_>>() {
            let restored = match (states.get(path.as_str()), &key) {
                (None, _) => Err(anyhow!("not recorded in this landing checkpoint")),
                (Some(state), Ok(key)) => self.write_landing(state, key.as_ref()),
                (Some(state), Err(_)) if state.absent => self.write_landing(state, None),
                (Some(_), Err(error)) => Err(anyhow!("{error:#}")),
            };
            match restored {
                Ok(()) => result.restored.push(path),
                Err(error) => result.failed.push(FailedFile { path, error: format!("{error:#}") }),
            }
        }
        LOG.info(format!("Landing restore from {id}: {} restored, {} failed", result.restored.len(), result.failed.len()));
        self.note_changes(&result.restored);
        result.success = result.failed.is_empty();
        result
    }
}
