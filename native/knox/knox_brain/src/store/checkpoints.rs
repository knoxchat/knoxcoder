// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! When a snapshot of the brain is taken by itself, and how long it is kept (`CheckpointManager`).
//!
//! The strategy is the JSON under `checkpoint_strategy` in the settings of the brain. The usual one, `hybrid`, takes a
//! snapshot after ten changes, after an hour with a change, and before something is deleted.

use super::{Db, LOG, snapshots};
use crate::time;
use crate::types::MemoryCheckpoint;
use anyhow::{Context as _, Result, ensure};
use knox_util::clock;
use parking_lot::Mutex;
use serde::Deserialize;
use std::collections::HashSet;

/// The checkpoint that undoes a restore.
const BEFORE_ROLLBACK: &str = "auto:critical:rollback:";
/// Snapshots a clean-up looks at.
const LOOKED_AT: i64 = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Manual,
    /// After a number of changes.
    Adaptive,
    /// Before something is deleted.
    CriticalPoints,
    #[serde(alias = "time_interval")]
    TimeBased,
    /// All of them; also what a word nobody knows stands for.
    #[serde(other)]
    Hybrid,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default)]
pub struct Strategy {
    pub mode: Mode,
    pub adaptive_change_threshold: f64,
    pub time_interval_minutes: f64,
    /// Snapshots kept, not counting those of a file checkpoint.
    pub max_checkpoints: f64,
    pub max_age_days: f64,
    pub max_total_size_mb: f64,
    pub compress_snapshots: bool,
}

impl Default for Strategy {
    fn default() -> Self {
        Self {
            mode: Mode::Hybrid,
            adaptive_change_threshold: 10.0,
            time_interval_minutes: 60.0,
            max_checkpoints: 20.0,
            max_age_days: 30.0,
            max_total_size_mb: 100.0,
            compress_snapshots: true,
        }
    }
}

impl Strategy {
    pub fn of(db: &Db) -> Result<Self> {
        let stored: Option<String> = db.value("SELECT value FROM brain_config WHERE key = 'checkpoint_strategy'", [])?;
        Ok(stored.map_or_else(Self::default, |stored| {
            serde_json::from_str(&stored).unwrap_or_else(|error| {
                LOG.warn(format_args!("the checkpoint strategy cannot be read, so the usual one applies: {error}"));
                Self::default()
            })
        }))
    }

    fn takes(&self, mode: Mode) -> bool {
        self.mode == mode || self.mode == Mode::Hybrid
    }
}

/// Counts what happens to one brain. One per window.
pub struct Checkpoints(Mutex<Since>);

/// Since the last snapshot that was taken by itself.
struct Since {
    changes: u64,
    at: i64,
}

impl Default for Checkpoints {
    fn default() -> Self {
        Self(Mutex::new(Since { changes: 0, at: clock::now_ms() }))
    }
}

impl Checkpoints {
    /// Call it after a memory was stored or changed. Returns the snapshot if it was time for one.
    pub fn record_change(&self, db: &Db) -> Result<Option<MemoryCheckpoint>> {
        let strategy = Strategy::of(db)?;
        let (changes, minutes) = {
            let mut since = self.0.lock();
            since.changes += 1;
            (since.changes as f64, (clock::now_ms() - since.at) as f64 / 60_000.0)
        };
        if strategy.takes(Mode::Adaptive) && changes >= strategy.adaptive_change_threshold {
            return self.take(db, &strategy, "adaptive").map(Some);
        }
        if strategy.takes(Mode::TimeBased) && minutes >= strategy.time_interval_minutes {
            return self.take(db, &strategy, "time_based").map(Some);
        }
        Ok(None)
    }

    /// Call it before `operation` deletes or rewrites memories: `delete`, `batch_delete`, `consolidate`.
    pub fn before_destructive(&self, db: &Db, operation: &str) -> Result<Option<MemoryCheckpoint>> {
        let strategy = Strategy::of(db)?;
        if !strategy.takes(Mode::CriticalPoints) {
            return Ok(None);
        }
        self.take(db, &strategy, &format!("critical:{operation}")).map(Some)
    }

    fn take(&self, db: &Db, strategy: &Strategy, reason: &str) -> Result<MemoryCheckpoint> {
        let label = format!("auto:{reason}:{}", clock::now_iso());
        let taken = snapshots::create(db, &label, None, strategy.compress_snapshots)?;
        *self.0.lock() = Since { changes: 0, at: clock::now_ms() };
        clean_up(db, strategy, &[taken.id])?;
        Ok(taken)
    }
}

/// Goes back to a snapshot and says what was restored. The state before becomes a snapshot whatever the strategy is, so
/// that this can be undone too; without one nothing is restored.
pub fn roll_back(db: &Db, id: i64) -> Result<String> {
    ensure!(snapshots::get(db, id)?.is_some(), "Checkpoint #{id} not found");
    let strategy = Strategy::of(db)?;
    let label = format!("{BEFORE_ROLLBACK}{}", clock::now_iso());
    let before = snapshots::create(db, &label, None, strategy.compress_snapshots).context("nothing was restored, because the state before cannot be kept")?;
    let message = match snapshots::roll_back(db, id) {
        Ok(message) => message,
        Err(error) => {
            snapshots::delete(db, before.id)?;
            return Err(error);
        }
    };
    if let Err(error) = clean_up(db, &strategy, &[before.id, id]) {
        LOG.warn(format_args!("old checkpoints stay: {error:#}"));
    }
    Ok(format!("{message}\nCheckpoint #{} has the state before.", before.id))
}

/// Deletes the snapshots that are too old, too many or too large together, the oldest first. One that belongs to a file
/// checkpoint goes with that one, and `keep` stays.
fn clean_up(db: &Db, strategy: &Strategy, keep: &[i64]) -> Result<()> {
    let all = snapshots::list(db, LOOKED_AT)?;
    let may_go = |checkpoint: &MemoryCheckpoint| checkpoint.workspace_checkpoint_id.as_deref().is_none_or(str::is_empty);
    let oldest = time::to_sqlite(clock::now_ms() - (strategy.max_age_days * 86_400_000.0) as i64);
    let too_old: HashSet<i64> = db.values::<i64>("SELECT id FROM brain_checkpoints WHERE datetime(created_at) < datetime(?)", [oldest])?.into_iter().collect();

    let mut kept = Vec::new();
    let mut count = 0.0;
    for checkpoint in &all {
        let mut stays = true;
        if may_go(checkpoint) {
            stays = !too_old.contains(&checkpoint.id) && count < strategy.max_checkpoints || keep.contains(&checkpoint.id);
            count += f64::from(u8::from(stays));
        }
        if stays {
            kept.push((checkpoint, std::fs::metadata(&checkpoint.snapshot_path).map_or(0, |file| file.len())));
        } else {
            snapshots::delete(db, checkpoint.id)?;
        }
    }

    let mut size: u64 = kept.iter().map(|(_, size)| size).sum();
    for (checkpoint, bytes) in kept.iter().rev() {
        if size as f64 <= strategy.max_total_size_mb * 1024.0 * 1024.0 {
            break;
        }
        if *bytes > 0 && may_go(checkpoint) && !keep.contains(&checkpoint.id) {
            snapshots::delete(db, checkpoint.id)?;
            size -= bytes;
        }
    }
    Ok(())
}
