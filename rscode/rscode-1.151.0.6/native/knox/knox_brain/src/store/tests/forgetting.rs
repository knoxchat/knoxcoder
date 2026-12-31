// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Forgetting, archiving and what follows from it (`memory-erasure.test.ts`, `memory-forget-tombstone.test.ts`,
//! `memory-archive-tombstone.test.ts`, `memory-derivation.test.ts`). The cases of sleep are with sleep.

use crate::provenance::MemorySrc::{self, Assistant, External, User};
use crate::store::erasure::{Erase, FORGET, PRIVACY_WIPE, TTL, erase, forget_expired};
use crate::store::{Db, archive, batch, fts, graph, learning, organization, reconcile, semantic, sessions, snapshots, tiers};
use crate::testing::{TestBrain, audited, fact, new_fact, session, turn};
use crate::types::{AddEntityInput, AssociateInput, MemoryKind, MemoryRef, MemoryTier, SemanticCategory, SemanticMemory, StoreInput};
use crate::{invariants, store::safety};
use serde_json::json;
use std::path::Path;

fn row(db: &Db, id: i64) -> SemanticMemory {
    semantic::get(db, id).unwrap().unwrap()
}

fn found(db: &Db, words: &str, id: i64) -> bool {
    semantic::search(db, words, None, 20).unwrap().iter().any(|fact| fact.id == id)
}

fn in_index(db: &Db, table: &str, word: &str) -> bool {
    db.exists(&format!("SELECT 1 FROM {table} WHERE {table} MATCH ?"), [word]).unwrap()
}

fn forget(db: &Db, kind: MemoryKind, id: i64) {
    assert_eq!(erase(db, kind, &[id], &Erase::new(FORGET, "forget")).unwrap(), 1);
}

#[test]
fn an_archived_fact_keeps_its_text() {
    let test = TestBrain::new();
    let db = test.db();
    let id = fact(&db, "Archive this fact", "Keep the zephyrarchive text after archive.");
    assert_eq!(archive::archive(&db, MemoryKind::Semantic, &[id], "user").unwrap(), 1);
    let archived = row(&db, id);
    assert!(archived.content.contains("zephyrarchive") && archived.tombstoned_at.is_none() && archived.tier == MemoryTier::Frozen);
    assert!(!found(&db, "zephyrarchive", id) && in_index(&db, "brain_semantic_fts_frozen", "zephyrarchive"));
    assert_eq!(audited(&db, "archive"), [json!({ "reason": "archive", "via": "user", "previous_tier": "hot" })]);
    // Out of the search, but still reachable.
    let report = invariants::check_reachability(&db).unwrap();
    assert!(report.met && report.via_fts == 1);
    assert!(archive::restore(&db, MemoryKind::Semantic, id, None).unwrap());
    assert!(row(&db, id).tier != MemoryTier::Frozen && found(&db, "zephyrarchive", id));
}

#[test]
fn a_forgotten_fact_is_gone_from_everywhere() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s");
    let word = "knoxerasureleaf";
    let kept = fact(&db, "Keep companion", "companion fact stays live after the other is erased");
    let id = fact(&db, "Erase ZephyrAuthService", &format!("The {word} document names ZephyrAuthService only here."));
    let link = AssociateInput {
        source_type: MemoryKind::Semantic,
        source_id: id,
        target_type: MemoryKind::Semantic,
        target_id: kept,
        relationship: Default::default(),
        strength: Some(0.8),
    };
    learning::associate(&db, &link).unwrap();
    graph::add_entity(&db, &AddEntityInput { name: "ZephyrAuthService".into(), ..AddEntityInput::default() }).unwrap();
    db.run(
        "INSERT INTO brain_summary_tree (kind, leaf_type, leaf_id, text, sketch_terms) VALUES ('leaf', 'semantic', ?, ?, ?)",
        (id.to_string(), word, json!([word]).to_string()),
    )
    .unwrap();
    let saved = [false, true].map(|compress| snapshots::create(&db, "complete", None, compress).unwrap());
    let forgotten_later = snapshots::create(&db, "gone", None, false).unwrap();
    std::fs::remove_file(&forgotten_later.snapshot_path).unwrap();
    assert!(invariants::check_erasure(&db).unwrap().met);

    forget(&db, MemoryKind::Semantic, id);

    let gone = row(&db, id);
    assert_eq!((gone.title.as_str(), gone.content.as_str(), gone.keywords.as_str()), ("", "", ""));
    assert_eq!((gone.tombstone_reason.as_deref(), gone.tier), (Some(FORGET), MemoryTier::Frozen));
    assert!(!found(&db, word, id));
    for index in ["brain_semantic_fts", "brain_semantic_fts_frozen"] {
        assert!(!in_index(&db, index, word), "{index}");
    }
    assert!(!db.exists("SELECT 1 FROM brain_associations", []).unwrap());
    assert!(!db.exists("SELECT 1 FROM brain_entities WHERE name = 'ZephyrAuthService'", []).unwrap());
    assert_eq!(db.value::<String>("SELECT text FROM brain_summary_tree WHERE kind = 'leaf'", []).unwrap().as_deref(), Some(""));
    for checkpoint in &saved {
        let snapshot = snapshots::read(Path::new(&checkpoint.snapshot_path)).unwrap();
        let facts = snapshots::rows(&snapshot, "semantic");
        assert_eq!((&facts[1]["id"], &facts[1]["content"]), (&json!(id), &json!("")));
        assert!(facts[0]["content"].as_str().unwrap().contains("companion"));
        assert!(!serde_json::to_string(&(facts, snapshots::rows(&snapshot, "summary_tree"))).unwrap().contains(word));
    }
    let report = invariants::check_erasure(&db).unwrap();
    assert!(report.met && report.tombstoned == 1, "{report:?}");
    assert_eq!(audited(&db, "forget").len(), 1);
    assert!(!archive::restore_forgotten(&db, MemoryKind::Semantic, id, None).unwrap());
    assert!(row(&db, kept).tombstoned_at.is_none());
}

/// A damaged snapshot cannot be cleaned, so it is not kept.
#[test]
fn a_snapshot_that_cannot_be_read_goes() {
    let test = TestBrain::new();
    let db = test.db();
    let id = fact(&db, "Secret", "secretword");
    let checkpoint = snapshots::create(&db, "damaged", None, false).unwrap();
    std::fs::write(&checkpoint.snapshot_path, "{ \"semantic\": [ secretword").unwrap();
    forget(&db, MemoryKind::Semantic, id);
    assert!(!Path::new(&checkpoint.snapshot_path).exists());
    assert_eq!(snapshots::get(&db, checkpoint.id).unwrap().unwrap().snapshot_path, "");
}

#[test]
fn a_pinned_fact_is_not_forgotten() {
    let test = TestBrain::new();
    let db = test.db();
    let id = fact(&db, "Pinned stays", "Pinned quartzpin must survive forget and TTL.");
    assert_eq!(organization::pin(&db, &[id, 999]).unwrap(), 1);
    let pinned = row(&db, id);
    assert!(pinned.tier == MemoryTier::Hot && pinned.importance_score >= 0.95 && semantic::is_pinned(&db, id).unwrap());

    let deleted = batch::delete(&db, batch::Target::Semantic, &[id, 999]).unwrap();
    assert_eq!((deleted.deleted, deleted.failed), (0, 2));
    assert_eq!(deleted.errors, [format!("semantic #{id} is pinned"), "semantic #999 not found".into()]);
    db.run("UPDATE brain_semantic SET expires_at = datetime('now', '-1 day')", []).unwrap();
    assert_eq!(forget_expired(&db).unwrap(), 0);
    assert!(row(&db, id).tombstoned_at.is_none());
    assert_eq!(organization::unpin(&db, &[id]).unwrap(), 1);
    assert_eq!(forget_expired(&db).unwrap(), 1);
    assert_eq!(row(&db, id).tombstone_reason.as_deref(), Some(TTL));
}

/// To pin says that it is wanted, so it comes back from the archive and is no mismatch any more.
#[test]
fn a_pin_brings_a_fact_back() {
    let test = TestBrain::new();
    let db = test.db();
    let id = fact(&db, "Archived", "the bandicoot index has 12 shards");
    semantic::mark_mismatch(&db, id, None, 14.0).unwrap();
    archive::archive(&db, MemoryKind::Semantic, &[id], "user").unwrap();
    assert_eq!(organization::pin(&db, &[id]).unwrap(), 1);
    assert!(found(&db, "bandicoot", id) && fts::frozen_ids(&db, MemoryKind::Semantic).unwrap().is_empty());
    let tags: Vec<String> = db.values("SELECT tag FROM brain_tags", []).unwrap();
    assert_eq!((tags, row(&db, id).mismatch_until), (vec!["pinned".to_owned()], None));
    // A forgotten one has nothing left to pin.
    organization::unpin(&db, &[id]).unwrap();
    forget(&db, MemoryKind::Semantic, id);
    assert_eq!(organization::pin(&db, &[id]).unwrap(), 0);
    assert!(!semantic::is_pinned(&db, id).unwrap());
}

#[test]
fn a_wipe_takes_pinned_facts_too() {
    let test = TestBrain::new();
    let id = fact(&test.db(), "Wipe me", "Privacy must leave a tombstone in the copy.");
    organization::pin(&test.db(), &[id]).unwrap();
    let copy = test.brain.wipe().unwrap().unwrap();
    assert_eq!(copy.parent(), Some(safety::backups_dir(test.brain.path()).as_path()));
    let row: (String, String) = rusqlite::Connection::open(copy)
        .unwrap()
        .query_row("SELECT content, tombstone_reason FROM brain_semantic WHERE id = ?", [id], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap();
    assert_eq!(row, (String::new(), PRIVACY_WIPE.into()));
    assert_eq!(test.db().count("SELECT COUNT(*) FROM brain_semantic", []).unwrap(), 0);
}

#[test]
fn many_forgotten_rows_do_not_hide_a_live_one() {
    let test = TestBrain::new();
    let db = test.db();
    db.run(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 2800)
         INSERT INTO brain_semantic (title, content, tombstoned_at, tombstone_reason, tier) SELECT '', '', datetime('now'), 'forget', 'frozen' FROM n",
        [],
    )
    .unwrap();
    let id = fact(&db, "Live oauthjwt", "The only live document about oauthjwt in this project.");
    assert!(found(&db, "oauthjwt", id));
}

// ── MEM-04: age deletes nothing ───────────────────────────────────────────

#[test]
fn an_old_turn_freezes_and_can_still_be_found() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s");
    let old = turn(&db, "s", "user", "We still need the quartzamber note after ninety days.");
    let deep = turn(&db, "s", "user", "Deep archive mention of fivetier stays on disk.");
    db.run("UPDATE brain_episodic SET tier = 'cold', importance_score = 0.2, created_at = datetime('now', '-91 days') WHERE id = ?", [old]).unwrap();
    db.run("UPDATE brain_episodic SET tier = 'frozen', importance_score = 0.05, created_at = datetime('now', '-400 days') WHERE id = ?", [deep]).unwrap();
    db.run("UPDATE brain_sessions SET updated_at = datetime('now', '-2 hours')", []).unwrap();
    tiers::consolidate(&db, &Default::default()).unwrap();
    for (id, word) in [(old, "quartzamber"), (deep, "fivetier")] {
        let kept = crate::store::episodic::get(&db, id).unwrap().unwrap();
        assert!(kept.content.contains(word) && kept.tier == MemoryTier::Frozen && kept.tombstoned_at.is_none());
        // FIX-31: tiers change cost, never reachability.
        assert!(crate::store::episodic::search(&db, word, None, 5).unwrap().iter().any(|turn| turn.id == id), "{word}");
    }
    assert!(audited(&db, "tombstone").is_empty());
}

#[test]
fn a_pinned_fact_does_not_freeze() {
    let test = TestBrain::new();
    let db = test.db();
    let id = fact(&db, "Pinned old fact", "Pinned quartzpin must survive decay.");
    organization::pin(&db, &[id]).unwrap();
    db.run(
        "UPDATE brain_semantic SET tier = 'cold', importance_score = 0.2, salience = 0.2, stability = 1, last_accessed_at = datetime('now', '-500 days')",
        [],
    )
    .unwrap();
    tiers::recompute(&db, &Default::default()).unwrap();
    assert!(row(&db, id).tombstoned_at.is_none() && row(&db, id).tier != MemoryTier::Frozen);
}

// ── NEW-02: what was derived goes with its source ─────────────────────────

fn derived(db: &Db, title: &str, content: &str, src: MemorySrc, from: &[MemoryRef], shown: &[MemoryRef]) -> i64 {
    let new = StoreInput {
        keywords: Some(title.to_lowercase()),
        session_id: Some("s".into()),
        src: Some(src),
        derived_from: from.to_vec(),
        trust_sources: shown.to_vec(),
        ..new_fact(title, content)
    };
    reconcile::store(db, &new).unwrap().id
}

fn sources(db: &Db, id: i64) -> i64 {
    db.count("SELECT COUNT(*) FROM brain_memory_sources WHERE memory_id = ?", [id]).unwrap()
}

fn is_forgotten(db: &Db, id: i64) -> bool {
    row(db, id).tombstoned_at.is_some()
}

#[test]
fn a_fact_goes_with_the_last_thing_that_supports_it() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s");
    let (title, text) = ("heron deploy day", "The heron service is deployed on Tuesdays.");
    let first = turn(&db, "s", "user", "we deploy the heron service on Tuesdays");
    let id = derived(&db, title, text, User, &[MemoryRef::episodic(first)], &[]);
    // Said again elsewhere: the same fact, supported twice.
    let second = turn(&db, "s2", "user", "as always, heron goes out on Tuesday");
    assert_eq!(derived(&db, title, text, User, &[MemoryRef::episodic(second)], &[]), id);
    assert_eq!(sources(&db, id), 2);
    forget(&db, MemoryKind::Episodic, first);
    assert!(!is_forgotten(&db, id) && sources(&db, id) == 1);
    forget(&db, MemoryKind::Episodic, second);
    assert!(is_forgotten(&db, id) && row(&db, id).content.is_empty() && sources(&db, id) == 0);
}

#[test]
fn a_chain_of_derived_facts_goes() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s");
    let base = derived(&db, "curlew region", "The curlew cluster runs in the Frankfurt region.", User, &[], &[]);
    let note = derived(&db, "latency note", "Latency to curlew is low from Europe because it runs in Frankfurt.", Assistant, &[MemoryRef::semantic(base)], &[]);
    let insight = derived(&db, "European clusters", "curlew is one of the European clusters, in Frankfurt.", Assistant, &[MemoryRef::semantic(note)], &[]);
    assert!(base != note && note != insight);
    forget(&db, MemoryKind::Semantic, base);
    assert!(is_forgotten(&db, note) && is_forgotten(&db, insight));
}

#[test]
fn a_fact_stored_by_hand_stays_when_it_is_said_again() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s");
    let (title, text) = ("egret quota", "The egret API allows 500 calls per minute.");
    let by_hand = derived(&db, title, text, User, &[], &[]);
    let said = turn(&db, "s", "user", "remember the egret API allows 500 calls per minute");
    assert_eq!(derived(&db, title, text, User, &[MemoryRef::episodic(said)], &[]), by_hand);
    assert_eq!(sources(&db, by_hand), 0);
    forget(&db, MemoryKind::Episodic, said);
    assert!(!is_forgotten(&db, by_hand));
}

#[test]
fn facts_outlive_a_deleted_conversation_and_an_expired_turn() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s");
    session(&db, "gone");
    let said = turn(&db, "gone", "user", "the plover job needs 4 GB of memory");
    let learned = derived(&db, "plover memory", "The plover job needs 4 GB of memory.", User, &[MemoryRef::episodic(said)], &[]);
    sessions::delete(&db, "gone").unwrap();
    assert!(!is_forgotten(&db, learned));

    let expiring = turn(&db, "s", "user", "the skua cache is warmed at 05:00");
    let kept = derived(&db, "skua warmup", "The skua cache is warmed at 05:00.", User, &[MemoryRef::episodic(expiring)], &[]);
    erase(&db, MemoryKind::Episodic, &[expiring], &Erase::new(TTL, "ttl")).unwrap();
    assert!(!is_forgotten(&db, kept));
}

#[test]
fn a_note_is_as_trusted_as_the_least_of_its_sources() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s");
    let page = derived(&db, "Vendor changelog", "The petrel SDK drops Node 18 in version 9.", External, &[], &[]);
    let asked = MemoryRef::episodic(turn(&db, "s", "user", "which Node versions does petrel 9 support"));
    let page_ref = MemoryRef::semantic(page);
    let cited = derived(&db, "petrel 9 Node support", "petrel 9 requires Node 20 or newer.", Assistant, &[asked, page_ref], &[]);
    // Shown and not cited: it bounds the trust and is no source.
    let shown = derived(&db, "upgrade plan", "Upgrade to petrel 9 after the Node 20 migration.", Assistant, &[asked], &[page_ref]);
    let own = StoreInput {
        category: SemanticCategory::Preference,
        src: Some(User),
        derived_from: vec![asked],
        ..new_fact("Editor width", "Wrap code at 100 columns.")
    };
    let own = reconcile::store(&db, &own).unwrap().id;
    assert_eq!([cited, shown, own].map(|id| row(&db, id).src), [Some(External), Some(External), Some(User)]);
    forget(&db, MemoryKind::Semantic, page);
    assert!(is_forgotten(&db, cited) && !is_forgotten(&db, shown));
}

/// 2.x kept them, and so told on what the turn had said.
#[test]
fn the_summaries_of_a_conversation_go_with_a_turn_they_tell_about() {
    let test = TestBrain::new();
    let db = test.db();
    for id in ["s", "other"] {
        session(&db, id);
        sessions::update(&db, id, &sessions::SessionUpdate { summary: Some("They spoke about zephyrgate."), ..Default::default() }).unwrap();
    }
    let turns = ["zephyrgate is red", "and green again"].map(|content| turn(&db, "s", "user", content));
    let summary = |title: &str, session: &str, sources: &[i64]| {
        let new = StoreInput {
            category: SemanticCategory::Summary,
            session_id: Some(session.into()),
            summary_of: sources.iter().map(|id| MemoryRef::episodic(*id)).collect(),
            ..new_fact(title, &format!("{title}: zephyrgate was red."))
        };
        semantic::insert(&db, &new).unwrap()
    };
    let both = summary("Session Summary: s", "s", &turns);
    let later = summary("Session Summary: the end", "s", &turns[1..]);
    // From before a summary said what it was made of.
    let old = summary("Session Summary: old", "s", &[]);
    let elsewhere = summary("Session Summary: other", "other", &[]);
    let by_hand = summary("My notes", "s", &[]);
    organization::pin(&db, &[both]).unwrap();

    forget(&db, MemoryKind::Episodic, turns[0]);
    let is_live = |id: i64| row(&db, id).tombstoned_at.is_none();
    assert_eq!([both, later, old, elsewhere, by_hand].map(is_live), [false, true, false, true, true]);
    let of = |id: &str| sessions::get(&db, id).unwrap().unwrap().summary;
    assert_eq!((of("s"), of("other").is_some()), (None, true));
    assert_eq!(row(&db, both).content, "");

    // Who deletes a conversation does not ask to forget what was learned in it.
    assert!(sessions::delete(&db, "s").unwrap());
    assert!(is_live(later));
}
