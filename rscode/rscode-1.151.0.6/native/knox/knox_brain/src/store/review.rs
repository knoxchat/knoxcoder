// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The memories that fade (`SpacedRepetition`), which the Memory page offers to look at again. Looking changes nothing: only
//! a use strengthens a memory (MEM-14).

use super::{Db, filters};
use crate::forgetting::{Curve, Leaf, Vitals};
use crate::time;
use crate::types::{MemoryTier, SemanticCategory, SemanticMemory};
use anyhow::Result;
use knox_util::{clock, js};
use serde::Serialize;

/// Days to the next look, by how often it was retrieved.
const INTERVALS: [i64; 8] = [1, 3, 7, 14, 30, 60, 120, 365];
const DAY_MS: i64 = 86_400_000;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Due {
    pub memory_id: i64,
    pub category: SemanticCategory,
    pub title: String,
    pub importance_score: f64,
    pub retrieval_count: i64,
    pub last_accessed_at: String,
    /// How likely it is still remembered, 0 to 1.
    pub current_retention: f64,
    /// Its stability, in days.
    pub strength: f64,
    pub next_optimal_review: String,
    pub days_until_review: f64,
    pub overdue: bool,
}

/// `brain/getEbbinghausStats`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Stats {
    pub config: Knobs,
    pub review_due_count: usize,
    pub avg_retention: f64,
}

/// The settings of the old curve. Of these only `review_threshold` still does something.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Knobs {
    pub base_strength: f64,
    pub lambda: f64,
    pub prune_threshold: f64,
    pub review_threshold: f64,
    pub strengthening_alpha: f64,
    pub repetition_beta: f64,
    pub salience_weight: f64,
    pub importance_weight: f64,
}

/// The facts below the threshold of the settings: overdue ones first, then the most faded.
pub fn due(db: &Db, limit: usize) -> Result<Vec<Due>> {
    let config = db.config();
    let (curve, now) = (Curve::from(&*config), clock::now_ms());
    let sql = format!(
        "SELECT * FROM brain_semantic WHERE {} AND tier IN (?, ?, ?) AND importance_score >= 0.3 ORDER BY last_accessed_at ASC, id DESC LIMIT ?",
        filters::live("")
    );
    // More than asked for, because the threshold leaves some out.
    let oldest: Vec<SemanticMemory> = db.rows(&sql, (MemoryTier::Hot, MemoryTier::Warm, MemoryTier::Active, limit.saturating_mul(5) as i64))?;
    let mut due = Vec::new();
    for memory in oldest {
        let vitals = Vitals {
            leaf: Leaf::Semantic(memory.category),
            stability: memory.stability,
            last_accessed_at: memory.last_accessed_at.as_deref(),
            created_at: Some(&memory.created_at),
            ..Vitals::default()
        };
        let (current_retention, strength) = (vitals.retrievability(curve, now), vitals.stability());
        if current_retention > config.ebbinghaus_review_threshold {
            continue;
        }
        let last_accessed_at = memory.last_accessed_at.unwrap_or(memory.created_at);
        let interval = INTERVALS[(memory.retrieval_count.max(0) as usize).min(INTERVALS.len() - 1)];
        let next = time::parse(&last_accessed_at).unwrap_or(now) + interval * DAY_MS;
        let days_until_review = (next - now) as f64 / DAY_MS as f64;
        due.push(Due {
            memory_id: memory.id,
            category: memory.category,
            title: memory.title,
            importance_score: memory.importance_score,
            retrieval_count: memory.retrieval_count,
            last_accessed_at,
            current_retention,
            strength,
            next_optimal_review: js::iso_string(next),
            days_until_review,
            overdue: days_until_review < 0.0,
        });
    }
    due.sort_by(|a, b| b.overdue.cmp(&a.overdue).then(a.current_retention.total_cmp(&b.current_retention)));
    due.truncate(limit);
    Ok(due)
}

pub fn stats(db: &Db) -> Result<Stats> {
    let due = due(db, 100)?;
    let config = db.config();
    Ok(Stats {
        config: Knobs {
            base_strength: config.ebbinghaus_base_strength,
            lambda: config.ebbinghaus_lambda,
            prune_threshold: config.ebbinghaus_prune_threshold,
            review_threshold: config.ebbinghaus_review_threshold,
            strengthening_alpha: config.ebbinghaus_strengthening_alpha,
            repetition_beta: config.ebbinghaus_repetition_beta,
            salience_weight: config.ebbinghaus_salience_weight,
            importance_weight: config.ebbinghaus_importance_weight,
        },
        review_due_count: due.len(),
        avg_retention: if due.is_empty() { 1.0 } else { due.iter().map(|due| due.current_retention).sum::<f64>() / due.len() as f64 },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{TestBrain, fact};

    #[test]
    fn fading_memories_are_due() {
        let test = TestBrain::new();
        let db = test.db();
        assert_eq!((stats(&db).unwrap().avg_retention, stats(&db).unwrap().config.lambda), (1.0, 0.03));
        let old = fact(&db, "Old fading fact", "This memory has not been accessed in 60 days.");
        let often = fact(&db, "Often read", "It was read many times, and its next look is far away.");
        let gone = fact(&db, "Archived", "Nobody has to look at this one again.");
        fact(&db, "Fresh", "It was stored just now.");
        db.batch(&format!(
            "UPDATE brain_semantic SET stability = 1, last_accessed_at = datetime('now', '-60 days') WHERE id IN ({old}, {often}, {gone});
             UPDATE brain_semantic SET retrieval_count = 50 WHERE id = {often};
             UPDATE brain_semantic SET archived_at = datetime('now') WHERE id = {gone};"
        ))
        .unwrap();
        let found = due(&db, 10).unwrap();
        assert_eq!(found.iter().map(|due| (due.memory_id, due.strength, due.overdue)).collect::<Vec<_>>(), [(old, 1.0, true), (often, 1.0, false)]);
        assert!(found[0].current_retention < 0.5 && (found[0].days_until_review + 59.0).abs() < 0.01);
        assert_eq!(due(&db, 1).unwrap().len(), 1);
        let stats = serde_json::to_value(stats(&db).unwrap()).unwrap();
        assert_eq!((&stats["review_due_count"], &stats["config"]["reviewThreshold"]), (&2.into(), &0.5.into()));
    }
}
