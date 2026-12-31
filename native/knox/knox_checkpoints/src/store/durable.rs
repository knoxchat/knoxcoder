// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The sessions and the undo stack of a workspace, which outlive a reload (CP-31, `durableState.ts`).

use super::atomic;
use crate::json;
use knox_util::js;
use knox_util::log::Logger;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::io::ErrorKind;
use std::path::Path;
use std::{fs, io};

const LOG: Logger = Logger("Checkpoints");

pub const SESSIONS: &str = "sessions.json";
pub const UNDO_STACK: &str = "undo-stack.json";
const SCHEMA_VERSION: u32 = 1;
const DEFAULT_UNDO_SIZE: usize = 50;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionRecord {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub workspace_path: String,
    pub created: String,
    pub last_accessed: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UndoStack {
    /// -1 when nothing can be undone.
    pub current_index: i64,
    pub stack: Vec<String>,
    pub max_size: usize,
}

/// A file with `schemaVersion` in front.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Versioned<'a, T> {
    schema_version: u32,
    #[serde(flatten)]
    data: &'a T,
}

/// Reads a small state file. A missing one is normal; a damaged one is reported and starts anew.
pub(super) fn read(path: &Path) -> Option<Map<String, Value>> {
    let result = fs::read(path).and_then(|bytes| json::parse(&bytes).map_err(io::Error::from));
    match result {
        Ok(object) => Some(object),
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => {
            LOG.warn(format!("Ignoring the unreadable file {}: {error}", path.display()));
            None
        }
    }
}

pub(super) fn write<T: Serialize>(path: &Path, data: &T) -> anyhow::Result<()> {
    atomic::write(path, js::stringify_pretty(&Versioned { schema_version: SCHEMA_VERSION, data })?.as_bytes())
}

/// The saved sessions; damaged ones are left out.
pub fn load_sessions(store: &Path) -> Vec<SessionRecord> {
    let Some(Value::Array(sessions)) = read(&store.join(SESSIONS)).and_then(|mut file| file.remove("sessions")) else { return Vec::new() };
    let filled = |text: &str| !js::trim(text).is_empty();
    sessions
        .into_iter()
        .filter_map(|mut session| {
            let object = session.as_object_mut()?;
            if !object.get("metadata").is_some_and(Value::is_object) {
                object.remove("metadata");
            }
            serde_json::from_value::<SessionRecord>(session).ok()
        })
        .filter(|session| filled(&session.id) && filled(&session.kind) && filled(&session.workspace_path))
        .collect()
}

pub fn save_sessions(store: &Path, sessions: &[SessionRecord]) -> anyhow::Result<()> {
    #[derive(Serialize)]
    struct File<'a> {
        sessions: &'a [SessionRecord],
    }
    write(&store.join(SESSIONS), &File { sessions })
}

pub fn load_undo_stack(store: &Path) -> Option<UndoStack> {
    let mut file = read(&store.join(UNDO_STACK))?;
    let Some(Value::Array(stack)) = file.remove("stack") else { return None };
    let stack: Vec<String> = stack.into_iter().filter_map(|id| id.as_str().filter(|id| !id.is_empty()).map(String::from)).collect();
    let number = |key: &str| file.get(key).and_then(Value::as_f64);
    let last = stack.len() as i64 - 1;
    Some(UndoStack {
        current_index: number("currentIndex").map_or(last, |index| (index as i64).min(last).max(-1)),
        max_size: number("maxSize").filter(|size| *size > 0.0).map_or(DEFAULT_UNDO_SIZE, |size| size as usize),
        stack,
    })
}

pub fn save_undo_stack(store: &Path, state: &UndoStack) -> anyhow::Result<()> {
    write(&store.join(UNDO_STACK), state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_util::testing::TempDir;

    #[test]
    fn sessions_come_back_without_damaged_ones() {
        let store = TempDir::new("durable");
        let session = SessionRecord {
            id: "chat_abc".into(),
            kind: "chat".into(),
            workspace_path: "/tmp/proj".into(),
            created: "2026-08-17T00:00:00.000Z".into(),
            last_accessed: "2026-08-17T01:00:00.000Z".into(),
            metadata: serde_json::from_str(r#"{"sessionType":"chat"}"#).unwrap(),
        };
        save_sessions(store.path(), std::slice::from_ref(&session)).unwrap();
        let text = fs::read_to_string(store.path().join(SESSIONS)).unwrap();
        assert!(text.starts_with("{\n  \"schemaVersion\": 1,\n  \"sessions\": [\n    {\n      \"id\": \"chat_abc\",\n      \"type\": \"chat\""), "{text}");
        assert_eq!(load_sessions(store.path()), [session.clone()]);

        let mut file: Value = serde_json::from_str(&text).unwrap();
        let sessions = file["sessions"].as_array_mut().unwrap();
        let mut odd = sessions[0].clone();
        odd["metadata"] = 5.into();
        let mut damaged = odd.clone();
        damaged["id"] = " ".into();
        sessions.extend([odd, damaged, Value::Null]);
        fs::write(store.path().join(SESSIONS), file.to_string()).unwrap();
        assert_eq!(load_sessions(store.path()), [session.clone(), SessionRecord { metadata: None, ..session }]);

        fs::write(store.path().join(SESSIONS), "{not json").unwrap();
        assert_eq!(load_sessions(store.path()), []);
    }

    #[test]
    fn the_undo_index_stays_in_the_stack() {
        let store = TempDir::new("durable");
        assert_eq!(load_undo_stack(store.path()), None);
        save_undo_stack(store.path(), &UndoStack { current_index: 99, stack: vec!["cp_a".into(), "cp_b".into()], max_size: 50 }).unwrap();
        let text = fs::read_to_string(store.path().join(UNDO_STACK)).unwrap();
        assert_eq!(text, "{\n  \"schemaVersion\": 1,\n  \"currentIndex\": 99,\n  \"stack\": [\n    \"cp_a\",\n    \"cp_b\"\n  ],\n  \"maxSize\": 50\n}");
        assert_eq!(load_undo_stack(store.path()), Some(UndoStack { current_index: 1, stack: vec!["cp_a".into(), "cp_b".into()], max_size: 50 }));
        for (file, index, size, count) in [
            (r#"{"stack":[1,2]}"#, -1, 50, 0),
            (r#"{"stack":["a","","b"],"currentIndex":-7,"maxSize":0}"#, -1, 50, 2),
            (r#"{"stack":["a","b"],"currentIndex":0.9,"maxSize":3.7}"#, 0, 3, 2),
        ] {
            fs::write(store.path().join(UNDO_STACK), file).unwrap();
            let state = load_undo_stack(store.path()).unwrap();
            assert_eq!((state.current_index, state.max_size, state.stack.len()), (index, size, count), "{file}");
        }
    }
}
