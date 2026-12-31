// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What looks after a brain beside the chat: how healthy it is, what mends it, what it costs, and when a checkpoint is
//! taken by itself. The Memory page reads and starts these; sleep reports to them.

mod healing;
mod history;
mod score;

pub use healing::{Healer, Healing, Remedy};
pub use history::History;
pub use score::score;

use crate::brain::Brain;
use crate::memory::Care;
use crate::metrics::{self, Build, Level, Metrics};
use crate::sleep::{self, Cycle};
use crate::store::checkpoints::Checkpoints;
use crate::store::{Db, LOG, audit, maintenance, safety};
use crate::types::{HealthStatus, MemoryCheckpoint, MemoryRef};
use anyhow::Result;
use knox_types::protocol::brain::{ConsolidationHistory, HealOutcome, MemoryHealthScore, MetricsTrend};
use serde_json::Value;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

/// One per window, for the brain of that window. Nothing in it runs by itself.
pub struct Upkeep {
    brain: Arc<Brain>,
    /// Everything that measures an operation of memory notes it here.
    pub metrics: Metrics,
    pub checkpoints: Checkpoints,
    healer: Healer,
    history: History,
}

impl Upkeep {
    pub fn new(brain: Arc<Brain>) -> Self {
        Self { brain, metrics: Metrics::default(), checkpoints: Checkpoints::default(), healer: Healer::default(), history: History::default() }
    }

    /// `active` are the memories in working memory, here and below.
    pub fn health(&self, active: &HashSet<MemoryRef>) -> Result<(HealthStatus, MemoryHealthScore)> {
        let budget = self.brain.cycle().budget;
        let db = self.brain.db()?;
        let health = maintenance::health(&db, Some(&budget), active)?;
        let score = score(&self.metrics.summary(), &health, safety::max_bytes(&db.config()));
        Ok((health, score))
    }

    /// Does what the state of the brain calls for, at most three things (`brain/heal` without an action).
    pub fn heal(&self, active: &HashSet<MemoryRef>) -> Result<Vec<HealOutcome>> {
        self.healer.heal(&self.brain, active)
    }

    /// Does one thing, which the user asked for.
    pub fn heal_with(&self, healing: Healing, active: &HashSet<MemoryRef>) -> Result<HealOutcome> {
        let outcome = self.healer.run(&self.brain, healing, active)?;
        self.metrics.record(&format!("heal:{healing}"), Duration::from_secs_f64(outcome.duration_ms / 1000.0), 0, outcome.success);
        Ok(outcome)
    }

    /// Compacts the database; a line per step.
    pub fn optimize(&self) -> Result<String> {
        self.metrics.measure("optimize", || maintenance::optimize(&*self.brain.db()?))
    }

    /// Call it after work that changed memories, such as an iteration of `/autonomous`. Returns the checkpoint if it was time
    /// for one. Memory that is switched off is not opened, here and in [`Self::audit`].
    pub fn record_change(&self) -> Result<Option<MemoryCheckpoint>> {
        if self.brain.is_enabled() { self.checkpoints.record_change(&*self.brain.db()?) } else { Ok(None) }
    }

    /// Writes an event such as `autonomous:started` to the audit log.
    pub fn audit(&self, event: &str, data: &Value) -> Result<()> {
        if self.brain.is_enabled() {
            audit::event(&*self.brain.db()?, event, data);
        }
        Ok(())
    }

    /// For `SleepParts::before_consolidation`.
    pub fn before_consolidation(&self) -> Result<()> {
        self.checkpoints.before_destructive(&*self.brain.db()?, "consolidate").map(drop)
    }

    /// For `SleepParts::consolidated`.
    pub fn consolidated(&self, cycle: &Cycle, took: Duration) {
        self.metrics.record("consolidate", took, 0, true);
        self.history.record(cycle, took);
    }

    pub fn consolidations(&self) -> Result<ConsolidationHistory> {
        let db = self.brain.db()?;
        Ok(self.history.report(db.config().consolidation_interval_hours, sleep::last_full_cycle_at(&db)?))
    }

    /// Keeps the numbers of this moment for the trends. The Memory page asks for it with every dashboard. `c_addr` are the
    /// tokens that a question can reach, `c_use` those of the last context.
    pub fn store_metrics(&self, c_addr: f64, c_use: f64) -> Result<()> {
        let db = self.brain.db()?;
        let stats = maintenance::stats(&db)?;
        let level = Level {
            db_size_bytes: stats.db_size_bytes,
            memory_count: stats.total_episodic + stats.total_semantic,
            tokens_saved: self.metrics.tokens_saved(),
            c_addr,
            c_use,
        };
        metrics::store_snapshot(&db, &self.metrics.summary(), level)
    }

    pub fn metrics_trend(&self, hours: f64) -> Result<MetricsTrend> {
        metrics::trend(&*self.brain.db()?, hours)
    }
}

/// What the turns of the chat report. A checkpoint that cannot be taken stops nobody.
impl Care for Upkeep {
    fn changed(&self, db: &Db) {
        if let Err(error) = self.checkpoints.record_change(db) {
            LOG.warn(format_args!("no checkpoint after a change: {error:#}"));
        }
    }

    fn before_destructive(&self, db: &Db, operation: &str) {
        if let Err(error) = self.checkpoints.before_destructive(db, operation) {
            LOG.warn(format_args!("no checkpoint before {operation}: {error:#}"));
        }
    }

    fn built(&self, tokens: u64, window: u64, took: Duration) {
        self.metrics.note_build(Build { tokens, max_tokens: window });
        self.metrics.record("build_context", took, tokens, true);
    }

    fn saved(&self, tokens: u64) {
        self.metrics.note_saved(tokens);
    }

    fn before_consolidation(&self) -> Result<()> {
        self.before_consolidation()
    }

    fn consolidated(&self, cycle: &Cycle, took: Duration) {
        self.consolidated(cycle, took);
    }
}

#[cfg(test)]
mod tests;
