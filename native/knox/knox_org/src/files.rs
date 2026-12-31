// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The JSON files beside the store: journals, landing records and lanes, with the bytes that 2.x writes.
//!
//! Every write is whole or not at all. An update changes only the fields that it is about, so the order of the others stays, and
//! so do fields that a newer Knox wrote.

use anyhow::{Context, Result};
use knox_util::{atomic, js};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::path::Path;
use std::{fs, io};

/// Synced, then renamed over the old one; only the user may read it (`writeJsonDurable`).
pub(crate) fn write_json(file: &Path, value: &(impl Serialize + ?Sized)) -> Result<()> {
    let text = js::stringify(value)?;
    atomic::write_with_mode(file, text, Some(0o600)).with_context(|| format!("cannot write {}", file.display()))
}

/// `None` when there is no such file.
pub(crate) fn read_text(file: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(file) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// The value of a file; `None` when there is none, and an error when it cannot be read.
pub(crate) fn read_json<T: DeserializeOwned>(file: &Path) -> Result<Option<T>> {
    let Some(text) = read_text(file).with_context(|| format!("cannot read {}", file.display()))? else { return Ok(None) };
    serde_json::from_str(&text).map(Some).with_context(|| format!("{} is damaged", file.display()))
}

/// Deletes a file that may be gone already.
pub(crate) fn remove(file: &Path) -> Result<()> {
    match fs::remove_file(file) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error).with_context(|| format!("cannot delete {}", file.display())),
        _ => Ok(()),
    }
}

/// Changes a value in a file, and gives it back; `None` when there is no file.
pub(crate) fn update_json<T: Serialize + DeserializeOwned>(file: &Path, change: impl FnOnce(&mut T)) -> Result<Option<T>> {
    let Some(mut stored) = read_json::<Value>(file)? else { return Ok(None) };
    let mut value: T = serde_json::from_value(stored.clone()).with_context(|| format!("{} is damaged", file.display()))?;
    let before = serde_json::to_value(&value)?;
    change(&mut value);
    let after = serde_json::to_value(&value)?;
    apply(&mut stored, &before, after);
    write_json(file, &stored)?;
    Ok(Some(value))
}

/// Makes the change from `before` to `after` in `stored`, which has fields that neither of them knows.
fn apply(stored: &mut Value, before: &Value, after: Value) {
    match (stored, before, after) {
        (_, before, after) if *before == after => {}
        (Value::Object(stored), Value::Object(before), Value::Object(after)) => {
            stored.retain(|key, _| !before.contains_key(key) || after.contains_key(key));
            for (key, value) in after {
                match (stored.get_mut(&key), before.get(&key)) {
                    (Some(stored), Some(before)) => apply(stored, before, value),
                    _ => drop(stored.insert(key, value)),
                }
            }
        }
        (Value::Array(stored), Value::Array(before), Value::Array(after)) if stored.len() == before.len() && after.len() >= before.len() => {
            let mut after = after.into_iter();
            for ((stored, before), after) in stored.iter_mut().zip(before).zip(after.by_ref()) {
                apply(stored, before, after);
            }
            stored.extend(after);
        }
        (stored, _, after) => *stored = after,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_util::testing::TempDir;
    use serde::Deserialize;

    #[derive(Debug, Serialize, Deserialize)]
    struct Item {
        id: u32,
        #[serde(skip_serializing_if = "Option::is_none")]
        note: Option<String>,
    }

    #[derive(Debug, Serialize, Deserialize)]
    struct Record {
        items: Vec<Item>,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        at: i64,
    }

    #[test]
    fn an_update_keeps_the_order_and_what_it_does_not_know() {
        let dir = TempDir::new("org-files");
        let file = dir.path().join("record.json");
        assert!(update_json::<Record>(&file, |_| {}).unwrap().is_none());
        fs::write(&file, r#"{"future":{"a":1},"at":1,"items":[{"note":"x","new":true,"id":1}],"reason":"r"}"#).unwrap();
        let change = |record: &mut Record| {
            record.items[0].note = None;
            record.items.push(Item { id: 2, note: Some("y".into()) });
            record.reason = None;
            record.at = 2;
        };
        assert_eq!(update_json(&file, change).unwrap().unwrap().items.len(), 2);
        assert_eq!(fs::read_to_string(&file).unwrap(), r#"{"future":{"a":1},"at":2,"items":[{"new":true,"id":1},{"id":2,"note":"y"}]}"#);
        update_json(&file, |record: &mut Record| record.reason = Some("again".into())).unwrap();
        assert!(fs::read_to_string(&file).unwrap().ends_with(r#"],"reason":"again"}"#));
    }

    #[test]
    fn a_damaged_file_is_an_error_and_stays() {
        let dir = TempDir::new("org-files");
        let file = dir.path().join("record.json");
        fs::write(&file, "{\"items\":").unwrap();
        assert!(update_json::<Record>(&file, |record| record.at = 2).unwrap_err().to_string().contains("is damaged"));
        assert_eq!(fs::read_to_string(&file).unwrap(), "{\"items\":");
        remove(&file).unwrap();
        remove(&file).unwrap();
        assert!(read_json::<Record>(&file).unwrap().is_none());
    }
}
