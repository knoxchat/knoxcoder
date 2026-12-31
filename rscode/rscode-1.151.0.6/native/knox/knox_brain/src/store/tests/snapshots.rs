// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Snapshots: complete, all or nothing, and readable in both directions with 2.x.

use crate::store::snapshots::{self, Snapshot, rows};
use crate::store::{Db, archive, batch, checkpoints, graph, learning, maintenance, organization, reconcile, semantic, sessions, tree};
use crate::summary_tree;
use crate::testing::{TestBrain, assert_same, dump, fact, fixture_path, json_rows, new_fact, session, turn};
use crate::types::{AddEdgeInput, AddEntityInput, AssociateInput, MemoryKind, StoreInput, TaggedType};
use knox_util::js;
use serde_json::{Value, json};
use std::path::Path;

fn associate(db: &Db, source_id: i64, target_id: i64) {
    let link = AssociateInput {
        source_type: MemoryKind::Semantic,
        source_id,
        target_type: MemoryKind::Semantic,
        target_id,
        relationship: "related".into(),
        strength: Some(0.8),
    };
    learning::associate(db, &link).unwrap();
}

fn number(db: &Db, sql: &str) -> i64 {
    db.value(sql, []).unwrap().unwrap()
}

fn rewrite(path: &str, change: impl FnOnce(&mut Snapshot)) {
    let mut snapshot = snapshots::read(Path::new(path)).unwrap();
    change(&mut snapshot);
    std::fs::write(path, js::stringify_pretty(&snapshot).unwrap()).unwrap();
}

/// A verified recipe with two steps, linked to a fact.
fn recipe(db: &Db, id: &str, memory: i64) {
    db.run(
        "INSERT INTO brain_recipes (id, project_id, scope, status, title, intent_text, intent_fingerprint, memory_id, created_at, updated_at)
         VALUES (?1, 'mem36', 'project', 'verified', ?1, 'scaffold the login form', ?1, ?2, datetime('now'), datetime('now'))",
        (id, memory),
    )
    .unwrap();
    db.run(
        "INSERT INTO brain_recipe_steps (recipe_id, seq, kind, path, blob_hash, checkpoint_id) VALUES (?1, 0, 'write_file', 'src/auth.ts', ?2, 'ws-mem36')",
        (id, "ab".repeat(32)),
    )
    .unwrap();
    db.run("INSERT INTO brain_recipe_steps (recipe_id, seq, kind, command) VALUES (?, 1, 'command', 'npm test')", [id]).unwrap();
}

#[test]
fn brings_back_associations_tags_and_collections() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s1");
    let first = fact(&db, "Alpha fact", "alpha-checkpoint-token stays after rewind");
    let second = fact(&db, "Beta fact", "beta-checkpoint-token stays after rewind");
    associate(&db, first, second);
    organization::add_tag(&db, TaggedType::Semantic, first, "pinned").unwrap();
    let kit = organization::create_collection(&db, "checkpoint-kit", "kept across rewind").unwrap();
    organization::add_to_collection(&db, kit, TaggedType::Semantic, first).unwrap();

    for compress in [false, true] {
        let checkpoint = snapshots::create(&db, "complete", None, compress).unwrap();
        assert!(checkpoint.snapshot_path.ends_with(if compress { ".json.gz" } else { ".json" }));
        assert_eq!((checkpoint.semantic_count, checkpoint.entity_count, checkpoint.pattern_count), (2, 0, 0));
        let snapshot = snapshots::read(Path::new(&checkpoint.snapshot_path)).unwrap();
        assert_eq!(snapshot["version"], 3);
        for key in ["recipes", "recipe_steps", "memory_outcomes", "memory_supersessions", "attribution", "summary_tree"] {
            assert!(snapshot[key].is_array(), "{key}");
        }
        assert_eq!((rows(&snapshot, "associations").len(), rows(&snapshot, "tags").len()), (1, 1));

        fact(&db, "Ephemeral", "this should vanish on rollback");
        organization::remove_tag(&db, TaggedType::Semantic, first, "pinned").unwrap();
        archive::archive(&db, MemoryKind::Semantic, &[first], "archive").unwrap();
        db.batch("DELETE FROM brain_collections").unwrap();

        let message = snapshots::roll_back(&db, checkpoint.id).unwrap();
        assert_eq!(
            message,
            "Rolled back to checkpoint \"complete\" — restored 2 semantic, 0 entities, 0 patterns, 0 edges, 0 procedures, 1 associations, 1 tags, 0 recipes"
        );
        assert!(semantic::get(&db, first).unwrap().unwrap().archived_at.is_none());
        assert!(organization::has_tag(&db, TaggedType::Semantic, first, "pinned").unwrap());
        assert_eq!(number(&db, &format!("SELECT COUNT(*) FROM brain_associations WHERE source_id = {first} AND target_id = {second}")), 1);
        assert_eq!(organization::collection_items(&db, kit).unwrap().len(), 1);
        assert_eq!(number(&db, "SELECT COUNT(*) FROM brain_semantic WHERE title = 'Ephemeral'"), 0);
        // The index was made anew with the rows.
        assert_eq!(semantic::search(&db, "ephemeral", None, 10).unwrap().len(), 0);
        assert_eq!(semantic::search(&db, "alpha", None, 10).unwrap()[0].id, first);
    }
}

#[test]
fn a_restore_that_fails_changes_nothing() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s1");
    let kept = fact(&db, "Keep me", "pre-rollback-marker");
    let checkpoint = snapshots::create(&db, "txn", None, false).unwrap();
    fact(&db, "After pin", "post-checkpoint-marker");
    rewrite(&checkpoint.snapshot_path, |snapshot| {
        snapshot["edges"] = json!([{
            "id": 1, "source_entity_id": 999_001, "target_entity_id": 999_002, "relationship": "broken", "weight": 0.5, "properties": "{}",
            "created_at": "2026-01-01T00:00:00.000Z",
        }]);
    });

    assert!(snapshots::roll_back(&db, checkpoint.id).is_err());
    assert!(semantic::get(&db, kept).unwrap().is_some());
    assert_eq!(number(&db, "SELECT COUNT(*) FROM brain_semantic WHERE title = 'After pin'"), 1);
    assert_eq!(semantic::search(&db, "marker", None, 10).unwrap().len(), 2);
}

#[test]
fn finds_a_checkpoint_by_its_file_checkpoint_or_by_time() {
    let test = TestBrain::new();
    let db = test.db();
    let first = snapshots::create(&db, "paired alpha", Some("ws-cp-alpha"), false).unwrap();
    let later = snapshots::create(&db, "later unpaired", None, false).unwrap();
    assert_ne!(first.snapshot_path, later.snapshot_path);
    assert_eq!(snapshots::of_workspace(&db, "ws-cp-alpha").unwrap().unwrap().id, first.id);
    for unknown in ["", " ", "ws-other"] {
        assert!(snapshots::of_workspace(&db, unknown).unwrap().is_none());
    }

    for (time, id) in [("2026-01-01 00:00:00", first.id), ("2026-01-02 00:00:00", later.id)] {
        db.run("UPDATE brain_checkpoints SET created_at = ? WHERE id = ?", (time, id)).unwrap();
    }
    // Checkpoints of files have ISO times, the table has SQLite's.
    for (time, expected) in [("2026-01-01 12:00:00", Some(first.id)), ("2026-01-02T00:00:00.000Z", Some(later.id)), ("2025-12-31T23:59:59.000Z", None)] {
        assert_eq!(snapshots::nearest_before(&db, time).unwrap().map(|checkpoint| checkpoint.id), expected, "{time}");
    }

    let message = snapshots::roll_back(&db, first.id).unwrap();
    assert!(message.ends_with(&format!("\n{}", snapshots::linked_restore_offer("ws-cp-alpha"))), "{message}");
    assert_eq!(snapshots::delete_of_workspace(&db, "ws-cp-alpha").unwrap(), 1);
    assert!(!Path::new(&first.snapshot_path).exists());
    assert_eq!(snapshots::list(&db, 10).unwrap().iter().map(|checkpoint| checkpoint.id).collect::<Vec<_>>(), [later.id]);
}

#[test]
fn drops_checkpoints_without_their_file() {
    let test = TestBrain::new();
    let db = test.db();
    let checkpoint = snapshots::create(&db, "missing file", None, false).unwrap();
    std::fs::remove_file(&checkpoint.snapshot_path).unwrap();
    let health = maintenance::health(&db, None, &Default::default()).unwrap();
    assert!(health.issues.iter().any(|issue| issue.contains("snapshot")), "{:?}", health.issues);
    assert!(snapshots::roll_back(&db, checkpoint.id).unwrap_err().to_string().starts_with("Snapshot file not found"));
    assert_eq!(snapshots::prune_missing(&db).unwrap(), 1);
    assert!(snapshots::list(&db, 20).unwrap().is_empty());
}

#[test]
fn recipes_outcomes_supersessions_attribution_and_tree_go_back_too() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s1");
    let memory = fact(&db, "Replay login form", "recipe_id: r1");
    recipe(&db, "r1", memory);
    db.batch(&format!(
        "INSERT INTO brain_memory_outcomes (memory_id, verified_count, revert_count) VALUES ({memory}, 2, 0);
         INSERT INTO brain_memory_supersessions (old_id, new_id, reason) VALUES ({memory}, {memory} + 100, 'mem36-supersede');
         INSERT INTO brain_attribution (turn_id, session_id, mem_type, mem_id, injected, cited, helpful) VALUES ('t-mem36', 's1', 'recipe', 'r1', 1, 1, 1);
         INSERT INTO brain_summary_tree (kind, text, token_count) VALUES ('node', 'mem36-tree', 4);"
    ))
    .unwrap();
    let checkpoint = snapshots::create(&db, "recipe capture", Some("ws-mem36"), true).unwrap();
    let before = dump(&db);

    let later = fact(&db, "After recipe pin", "post-recipe-checkpoint-token");
    recipe(&db, "r2", later);
    db.batch(
        "DELETE FROM brain_recipe_steps WHERE recipe_id = 'r1'; DELETE FROM brain_recipes WHERE id = 'r1'; DELETE FROM brain_memory_outcomes;
         DELETE FROM brain_memory_supersessions; DELETE FROM brain_attribution; DELETE FROM brain_summary_tree;",
    )
    .unwrap();

    let message = snapshots::roll_back(&db, checkpoint.id).unwrap();
    assert!(message.contains(", 0 tags, 1 recipes\nLinked workspace checkpoint: ws-mem36."), "{message}");
    assert_same(&dump(&db)["tables"], &before["tables"], "tables");
}

#[test]
fn a_snapshot_of_version_2_leaves_the_later_tables_alone() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s1");
    let memory = fact(&db, "Legacy snapshot", "recipe_id: r1");
    recipe(&db, "r1", memory);
    let checkpoint = snapshots::create(&db, "v2-compat", None, false).unwrap();
    rewrite(&checkpoint.snapshot_path, |snapshot| {
        snapshot["version"] = 2.into();
        for key in ["recipes", "recipe_steps", "memory_outcomes", "memory_supersessions", "attribution", "summary_tree"] {
            snapshot.shift_remove(key);
        }
    });
    recipe(&db, "r2", memory);
    fact(&db, "Later", "goes away");
    db.batch("INSERT INTO brain_summary_tree (kind, text, token_count) VALUES ('node', 'stays', 4)").unwrap();

    let message = snapshots::roll_back(&db, checkpoint.id).unwrap();
    assert!(message.ends_with("0 tags"), "{message}");
    assert_eq!(db.values::<String>("SELECT id FROM brain_recipes ORDER BY id", []).unwrap(), ["r1", "r2"]);
    assert_eq!(number(&db, "SELECT COUNT(*) FROM brain_recipe_steps"), 4);
    assert_eq!(number(&db, "SELECT COUNT(*) FROM brain_summary_tree WHERE text = 'stays'"), 1);
    assert_eq!(number(&db, "SELECT COUNT(*) FROM brain_semantic"), 1);
}

#[test]
fn the_columns_of_the_memory_model_come_back() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s1");
    let id = fact(&db, "Valid TypeScript alias", "TS is TypeScript for this project.");
    db.batch(&format!(
        "UPDATE brain_semantic SET stability = 14, difficulty = 4, i0 = 0.8, helpful_count = 3, unhelpful_count = 1, inject_count = 7,
             valid_from = '2024-01-01', valid_to = '2026-12-31', summary_of = '[1]', src = 'user' WHERE id = {id};
         INSERT INTO brain_entities (id, name, entity_type, description, canonical_id, valid_from, valid_to)
             VALUES (1, 'TypeScript', 'concept', 'Language', 1, '2024-01-01', '2026-12-31');
         INSERT INTO brain_graph_edges (id, source_entity_id, target_entity_id, relationship, weight, canonical_id, valid_from, valid_to)
             VALUES (1, 1, 1, 'alias_of', 1, 1, '2024-01-01', '2026-12-31');"
    ))
    .unwrap();
    let before = dump(&db);
    assert!(before["tables"]["brain_semantic"][0]["minhash"]["hex"].is_string());
    let checkpoint = snapshots::create(&db, "theorem-cols", None, false).unwrap();
    db.batch(
        "UPDATE brain_semantic SET stability = 1, helpful_count = 0, unhelpful_count = 0, inject_count = 0, valid_to = NULL, minhash = NULL;
         UPDATE brain_entities SET canonical_id = NULL, valid_to = NULL; UPDATE brain_graph_edges SET valid_to = NULL;",
    )
    .unwrap();
    snapshots::roll_back(&db, checkpoint.id).unwrap();
    for table in ["brain_semantic", "brain_entities", "brain_graph_edges", "brain_semantic_fts"] {
        assert_same(&dump(&db)["tables"][table], &before["tables"][table], table);
    }
}

#[test]
fn a_snapshot_keeps_facts_of_a_conversation_that_is_gone() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s1");
    let new = crate::types::StoreInput { session_id: Some("s1".into()), ..new_fact("Port", "It listens on 5173") };
    let id = semantic::insert(&db, &new).unwrap();
    let checkpoint = snapshots::create(&db, "before", None, false).unwrap();
    sessions::delete(&db, "s1").unwrap();
    snapshots::roll_back(&db, checkpoint.id).unwrap();
    assert_eq!(semantic::get(&db, id).unwrap().unwrap().source_session_id, None);
}

/// 2.x restores a signature and a sketch as the text of an object.
#[test]
fn a_brain_that_typescript_rolled_back_goes_on() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s1");
    turn(&db, "s1", "user", "The exporter pages with a cursor");
    tree::set_session_summary(&db, "s1", "Paging of the exporter").unwrap();
    let id = fact(&db, "Paging", "The exporter pages with a cursor of 500 rows.");
    db.batch("UPDATE brain_semantic SET minhash = '[object Object]'; UPDATE brain_summary_tree SET sketch_bloom = '[object Object]'; UPDATE brain_episodic SET token_count = 7.5;")
        .unwrap();

    assert_eq!(tree::stale_sketches(&db, 10).unwrap().1[0].reason, "missing");
    let again = reconcile::store(&db, &new_fact("Paging", "The exporter pages with a cursor of 500 rows at most.")).unwrap();
    assert_eq!(again.id, id);
    turn(&db, "s1", "user", "And the importer?");
    let node = sessions::get(&db, "s1").unwrap().unwrap().summary_node_id.unwrap();
    tree::add_terms_up(&db, node, &["importer".into()]).unwrap();
    assert!(tree::stale_sketches(&db, 10).unwrap().1.is_empty());
    assert!(sessions::token_estimate(&db, "s1").unwrap() > 7);
    sessions::tier_tokens(&db).unwrap();
}

/// `replay.sqlite` and the snapshot of the same moment are from 2.x.
#[test]
fn opens_and_restores_what_typescript_wrote() {
    let test = TestBrain::of_fixture("db/replay.sqlite");
    let db = test.db();
    let mut before = dump(&db);
    let file = test.dir.path().join("memory/checkpoint-1.json.gz");
    std::fs::copy(fixture_path("db/replay.snapshot.json.gz"), &file).unwrap();
    let id = db
        .insert(
            "INSERT INTO brain_checkpoints (label, semantic_count, entity_count, pattern_count, snapshot_path) VALUES ('replay', 0, 0, 0, ?)",
            [file.to_string_lossy()],
        )
        .unwrap();
    db.batch(
        "DELETE FROM brain_semantic WHERE id > 3; DELETE FROM brain_graph_edges; DELETE FROM brain_attribution; DELETE FROM brain_tasks;
         UPDATE brain_summary_tree SET sketch_bloom = NULL, text = 'x'; UPDATE brain_semantic SET minhash = NULL;",
    )
    .unwrap();
    snapshots::roll_back(&db, id).unwrap();
    let mut after = dump(&db);
    for tables in [&mut before, &mut after] {
        let tables = tables["tables"].as_object_mut().unwrap();
        tables.shift_remove("brain_checkpoints");
        // Fact 9 is not frozen any more; 2.x left its words there.
        tables["brain_semantic_fts_frozen"].as_array_mut().unwrap().retain(|word: &Value| word[1] != 9);
    }
    assert_same(&after["tables"], &before["tables"], "tables");
}

/// 2.x left the entity and the summaries above the fact in the file, so going back brought them back.
#[test]
fn going_back_does_not_bring_back_what_was_forgotten() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s1");
    let store = |title: &str, content: &str| {
        let new = StoreInput { session_id: Some("s1".into()), ..new_fact(title, content) };
        reconcile::store(&db, &new).unwrap().id
    };
    let kept = store("Pool size", "The pool of the Heron service has 20 connections.");
    let gone = store("Quokka token", "The Quokkatron token of the Heron service is in the vault.");
    let entity = |name: &str| graph::add_entity(&db, &AddEntityInput { name: name.into(), entity_type: "concept".into(), ..Default::default() }).unwrap();
    let edge = |source_id, target_id, shown_by| {
        let new = AddEdgeInput { source_entity_id: source_id, target_entity_id: target_id, relationship: "uses".into(), ..Default::default() };
        graph::add_evidence(&db, graph::add_edge(&db, &new).unwrap(), MemoryKind::Semantic, shown_by).unwrap();
    };
    let (heron, vault, quokkatron) = (entity("Heron"), entity("pool"), entity("Quokkatron"));
    edge(heron, quokkatron, gone);
    edge(vault, heron, gone);
    edge(heron, vault, kept);
    summary_tree::ingest_session(&db, "s1").unwrap();
    let nodes = || json_rows(&db, "SELECT text, sketch_terms FROM brain_summary_tree WHERE kind = 'node'").to_string().to_lowercase();
    assert!(nodes().contains("quokkatron"));
    let checkpoint = snapshots::create(&db, "complete", None, true).unwrap();

    batch::delete(&db, batch::Target::Semantic, &[gone]).unwrap();
    let left = snapshots::read(Path::new(&checkpoint.snapshot_path)).unwrap();
    assert!(!serde_json::to_string(&left).unwrap().to_lowercase().contains("quokka"));
    checkpoints::roll_back(&db, checkpoint.id).unwrap();

    assert!(!dump(&db).to_string().to_lowercase().contains("quokka"));
    // The summaries are written again from what is left, and lead to it.
    assert!(nodes().contains("tree-root:s1") && nodes().contains("20 connections"));
    assert_eq!(tree::stale_sketches(&db, 100).unwrap().1, []);
    let edges = json_rows(&db, "SELECT source_entity_id, target_entity_id FROM brain_graph_edges");
    assert_eq!(edges, json!([{ "source_entity_id": heron, "target_entity_id": vault }]));
    assert_eq!(semantic::get(&db, kept).unwrap().unwrap().title, "Pool size");
}
