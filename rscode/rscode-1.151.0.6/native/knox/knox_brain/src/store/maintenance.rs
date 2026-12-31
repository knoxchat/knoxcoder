// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Counts, health and upkeep of the database.

use super::{Db, safety, snapshots, tiers};
use crate::health::{Healing, Remedy};
use crate::invariants::{self, Budget};
use crate::time;
use crate::types::{BrainStats, HealthStatus, MemoryRef};
use anyhow::Result;
use indexmap::IndexMap;
use knox_util::js;
use std::collections::HashSet;

fn file_size(db: &Db) -> i64 {
    std::fs::metadata(db.path()).map_or(0, |file| file.len() as i64)
}

/// A count per word. NULL counts under the empty one.
fn counts(db: &Db, sql: &str) -> Result<Vec<(String, i64)>> {
    db.rows(sql, [])
}

pub fn stats(db: &Db) -> Result<BrainStats> {
    let count = |table: &str| db.count(&format!("SELECT COUNT(*) FROM {table}"), []);
    let either = "(SELECT tier, created_at FROM brain_episodic UNION ALL SELECT tier, created_at FROM brain_semantic)";
    let mut tier_counts: IndexMap<String, i64> = crate::types::MemoryTier::ALL.iter().map(|tier| (tier.to_string(), 0)).collect();
    tier_counts.extend(counts(db, &format!("SELECT COALESCE(tier, ''), COUNT(*) FROM {either} GROUP BY tier"))?);
    Ok(BrainStats {
        total_sessions: count("brain_sessions")?,
        total_episodic: count("brain_episodic")?,
        total_semantic: count("brain_semantic")?,
        total_associations: count("brain_associations")?,
        total_entities: count("brain_entities")?,
        total_edges: count("brain_graph_edges")?,
        total_patterns: count("brain_learning_patterns")?,
        total_procedures: count("brain_procedures")?,
        total_tags: count("brain_tags")?,
        total_collections: count("brain_collections")?,
        tier_counts,
        category_counts: counts(db, "SELECT category, COUNT(*) FROM brain_semantic GROUP BY category")?.into_iter().collect(),
        entity_type_counts: counts(db, "SELECT entity_type, COUNT(*) FROM brain_entities GROUP BY entity_type")?.into_iter().collect(),
        oldest_memory: db.value(&format!("SELECT MIN(created_at) FROM {either}"), [])?,
        newest_memory: db.value(&format!("SELECT MAX(created_at) FROM {either}"), [])?,
        db_size_bytes: file_size(db),
    })
}

fn bytes_text(bytes: f64) -> String {
    const KB: f64 = 1024.0;
    match bytes {
        n if n >= KB * KB * KB => format!("{} GB", js::to_fixed(n / (KB * KB * KB), 1)),
        n if n >= KB * KB => format!("{} MB", js::round(n / (KB * KB))),
        n if n >= KB => format!("{} KB", js::round(n / KB)),
        n => format!("{} B", js::round(n)),
    }
}

/// What is wrong with the brain and what to do about it. On the way it mends stale tiers and dangling leaves. `budget` is
/// that of the last prompt.
pub fn health(db: &Db, budget: Option<&Budget>, active: &HashSet<MemoryRef>) -> Result<HealthStatus> {
    let size = file_size(db);
    let pages = db.pragma_number("page_count")?;
    let fragmentation = if pages > 0 { db.pragma_number("freelist_count")? as f64 / pages as f64 } else { 0.0 };
    let oldest: Option<String> = db.value("SELECT MIN(last_accessed_at) FROM brain_semantic WHERE tier != 'cold' AND tier != 'frozen'", [])?;
    let mut issues = Vec::new();
    let mut recommendations: Vec<String> = Vec::new();
    let mut remedies: Vec<Remedy> = Vec::new();

    tiers::recompute_if_stale(db, active)?;
    safety::prune_dangling_leaves(db)?;

    let cap = safety::max_bytes(&db.config());
    if cap > 0 && size as u64 > cap {
        issues.push(format!("Database exceeds max_bytes ({} / {})", bytes_text(size as f64), bytes_text(cap as f64)));
        recommendations.push("Run 'optimize' to compact the database, or raise knoxchat.memoryBrain.maxBytes".into());
        remedies.extend([(Healing::CompressCold, 8), (Healing::Vacuum, 7)]);
    }
    if fragmentation > 0.2 {
        issues.push(format!("Database fragmentation is {}%", js::to_fixed(fragmentation * 100.0, 1)));
        recommendations.push("Run 'optimize' to vacuum the database".into());
        remedies.push((Healing::Vacuum, 10));
    }
    let missing = snapshots::missing(db)?.len();
    if missing > 0 {
        issues.push(format!("{missing} memory checkpoint snapshot file{} missing", if missing == 1 { " is" } else { "s are" }));
        recommendations.push("Run heal action: prune_missing_checkpoints".into());
        remedies.push((Healing::PruneMissingCheckpoints, 9));
    }
    let (reachability, losslessness) = (invariants::check_reachability(db)?, invariants::check_losslessness(db)?);
    if !reachability.met {
        issues.push(format!("Reachability: {} non-tombstoned memories not in FTS, ripgrep corpus, graph, or tree", reachability.missing));
        recommendations.push("Run heal action: check_invariants".into());
        remedies.push((Healing::CheckInvariants, 10));
    }
    if !losslessness.met {
        issues.push(format!("Losslessness: {} summary-tree leaves have no original row or tombstone", losslessness.dangling));
        recommendations.push("Run heal action: check_invariants".into());
        remedies.push((Healing::CheckInvariants, 10));
    }
    if let Some(budget) = budget.filter(|budget| !budget.met) {
        issues.push(format!("Budget: last |C(q)|={} exceeded W={}", budget.c_use, budget.w));
    }
    Ok(HealthStatus {
        status: match issues.len() {
            0 => "healthy",
            1 | 2 => "degraded",
            _ => "critical",
        },
        db_size_bytes: size,
        total_memories: db.count("SELECT (SELECT COUNT(*) FROM brain_episodic) + (SELECT COUNT(*) FROM brain_semantic)", [])?,
        fragmentation_ratio: fragmentation,
        oldest_unaccessed_days: oldest.as_deref().map_or(0.0, time::days_ago),
        issues,
        recommendations,
        remedies,
    })
}

/// Compacts the database and checks it; a line per step.
pub fn optimize(db: &Db) -> Result<String> {
    db.batch("VACUUM")?;
    db.batch("REINDEX")?;
    db.batch("ANALYZE")?;
    let integrity: String = db.connection().query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    Ok(format!("Database vacuumed (compacted)\nIndexes rebuilt\nQuery statistics updated\nIntegrity check: {integrity}"))
}
