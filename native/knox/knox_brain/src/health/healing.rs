// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Mending the brain, one bounded step at a time.
//!
//! Nothing here changes or erases what the user pinned, archived or wrote by hand. Every run is in the audit log.

use crate::brain::Brain;
use crate::store::erasure::{Erase, TTL, erase};
use crate::store::{Db, audit, compression, filters, fts, maintenance, safety, snapshots};
use crate::types::{HealthStatus, MemoryKind, MemoryRef, MemoryTier, text_enum};
use anyhow::Result;
use knox_types::protocol::brain::HealOutcome;
use parking_lot::Mutex;
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::time::Instant;

/// Rows that one run looks at in a table.
pub(super) const BATCH: i64 = 500;
/// The most that [`Healer::heal`] does at once.
const AT_ONCE: usize = 3;

text_enum! {
    /// - `Vacuum` gives the free pages of the file back.
    /// - `CompressCold` adds pointers in the summary tree to long cold memories.
    /// - `PruneExpired` forgets facts whose time to live is over.
    /// - `PurgeOrphanAssociations` drops links between memories of which one is gone.
    /// - `RepairCounts` counts turns and mentions again.
    /// - `PruneMissingCheckpoints` drops checkpoints whose file is gone.
    /// - `CheckInvariants` checks that every memory can be found, and mends the index and the tree.
    Healing {
        Vacuum = "vacuum",
        CompressCold = "compress_cold",
        PruneExpired = "prune_expired",
        PurgeOrphanAssociations = "purge_orphan_associations",
        RepairCounts = "repair_counts",
        PruneMissingCheckpoints = "prune_missing_checkpoints",
        CheckInvariants = "check_invariants",
    } else CheckInvariants
}

/// What helps against an issue, and how much it matters, 1 to 10.
pub type Remedy = (Healing, u8);

/// Remembers what helped in this window and prefers it.
#[derive(Default)]
pub struct Healer(Mutex<HashMap<Healing, Record>>);

#[derive(Default)]
struct Record {
    runs: u32,
    successes: u32,
    /// The sum over the runs.
    impact: f64,
}

impl Record {
    /// 0 to 1.
    fn effectiveness(&self) -> f64 {
        let runs = f64::from(self.runs);
        f64::from(self.successes) / runs * (self.impact / runs)
    }
}

/// Whether it did what it is for, and a line about it.
type Done = (bool, String);

impl Healer {
    /// Does what the state of the brain calls for.
    pub fn heal(&self, brain: &Brain, active: &HashSet<MemoryRef>) -> Result<Vec<HealOutcome>> {
        let mut health = check(brain, active)?;
        let mut outcomes = Vec::new();
        for healing in self.choose(&health.remedies) {
            let (outcome, after) = self.run_from(brain, healing, active, &health)?;
            outcomes.push(outcome);
            health = after;
        }
        Ok(outcomes)
    }

    pub fn run(&self, brain: &Brain, healing: Healing, active: &HashSet<MemoryRef>) -> Result<HealOutcome> {
        Ok(self.run_from(brain, healing, active, &check(brain, active)?)?.0)
    }

    /// The remedies that promise most, by how often they matter and how well they did. A healthy brain gets the cheap ones.
    pub(super) fn choose(&self, remedies: &[Remedy]) -> Vec<Healing> {
        let usual = [(Healing::PurgeOrphanAssociations, 3), (Healing::RepairCounts, 2)];
        let records = self.0.lock();
        let promise = |(healing, priority): Remedy| records.get(&healing).map_or(0.5, Record::effectiveness) * 0.6 + f64::from(priority) / 10.0 * 0.4;
        let mut remedies = if remedies.is_empty() { usual.to_vec() } else { remedies.to_vec() };
        remedies.sort_by(|a, b| promise(*b).total_cmp(&promise(*a)));
        let mut seen = HashSet::new();
        remedies.into_iter().map(|(healing, _)| healing).filter(|healing| seen.insert(*healing)).take(AT_ONCE).collect()
    }

    pub(super) fn note(&self, healing: Healing, success: bool, impact: f64) {
        let mut records = self.0.lock();
        let record = records.entry(healing).or_default();
        record.runs += 1;
        record.successes += u32::from(success);
        record.impact += impact;
    }

    /// Returns the health after it too.
    fn run_from(&self, brain: &Brain, healing: Healing, active: &HashSet<MemoryRef>, before: &HealthStatus) -> Result<(HealOutcome, HealthStatus)> {
        let start = Instant::now();
        let (success, details) = apply(brain, healing).unwrap_or_else(|error| (false, format!("Failed: {error:#}")));
        let after = check(brain, active)?;
        let impact = if details.starts_with("Failed: ") { 0.0 } else { impact(before, &after) };
        self.note(healing, success, impact);
        let duration_ms = start.elapsed().as_secs_f64() * 1000.0;
        let outcome = HealOutcome { action: healing.to_string(), success, duration_ms, details, impact };
        audit::record(&*brain.db()?, "heal", "brain", healing, &json!({ "success": success, "details": outcome.details, "impact": impact }));
        Ok((outcome, after))
    }
}

fn check(brain: &Brain, active: &HashSet<MemoryRef>) -> Result<HealthStatus> {
    let budget = brain.cycle().budget;
    maintenance::health(&*brain.db()?, Some(&budget), active)
}

/// The share of the issues that went away, and of the free pages in the file; 0.1 when there was no issue.
fn impact(before: &HealthStatus, after: &HealthStatus) -> f64 {
    let (issues, left) = (before.issues.len() as f64, after.issues.len() as f64);
    let solved = if issues > 0.0 { ((issues - left) / issues).max(0.0) } else { 0.1 };
    let freed = (before.fragmentation_ratio - after.fragmentation_ratio).max(0.0);
    if freed > 0.0 { (solved + freed).min(1.0) } else { solved }
}

pub(super) fn apply(brain: &Brain, healing: Healing) -> Result<Done> {
    let on_db = |work: fn(&Db) -> Result<String>| Ok((true, work(&*brain.db()?)?));
    match healing {
        Healing::Vacuum => on_db(|db| db.batch("VACUUM").map(|()| "Database compacted via VACUUM".into())),
        Healing::CompressCold => on_db(|db| Ok(format!("Compressed {} cold-tier memories", compression::point_at_most(db, &[MemoryTier::Cold], BATCH)?))),
        Healing::PruneExpired => on_db(prune_expired),
        Healing::PurgeOrphanAssociations => on_db(purge_orphan_associations),
        Healing::RepairCounts => on_db(repair_counts),
        Healing::PruneMissingCheckpoints => on_db(|db| {
            let pruned = snapshots::prune_missing(db)?;
            Ok(format!("Removed {pruned} checkpoint row{} with missing snapshot files", if pruned == 1 { "" } else { "s" }))
        }),
        Healing::CheckInvariants => check_invariants(brain),
    }
}

/// The user's own: pinned, archived or written by hand.
fn is_own(row: &str) -> String {
    format!(
        "({row}.src = 'user' OR {row}.archived_at IS NOT NULL
          OR {row}.id IN (SELECT memory_id FROM brain_tags WHERE memory_type = 'semantic' AND tag = 'pinned'))"
    )
}

/// What the user set a time to live for by hand is forgotten by sleep, which keeps that promise. An insight goes with the
/// facts it was distilled from, so those of one that is the user's own stay as well.
fn prune_expired(db: &Db) -> Result<String> {
    let of_own_insight =
        format!("EXISTS (SELECT 1 FROM brain_semantic i WHERE i.id = s.parent_id AND i.category = 'insight' AND i.tombstoned_at IS NULL AND {})", is_own("i"));
    let expired: Vec<i64> = db.values(
        &format!(
            "SELECT id FROM brain_semantic s WHERE tombstoned_at IS NULL AND {} AND NOT COALESCE({}, 0) AND NOT {of_own_insight} ORDER BY id LIMIT ?",
            filters::EXPIRED,
            is_own("s")
        ),
        [BATCH],
    )?;
    let erased = erase(db, MemoryKind::Semantic, &expired, &Erase::new(TTL, "ttl"))?;
    let kept = db.count(&format!("SELECT COUNT(*) FROM brain_semantic WHERE tombstoned_at IS NULL AND {}", filters::EXPIRED), [])?;
    let kept = if kept > 0 { format!("; {kept} more stay for now or are the user's own") } else { String::new() };
    Ok(format!("Tombstoned {erased} expired semantic memories{kept}"))
}

fn purge_orphan_associations(db: &Db) -> Result<String> {
    let gone = |end: &str| {
        format!(
            "({end}_type = 'semantic' AND {end}_id NOT IN (SELECT id FROM brain_semantic))
             OR ({end}_type = 'episodic' AND {end}_id NOT IN (SELECT id FROM brain_episodic))"
        )
    };
    let purged = db.run(
        &format!(
            "DELETE FROM brain_associations WHERE id IN (SELECT id FROM brain_associations WHERE {} OR {} ORDER BY id LIMIT ?)",
            gone("source"),
            gone("target")
        ),
        [BATCH],
    )?;
    Ok(format!("Purged {purged} orphan associations"))
}

fn repair_counts(db: &Db) -> Result<String> {
    let turns = "(SELECT COUNT(*) FROM brain_episodic WHERE session_id = brain_sessions.id)";
    let sessions = db.run(
        &format!(
            "UPDATE brain_sessions SET message_count = {turns} WHERE id IN (SELECT id FROM brain_sessions WHERE message_count != {turns} ORDER BY id LIMIT ?)"
        ),
        [BATCH],
    )?;
    let entities =
        db.run("UPDATE brain_entities SET mention_count = 1 WHERE id IN (SELECT id FROM brain_entities WHERE mention_count < 1 ORDER BY id LIMIT ?)", [BATCH])?;
    Ok(format!("Repaired {} count mismatches", sessions + entities))
}

fn check_invariants(brain: &Brain) -> Result<Done> {
    let mut report = brain.check_invariants(true)?;
    let mut mended = Vec::new();
    {
        let db = brain.db()?;
        if !report.losslessness.met {
            safety::prune_dangling_leaves(&db)?;
            mended.push("dangling leaves pruned");
        }
        if !report.reachability.met || report.reachability.missing_fts > 0 {
            fts::rebuild(&db)?;
            mended.push("FTS rebuilt");
        }
    }
    if !mended.is_empty() {
        report = brain.check_invariants(true)?;
    }
    let word = |met: bool| if met { "met" } else { "failed" };
    let (reach, lossless, budget) = (&report.reachability, &report.losslessness, brain.cycle().budget);
    let mended = if mended.is_empty() { String::new() } else { format!("; {}", mended.join(", ")) };
    let budget = if budget.checked { format!(" last Budget: {} (|C(q)|={} W={})", word(budget.met), budget.c_use, budget.w) } else { String::new() };
    let details = format!(
        "Reachability: {} (live={}, missing={}, fts_gaps={}); Losslessness: {} (leaves={}, dangling={}){mended}.{budget}",
        word(reach.met),
        reach.live,
        reach.missing,
        reach.missing_fts,
        word(lossless.met),
        lossless.leaves,
        lossless.dangling
    );
    Ok((report.met, details))
}
