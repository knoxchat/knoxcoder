// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Healing, scores and the history of sleep against what 2.x did (`tests/fixtures/upkeep`).

use super::*;
use crate::config::MemoryConfig;
use crate::metrics::Summary;
use crate::sleep::SubPhases;
use crate::store::{Db, compression, fts, organization, semantic, tiers};
use crate::testing::{TestBrain, assert_same, audited, fact, fixture, json_rows, same_json, session, turn};
use knox_util::clock;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

fn none() -> HashSet<MemoryRef> {
    HashSet::new()
}

#[derive(Deserialize)]
struct Recorded {
    /// Damages a new brain.
    setup: Vec<String>,
    /// What a healing may touch.
    probes: BTreeMap<String, String>,
    before: Map<String, Value>,
    issues: Vec<String>,
    /// Each action on that brain, with the probes that changed.
    runs: Vec<Value>,
    auto: Vec<Value>,
    plans: Vec<Plan>,
    tiers: Value,
}

#[derive(Deserialize)]
struct Plan {
    history: Vec<(Healing, bool, f64)>,
    issues: Vec<String>,
    actions: Vec<Healing>,
}

impl Recorded {
    fn load() -> Self {
        fixture("upkeep/healing.json")
    }

    fn damaged(&self) -> TestBrain {
        let test = TestBrain::new();
        let db = test.db();
        self.setup.iter().for_each(|sql| db.batch(sql).unwrap());
        drop(db);
        test
    }

    fn state(&self, db: &Db) -> Value {
        self.probes.iter().map(|(name, sql)| (name.clone(), json_rows(db, sql))).collect::<Map<_, _>>().into()
    }

    fn after(&self, changed: &Value) -> Value {
        let mut state = self.before.clone();
        state.extend(changed.as_object().unwrap().clone());
        state.into()
    }
}

fn plain(outcome: &HealOutcome) -> Value {
    json!({ "action": outcome.action, "success": outcome.success, "details": outcome.details, "impact": outcome.impact })
}

#[test]
fn heals_a_damaged_brain_like_2x() {
    let recorded = Recorded::load();
    let test = recorded.damaged();
    assert_same(&recorded.state(&test.db()), &recorded.before.clone().into(), "the damage");
    assert_eq!(maintenance::health(&test.db(), None, &none()).unwrap().issues, recorded.issues);
    for run in &recorded.runs {
        let healing: Healing = serde_json::from_value(run["action"].clone()).unwrap();
        // 2.x deleted what is the user's own, and asked SQLite for a function that it does not have: see below.
        if matches!(healing, Healing::PruneExpired | Healing::RepairCounts) {
            continue;
        }
        let test = recorded.damaged();
        let outcome = Healer::default().run(&test.brain, healing, &none()).unwrap();
        let expected = json!({ "action": run["action"], "success": run["success"], "details": run["details"], "impact": run["impact"] });
        same_json(plain(&outcome), &expected, healing.as_str());
        assert_same(&recorded.state(&test.db()), &recorded.after(&run["after"]), healing.as_str());
        let [entry] = audited(&test.db(), "heal").try_into().unwrap();
        assert_eq!(entry["details"], outcome.details);
    }
}

#[test]
fn heals_by_itself_like_2x() {
    let recorded = Recorded::load();
    let test = recorded.damaged();
    let healer = Healer::default();
    for (round, expected) in recorded.auto.iter().enumerate() {
        let health = maintenance::health(&test.db(), None, &none()).unwrap();
        same_json(json!([health.issues, health.status]), &json!([expected["issues"], expected["status"]]), "the issues");
        let mut expected = expected["results"].clone();
        if round > 0 {
            let repaired = if round == 1 { 4 } else { 0 };
            expected[1] = json!({ "action": "repair_counts", "success": true, "details": format!("Repaired {repaired} count mismatches"), "impact": 0.1 });
        }
        let outcomes: Vec<Value> = healer.heal(&test.brain, &none()).unwrap().iter().map(plain).collect();
        same_json(outcomes, &expected, &format!("round {round}"));
    }
    let db = test.db();
    assert_eq!(
        json_rows(&db, "SELECT message_count FROM brain_sessions ORDER BY id"),
        json!([{ "message_count": 0 }, { "message_count": 3 }, { "message_count": 1 }])
    );
    assert_eq!(db.values::<i64>("SELECT mention_count FROM brain_entities ORDER BY id", []).unwrap(), [3, 1, 1]);
}

#[test]
fn chooses_what_helped_before_like_2x() {
    for Plan { history, issues, actions } in Recorded::load().plans {
        let healer = Healer::default();
        history.iter().for_each(|(healing, success, impact)| healer.note(*healing, *success, *impact));
        let remedies: Vec<Remedy> = issues
            .iter()
            .flat_map(|issue| match issue.split([' ', ':']).nth(1).unwrap() {
                "exceeds" => vec![(Healing::CompressCold, 8), (Healing::Vacuum, 7)],
                "fragmentation" => vec![(Healing::Vacuum, 10)],
                "memory" => vec![(Healing::PruneMissingCheckpoints, 9)],
                _ if issue.starts_with("Budget") => vec![],
                _ => vec![(Healing::CheckInvariants, 10)],
            })
            .collect();
        assert_eq!(healer.choose(&remedies), actions, "{history:?} {issues:?}");
    }
}

#[test]
fn every_issue_has_its_remedy() {
    let test = TestBrain::new();
    test.brain.shared_config().set_max_bytes(1.0);
    let db = test.db();
    db.batch(
        "INSERT INTO brain_checkpoints (label, snapshot_path) VALUES ('lost', '/tmp/knox-fixture/lost.json');
         CREATE TABLE filler (text TEXT);
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 4000) INSERT INTO filler SELECT hex(randomblob(500)) FROM n;
         DROP TABLE filler;",
    )
    .unwrap();
    let health = maintenance::health(&db, None, &none()).unwrap();
    let expected = [(Healing::CompressCold, 8), (Healing::Vacuum, 7), (Healing::Vacuum, 10), (Healing::PruneMissingCheckpoints, 9)];
    assert_eq!((health.remedies.as_slice(), health.issues.len(), health.status), (expected.as_slice(), 3, "critical"));
    drop(db);
    let outcomes = Healer::default().heal(&test.brain, &none()).unwrap();
    assert_eq!(outcomes.iter().map(|outcome| outcome.action.as_str()).collect::<Vec<_>>(), ["vacuum", "prune_missing_checkpoints", "compress_cold"]);
    assert!(outcomes[0].impact > 0.9, "the pages are free again: {}", outcomes[0].impact);
}

#[test]
fn what_is_the_users_own_does_not_expire_here() {
    let recorded = Recorded::load();
    let test = recorded.damaged();
    let db = test.db();
    // An insight that the user pinned, distilled from a fact whose time is over.
    db.batch(
        "INSERT INTO brain_semantic (id, category, title, content, summary_of, src) VALUES (20, 'insight', 'Insight', 'The coupon is seasonal.', '[{\"type\":\"semantic\",\"id\":11}]', 'assistant');
         UPDATE brain_semantic SET parent_id = 20 WHERE id = 11;",
    )
    .unwrap();
    organization::pin(&db, &[20]).unwrap();
    drop(db);
    let outcome = Healer::default().run(&test.brain, Healing::PruneExpired, &none()).unwrap();
    assert_eq!(outcome.details, "Tombstoned 1 expired semantic memories; 4 more stay for now or are the user's own");
    let db = test.db();
    let gone = || db.values::<i64>("SELECT id FROM brain_semantic WHERE tombstone_reason = 'ttl' ORDER BY id", []).unwrap();
    assert_eq!(gone(), [4]);
    organization::unpin(&db, &[20]).unwrap();
    drop(db);
    Healer::default().run(&test.brain, Healing::PruneExpired, &none()).unwrap();
    let db = test.db();
    assert_eq!(db.values::<i64>("SELECT id FROM brain_semantic WHERE tombstone_reason = 'ttl' ORDER BY id", []).unwrap(), [4, 11, 20]);
}

#[test]
fn does_one_batch_at_a_time() {
    let test = TestBrain::new();
    {
        let db = test.db();
        session(&db, "s");
        db.batch(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 600)
             INSERT INTO brain_associations (source_type, source_id, target_type, target_id) SELECT 'semantic', i, 'semantic', i + 1 FROM n;
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 600)
             INSERT INTO brain_semantic (title, content, tier, expires_at) SELECT 'Old ' || i, hex(randomblob(150)), 'cold', datetime('now', '-1 day') FROM n;",
        )
        .unwrap();
        db.batch("DELETE FROM brain_associations WHERE id > 600").unwrap();
        db.batch("UPDATE brain_associations SET source_id = source_id + 5000").unwrap();
    }
    let healer = Healer::default();
    for (healing, first, second) in [
        (Healing::PurgeOrphanAssociations, "Purged 500 orphan associations", "Purged 100 orphan associations"),
        (Healing::CompressCold, "Compressed 500 cold-tier memories", "Compressed 100 cold-tier memories"),
    ] {
        for expected in [first, second] {
            assert_eq!(healer.run(&test.brain, healing, &none()).unwrap().details, expected);
        }
    }
    let expired = healer.run(&test.brain, Healing::PruneExpired, &none()).unwrap().details;
    assert_eq!(expired, "Tombstoned 500 expired semantic memories; 100 more stay for now or are the user's own");
}

/// The cases of `memory-invariants`.
#[test]
fn healing_mends_the_tree_and_the_index() {
    let test = TestBrain::new();
    let id = {
        let db = test.db();
        db.batch("INSERT INTO brain_summary_tree (kind, leaf_type, leaf_id, text) VALUES ('leaf', 'semantic', '99999', 'gone')").unwrap();
        fact(&db, "Reachable", "The gateway keeps its port.")
    };
    let healed = Healer::default().run(&test.brain, Healing::CheckInvariants, &none()).unwrap();
    assert!(healed.success && healed.details.contains("Losslessness: met"), "{}", healed.details);
    assert!(test.brain.check_invariants(false).unwrap().losslessness.met);

    let db = test.db();
    db.run("UPDATE brain_semantic SET title = '', content = '', keywords = '' WHERE id = ?", [id]).unwrap();
    db.batch("INSERT INTO brain_semantic_fts (brain_semantic_fts) VALUES ('delete-all')").unwrap();
    drop(db);
    let before = test.brain.check_invariants(false).unwrap().reachability;
    assert!(!before.met && before.missing_ids.iter().any(|gap| gap.id == id));
    let healed = Healer::default().run(&test.brain, Healing::CheckInvariants, &none()).unwrap();
    assert!(healed.success && healed.details.contains("; FTS rebuilt"), "{}", healed.details);
    let after = test.brain.check_invariants(false).unwrap().reachability;
    assert!(after.met && after.via_fts >= 1);
}

#[test]
fn a_healing_that_fails_says_why() {
    let test = TestBrain::new();
    test.db().batch("DROP TABLE brain_associations").unwrap();
    let failed = apply_only(&test, Healing::PurgeOrphanAssociations);
    assert!(failed.contains("no such table: brain_associations"), "{failed}");
    assert_eq!(Healing::parse("reindex"), None);
}

fn apply_only(test: &TestBrain, healing: Healing) -> String {
    format!("{:#}", super::healing::apply(&test.brain, healing).unwrap_err())
}

#[test]
fn five_tiers_like_2x() {
    let recorded = Recorded::load();
    let test = recorded.damaged();
    let db = test.db();
    let done = tiers::consolidate(&db, &none()).unwrap();
    let counts = |done: tiers::Consolidated| json!({ "promoted": done.tiers.promoted, "demoted": done.tiers.demoted, "pruned": 0, "compressed": done.pointed });
    assert_eq!(counts(done), recorded.tiers["result"]);
    let mut after = recorded.after(&recorded.tiers["after"]);
    // 2.x left the leaves of deleted memories to the next look at the health.
    after["tree"].as_array_mut().unwrap().retain(|leaf| leaf["text"] != "gone");
    assert_same(&recorded.state(&db), &after, "after");
    assert_eq!(counts(tiers::consolidate(&db, &none()).unwrap()), recorded.tiers["again"]);
}

/// `memory-summary-pointers`: a frozen turn gets a pointer and keeps its text.
#[test]
fn a_frozen_turn_keeps_its_text() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s");
    let text = "The importer of the old warehouse reads fixed columns. ".repeat(8);
    let id = turn(&db, "s", "user", &text);
    db.batch("UPDATE brain_episodic SET created_at = datetime('now', '-400 days'), stability = 1, i0 = 0.2; UPDATE brain_sessions SET updated_at = datetime('now', '-2 hours');").unwrap();
    let done = tiers::consolidate(&db, &none()).unwrap();
    assert_eq!((done.tiers.frozen, done.pointed), (1, 1));
    let stored: Option<String> = db.value("SELECT content FROM brain_episodic WHERE id = ?", [id]).unwrap();
    assert!(stored.is_some_and(|stored| stored == text && !stored.starts_with(compression::PREFIX)));
    assert_eq!(db.values::<String>("SELECT leaf_id FROM brain_summary_tree WHERE kind = 'leaf'", []).unwrap(), [id.to_string()]);
    fts::rebuild(&db).unwrap();
}

#[test]
fn scores_like_2x() {
    let recorded: Value = fixture("upkeep/metrics.json");
    let test = TestBrain::new();
    let of = |summary: &Value, size: &Value, fragmentation: &Value| {
        let mut health = maintenance::health(&test.db(), None, &none()).unwrap();
        (health.db_size_bytes, health.fragmentation_ratio) = (size.as_f64().unwrap() as i64, fragmentation.as_f64().unwrap());
        let number = |key: &str| summary[key].as_f64().unwrap();
        let summary = Summary {
            total_operations: number("total_operations") as usize,
            success_rate: number("success_rate"),
            avg_response_ms: number("avg_response_ms"),
            p95_response_ms: 0.0,
            total_tokens_used: number("total_tokens_used") as u64,
            operations_per_minute: 0.0,
            by_operation: Default::default(),
        };
        json!(score(&summary, &health, safety::max_bytes(&MemoryConfig::default())))
    };
    let close = |actual: Value, expected: &Value| {
        assert_eq!((&actual["grade"], &actual["weights"]), (&expected["grade"], &expected["weights"]));
        crate::testing::assert_close(actual["overall"].as_f64().unwrap(), expected["overall"].as_f64().unwrap(), 1e-12);
        for (part, value) in expected["dimensions"].as_object().unwrap() {
            crate::testing::assert_close(actual["dimensions"][part].as_f64().unwrap(), value.as_f64().unwrap(), 1e-12);
        }
    };
    for case in recorded["cases"].as_array().unwrap() {
        for score in case["scores"].as_array().unwrap() {
            close(of(&case["summary"], &score["health"]["db_size_bytes"], &score["health"]["fragmentation_ratio"]), &score["score"]);
        }
    }
    for curve in recorded["curves"].as_array().unwrap() {
        let summary = json!({ "total_operations": 1, "success_rate": 1, "avg_response_ms": curve["ms"], "total_tokens_used": curve["tokens"] });
        close(of(&summary, &json!(1), &json!(0)), &curve["score"]);
    }
}

#[test]
fn counts_the_sleeps_like_2x() {
    let recorded: Value = fixture("upkeep/metrics.json");
    let (runs, expected) = (recorded["consolidations"]["runs"].as_array().unwrap(), &recorded["consolidations"]["history"]);
    let start = knox_util::js::parse_date("2026-12-01T06:00:00.000Z").unwrap();
    let history = History::default();
    let mut reports = Vec::new();
    for (i, run) in runs.iter().enumerate() {
        let now = start + i as i64 * 3_600_000;
        clock::set_for_test(Some(now));
        let count = |key: &str| run[key].as_u64().unwrap() as usize;
        let mut cycle = Cycle { promoted: count("promoted"), demoted: count("demoted"), distilled: count("distilled"), ..Cycle::default() };
        (cycle.replayed, cycle.compressed) = (count("replayed"), count("compressed"));
        cycle.sub_phases = SubPhases {
            nrem_replay: i,
            nrem_decay_demoted: cycle.demoted,
            nrem_decay_pruned: 0,
            nrem_compress: cycle.compressed,
            rem_distill: cycle.distilled,
            graph_strengthen: 1,
            promote: cycle.promoted,
            refit: 0,
        };
        history.record(&cycle, Duration::from_millis(run["duration_ms"].as_u64().unwrap()));
        if i == 0 || i + 1 == runs.len() {
            reports.push(history.report(6.0, Some(now)));
        }
    }
    same_json(&reports[0], &expected[1], "after one");
    same_json(&reports[1], &expected[2], "after all");

    // A window that opened after the last sleep; 2.x counted from its own start then.
    let day = 86_400_000;
    clock::set_for_test(Some(start));
    let report = History::default().report(24.0, Some(start - day / 2));
    assert_eq!((report.total_runs, report.last_run_at.as_deref()), (0, Some("2026-11-30T18:00:00.000Z")));
    assert_eq!(report.next_scheduled_at.as_deref(), Some("2026-12-01T18:00:00.000Z"));
    assert_eq!(History::default().report(24.0, Some(start - 9 * day)).next_scheduled_at.as_deref(), Some("2026-12-01T06:00:00.000Z"), "overdue");
    let off = History::default().report(0.0, None);
    assert!(!off.scheduler_active && off.next_scheduled_at.is_none() && off.last_run_at.is_none());
    clock::set_for_test(None);
}

#[tokio::test]
async fn the_memory_page_and_sleep_use_one_upkeep() {
    let test = TestBrain::new();
    fact(&test.db(), "Port", "The gateway port is 4711.");
    let brain = Arc::new(Brain::new(test.brain.path().to_owned()));
    let upkeep = Upkeep::new(brain.clone());
    let (health, score) = upkeep.health(&none()).unwrap();
    assert_eq!((health.status, score.grade.as_deref()), ("healthy", Some("A")));
    assert!(upkeep.optimize().unwrap().ends_with("Integrity check: ok"));
    assert!(upkeep.heal_with(Healing::RepairCounts, &none()).unwrap().success);
    assert_eq!(upkeep.heal(&none()).unwrap().len(), 2);

    upkeep.before_consolidation().unwrap();
    upkeep.consolidated(&Cycle { promoted: 2, ..Cycle::default() }, Duration::from_millis(30));
    let labels: Vec<String> = brain.db().unwrap().values("SELECT label FROM brain_checkpoints", []).unwrap();
    assert!(labels.len() == 1 && labels[0].starts_with("auto:critical:consolidate:"), "{labels:?}");
    let history = upkeep.consolidations().unwrap();
    assert_eq!((history.total_runs, history.total_promoted, history.scheduler_active), (1, 2, true));

    upkeep.store_metrics(900.0, 80.0).unwrap();
    let trend = upkeep.metrics_trend(24.0).unwrap();
    assert_eq!((trend.snapshots.len(), trend.snapshots[0].memory_count, trend.snapshots[0].c_addr), (1, 1, Some(900.0)));
    let operations: Vec<String> = upkeep.metrics.summary().by_operation.into_keys().collect();
    assert_eq!(operations, ["optimize", "heal:repair_counts", "consolidate"]);
    assert!(semantic::get(&brain.db().unwrap(), 1).unwrap().is_some());
}
