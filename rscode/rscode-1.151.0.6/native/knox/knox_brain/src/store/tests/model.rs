// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Strength, value and tiers of stored memories (the store part of `memory-fsrs`, `memory-ebbinghaus`, `memory-value`,
//! `memory-tiers`, `memory-health-cap` and `memory-sql-bind-chunks`). The cases of sleep and of recall are with those.

use crate::fsrs::Outcome;
use crate::invariants;
use crate::store::episodic::{self, NewTurn};
use crate::store::{Db, maintenance, organization, reconcile, semantic, sessions, tiers};
use crate::testing::{TestBrain, assert_close, fact, new_fact, session, turn};
use crate::time;
use crate::types::{EpisodicMemory, MemoryKind, MemoryRef, MemoryTier, SemanticCategory, SemanticMemory, StoreInput};
use knox_util::clock;
use std::collections::HashSet;

fn row(db: &Db, id: i64) -> SemanticMemory {
    semantic::get(db, id).unwrap().unwrap()
}

fn turn_row(db: &Db, id: i64) -> EpisodicMemory {
    episodic::get(db, id).unwrap().unwrap()
}

fn weighted(db: &Db, category: SemanticCategory, importance: f64, session: Option<&str>) -> i64 {
    let title = format!("{category} of {importance}");
    let new =
        StoreInput { category, importance: Some(importance), session_id: session.map(str::to_owned), ..new_fact(&title, "The auth service issues tokens.") };
    semantic::insert(db, &new).unwrap()
}

fn weighted_turn(db: &Db, session: &str, content: &str, importance: f64) -> i64 {
    episodic::add(db, &NewTurn { session_id: session, role: "user", content, importance: Some(importance), ..NewTurn::default() }).unwrap()
}

/// Over the half hour in which a session is in use.
fn age_session(db: &Db, id: &str) {
    db.run("UPDATE brain_sessions SET updated_at = datetime('now', '-2 hours') WHERE id = ?", [id]).unwrap();
}

fn age(db: &Db, table: &str, id: i64, days: i64, also: &str) {
    let sql = format!("UPDATE {table} SET created_at = datetime('now', ?1), last_accessed_at = datetime('now', ?1){also} WHERE id = ?2");
    db.run(&sql, (format!("-{days} days"), id)).unwrap();
}

fn none() -> HashSet<MemoryRef> {
    HashSet::new()
}

#[test]
fn a_new_memory_starts_with_the_strength_of_its_category() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s");
    // MEM-55: S₀ = S_cat · 2^{2(I₀ − 0.5)}
    let (a, b) = (row(&db, weighted(&db, SemanticCategory::Fact, 0.8, None)), row(&db, weighted(&db, SemanticCategory::Decision, 0.6, None)));
    let c = turn_row(&db, weighted_turn(&db, "s", "Remember the quartzleaf turn about JWT.", 0.4));
    let vitals = [(a.stability, a.difficulty, a.i0), (b.stability, b.difficulty, b.i0), (c.stability, c.difficulty, c.i0)];
    for ((stability, difficulty, i0), (expected, importance)) in
        vitals.into_iter().zip([(14.0 * 2_f64.powf(0.6), 0.8), (60.0 * 2_f64.powf(0.2), 0.6), (2_f64.powf(-0.2), 0.4)])
    {
        assert_close(stability.unwrap(), expected, 1e-10);
        assert_eq!((difficulty, i0), (5.0, Some(importance)));
    }
    assert_eq!((a.helpful_count, a.unhelpful_count), (0.0, 0.0));
}

#[test]
fn a_summary_is_as_strong_as_what_it_sums_up() {
    let test = TestBrain::new();
    let db = test.db();
    let decision = weighted(&db, SemanticCategory::Decision, 0.7, None);
    let of = |content, summary_of| StoreInput { category: SemanticCategory::Insight, summary_of, ..new_fact("Rewrite digest", content) };
    let linked = semantic::insert(&db, &of("Pointer summary of the decision.", vec![MemoryRef::semantic(decision)])).unwrap();
    let alone = semantic::insert(&db, &of("An insight about nothing stored.", vec![])).unwrap();
    assert_eq!(row(&db, linked).stability, row(&db, decision).stability);
    assert_eq!(row(&db, alone).stability, Some(14.0));
}

#[test]
fn only_a_use_changes_strength_and_difficulty() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s");
    let id = weighted(&db, SemanticCategory::Fact, 0.8, None);
    db.run("UPDATE brain_semantic SET last_accessed_at = datetime('now', '-10 days') WHERE id = ?", [id]).unwrap();
    let start = 14.0 * 2_f64.powf(0.6);

    let unused = tiers::strengthen(&db, MemoryKind::Semantic, id, Outcome::Unused).unwrap().unwrap();
    assert_close(unused.stability, start, 1e-10);
    assert_eq!((unused.difficulty, row(&db, id).difficulty), (5.0, 5.0));

    let helpful = tiers::strengthen(&db, MemoryKind::Semantic, id, Outcome::Helpful).unwrap().unwrap();
    assert!(helpful.stability > start);
    assert_close(helpful.difficulty, 4.525, 1e-10);
    let stored = row(&db, id);
    assert_eq!((stored.stability, stored.difficulty, stored.importance_score), (Some(helpful.stability), helpful.difficulty, 0.8));

    let harmful = tiers::strengthen(&db, MemoryKind::Semantic, id, Outcome::Harmful).unwrap().unwrap();
    assert_close(harmful.stability, helpful.stability * 0.3, 1e-10);
    assert_close(row(&db, id).difficulty, 0.95 * 5.525 + 0.25, 1e-10);

    let said = weighted_turn(&db, "s", "quartzfirsepi leaf about a bad citation.", 0.4);
    tiers::strengthen(&db, MemoryKind::Episodic, said, Outcome::Harmful).unwrap();
    let said = turn_row(&db, said);
    assert_close(said.stability.unwrap(), 2_f64.powf(-0.2) * 0.3, 1e-10);
    assert_close(said.difficulty, 0.95 * 6.0 + 0.25, 1e-10);
    assert!(tiers::strengthen(&db, MemoryKind::Semantic, 999, Outcome::Helpful).unwrap().is_none());
}

/// FIX-33: the clock runs from the last helpful use.
#[test]
fn a_second_use_a_minute_later_adds_almost_nothing() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s");
    let id = fact(&db, "okapi cache key", "okapi cache keys are prefixed with the tenant id");
    let ago = "UPDATE brain_semantic SET created_at = datetime('now', '-30 days'), last_accessed_at = datetime('now', '-30 days') WHERE id = ?";
    db.run(ago, [id]).unwrap();
    let before = row(&db, id);
    let now = clock::now_ms();
    let use_at = |ms, outcome, kind, id| {
        clock::set_for_test(Some(ms));
        tiers::strengthen(&db, kind, id, outcome).unwrap();
        clock::set_for_test(None);
    };
    use_at(now, Outcome::Helpful, MemoryKind::Semantic, id);
    let first = row(&db, id);
    assert!(first.stability.unwrap() > before.stability.unwrap() * 1.5);
    assert_eq!(first.last_accessed_at, Some(time::to_sqlite(now)));
    use_at(now + 60_000, Outcome::Helpful, MemoryKind::Semantic, id);
    assert!(row(&db, id).stability.unwrap() / first.stability.unwrap() < 1.01);

    let said = turn(&db, "s", "user", "the okapi importer needs the --batch flag for large tenants");
    assert_eq!(turn_row(&db, said).last_accessed_at, None);
    use_at(now, Outcome::Helpful, MemoryKind::Episodic, said);
    let used = turn_row(&db, said).last_accessed_at;
    assert!(used.is_some());
    use_at(now + 60_000, Outcome::Harmful, MemoryKind::Episodic, said);
    assert_eq!(turn_row(&db, said).last_accessed_at, used);
}

/// FIX-39: "not relevant" is one use that did not help. It says nothing of how well the memory is known.
#[test]
fn a_mismatch_lowers_utility_alone() {
    let test = TestBrain::new();
    let db = test.db();
    let id = fact(&db, "numbat cache ttl", "numbat cache entries live for 90 seconds");
    let before = row(&db, id);
    assert!(semantic::mark_mismatch(&db, id, None, 14.0).unwrap());
    let after = row(&db, id);
    assert_eq!((after.unhelpful_count, after.stability, after.mismatch_count), (before.unhelpful_count + 1.0, before.stability, 1));
}

#[test]
fn a_search_is_no_use() {
    let test = TestBrain::new();
    let db = test.db();
    let id = fact(&db, "Login quartzfsrs", "The quartzfsrs service stores login facts.");
    let before = row(&db, id);
    for _ in 0..8 {
        assert_eq!(semantic::search(&db, "quartzfsrs", None, 10).unwrap().len(), 1);
    }
    let after = row(&db, id);
    assert_eq!(
        (after.stability, after.difficulty, after.importance_score, after.retrieval_count, after.inject_count),
        (before.stability, before.difficulty, before.importance_score, before.retrieval_count, before.inject_count)
    );
}

#[test]
fn a_new_memory_of_little_value_is_frozen() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s");
    assert_eq!(turn_row(&db, weighted_turn(&db, "s", "tiny value turn", 0.01)).tier, MemoryTier::Frozen);
    assert_eq!(turn_row(&db, weighted_turn(&db, "s", "normal turn", 0.5)).tier, MemoryTier::Hot);
}

#[test]
fn an_old_memory_freezes_and_stays() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s");
    // Its age since it was made says nothing, only that since its last use.
    let used = weighted(&db, SemanticCategory::Decision, 0.8, Some("s"));
    db.run("UPDATE brain_semantic SET created_at = datetime('now', '-400 days') WHERE id = ?", [used]).unwrap();
    let old = weighted_turn(&db, "s", "Aged leftover about mem15sleeptierleaf should freeze, not delete.", 0.2);
    age(&db, "brain_episodic", old, 91, ", stability = 1");
    age_session(&db, "s");
    tiers::consolidate(&db, &none()).unwrap();
    assert_eq!((row(&db, used).tier, row(&db, used).tombstoned_at), (MemoryTier::Hot, None));
    let old = turn_row(&db, old);
    assert_eq!((old.tier, &old.tombstoned_at), (MemoryTier::Frozen, &None));
    assert!(old.content.contains("mem15sleeptierleaf"));
    assert_eq!(episodic::search(&db, "mem15sleeptierleaf", None, 5).unwrap().len(), 1);
}

#[test]
fn what_is_in_use_is_active() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s");
    let id = weighted(&db, SemanticCategory::Fact, 0.2, Some("s"));
    age(&db, "brain_semantic", id, 91, ", stability = 1, i0 = 0.2, importance_score = 0.2");
    let tier_with = |active: &HashSet<MemoryRef>| {
        tiers::recompute(&db, active).unwrap();
        row(&db, id).tier
    };
    // MEM-75: its session was touched within the last half hour.
    assert_eq!(tier_with(&none()), MemoryTier::Active);
    age_session(&db, "s");
    assert_eq!(tier_with(&none()), MemoryTier::Frozen);
    // It is in working memory.
    assert_eq!(tier_with(&HashSet::from([MemoryRef::semantic(id)])), MemoryTier::Active);
    assert_eq!(tiers::refresh(&db, MemoryKind::Semantic, id, &none()).unwrap(), Some(MemoryTier::Frozen));
}

#[test]
fn a_pinned_fact_ages_but_does_not_freeze() {
    let test = TestBrain::new();
    let db = test.db();
    let id = weighted(&db, SemanticCategory::Fact, 0.4, None);
    assert_eq!(organization::pin(&db, &[id]).unwrap(), 1);
    age(&db, "brain_semantic", id, 30, "");
    tiers::consolidate(&db, &none()).unwrap();
    assert_eq!(row(&db, id).tier, MemoryTier::Warm);
    age(&db, "brain_semantic", id, 900, "");
    tiers::consolidate(&db, &none()).unwrap();
    assert_eq!(row(&db, id).tier, MemoryTier::Cold);
    assert_eq!(organization::unpin(&db, &[id]).unwrap(), 1);
    assert!(!semantic::is_pinned(&db, id).unwrap());
    tiers::consolidate(&db, &none()).unwrap();
    assert_eq!(row(&db, id).tier, MemoryTier::Frozen);
}

// ── Health ────────────────────────────────────────────────────────────────

#[test]
fn a_full_brain_of_new_turns_is_healthy() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s");
    for i in 0..12 {
        turn(&db, "s", "user", &format!("fresh turn {i}"));
    }
    let health = maintenance::health(&db, None, &none()).unwrap();
    assert_eq!((health.status, health.total_memories, health.issues.len()), ("healthy", 12, 0), "{:?}", health.issues);
}

#[test]
fn health_mends_the_tiers_of_old_versions() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s");
    for i in 0..12 {
        turn(&db, "s", "user", &format!("old turn {i} stalehot"));
    }
    let hot = || db.count("SELECT COUNT(*) FROM brain_episodic WHERE tier = 'hot'", []).unwrap();
    let label = || db.batch("UPDATE brain_episodic SET created_at = datetime('now', '-60 days'), stability = 1, tier = 'hot'").unwrap();
    label();
    maintenance::health(&db, None, &none()).unwrap();
    assert_eq!(hot(), 0);
    // Not again for ten minutes.
    label();
    maintenance::health(&db, None, &none()).unwrap();
    assert_eq!(hot(), 12);
}

#[test]
fn the_size_alarm_is_that_of_the_cap() {
    let test = TestBrain::new();
    test.brain.shared_config().set_max_bytes(1.0);
    let health = maintenance::health(&test.db(), None, &none()).unwrap();
    assert!(health.issues[0].starts_with("Database exceeds max_bytes (") && health.issues[0].ends_with(" / 1 B)"), "{:?}", health.issues);
    assert_eq!(health.status, "degraded");
}

// ── More rows than SQLite takes parameters ────────────────────────────────

#[test]
fn thousands_of_rows_in_one_call() {
    const MANY: i64 = 2500;
    let test = TestBrain::new();
    let db = test.db();
    db.batch(&format!(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {MANY})
         INSERT INTO brain_semantic (category, title, content, keywords, importance_score, i0, stability, tier, created_at, last_accessed_at)
         SELECT 'fact', 'leaf-' || i, 'x', '', 0.01, 0.01, 1, 'hot', datetime('now', '-400 days'), datetime('now', '-400 days') FROM n;
         INSERT INTO brain_summary_tree (kind, leaf_type, leaf_id, text, token_count) SELECT 'leaf', 'semantic', CAST(id AS TEXT), 'x', 1 FROM brain_semantic;"
    ))
    .unwrap();
    let result = tiers::recompute(&db, &none()).unwrap();
    assert_eq!((result.demoted, result.frozen), (MANY as usize, MANY as usize));
    assert_eq!(db.count("SELECT COUNT(*) FROM brain_semantic WHERE tier = 'frozen'", []).unwrap(), MANY);
    let report = invariants::check_losslessness(&db).unwrap();
    assert_eq!((report.leaves as i64, report.dangling, report.met), (MANY, 0, true));
    let ids: Vec<i64> = db.values("SELECT id FROM brain_semantic", []).unwrap();
    semantic::count_inject(&db, &ids).unwrap();
    assert_eq!(db.count("SELECT SUM(inject_count) FROM brain_semantic", []).unwrap(), MANY);
}

// ── Editing ───────────────────────────────────────────────────────────────

#[test]
fn an_edit_changes_the_same_row() {
    let test = TestBrain::new();
    let db = test.db();
    let id = reconcile::store(&db, &new_fact("old title", "old content about quartzfmt")).unwrap().id;
    let edit = |id| crate::types::UpdateSemanticInput {
        id,
        category: SemanticCategory::Preference,
        title: "always use bun".into(),
        content: "always use bun for package installs".into(),
        keywords: None,
    };
    assert!(semantic::update(&db, &edit(id)).unwrap());
    let after = row(&db, id);
    assert_eq!((after.category, after.title.as_str()), (SemanticCategory::Preference, "always use bun"));
    assert!(after.content.contains("bun"));
    assert!(!semantic::update(&db, &edit(999_999)).unwrap());
}

#[test]
fn a_session_knows_its_size() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s");
    let content = "twelve chars".repeat(4);
    turn(&db, "s", "user", &content);
    assert_eq!(sessions::token_estimate(&db, "s").unwrap(), content.len() as i64 / 4);
    assert_eq!(sessions::get(&db, "s").unwrap().unwrap().message_count, 1);
}
