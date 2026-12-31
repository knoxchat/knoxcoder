// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The schema of today (`schema.theorem.test.ts`, `recipeSchema.test.ts`, `recipeRollback.test.ts`). That older ones become
//! it is in `migration.rs`.

use crate::store::Db;
use crate::testing::{TestBrain, dump};
use serde_json::json;
use std::collections::HashSet;

fn tables(db: &Db) -> HashSet<String> {
    db.values("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'", []).unwrap().into_iter().collect()
}

fn columns(db: &Db, table: &str) -> Vec<String> {
    db.values("SELECT name FROM pragma_table_info(?)", [table]).unwrap()
}

#[test]
fn defaults_of_a_minimal_insert() {
    let test = TestBrain::new();
    let db = test.db();
    db.batch(
        "INSERT INTO brain_sessions (id) VALUES ('s1');
         INSERT INTO brain_semantic (title, content) VALUES ('keep', 'fact');
         INSERT INTO brain_episodic (session_id, content) VALUES ('s1', 'hello');
         INSERT INTO brain_entities (name) VALUES ('TypeScript');
         INSERT INTO brain_graph_edges (source_entity_id, target_entity_id) VALUES (1, 1);
         INSERT INTO brain_recipes (id) VALUES ('r1');",
    )
    .unwrap();
    let rows = dump(&db);
    let has = |table: &str, expected: serde_json::Value| {
        for (column, value) in expected.as_object().unwrap() {
            assert_eq!(rows["tables"][table][0][column], *value, "{table}.{column}");
        }
    };
    let leaf = json!({ "difficulty": 5, "helpful_count": 0, "unhelpful_count": 0, "stability": null, "i0": null, "tombstoned_at": null,
        "tombstone_reason": null, "parent_id": null, "summary_of": null });
    has("brain_semantic", leaf.clone());
    has("brain_semantic", json!({ "content": "fact", "inject_count": 0 }));
    has("brain_episodic", leaf);
    has("brain_entities", json!({ "valid_from": null, "valid_to": null, "canonical_id": null }));
    has(
        "brain_recipes",
        json!({ "status": "candidate", "scope": "project", "oracle_kind": "", "replay_count": 0, "ok_count": 0, "reverted_count": 0,
            "failed_verify_count": 0, "helpful_count": 0, "unhelpful_count": 0, "slots": "[]", "preconditions": "[]" }),
    );
    // Only a fact counts how often it was shown.
    assert!(!columns(&db, "brain_episodic").contains(&"inject_count".into()));
}

#[test]
fn an_older_version_can_still_write() {
    let test = TestBrain::new();
    let db = test.db();
    db.batch(
        "INSERT INTO brain_sessions (id) VALUES ('s1');
         INSERT INTO brain_semantic (category, title, content, source_session_id, keywords, importance_score, retrieval_count, tier, created_at,
           last_accessed_at, expires_at)
         VALUES ('fact', 'legacy title', 'legacy body', 's1', 'kw', 0.6, 3, 'hot', datetime('now'), datetime('now'), NULL);",
    )
    .unwrap();
    let row: Option<(String, i64, f64)> = db.row("SELECT content, retrieval_count, difficulty FROM brain_semantic WHERE title = 'legacy title'", []).unwrap();
    assert_eq!(row, Some(("legacy body".into(), 3, 5.0)));
}

/// An older version ignores a new table, so no old table may need one.
#[test]
fn new_tables_stand_alone() {
    let test = TestBrain::new();
    let db = test.db();
    for group in
        [&["brain_summary_tree", "brain_attribution"][..], &["brain_recipes", "brain_recipe_steps", "brain_memory_outcomes", "brain_memory_supersessions"]]
    {
        for table in tables(&db) {
            for target in db.values::<String>("SELECT \"table\" FROM pragma_foreign_key_list(?)", [&table]).unwrap() {
                assert_eq!(group.contains(&table.as_str()), group.contains(&target.as_str()), "{table} references {target}");
            }
        }
    }
}

#[test]
fn recipes_accept_known_words_and_own_their_steps() {
    let test = TestBrain::new();
    let db = test.db();
    for refused in [
        "INSERT INTO brain_recipes (id, status) VALUES ('a', 'trusted')",
        "INSERT INTO brain_recipes (id, scope) VALUES ('a', 'world')",
        "INSERT INTO brain_recipes (id, oracle_kind) VALUES ('a', 'vibes')",
        "INSERT INTO brain_recipe_steps (recipe_id, seq, kind) VALUES ('missing', 0, 'command')",
    ] {
        assert!(db.run(refused, []).is_err(), "{refused}");
    }
    db.run("INSERT INTO brain_recipes (id) VALUES ('r')", []).unwrap();
    db.run("INSERT INTO brain_recipe_steps (recipe_id, seq, kind, path, blob_hash) VALUES ('r', 0, 'write_file', 'src/a.ts', 'abc')", []).unwrap();
    for refused in [
        "INSERT INTO brain_recipes (id) VALUES ('r')",
        "INSERT INTO brain_recipe_steps (recipe_id, seq, kind) VALUES ('r', 1, 'raw_fs_write')",
        "INSERT INTO brain_recipe_steps (recipe_id, seq, kind) VALUES ('r', 0, 'command')",
    ] {
        assert!(db.run(refused, []).is_err(), "{refused}");
    }
    db.run("DELETE FROM brain_recipes WHERE id = 'r'", []).unwrap();
    assert_eq!(db.count("SELECT COUNT(*) FROM brain_recipe_steps", []).unwrap(), 0);
}

/// MC-85: an older version leaves what it does not know alone, and a table that is missing is made again.
#[test]
fn going_back_a_version_and_forward_again() {
    let new = ["brain_recipes", "brain_recipe_steps", "brain_memory_outcomes", "brain_memory_supersessions"];
    let test = TestBrain::new();
    {
        let db = test.db();
        db.batch(
            "INSERT INTO brain_sessions (id, workspace_directory, project_id) VALUES ('s1', '/w', 'p');
             INSERT INTO brain_semantic (title, content) VALUES ('keep', 'fact');
             INSERT INTO brain_recipes (id, status) VALUES ('r1', 'verified');
             INSERT INTO brain_recipe_steps (recipe_id, seq, kind) VALUES ('r1', 0, 'command');
             INSERT INTO brain_semantic (title, content) VALUES ('later', 'more');
             DELETE FROM brain_semantic WHERE title = 'later';
             DELETE FROM brain_sessions WHERE id = 's1';",
        )
        .unwrap();
        assert_eq!(db.count("SELECT COUNT(*) FROM brain_recipes", []).unwrap(), 1);
        assert_eq!(db.value::<String>("PRAGMA integrity_check", []).unwrap().as_deref(), Some("ok"));
        assert_eq!(db.count("SELECT COUNT(*) FROM pragma_foreign_key_check", []).unwrap(), 0);
        db.batch("DROP TABLE brain_recipe_steps; DROP TABLE brain_recipes; DROP TABLE brain_memory_outcomes; DROP TABLE brain_memory_supersessions;").unwrap();
    }
    test.brain.close();
    let db = test.db();
    assert!(new.iter().all(|table| tables(&db).contains(*table)));
    assert_eq!(db.values::<String>("SELECT content FROM brain_semantic", []).unwrap(), ["fact"]);
}

#[test]
fn a_recipe_of_before_the_families_is_found_by_its_title() {
    let test = TestBrain::new();
    test.db()
        .batch(
            "DROP TABLE brain_recipe_steps; DROP TABLE brain_recipes; DROP TABLE brain_recipe_lex;
        CREATE TABLE brain_recipes (
          id TEXT PRIMARY KEY, project_id TEXT NOT NULL DEFAULT '', scope TEXT NOT NULL DEFAULT 'project', status TEXT NOT NULL DEFAULT 'candidate',
          title TEXT NOT NULL DEFAULT '', intent_text TEXT NOT NULL DEFAULT '', intent_fingerprint TEXT NOT NULL DEFAULT '',
          slots TEXT NOT NULL DEFAULT '[]', preconditions TEXT NOT NULL DEFAULT '[]', oracle_kind TEXT NOT NULL DEFAULT '',
          oracle_command TEXT NOT NULL DEFAULT '', oracle_passed_at DATETIME DEFAULT NULL, replay_count INTEGER NOT NULL DEFAULT 0,
          ok_count INTEGER NOT NULL DEFAULT 0, reverted_count INTEGER NOT NULL DEFAULT 0, failed_verify_count INTEGER NOT NULL DEFAULT 0,
          capture_count INTEGER NOT NULL DEFAULT 1, user_accepted_at DATETIME DEFAULT NULL, source_session_id TEXT DEFAULT NULL,
          memory_id INTEGER DEFAULT NULL, created_at DATETIME DEFAULT CURRENT_TIMESTAMP, updated_at DATETIME DEFAULT CURRENT_TIMESTAMP,
          last_replayed_at DATETIME DEFAULT NULL);
        INSERT INTO brain_recipes (id, title) VALUES ('r1', 'pre-family');",
        )
        .unwrap();
    test.brain.close();
    let db = test.db();
    let row: Option<(String, String, i64, String)> = db.row("SELECT family_id, slot_values, pinned, notes FROM brain_recipes WHERE id = 'r1'", []).unwrap();
    assert_eq!(row, Some((String::new(), "{}".into(), 0, String::new())));
    let found: Option<String> = db
        .value("SELECT lex.recipe_id FROM brain_recipes_fts JOIN brain_recipe_lex lex ON lex.id = brain_recipes_fts.rowid WHERE brain_recipes_fts MATCH '\"pre-family\"'", [])
        .unwrap();
    assert_eq!(found.as_deref(), Some("r1"));
}

#[test]
fn a_wipe_leaves_an_empty_brain_and_a_copy_without_memories() {
    let test = TestBrain::new();
    test.db()
        .batch(
            "INSERT INTO brain_sessions (id) VALUES ('s1');
             INSERT INTO brain_semantic (title, content) VALUES ('secret title', 'secretword');
             INSERT INTO brain_episodic (session_id, content) VALUES ('s1', 'secretturn');
             INSERT INTO brain_summary_tree (kind, text) VALUES ('node', 'n');
             INSERT INTO brain_attribution (turn_id, mem_type, mem_id, injected) VALUES ('t', 'semantic', '1', 1);
             INSERT INTO brain_recipes (id, status) VALUES ('r1', 'verified');
             INSERT INTO brain_recipe_steps (recipe_id, seq, kind) VALUES ('r1', 0, 'command');
             INSERT INTO brain_memory_outcomes (memory_id, verified_count) VALUES (1, 2);
             INSERT INTO brain_memory_supersessions (old_id, new_id) VALUES (1, 2);",
        )
        .unwrap();
    let backup = test.brain.wipe().unwrap().unwrap();
    let db = test.db();
    for table in [
        "brain_semantic",
        "brain_episodic",
        "brain_summary_tree",
        "brain_attribution",
        "brain_recipes",
        "brain_recipe_steps",
        "brain_memory_outcomes",
        "brain_memory_supersessions",
    ] {
        assert_eq!(db.count(&format!("SELECT COUNT(*) FROM {table}"), []).unwrap(), 0, "{table}");
    }
    let copy = rusqlite::Connection::open(&backup).unwrap();
    assert_eq!(copy.query_row("SELECT COUNT(*) FROM brain_recipes", [], |row| row.get::<_, i64>(0)).unwrap(), 1);
    // Not in a free page either.
    let bytes = std::fs::read(&backup).unwrap();
    for word in ["secretword", "secretturn", "secret title"] {
        assert!(!bytes.windows(word.len()).any(|part| part == word.as_bytes()), "{word}");
    }
}
