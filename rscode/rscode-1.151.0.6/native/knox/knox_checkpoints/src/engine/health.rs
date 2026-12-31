// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Finds and repairs damage of a store (CP-21, `storeHealth.ts`).

use super::manifest::{BATCH, LoadError};
use super::{Engine, LOG};
use crate::store::blobs;
use serde::Serialize;
use serde_with::skip_serializing_none;
use std::collections::HashSet;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CorruptManifest {
    pub checkpoint_id: String,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MissingBlob {
    pub checkpoint_id: String,
    pub hash: String,
}

/// A checkpoint that lost every blob.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManifestWithoutBlobs {
    pub checkpoint_id: String,
    pub missing_blob_count: usize,
}

/// `StoreHealthReport`.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Health {
    pub corrupt_manifests: Vec<CorruptManifest>,
    pub missing_blobs: Vec<MissingBlob>,
    pub manifests_without_blobs: Vec<ManifestWithoutBlobs>,
    pub orphan_blob_count: usize,
    pub orphan_blob_bytes: u64,
    pub index_needs_rebuild: bool,
    pub incomplete_journal: bool,
    pub journal_checkpoint_id: Option<String>,
    pub valid_manifest_count: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Healthy,
    Warning,
    Critical,
}

impl Health {
    /// Whether [`Engine::repair`] helps, or could have done more after a repair. Blobs without a manifest wait while a manifest is damaged.
    pub fn is_fixable(&self) -> bool {
        self.incomplete_journal || self.index_needs_rebuild || self.orphan_blob_count > 0 && self.corrupt_manifests.is_empty()
    }

    pub fn severity(&self) -> Severity {
        if self.incomplete_journal || !self.manifests_without_blobs.is_empty() || !self.corrupt_manifests.is_empty() && self.valid_manifest_count == 0 {
            Severity::Critical
        } else if !self.corrupt_manifests.is_empty() || !self.missing_blobs.is_empty() || self.index_needs_rebuild || self.orphan_blob_count > 0 {
            Severity::Warning
        } else {
            Severity::Healthy
        }
    }

    /// Whether garbage collection did what it could, from the reports before (`self`) and after it (`gcOrphansSucceeded`).
    pub fn garbage_collected(&self, repaired: &Repaired, after: &Self) -> bool {
        match (self.orphan_blob_count, after.orphan_blob_count) {
            (0, _) => true,
            (_, 0) => repaired.blobs_deleted > 0,
            (before, after_count) => repaired.blobs_deleted > 0 && after_count < before && !after.corrupt_manifests.is_empty(),
        }
    }
}

/// What to repair.
#[derive(Clone, Copy, Debug)]
pub struct Repair {
    pub journal: bool,
    pub index: bool,
    pub garbage: bool,
}

impl Repair {
    pub const ALL: Self = Self { journal: true, index: true, garbage: true };
}

/// `StoreRepairResult`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Repaired {
    pub journal_recovered: bool,
    pub index_rebuilt: bool,
    pub blobs_deleted: usize,
    pub bytes_reclaimed: u64,
}

impl Engine {
    pub fn health(&self) -> anyhow::Result<Health> {
        let journal = self.journal();
        let mut health =
            Health { incomplete_journal: journal.is_some(), journal_checkpoint_id: journal.map(|journal| journal.checkpoint_id), ..Health::default() };
        let ids = self.manifest_ids()?;
        let mut valid = HashSet::new();
        for batch in ids.chunks(BATCH) {
            for (id, loaded) in batch.iter().zip(self.load_all(batch)) {
                let manifest = match loaded {
                    Ok(manifest) => manifest,
                    Err(LoadError::Corrupt(reason)) => {
                        health.corrupt_manifests.push(CorruptManifest { checkpoint_id: id.clone(), reason });
                        continue;
                    }
                    Err(LoadError::NotFound) => continue,
                };
                valid.insert(id.as_str());
                let hashes: Vec<&str> = manifest.blob_hashes().collect();
                let missing: Vec<&str> = hashes.iter().copied().filter(|hash| !blobs::exists(&self.store, hash)).collect();
                if !hashes.is_empty() && missing.len() == hashes.len() {
                    health.manifests_without_blobs.push(ManifestWithoutBlobs { checkpoint_id: id.clone(), missing_blob_count: missing.len() });
                }
                let missing = missing.into_iter().map(|hash| MissingBlob { checkpoint_id: id.clone(), hash: hash.into() });
                health.missing_blobs.extend(missing);
            }
        }
        health.valid_manifest_count = valid.len();
        // The index names a checkpoint that cannot be read, or lacks one that can.
        let listed: HashSet<String> = self.state().history.iter().map(|checkpoint| checkpoint.id.clone()).collect();
        health.index_needs_rebuild = listed.len() != valid.len() || !listed.iter().all(|id| valid.contains(id.as_str()));
        match self.referenced_blobs().and_then(|keep| Ok(blobs::unreferenced(&self.store, &keep)?)) {
            Ok((hashes, bytes)) => (health.orphan_blob_count, health.orphan_blob_bytes) = (hashes.len(), bytes),
            Err(error) => LOG.debug(format!("Cannot look for unused checkpoint blobs: {error:#}")),
        }
        Ok(health)
    }

    pub fn repair(&self, repair: Repair) -> Repaired {
        let mut repaired = Repaired::default();
        if repair.journal && self.journal().is_some() {
            self.recover_restore();
            repaired.journal_recovered = self.journal().is_none();
        }
        if repair.index {
            repaired.index_rebuilt = self.rebuild_index().is_some();
        }
        if repair.garbage {
            let freed = self.collect_garbage();
            (repaired.blobs_deleted, repaired.bytes_reclaimed) = (freed.count, freed.bytes);
        }
        self.history_changed();
        repaired
    }
}
