// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The files of a store: a manifest per checkpoint, `cp_<uuid>.json`, and the blobs they name (`persistence.ts`).

use super::{Engine, LOG};
use crate::model::{CaptureMode, Checkpoint, ConversationContext, FileSnapshot, LandingFileState, Manifest, SkippedFile};
use crate::store::encoding::Encoding;
use crate::store::lock::{self, with_store_lock};
use crate::store::{atomic, blobs, integrity, stash};
use crate::time::Time;
use crate::{json, parallel};
use anyhow::Context;
use knox_util::js;
use serde::Serialize;
use serde_json::{Map, Value};
use serde_with::skip_serializing_none;
use std::collections::HashSet;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::{fmt, fs};

/// Manifests in memory at the same time.
pub const BATCH: usize = 64;

/// Why a checkpoint cannot be read (`CheckpointLoadResult`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadError {
    NotFound,
    Corrupt(String),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotFound => "not found",
            Self::Corrupt(reason) => reason,
        })
    }
}

impl std::error::Error for LoadError {}

/// A new manifest with its keys in the order of 2.x. (`skip_serializing_none` sees an `Option<&T>`, but no `&Option<T>`.)
#[skip_serializing_none]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct NewManifest<'a> {
    id: &'a str,
    description: &'a str,
    created: Time,
    message_id: Option<&'a str>,
    stable_id: Option<&'a str>,
    workspace_path: Option<&'a str>,
    workspace_key: Option<&'a str>,
    file_snapshots: &'a [FileSnapshot],
    file_inventory: Option<&'a [String]>,
    capture_mode: Option<CaptureMode>,
    skipped_files: Option<&'a [SkippedFile]>,
    session_id: Option<&'a str>,
    intent: Option<&'a str>,
    changed_paths: Option<&'a [String]>,
    conversation_context: Option<&'a ConversationContext>,
    tags: Option<&'a [String]>,
    landing_files: Option<&'a [LandingFileState]>,
    parent_checkpoint_id: Option<&'a str>,
    parent_checkpoint_ids: Option<&'a [String]>,
    branch_id: Option<&'a str>,
    label: Option<&'a str>,
    pinned: Option<bool>,
    schema_version: Option<u32>,
    content_sha256: Option<&'a str>,
}

impl<'a> From<&'a Manifest> for NewManifest<'a> {
    fn from(manifest: &'a Manifest) -> Self {
        let info = &manifest.info;
        Self {
            id: &info.id,
            description: &info.description,
            created: info.created,
            message_id: info.message_id.as_deref(),
            stable_id: info.stable_id.as_deref(),
            workspace_path: info.workspace_path.as_deref(),
            workspace_key: info.workspace_key.as_deref(),
            file_snapshots: &manifest.file_snapshots,
            file_inventory: manifest.file_inventory.as_deref(),
            capture_mode: info.capture_mode,
            skipped_files: info.skipped_files.as_deref(),
            session_id: info.session_id.as_deref(),
            intent: info.intent.as_deref(),
            changed_paths: info.changed_paths.as_deref(),
            conversation_context: info.conversation_context.as_ref(),
            tags: info.tags.as_deref(),
            landing_files: manifest.landing_files.as_deref(),
            parent_checkpoint_id: info.parent_checkpoint_id.as_deref(),
            parent_checkpoint_ids: info.parent_checkpoint_ids.as_deref(),
            branch_id: info.branch_id.as_deref(),
            label: info.label.as_deref(),
            pinned: info.pinned,
            schema_version: info.schema_version,
            content_sha256: info.content_sha256.as_deref(),
        }
    }
}

/// The blobs of a manifest, whether it is intact or not: a damaged one can still name blobs that are.
fn named_blobs(bytes: &[u8]) -> Vec<String> {
    let manifest: Value = json::parse(bytes).unwrap_or_default();
    let files = ["fileSnapshots", "landingFiles"].into_iter().filter_map(|key| manifest[key].as_array()).flatten();
    let needed = files.filter(|file| file["deleted"] != true && file["changeType"] != "deleted");
    needed.filter_map(|file| file["hash"].as_str()).filter(|hash| blobs::is_hash(hash)).map(String::from).collect()
}

impl Manifest {
    /// Every blob that the checkpoint needs, also those of a landing (ORG-181).
    pub fn blob_hashes(&self) -> impl Iterator<Item = &str> {
        let landing = self.landing_files.iter().flatten().filter_map(|file| file.hash.as_deref()).filter(|hash| blobs::is_hash(hash));
        blobs::referenced(&self.file_snapshots).chain(landing)
    }

    /// What the index keeps (`toIndexRecord`).
    pub fn index_record(&self) -> Checkpoint {
        Checkpoint { file_stats: Some(self.file_stats()), ..self.info.clone() }.normalized()
    }
}

impl Checkpoint {
    fn normalized(mut self) -> Self {
        if self.workspace_key.is_none() {
            self.workspace_key = self.workspace_path.as_deref().filter(|path| !path.is_empty()).map(crate::store::workspace::storage_key);
        }
        if let Some(parents) = &mut self.parent_checkpoint_ids {
            parents.retain(|id| !js::trim(id).is_empty());
        }
        self
    }
}

impl Engine {
    pub fn manifest_path(&self, id: &str) -> PathBuf {
        self.store.join(format!("{id}.json"))
    }

    /// The checkpoints that have a manifest, intact or not.
    pub fn manifest_ids(&self) -> io::Result<Vec<String>> {
        let entries = match fs::read_dir(&self.store) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            entries => entries?,
        };
        let names = entries.map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned())).collect::<io::Result<Vec<_>>>()?;
        let mut ids: Vec<String> = names.iter().filter(|name| name.starts_with("cp_")).filter_map(|name| Some(name.strip_suffix(".json")?.into())).collect();
        ids.sort();
        Ok(ids)
    }

    /// Reads a manifest and checks its digest. The contents of its files stay in the blobs.
    pub fn load(&self, id: &str) -> Result<Manifest, LoadError> {
        self.load_with_fields(id).map(|(manifest, _)| manifest)
    }

    /// The raw fields are for rewriting: a newer version may have added some.
    fn load_with_fields(&self, id: &str) -> Result<(Manifest, Vec<u8>), LoadError> {
        // An id comes from tools and pages too.
        if id.contains(['/', '\\']) {
            return Err(LoadError::NotFound);
        }
        let bytes = fs::read(self.manifest_path(id)).map_err(|error| match error.kind() {
            ErrorKind::NotFound => LoadError::NotFound,
            _ => LoadError::Corrupt(format!("unreadable: {error}")),
        })?;
        let mut manifest: Manifest = json::parse(&bytes).map_err(|error| LoadError::Corrupt(format!("invalid json: {error}")))?;
        if manifest.info.id.is_empty() {
            manifest.info.id = id.into();
        }
        integrity::verify(&manifest).map_err(|reason| LoadError::Corrupt(reason.into()))?;
        Ok((manifest, bytes))
    }

    /// Several manifests in the order of `ids`.
    pub fn load_all(&self, ids: &[String]) -> Vec<Result<Manifest, LoadError>> {
        parallel::map(ids, |id| self.load(id))
    }

    /// Moves the contents of schema 1 into blobs, and signs the manifest.
    pub(super) fn seal(&self, manifest: &mut Manifest) -> anyhow::Result<()> {
        let mut options = None;
        for snapshot in &mut manifest.file_snapshots {
            let inline = snapshot.content.take_if(|_| !snapshot.deleted && snapshot.hash.is_none());
            if let Some(content) = inline.filter(|_| !snapshot.is_deleted()) {
                let options = match &options {
                    Some(options) => options,
                    None => options.insert(self.put_options()?),
                };
                snapshot.hash = Some(blobs::put(&self.store, &Encoding::parse(&snapshot.encoding).encode(&content), options)?);
            }
            snapshot.content = None;
        }
        manifest.info.schema_version = Some(integrity::SCHEMA_VERSION);
        manifest.info.content_sha256 = Some(integrity::digest(manifest)?);
        Ok(())
    }

    fn write_manifest(&self, id: &str, contents: &impl Serialize) -> anyhow::Result<()> {
        let written = js::stringify_pretty(contents).map_err(anyhow::Error::from).and_then(|text| atomic::write(&self.manifest_path(id), text.as_bytes()));
        written.with_context(|| format!("cannot save checkpoint {id}"))
    }

    /// Saves a new checkpoint. The lock keeps the garbage collection of other windows from its blobs until it is there.
    pub fn save(&self, manifest: &mut Manifest) -> anyhow::Result<()> {
        with_store_lock(&self.store, || {
            self.seal(manifest)?;
            self.write_manifest(&manifest.info.id, &NewManifest::from(&*manifest))?;
            LOG.info(format!("Saved checkpoint {} with {} files", manifest.info.id, manifest.file_snapshots.len()));
            Ok(())
        })?
    }

    /// Saves a checkpoint that took over the files of another one, in the order of the index.
    pub(super) fn save_folded(&self, manifest: &mut Manifest) -> anyhow::Result<()> {
        with_store_lock(&self.store, || {
            self.seal(manifest)?;
            self.write_manifest(&manifest.info.id, &*manifest)
        })?
    }

    /// Changes fields of a saved checkpoint and keeps the others, also unknown ones. `None` when it cannot be read.
    pub fn update(&self, id: &str, change: impl FnOnce(&mut Map<String, Value>)) -> anyhow::Result<Option<Manifest>> {
        with_store_lock(&self.store, || {
            let Ok((_, bytes)) = self.load_with_fields(id) else { return Ok(None) };
            let mut fields: Map<String, Value> = json::parse(&bytes)?;
            change(&mut fields);
            let mut manifest: Manifest = serde_json::from_value(Value::Object(fields.clone()))?;
            if manifest.info.id.is_empty() {
                manifest.info.id = id.into();
            }
            self.seal(&mut manifest)?;
            fields.insert("schemaVersion".into(), serde_json::to_value(manifest.info.schema_version)?);
            fields.insert("contentSha256".into(), serde_json::to_value(&manifest.info.content_sha256)?);
            fields.insert("created".into(), serde_json::to_value(manifest.info.created)?);
            fields.insert("fileSnapshots".into(), serde_json::to_value(&manifest.file_snapshots)?);
            self.write_manifest(id, &fields)?;
            Ok(Some(manifest))
        })?
    }

    /// Every blob that somebody needs. An error when that is not certain: then nothing may be deleted.
    pub fn referenced_blobs(&self) -> anyhow::Result<HashSet<String>> {
        let named = parallel::map(&self.manifest_ids()?, |id| match self.load_with_fields(id) {
            Ok((manifest, _)) => Ok(manifest.blob_hashes().map(String::from).collect()),
            Err(_) => match fs::read(self.manifest_path(id)) {
                Ok(bytes) => Ok(named_blobs(&bytes)),
                Err(error) if error.kind() == ErrorKind::NotFound => Ok(Vec::new()),
                Err(error) => Err(error).with_context(|| format!("cannot read checkpoint {id}")),
            },
        });
        let mut hashes = HashSet::new();
        for blobs in named {
            hashes.extend(blobs?);
        }
        hashes.extend(self.shared.pins.blobs()?);
        // CP-38: parked changes are no checkpoints, but need their blobs.
        hashes.extend(stash::blob_hashes(&self.store));
        hashes.extend(self.merge_blobs());
        Ok(hashes)
    }

    /// Deletes the blobs that nobody needs. Other windows cannot add one between the search and the deletion.
    pub fn collect_garbage(&self) -> blobs::Usage {
        let collect = || with_store_lock(&self.store, || Ok(blobs::collect_garbage(&self.store, &self.referenced_blobs()?)?))?;
        let deleted: anyhow::Result<blobs::Usage> = collect();
        match deleted {
            Ok(freed) => {
                if freed.count > 0 {
                    LOG.info(format!("Deleted {} unused checkpoint blobs ({} bytes)", freed.count, freed.bytes));
                }
                freed
            }
            Err(error) => {
                LOG.warn(format!("Cannot collect unused checkpoint blobs: {error:#}"));
                blobs::Usage::default()
            }
        }
    }

    /// Deletes a manifest; its blobs go with the next garbage collection.
    pub(super) fn delete_manifest(&self, id: &str) -> anyhow::Result<()> {
        match fs::remove_file(self.manifest_path(id)) {
            Err(error) if error.kind() == ErrorKind::NotFound => LOG.warn(format!("Checkpoint {id} has no file")),
            result => result.with_context(|| format!("cannot delete checkpoint {id}"))?,
        }
        if let Err(error) = self.shared.host.unpin_memory(id) {
            LOG.debug(format!("Cannot delete the memory pins of {id}: {error:#}"));
        }
        Ok(())
    }

    /// The size of the store.
    pub fn disk_usage(&self) -> u64 {
        folder_size(&self.store)
    }
}

/// Without files that are being written and the lock.
fn folder_size(folder: &Path) -> u64 {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    let counted = entries.filter(|entry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        !(name.starts_with('.') && name.contains(".tmp")) && !name.starts_with(lock::DIRNAME)
    });
    // Files come and go while this runs.
    let size = |entry: fs::DirEntry| match entry.metadata() {
        Ok(data) if data.is_dir() => folder_size(&entry.path()),
        Ok(data) if data.is_file() => data.len(),
        _ => 0,
    };
    counted.map(size).sum()
}
