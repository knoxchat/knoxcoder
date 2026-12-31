// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `stash/index.json`: parked changes (CP-38, `stashIndex.ts`). Their contents are blobs like all others.

use super::{blobs, durable};
use crate::model::{ChangeType, FileSnapshot, SkippedFile};
use crate::time::Time;
use knox_util::js;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_with::skip_serializing_none;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub const ID_PREFIX: &str = "st_";

#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: String,
    pub message: Option<String>,
    #[serde(default = "Time::now")]
    pub created_at: Time,
    /// The head when it was pushed; applying it merges against this tree.
    pub base_checkpoint_id: Option<String>,
    pub branch_id: Option<String>,
    #[serde(default)]
    pub file_snapshots: Vec<FileSnapshot>,
    pub skipped_files: Option<Vec<SkippedFile>>,
}

fn index_path(store: &Path) -> PathBuf {
    store.join("stash").join("index.json")
}

fn parse(mut value: Value) -> Option<Entry> {
    let object = value.as_object_mut()?;
    if !object.get("id")?.as_str()?.starts_with(ID_PREFIX) {
        return None;
    }
    for key in ["message", "baseCheckpointId", "branchId"] {
        if !object.get(key).is_some_and(|text| text.as_str().is_some_and(|text| !js::trim(text).is_empty())) {
            object.remove(key);
        }
    }
    // One damaged file does not cost the others.
    let (mut snapshots, mut skipped) = (Vec::new(), Vec::new());
    if let Some(Value::Array(items)) = object.remove("fileSnapshots") {
        snapshots.extend(items.into_iter().filter_map(|item| serde_json::from_value(item).ok()).filter_map(snapshot));
    }
    if let Some(Value::Array(items)) = object.remove("skippedFiles") {
        skipped.extend(items.into_iter().filter_map(|item| serde_json::from_value(item).ok()));
    }
    let mut entry: Entry = serde_json::from_value(value).ok()?;
    entry.message = entry.message.map(|message| js::trim(&message).into());
    entry.file_snapshots = snapshots;
    entry.skipped_files = (!skipped.is_empty()).then_some(skipped);
    Some(entry)
}

fn snapshot(mut snapshot: FileSnapshot) -> Option<FileSnapshot> {
    if js::trim(&snapshot.relative_path).is_empty() {
        return None;
    }
    if js::trim(&snapshot.encoding).is_empty() {
        snapshot.encoding = "utf8".into();
    }
    snapshot.deleted = snapshot.is_deleted();
    snapshot.change_type = snapshot.change_type.or(Some(if snapshot.deleted { ChangeType::Deleted } else { ChangeType::Modified }));
    (snapshot.renamed_from, snapshot.copied_from, snapshot.content) = (None, None, None);
    Some(snapshot)
}

/// The stack, newest first; damaged entries are left out.
pub fn load(store: &Path) -> Vec<Entry> {
    match durable::read(&index_path(store)).and_then(|mut file| file.remove("entries")) {
        Some(Value::Array(entries)) => entries.into_iter().filter_map(parse).collect(),
        _ => Vec::new(),
    }
}

pub fn save(store: &Path, entries: &[Entry]) -> anyhow::Result<()> {
    #[derive(Serialize)]
    struct File<'a> {
        entries: &'a [Entry],
    }
    durable::write(&index_path(store), &File { entries })
}

/// The blobs of parked changes, which garbage collection must keep.
pub fn blob_hashes(store: &Path) -> HashSet<String> {
    load(store).iter().flat_map(|entry| blobs::referenced(&entry.file_snapshots)).map(String::from).collect()
}

/// The checkpoints that parked changes start from, which retention must keep.
pub fn base_checkpoint_ids(store: &Path) -> HashSet<String> {
    load(store).into_iter().filter_map(|entry| entry.base_checkpoint_id).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_util::testing::TempDir;
    use std::fs;

    #[test]
    fn entries_come_back_and_damaged_ones_are_left_out() {
        let store = TempDir::new("stash");
        assert_eq!(load(store.path()), []);
        let hash = "a".repeat(64);
        let file = serde_json::json!({"schemaVersion": 1, "entries": [
            {
                "id": "st_1", "message": " wip ", "createdAt": "2026-08-17T00:00:00.000Z", "baseCheckpointId": "cp_1", "branchId": "",
                "fileSnapshots": [
                    {"relativePath": "a.ts", "hash": hash, "encoding": "utf8", "lastModified": "2026-08-17T00:00:00.000Z", "size": 3, "changeType": "created"},
                    {"relativePath": "gone.ts", "changeType": "deleted"},
                    {"relativePath": " "},
                    7,
                ],
                "skippedFiles": [{"path": "big", "reason": "too_large"}, {"path": "x", "reason": "?"}],
            },
            {"id": "other"},
            null,
        ]});
        fs::create_dir(store.path().join("stash")).unwrap();
        fs::write(index_path(store.path()), file.to_string()).unwrap();
        let entries = load(store.path());
        assert_eq!(entries.len(), 1);
        assert_eq!((entries[0].message.as_deref(), &entries[0].branch_id), (Some("wip"), &None));
        assert_eq!(entries[0].file_snapshots.len(), 2);
        assert!(entries[0].file_snapshots[1].deleted);
        assert_eq!(entries[0].skipped_files.as_ref().map(Vec::len), Some(1));
        assert_eq!(blob_hashes(store.path()), HashSet::from([hash]));
        assert_eq!(base_checkpoint_ids(store.path()), HashSet::from(["cp_1".into()]));

        save(store.path(), &entries).unwrap();
        assert_eq!(load(store.path()), entries);
        fs::write(index_path(store.path()), "[]").unwrap();
        assert_eq!(load(store.path()), []);
    }
}
