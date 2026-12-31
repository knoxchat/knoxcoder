// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Numbers about a store (`lifecycle.ts`; its list and its question are in [`crate::manager`]).

use super::Engine;
use crate::store::blobs;
use crate::time::Time;
use knox_util::js;
use serde::Serialize;
use serde_with::skip_serializing_none;
use std::path::PathBuf;

/// `getCheckpointStatistics`.
#[skip_serializing_none]
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Statistics {
    pub total_checkpoints: usize,
    pub total_sessions: usize,
    pub total_storage_bytes: u64,
    pub avg_checkpoint_size: u64,
    /// Files changed since the last checkpoint.
    pub files_tracked: usize,
    pub oldest_checkpoint: Option<Time>,
    pub newest_checkpoint: Option<Time>,
}

/// `getStorageUsage`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageUsage {
    pub total_bytes: u64,
    pub checkpoint_data_bytes: u64,
    pub blob_count: usize,
    pub checkpoint_count: usize,
    pub storage_path: PathBuf,
}

impl Engine {
    pub fn statistics(&self) -> Statistics {
        let bytes = self.disk_usage();
        let created: Vec<Time> = self.state().history.iter().map(|checkpoint| checkpoint.created).collect();
        Statistics {
            total_checkpoints: created.len(),
            total_sessions: 1,
            total_storage_bytes: bytes,
            avg_checkpoint_size: if created.is_empty() { 0 } else { js::round(bytes as f64 / created.len() as f64) as u64 },
            files_tracked: self.change_counts().0,
            oldest_checkpoint: created.iter().min().copied(),
            newest_checkpoint: created.iter().max().copied(),
        }
    }

    pub fn storage_usage(&self) -> anyhow::Result<StorageUsage> {
        let blobs = blobs::summarize(&self.store)?;
        Ok(StorageUsage {
            total_bytes: self.disk_usage(),
            checkpoint_data_bytes: blobs.bytes,
            blob_count: blobs.count,
            checkpoint_count: self.state().history.len(),
            storage_path: self.store.clone(),
        })
    }
}
