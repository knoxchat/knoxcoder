// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Help for the tests of this crate.

use crate::brain::{Brain, DbGuard};
use crate::store::episodic::{self, NewTurn};
use crate::store::{Db, semantic, sessions};
use crate::types::{EpisodicType, SemanticCategory, StoreInput};
use knox_util::testing::TempDir;
use rusqlite::types::ValueRef;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use std::io::Read;
use std::path::{Path, PathBuf};

/// A file under `tests/fixtures`, which the TypeScript wrote (`tests/fixtures/README.md`).
pub fn fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)
}

pub fn fixture<T: DeserializeOwned>(name: &str) -> T {
    let path = fixture_path(name);
    serde_json::from_slice(&std::fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))).unwrap()
}

fn unpacked(name: &str) -> Vec<u8> {
    let path = fixture_path(name);
    let mut bytes = Vec::new();
    let file = std::fs::File::open(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    flate2::read::GzDecoder::new(file).read_to_end(&mut bytes).unwrap();
    bytes
}

/// A fixture with `.gz` behind its name.
pub fn packed_fixture<T: DeserializeOwned>(name: &str) -> T {
    serde_json::from_slice(&unpacked(name)).unwrap()
}

/// Within `tolerance`, relative to numbers over 1.
#[track_caller]
pub fn assert_close(actual: f64, expected: f64, tolerance: f64) {
    assert!((actual - expected).abs() <= tolerance * expected.abs().max(1.0), "{actual} is not {expected}");
}

/// Compares in JSON, where JavaScript has one kind of number.
#[track_caller]
pub fn same_json(actual: impl serde::Serialize, expected: &Value, at: &str) {
    let actual: Value = serde_json::from_str(&knox_util::js::stringify(&actual).unwrap()).unwrap();
    assert!(actual == *expected, "{at}\n   is {actual}\n  not {expected}");
}

/// A brain in a folder of its own, open.
pub struct TestBrain {
    pub dir: TempDir,
    pub brain: Brain,
}

impl TestBrain {
    pub fn new() -> Self {
        let dir = TempDir::new("brain");
        let brain = Brain::new(dir.path().join("memory/brain.sqlite"));
        drop(brain.db().unwrap());
        Self { dir, brain }
    }

    /// A copy of a database under `tests/fixtures`, not opened yet.
    pub fn of_fixture(name: &str) -> Self {
        let dir = TempDir::new("brain");
        let path = dir.path().join("memory/brain.sqlite");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let bytes = if name.ends_with(".gz") { unpacked(name) } else { std::fs::read(fixture_path(name)).unwrap() };
        std::fs::write(&path, bytes).unwrap();
        Self { dir, brain: Brain::new(path) }
    }

    pub fn db(&self) -> DbGuard<'_> {
        self.brain.db().unwrap()
    }
}

/// Every table and index of a brain, in the form of the `*.migrated.json` fixtures.
pub fn dump(db: &Db) -> Value {
    let schema: Vec<(String, String, Option<String>)> = db.rows("SELECT type, name, sql FROM sqlite_master ORDER BY type, name", []).unwrap();
    let mut tables = Map::new();
    for (_, name, sql) in schema.iter().filter(|(kind, ..)| kind == "table") {
        let shadow = ["_data", "_idx", "_docsize", "_config", "_content"].iter().any(|end| name.strip_suffix(end).is_some_and(|name| name.contains("_fts")));
        if shadow || name.starts_with("sqlite_") {
            continue;
        }
        let words = sql.as_ref().is_some_and(|sql| sql.starts_with("CREATE VIRTUAL"));
        let query = if words {
            db.batch(&format!("CREATE VIRTUAL TABLE temp.words USING fts5vocab(main, {name}, 'instance')")).unwrap();
            "SELECT term, doc, col, offset FROM temp.words ORDER BY doc, col, offset, term".into()
        } else {
            format!("SELECT * FROM {name}")
        };
        let mut statement = db.connection().prepare(&query).unwrap();
        let columns: Vec<String> = statement.column_names().into_iter().map(str::to_owned).collect();
        let cells = |row: &rusqlite::Row<'_>| (0..columns.len()).map(|at| row.get_ref(at).map(cell)).collect::<rusqlite::Result<Vec<_>>>();
        let rows: Vec<Vec<Value>> = statement.query_map([], cells).unwrap().collect::<Result<_, _>>().unwrap();
        let rows = rows.into_iter().map(|row| if words { Value::Array(row) } else { Value::Object(columns.iter().cloned().zip(row).collect()) });
        tables.insert(name.clone(), rows.collect());
        drop(statement);
        if words {
            db.batch("DROP TABLE temp.words").unwrap();
        }
    }
    json!({ "version": db.pragma_number("user_version").unwrap(), "schema": schema, "tables": tables })
}

/// The time of writing is `now`; the fixtures were filled on 2026-09-01.
fn cell(value: ValueRef<'_>) -> Value {
    match value {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(number) => number.into(),
        // JavaScript has one type of number.
        ValueRef::Real(number) if number.fract() == 0.0 => (number as i64).into(),
        ValueRef::Real(number) => number.into(),
        ValueRef::Blob(bytes) => json!({ "hex": knox_util::crypto::hex(bytes) }),
        ValueRef::Text(text) => {
            let text = std::str::from_utf8(text).unwrap();
            let is_time = text.len() == 19 && text.as_bytes()[10] == b' ' && crate::time::parse(text).is_some();
            if is_time && !text.starts_with("2026-09-01") { "now".into() } else { text.into() }
        }
    }
}

/// Says where two values differ, which `assert_eq!` on a whole database does not.
#[track_caller]
pub fn assert_same(actual: &Value, expected: &Value, at: &str) {
    match (actual, expected) {
        (Value::Object(a), Value::Object(b)) => {
            let names = |map: &Map<String, Value>| map.keys().cloned().collect::<std::collections::BTreeSet<_>>();
            assert_eq!(names(a), names(b), "{at}");
            for (key, value) in b {
                assert_same(&a[key], value, &format!("{at}.{key}"));
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            for (index, (a, b)) in a.iter().zip(b).enumerate() {
                assert_same(a, b, &format!("{at}[{index}]"));
            }
            assert_eq!(a.len(), b.len(), "{at}: number of items");
        }
        _ => assert_eq!(actual, expected, "{at}"),
    }
}

/// A conversation in `/w/<folder>`.
pub fn session_in(db: &Db, id: &str, folder: &str) {
    sessions::create(db, id, id, &format!("/w/{folder}")).unwrap();
}

pub fn session(db: &Db, id: &str) {
    session_in(db, id, "app");
}

pub fn new_fact(title: &str, content: &str) -> StoreInput {
    StoreInput { category: SemanticCategory::Fact, title: title.into(), content: content.into(), ..StoreInput::default() }
}

/// Stores a fact as it is, without looking for others.
pub fn fact(db: &Db, title: &str, content: &str) -> i64 {
    semantic::insert(db, &new_fact(title, content)).unwrap()
}

pub fn turn(db: &Db, session: &str, role: &str, content: &str) -> i64 {
    episodic::add(db, &NewTurn { session_id: session, role, content, ..NewTurn::default() }).unwrap()
}

/// A message as a conversation writes it.
pub fn weighted_turn(db: &Db, session: &str, role: &str, content: &str, importance: f64) -> i64 {
    let kind = match role {
        "user" => EpisodicType::UserMessage,
        "assistant" => EpisodicType::AssistantMessage,
        _ => EpisodicType::ToolResult,
    };
    episodic::add(db, &NewTurn { session_id: session, kind, role, content, importance: Some(importance), ..NewTurn::default() }).unwrap()
}

/// The rows of a query as objects.
pub fn json_rows(db: &Db, sql: &str) -> Value {
    let mut statement = db.connection().prepare(sql).unwrap();
    let columns: Vec<String> = statement.column_names().into_iter().map(str::to_owned).collect();
    let row = |row: &rusqlite::Row<'_>| {
        columns.iter().enumerate().map(|(at, name)| Ok((name.clone(), row.get_ref(at).map(cell)?))).collect::<rusqlite::Result<Map<_, _>>>()
    };
    statement.query_map([], row).unwrap().map(|row| Value::Object(row.unwrap())).collect()
}

/// The entries of the audit log for an action, the oldest first.
pub fn audited(db: &Db, action: &str) -> Vec<Value> {
    let details: Vec<String> = db.values("SELECT details FROM brain_audit_log WHERE action = ? ORDER BY id", [action]).unwrap();
    details.iter().map(|details| serde_json::from_str(details).unwrap()).collect()
}
