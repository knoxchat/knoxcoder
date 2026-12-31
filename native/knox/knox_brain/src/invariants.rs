// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What has to hold after every cycle of the brain (MEM-32, MEM-54, MEM-73).
//!
//! - Budget: |C(q)| + W_out ≤ W for every prompt. Over it the memory is left out and an entry goes into the audit log.
//! - Reachability: every memory that is not erased is in the index (live or frozen), has text for ripgrep, is in the graph or
//!   in the summary tree. A Frozen one still is (MEM-75).
//! - Losslessness: every leaf of the summary tree is a row or its tombstone.
//! - Freshness: a memory written in one turn is found in the next. Row, index and sketches are written at once; only the text
//!   of summaries and the refits may lag.
//! - Erasure: a forgotten memory is a row without content, in no index, graph, summary or snapshot.
//!
//! Sleep and the heal action run the checks of the store; the budget is noted with each prompt.

use crate::store::{Db, audit, fts, snapshots, tree};
use crate::types::MemoryKind;
use aho_corasick::AhoCorasick;
use anyhow::Result;
use knox_util::clock;
use serde::Serialize;
use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;

/// How many of the newest rows the freshness check looks at.
const FRESHNESS_PROBES: i64 = 50;
/// How many gaps a report names.
const REPORTED: usize = 50;
const KINDS: [MemoryKind; 2] = [MemoryKind::Semantic, MemoryKind::Episodic];

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Budget {
    pub met: bool,
    pub checked: bool,
    pub c_use: i64,
    pub w: i64,
    pub w_out: i64,
    pub at: i64,
}

impl Budget {
    /// |C(q)| + W_out ≤ W (MEM-70). Without a window only a prompt without memory is safe.
    pub fn of(c_use: f64, w: f64, w_out: f64) -> Self {
        let whole = |tokens: f64| if tokens.is_finite() { tokens.floor().max(0.0) as i64 } else { 0 };
        let (c_use, w, w_out) = (whole(c_use), whole(w), whole(w_out));
        Self { met: c_use + w_out <= w, checked: true, c_use, w, w_out, at: clock::now_ms() }
    }

    /// Writes a budget that was not met into the audit log.
    pub fn audit(&self, db: &Db, session_id: Option<&str>) {
        let details = serde_json::json!({ "c_use": self.c_use, "w": self.w, "w_out": self.w_out, "met": self.met });
        audit::record(db, "invariant:budget", "pipeline", session_id.unwrap_or_default(), &details);
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Gap {
    #[serde(rename = "type")]
    pub kind: MemoryKind,
    pub id: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Reachability {
    pub met: bool,
    pub checked: bool,
    pub live: usize,
    pub missing: usize,
    pub missing_fts: usize,
    pub via_fts: usize,
    pub via_ripgrep: usize,
    pub via_graph: usize,
    pub via_tree: usize,
    pub missing_ids: Vec<Gap>,
    pub at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DanglingLeaf {
    pub tree_id: i64,
    pub leaf_type: Option<String>,
    pub leaf_id: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Losslessness {
    pub met: bool,
    pub checked: bool,
    pub leaves: usize,
    pub dangling: usize,
    pub dangling_ids: Vec<DanglingLeaf>,
    pub at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct StaleRow {
    /// `semantic`, `episodic` or `tree_sketch`.
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub id: i64,
    /// `not_in_fts`, `missing` or `term_absent`.
    pub reason: &'static str,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Freshness {
    pub met: bool,
    pub checked: bool,
    pub probed: usize,
    pub not_in_fts: usize,
    pub sketches_probed: usize,
    pub stale_sketches: usize,
    pub stale_ids: Vec<StaleRow>,
    pub at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Leak {
    /// `semantic`, `episodic`, `tree`, `snapshot` or `association`.
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub id: i64,
    /// `content`, `fts`, `tree_text`, `snapshot`, `association` or `tags`.
    pub reason: &'static str,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Erasure {
    pub met: bool,
    pub checked: bool,
    pub tombstoned: usize,
    pub leaks: usize,
    pub leak_ids: Vec<Leak>,
    pub at: i64,
}

/// The checks of the store.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct StoreReport {
    pub reachability: Reachability,
    pub losslessness: Losslessness,
    pub freshness: Freshness,
    pub erasure: Erasure,
    pub met: bool,
    pub at: i64,
}

/// The last result of each check. What was not checked yet is met.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Cycle {
    pub budget: Budget,
    pub reachability: Reachability,
    pub losslessness: Losslessness,
    pub freshness: Freshness,
    pub erasure: Erasure,
}

impl Default for Cycle {
    fn default() -> Self {
        Self {
            budget: Budget { met: true, ..Budget::default() },
            reachability: Reachability { met: true, ..Reachability::default() },
            losslessness: Losslessness { met: true, ..Losslessness::default() },
            freshness: Freshness { met: true, ..Freshness::default() },
            erasure: Erasure { met: true, ..Erasure::default() },
        }
    }
}

impl Cycle {
    pub fn is_met(&self) -> bool {
        self.budget.met && self.reachability.met && self.losslessness.met && self.freshness.met && self.erasure.met
    }

    pub fn note(&mut self, report: &StoreReport) {
        self.reachability = report.reachability.clone();
        self.losslessness = report.losslessness.clone();
        self.freshness = report.freshness.clone();
        self.erasure = report.erasure.clone();
    }
}

/// Runs the four checks of the store. With `audited`, each leaves an entry in the audit log.
pub fn check_store(db: &Db, audited: bool) -> Result<StoreReport> {
    let (reachability, losslessness) = (check_reachability(db)?, check_losslessness(db)?);
    let (freshness, erasure) = (check_freshness(db)?, check_erasure(db)?);
    if audited {
        log(db, "invariant:reachability", &reachability)?;
        log(db, "invariant:losslessness", &losslessness)?;
        log(db, "invariant:freshness", &freshness)?;
        log(db, "invariant:erasure", &erasure)?;
    }
    let met = reachability.met && losslessness.met && freshness.met && erasure.met;
    Ok(StoreReport { reachability, losslessness, freshness, erasure, met, at: clock::now_ms() })
}

fn log(db: &Db, action: &str, result: &impl Serialize) -> Result<()> {
    let mut details = serde_json::to_value(result)?;
    if let Value::Object(details) = &mut details {
        details.shift_remove("checked");
        details.shift_remove("at");
    }
    audit::record(db, action, "pipeline", "", &details);
    Ok(())
}

pub fn check_reachability(db: &Db) -> Result<Reachability> {
    let names: Vec<String> = db.values("SELECT DISTINCT TRIM(name) FROM brain_entities WHERE LENGTH(TRIM(name)) >= 2", [])?;
    let names = AhoCorasick::new(names.iter().map(|name| name.to_lowercase()))?;
    let mut result = Reachability { checked: true, at: clock::now_ms(), ..Reachability::default() };
    for kind in KINDS {
        let text = if kind == MemoryKind::Semantic { "title || char(10) || content || char(10) || COALESCE(keywords, '')" } else { "content" };
        let sql = format!(
            "SELECT id, COALESCE({text}, ''), {},
                    id IN (SELECT CAST(leaf_id AS INTEGER) FROM brain_summary_tree WHERE kind = 'leaf' AND leaf_type = ?1),
                    id IN (SELECT source_id FROM brain_associations WHERE source_type = ?1 UNION SELECT target_id FROM brain_associations WHERE target_type = ?1)
               FROM {} WHERE tombstoned_at IS NULL ORDER BY id",
            fts::is_indexed_sql(db, kind)?,
            kind.table()
        );
        db.each(&sql, [kind], |(id, text, indexed, in_tree, linked): (i64, String, bool, bool, bool)| {
            let has_text = !text.trim().is_empty();
            let in_graph = linked || (has_text && names.is_match(&text.to_lowercase()));
            result.live += 1;
            result.via_fts += usize::from(indexed);
            result.missing_fts += usize::from(!indexed);
            result.via_ripgrep += usize::from(has_text);
            result.via_graph += usize::from(in_graph);
            result.via_tree += usize::from(in_tree);
            if !(indexed || has_text || in_graph || in_tree) {
                result.missing += 1;
                if result.missing_ids.len() < REPORTED {
                    result.missing_ids.push(Gap { kind, id });
                }
            }
        })?;
    }
    result.met = result.missing == 0;
    Ok(result)
}

pub fn check_losslessness(db: &Db) -> Result<Losslessness> {
    let dangling: Vec<(i64, Option<String>, Option<String>)> = db.rows(
        "SELECT id, leaf_type, CAST(leaf_id AS TEXT) FROM brain_summary_tree t WHERE kind = 'leaf'
            AND NOT (COALESCE(leaf_type, '') = 'semantic' AND EXISTS (SELECT 1 FROM brain_semantic WHERE id = CAST(t.leaf_id AS INTEGER)))
            AND NOT (COALESCE(leaf_type, '') = 'episodic' AND EXISTS (SELECT 1 FROM brain_episodic WHERE id = CAST(t.leaf_id AS INTEGER)))",
        [],
    )?;
    Ok(Losslessness {
        met: dangling.is_empty(),
        checked: true,
        leaves: db.count("SELECT COUNT(*) FROM brain_summary_tree WHERE kind = 'leaf'", [])? as usize,
        dangling: dangling.len(),
        dangling_ids: dangling.into_iter().take(REPORTED).map(|(tree_id, leaf_type, leaf_id)| DanglingLeaf { tree_id, leaf_type, leaf_id }).collect(),
        at: clock::now_ms(),
    })
}

pub fn check_freshness(db: &Db) -> Result<Freshness> {
    let mut result = Freshness { checked: true, at: clock::now_ms(), ..Freshness::default() };
    let mut stale = Vec::new();
    for kind in KINDS {
        let newest = format!("SELECT id FROM {} WHERE tombstoned_at IS NULL ORDER BY id DESC LIMIT ?", kind.table());
        let rows: Vec<(i64, bool)> = db.rows(&format!("SELECT id, {} FROM ({newest})", fts::is_indexed_sql(db, kind)?), [FRESHNESS_PROBES])?;
        result.probed += rows.len();
        stale.extend(rows.into_iter().filter(|(_, indexed)| !indexed).map(|(id, _)| StaleRow { kind: kind.as_str(), id, reason: "not_in_fts" }));
    }
    result.not_in_fts = stale.len();
    let (probed, sketches) = tree::stale_sketches(db, FRESHNESS_PROBES)?;
    result.sketches_probed = probed;
    result.stale_sketches = sketches.len();
    stale.extend(sketches.into_iter().map(|sketch| StaleRow { kind: "tree_sketch", id: sketch.leaf_tree_id, reason: sketch.reason }));
    result.met = stale.is_empty();
    stale.truncate(REPORTED);
    result.stale_ids = stale;
    Ok(result)
}

pub fn check_erasure(db: &Db) -> Result<Erasure> {
    let mut leaks = Vec::new();
    let mut find = |kind: &'static str, reason: &'static str, sql: &str| -> Result<()> {
        leaks.extend(db.values::<i64>(sql, [])?.into_iter().map(|id| Leak { kind, id, reason }));
        Ok(())
    };
    let erased = |kind: MemoryKind| format!("SELECT id FROM {} WHERE tombstoned_at IS NOT NULL", kind.table());
    for kind in KINDS {
        let (table, erased) = (kind.table(), erased(kind));
        let texts: &[&str] = if kind == MemoryKind::Semantic { &["title", "content", "keywords"] } else { &["content"] };
        let has_text = texts.iter().map(|text| format!("TRIM(COALESCE({text}, '')) != ''")).collect::<Vec<_>>().join(" OR ");
        find(kind.as_str(), "content", &format!("SELECT id FROM {table} WHERE tombstoned_at IS NOT NULL AND ({has_text})"))?;
        find(kind.as_str(), "fts", &format!("SELECT rowid FROM {} WHERE rowid IN ({erased})", fts::frozen_table(kind)))?;
        find(
            "tree",
            "tree_text",
            &format!(
                "SELECT id FROM brain_summary_tree WHERE kind = 'leaf' AND leaf_type = '{kind}' AND CAST(leaf_id AS INTEGER) IN ({erased})
                    AND TRIM(COALESCE(text, '')) != ''"
            ),
        )?;
        find(kind.as_str(), "tags", &format!("SELECT DISTINCT memory_id FROM brain_tags WHERE memory_type = '{kind}' AND memory_id IN ({erased})"))?;
        for end in ["source", "target"] {
            let sql = format!("SELECT {end}_id FROM brain_associations WHERE {end}_type = '{kind}' AND {end}_id IN ({erased})");
            find("association", "association", &sql)?;
        }
    }
    let gone = |kind: MemoryKind| -> Result<HashSet<i64>> { Ok(db.values(&erased(kind), [])?.into_iter().collect()) };
    let (semantic, episodic) = (gone(MemoryKind::Semantic)?, gone(MemoryKind::Episodic)?);
    if !(semantic.is_empty() && episodic.is_empty()) {
        for path in db.values::<String>("SELECT snapshot_path FROM brain_checkpoints WHERE snapshot_path != ''", [])? {
            // A file that is gone or cannot be read is a matter of health, not a leak.
            let Ok(snapshot) = snapshots::read(Path::new(&path)) else { continue };
            leaks.extend(leaks_of_snapshot(&snapshot, &semantic, &episodic).into_iter().map(|id| Leak { kind: "snapshot", id, reason: "snapshot" }));
        }
    }
    let found = leaks.len();
    leaks.truncate(REPORTED);
    Ok(Erasure { met: found == 0, checked: true, tombstoned: semantic.len() + episodic.len(), leaks: found, leak_ids: leaks, at: clock::now_ms() })
}

fn leaks_of_snapshot(snapshot: &snapshots::Snapshot, semantic: &HashSet<i64>, episodic: &HashSet<i64>) -> Vec<i64> {
    let has_text = |row: &Value, key: &str| row.get(key).and_then(Value::as_str).is_some_and(|text| !text.trim().is_empty());
    let id_of = |row: &Value, key: &str| row.get(key).and_then(|id| id.as_i64().or_else(|| id.as_str()?.trim().parse().ok()));
    let facts = snapshots::rows(snapshot, "semantic").iter().filter(|fact| ["title", "content", "keywords"].iter().any(|key| has_text(fact, key)));
    let facts = facts.filter_map(|fact| id_of(fact, "id")).filter(|id| semantic.contains(id));
    let leaves = snapshots::rows(snapshot, "summary_tree").iter().filter(|node| has_text(node, "text"));
    let leaves = leaves.filter_map(|node| {
        let erased = match node.get("leaf_type").and_then(Value::as_str) {
            Some("semantic") => semantic,
            Some("episodic") => episodic,
            _ => return None,
        };
        id_of(node, "leaf_id").filter(|id| erased.contains(id))
    });
    facts.chain(leaves).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::erasure::{Erase, FORGET, erase};
    use crate::store::{learning, maintenance};
    use crate::testing::{TestBrain, audited, fact, session, turn};
    use crate::types::AssociateInput;

    /// A row that says nothing, and no index for it.
    fn unreachable(db: &Db) -> i64 {
        let id = db.insert("INSERT INTO brain_semantic (title, content) VALUES ('', '')", []).unwrap();
        db.batch("DROP TABLE IF EXISTS brain_semantic_fts").unwrap();
        id
    }

    fn leaf(db: &Db, id: i64, text: &str) {
        db.run("INSERT INTO brain_summary_tree (kind, leaf_type, leaf_id, text) VALUES ('leaf', 'semantic', ?, ?)", (id.to_string(), text)).unwrap();
    }

    #[test]
    fn a_prompt_holds_the_memory_and_the_answer() {
        for (used, w, w_out, met) in [
            (0.0, 0.0, 0.0, true),
            (10.0, 100.0, 0.0, true),
            (100.0, 100.0, 0.0, true),
            (101.0, 100.0, 0.0, false),
            (1.0, 0.0, 0.0, false),
            (80.0, 100.0, 20.0, true),
            (81.0, 100.0, 20.0, false),
            (1.0, f64::NAN, 0.0, false),
        ] {
            assert_eq!(Budget::of(used, w, w_out).met, met, "{used} + {w_out} of {w}");
        }
    }

    #[test]
    fn a_budget_that_is_not_met_is_noted() {
        let test = TestBrain::new();
        assert!(test.brain.note_budget(Budget::of(10.0, 100.0, 0.0), Some("s")).unwrap());
        assert!(test.brain.cycle().is_met() && audited(&test.db(), "invariant:budget").is_empty());
        assert!(!test.brain.note_budget(Budget::of(10.0, 5.0, 1.0), Some("s")).unwrap());
        assert!(!test.brain.cycle().is_met());
        assert_eq!(audited(&test.db(), "invariant:budget"), [serde_json::json!({ "c_use": 10, "w": 5, "w_out": 1, "met": false })]);
    }

    #[test]
    fn every_live_row_is_reached_somehow() {
        let test = TestBrain::new();
        let db = test.db();
        session(&db, "s");
        turn(&db, "s", "user", "hello");
        let named = fact(&db, "Reachable fact", "AuthService is in the index and in the text.");
        db.run("INSERT INTO brain_entities (name) VALUES ('authservice'), ('x')", []).unwrap();
        let report = check_reachability(&db).unwrap();
        assert!(report.met && report.checked);
        assert_eq!((report.live, report.missing, report.via_fts, report.via_ripgrep, report.via_graph), (2, 0, 2, 2, 1));

        let lost = unreachable(&db);
        let report = check_reachability(&db).unwrap();
        assert!(!report.met && report.missing_fts == 2);
        assert_eq!(report.missing_ids, [Gap { kind: MemoryKind::Semantic, id: lost }]);
        leaf(&db, lost, "pointer");
        assert!(check_reachability(&db).unwrap().met);
        db.run("DELETE FROM brain_summary_tree", []).unwrap();
        let link = AssociateInput {
            source_type: MemoryKind::Semantic,
            source_id: lost,
            target_type: MemoryKind::Semantic,
            target_id: named,
            relationship: Default::default(),
            strength: None,
        };
        learning::associate(&db, &link).unwrap();
        assert!(check_reachability(&db).unwrap().met);
        db.run("DELETE FROM brain_associations", []).unwrap();
        // Made again, the index has every row.
        fts::rebuild(&db).unwrap();
        assert!(check_reachability(&db).unwrap().met);
    }

    #[test]
    fn a_leaf_has_a_row_or_a_tombstone() {
        let test = TestBrain::new();
        let db = test.db();
        let id = fact(&db, "Original leaf", "original text stays");
        leaf(&db, id, "original text stays");
        assert_eq!(check_losslessness(&db).unwrap(), Losslessness { met: true, checked: true, leaves: 1, at: clock::now_ms(), ..Losslessness::default() });
        erase(&db, MemoryKind::Semantic, &[id], &Erase::new(FORGET, "forget")).unwrap();
        assert!(check_losslessness(&db).unwrap().met);
        // A forgotten row need not be reached.
        assert_eq!(check_reachability(&db).unwrap().live, 0);
        leaf(&db, 999_999, "ghost");
        let report = check_losslessness(&db).unwrap();
        assert!(!report.met && report.dangling == 1);
        assert_eq!(report.dangling_ids[0].leaf_id.as_deref(), Some("999999"));
        // Health mends it, so it is no issue there.
        let health = maintenance::health(&db, None, &HashSet::new()).unwrap();
        assert!(!health.issues.iter().any(|issue| issue.contains("Losslessness")), "{:?}", health.issues);
        assert!(check_losslessness(&db).unwrap().met);
    }

    #[test]
    fn a_new_memory_is_in_the_index_and_in_its_sketches() {
        let test = TestBrain::new();
        let db = test.db();
        fact(&db, "Fresh", "Written one turn ago");
        assert!(check_freshness(&db).unwrap().met);
        for id in 1..=2 {
            leaf(&db, id, "sync leaf");
        }
        db.run("UPDATE brain_summary_tree SET sketch_terms = ?", [r#"["sync","leaf"]"#]).unwrap();
        db.run("INSERT INTO brain_summary_tree (kind, text) VALUES ('node', 'n')", []).unwrap();
        db.run("UPDATE brain_summary_tree SET parent_id = 3 WHERE kind = 'leaf'", []).unwrap();
        let report = check_freshness(&db).unwrap();
        assert!(!report.met && report.sketches_probed == 2 && report.stale_sketches == 2);
        assert_eq!((report.stale_ids[0].kind, report.stale_ids[0].reason), ("tree_sketch", "missing"));
        tree::rebuild_sketches(&db, 3).unwrap();
        assert!(check_freshness(&db).unwrap().met);
        // A sketch without a term of a leaf below it would hide the leaf.
        db.run("UPDATE brain_summary_tree SET sketch_terms = ? WHERE id = 1", [r#"["unheard"]"#]).unwrap();
        assert_eq!(check_freshness(&db).unwrap().stale_ids[0].reason, "term_absent");
    }

    #[test]
    fn leaks_of_a_forgotten_memory_are_found() {
        let test = TestBrain::new();
        let db = test.db();
        let id = fact(&db, "Secret", "secretword");
        leaf(&db, id, "secretword");
        snapshots::create(&db, "before", None, true).unwrap();
        assert!(check_erasure(&db).unwrap().met);
        // As a version before MEM-73 forgot it.
        db.batch(
            "UPDATE brain_semantic SET tombstoned_at = datetime('now'); INSERT INTO brain_tags (memory_type, memory_id, tag) VALUES ('semantic', 1, 'x');",
        )
        .unwrap();
        let report = check_erasure(&db).unwrap();
        let reasons: Vec<_> = report.leak_ids.iter().map(|leak| (leak.kind, leak.reason)).collect();
        assert_eq!(reasons, [("semantic", "content"), ("tree", "tree_text"), ("semantic", "tags"), ("snapshot", "snapshot"), ("snapshot", "snapshot")]);
        assert!(!report.met && report.leaks == 5 && report.tombstoned == 1);
    }

    #[test]
    fn a_check_is_kept_and_audited() {
        let test = TestBrain::new();
        fact(&test.db(), "Sleep invariant fact", "reachable after sleep");
        assert!(test.brain.check_invariants(false).unwrap().met);
        assert_eq!(test.db().count("SELECT COUNT(*) FROM brain_audit_log WHERE action LIKE 'invariant:%'", []).unwrap(), 0);
        leaf(&test.db(), 777_777, "ghost");
        assert!(!test.brain.check_invariants(true).unwrap().met);
        let cycle = test.brain.cycle();
        assert!(!cycle.is_met() && cycle.reachability.met && !cycle.losslessness.met && cycle.erasure.checked);
        let entry = &audited(&test.db(), "invariant:losslessness")[0];
        assert_eq!((&entry["dangling"], entry.get("at")), (&serde_json::json!(1), None));
    }
}
