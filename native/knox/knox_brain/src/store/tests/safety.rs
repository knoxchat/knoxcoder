// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The guards around the file (`dbSafety.test.ts`).

use crate::config::MemoryConfig;
use crate::store::safety::*;
use crate::testing::TestBrain;
use knox_util::testing::TempDir;
use rusqlite::Connection;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

const MIB: u64 = 1024 * 1024;

/// A database of the time before `project_id`.
fn legacy(dir: &TempDir) -> PathBuf {
    let path = dir.path().join("brain.sqlite");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE brain_sessions (
           id TEXT PRIMARY KEY, title TEXT NOT NULL DEFAULT 'Untitled Session', workspace_directory TEXT NOT NULL DEFAULT '',
           created_at DATETIME DEFAULT CURRENT_TIMESTAMP, updated_at DATETIME DEFAULT CURRENT_TIMESTAMP, message_count INTEGER NOT NULL DEFAULT 0,
           summary TEXT DEFAULT NULL, is_active INTEGER NOT NULL DEFAULT 1);
         INSERT INTO brain_sessions (id, workspace_directory) VALUES ('s1', '/work/a');",
    )
    .unwrap();
    path
}

fn columns(path: &Path, table: &str) -> Vec<String> {
    let conn = Connection::open(path).unwrap();
    let mut statement = conn.prepare("SELECT name FROM pragma_table_info(?)").unwrap();
    statement.query_map([table], |row| row.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
}

#[test]
fn a_missing_database_needs_nothing() {
    let dir = TempDir::new("safety");
    assert_eq!(prepare(&dir.path().join("brain.sqlite")), Prepared::default());
}

#[test]
fn an_old_database_is_backed_up_and_its_rows_stay() {
    let dir = TempDir::new("safety");
    let path = legacy(&dir);
    let brain = crate::brain::Brain::new(&path);
    let project: Option<String> = brain.db().unwrap().value("SELECT project_id FROM brain_sessions WHERE id = 's1'", []).unwrap();
    assert!(project.is_some_and(|id| !id.is_empty()));
    let backup = fs::read_dir(backups_dir(&path)).unwrap().next().unwrap().unwrap().path();
    assert!(backup.file_name().unwrap().to_str().unwrap().starts_with("brain-v0-"));
    // The backup still has the shape from before the migration.
    assert!(!columns(&backup, "brain_sessions").contains(&"project_id".to_owned()));
}

#[test]
fn a_current_database_is_not_backed_up() {
    let test = TestBrain::new();
    test.brain.close();
    assert_eq!(prepare(test.brain.path()), Prepared::default());
    assert!(!backups_dir(test.brain.path()).exists());
}

#[test]
fn the_newest_backups_are_kept() {
    let dir = TempDir::new("safety");
    let path = legacy(&dir);
    fs::create_dir_all(backups_dir(&path)).unwrap();
    for wiped in 0..4 {
        fs::write(backups_dir(&path).join(format!("wipe-{wiped}.sqlite")), "").unwrap();
    }
    for _ in 0..5 {
        let backup = prepare(&path).backup.unwrap();
        // The copy just made is never the one that goes.
        assert!(backup.exists());
        std::thread::sleep(Duration::from_millis(5));
    }
    let names: Vec<String> = fs::read_dir(backups_dir(&path)).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
    assert_eq!(names.iter().filter(|name| name.starts_with("brain-")).count(), 3);
    assert_eq!(names.iter().filter(|name| name.starts_with("wipe-")).count(), 4);
}

#[test]
fn a_corrupt_database_is_set_aside() {
    let dir = TempDir::new("safety");
    let path = dir.path().join("brain.sqlite");
    fs::write(&path, "this is definitely not a sqlite database".repeat(50)).unwrap();
    let corrupt = prepare(&path).corrupt.unwrap();
    assert!(corrupt.exists() && !path.exists());
}

#[test]
fn a_log_without_its_database_is_removed() {
    let dir = TempDir::new("safety");
    let path = dir.path().join("brain.sqlite");
    for suffix in ["-wal", "-shm"] {
        fs::write(beside(&path, suffix), "junk").unwrap();
    }
    prepare(&path);
    assert!(!beside(&path, "-wal").exists() && !beside(&path, "-shm").exists());
}

#[test]
fn committed_rows_come_back_from_the_log_of_a_crash() {
    let dir = TempDir::new("safety");
    let path = dir.path().join("brain.sqlite");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0; CREATE TABLE t (v TEXT); INSERT INTO t VALUES ('committed');").unwrap();
    // The crash: both files as they are while the connection is open.
    let copy = dir.path().join("copy.sqlite");
    fs::copy(&path, &copy).unwrap();
    fs::copy(beside(&path, "-wal"), beside(&copy, "-wal")).unwrap();
    drop(conn);
    assert!(prepare(&copy).corrupt.is_none());
    let value: String = Connection::open(&copy).unwrap().query_row("SELECT v FROM t", [], |row| row.get(0)).unwrap();
    assert_eq!(value, "committed");
}

/// 1500 turns of 2 KB, the oldest first.
fn fill(test: &TestBrain) {
    let db = test.db();
    db.run("INSERT INTO brain_sessions (id) VALUES ('s')", []).unwrap();
    let text = "x".repeat(2000);
    db.run(
        "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 1499)
         INSERT INTO brain_episodic (session_id, content, created_at) SELECT 's', i || ':' || ?, datetime('2020-01-01', '+' || i || ' seconds') FROM n",
        [text],
    )
    .unwrap();
}

#[test]
fn over_the_cap_the_oldest_turns_go() {
    let test = TestBrain::new();
    fill(&test);
    let db = test.db();
    db.run("INSERT INTO brain_semantic (title, content) VALUES ('keep', 'curated fact')", []).unwrap();
    db.run("INSERT INTO brain_semantic (title, content, expires_at) VALUES ('old', 'expired fact', datetime('now', '-2 days'))", []).unwrap();
    db.run("INSERT INTO brain_audit_log (action, target_type, target_id, details) VALUES ('store', 'semantic', '1', '{}')", []).unwrap();
    assert_eq!(enforce_size_cap(&db, 100 * MIB).unwrap(), None);
    assert_eq!(enforce_size_cap(&db, 0).unwrap(), None);

    let before = fs::metadata(db.path()).unwrap().len();
    assert!(enforce_size_cap(&db, 6 * MIB).unwrap().unwrap() > 0);
    assert!(fs::metadata(db.path()).unwrap().len() < before);
    let left: Vec<String> = db.values("SELECT content FROM brain_episodic ORDER BY created_at", []).unwrap();
    assert!(left.len() < 1500 && left.last().unwrap().starts_with("1499:"));
    // What was distilled stays, what expired is the first to go, and the audit log is never emptied.
    assert_eq!(db.values::<String>("SELECT title FROM brain_semantic", []).unwrap(), ["keep"]);
    assert!(db.exists("SELECT 1 FROM brain_audit_log WHERE action = 'store'", []).unwrap());
    assert!(db.exists("SELECT 1 FROM brain_audit_log WHERE action = 'tombstone'", []).unwrap());
}

#[test]
fn a_forgotten_leaf_stays_under_the_cap() {
    let test = TestBrain::new();
    let db = test.db();
    db.run("INSERT INTO brain_semantic (title, content, tombstoned_at, tombstone_reason) VALUES ('keep', 'gone', datetime('now'), 'forget')", []).unwrap();
    assert_eq!(enforce_size_cap(&db, 100 * MIB).unwrap(), None);
    assert!(db.exists("SELECT 1 FROM brain_semantic WHERE title = 'keep'", []).unwrap());
}

#[test]
fn the_cap_and_where_it_comes_from() {
    let mut config = MemoryConfig::default();
    assert_eq!(max_bytes_with(None, &config), 1024 * MIB);
    assert_eq!(max_bytes_with(Some("0"), &config), 0);
    config.max_bytes = 4096.0;
    assert_eq!(max_bytes_with(None, &config), 4096);
    assert_eq!(max_bytes_with(Some("8192"), &config), 8192);
    config.max_bytes = 0.0;
    assert_eq!(max_bytes_with(None, &config), 0);

    // The setting of the editor holds against a reload of the stored ones.
    let test = TestBrain::new();
    test.brain.shared_config().set_max_bytes(4096.0);
    test.db().save_config("max_bytes", "1").unwrap();
    test.db().load_config().unwrap();
    assert_eq!(test.brain.config().max_bytes, 4096.0);
}

#[test]
fn leaves_of_deleted_rows_are_dropped() {
    let test = TestBrain::new();
    let db = test.db();
    db.batch(
        "INSERT INTO brain_sessions (id) VALUES ('s');
         INSERT INTO brain_episodic (id, session_id, content) VALUES (7, 's', 'turn');
         INSERT INTO brain_summary_tree (kind, leaf_type, leaf_id, text) VALUES ('leaf', 'episodic', '7', 'turn'), ('leaf', 'semantic', '999', 'ghost');",
    )
    .unwrap();
    assert_eq!(prune_dangling_leaves(&db).unwrap(), 1);
    assert_eq!(db.count("SELECT COUNT(*) FROM brain_summary_tree WHERE kind = 'leaf'", []).unwrap(), 1);
}
