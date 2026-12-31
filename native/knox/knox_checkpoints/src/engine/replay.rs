// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The files at a checkpoint, from the changes of the checkpoints before it (`checkpointReplay.ts`).

use super::Engine;
use super::branch::lineage;
use super::manifest::{BATCH, LoadError};
use crate::model::FileSnapshot;
use crate::store::blobs;
use crate::store::encoding::Encoding;
use crate::store::encryption::Key;
use anyhow::anyhow;
use indexmap::IndexMap;
use knox_util::crypto;
use std::path::Path;

/// One file at a checkpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileState {
    /// The blob.
    pub hash: Option<String>,
    pub encoding: String,
    pub size: u64,
    /// Instead of the blob in manifests of schema 1.
    pub content: Option<String>,
}

/// Path with `/` → file.
pub type Tree = IndexMap<String, FileState>;

/// Applies the changes of the next checkpoint.
pub fn apply(tree: &mut Tree, files: &[FileSnapshot]) {
    for snapshot in files {
        let path = snapshot.posix_path();
        match FileState::of(snapshot) {
            Some(file) => tree.insert(path, file),
            None => tree.shift_remove(&path),
        };
    }
}

impl FileState {
    /// `None` when the checkpoint deleted the file.
    pub fn of(snapshot: &FileSnapshot) -> Option<Self> {
        let encoding = if snapshot.encoding.is_empty() { "utf8" } else { &snapshot.encoding };
        let hash = snapshot.hash.clone().filter(|hash| !hash.is_empty());
        (!snapshot.is_deleted()).then(|| Self { hash, encoding: encoding.into(), size: snapshot.size, content: snapshot.content.clone() })
    }

    pub fn encoding(&self) -> Encoding {
        Encoding::parse(&self.encoding)
    }

    /// The bytes, checked against their hash.
    pub fn bytes(&self, store: &Path, key: Option<&Key>) -> anyhow::Result<Vec<u8>> {
        match (&self.hash, &self.content) {
            (Some(hash), _) => blobs::get(store, hash, key),
            (None, Some(content)) => Ok(self.encoding().encode(content)),
            (None, None) => Err(anyhow!("the snapshot has no blob hash or content")),
        }
    }

    /// Whether `bytes` are its contents.
    pub fn is(&self, bytes: &[u8]) -> bool {
        match &self.hash {
            Some(hash) => crypto::sha256_hex(bytes) == *hash,
            None => self.content.as_ref().is_some_and(|content| self.encoding().encode(content) == bytes),
        }
    }
}

impl Engine {
    /// The files at a checkpoint. `None` when this folder has no such checkpoint, an error when one on the way to it is
    /// damaged. A checkpoint without a file was deleted by another window, which gave its files to the next one.
    pub fn state_at(&self, id: &str) -> Result<Option<Tree>, LoadError> {
        let line: Vec<String> = {
            let history = self.history();
            let Some(line) = lineage(&history, id) else { return Ok(None) };
            line.into_iter().map(|checkpoint| checkpoint.id.clone()).collect()
        };
        let mut tree = Tree::new();
        for batch in line.chunks(BATCH) {
            for loaded in self.load_all(batch) {
                match loaded {
                    Ok(manifest) => apply(&mut tree, &manifest.file_snapshots),
                    Err(LoadError::NotFound) => {}
                    Err(error) => return Err(error),
                }
            }
        }
        Ok(Some(tree))
    }
}

/// The changes of two checkpoints as one, so that the earlier one can be deleted. The later one wins, also with deletions.
pub fn fold(earlier: Vec<FileSnapshot>, later: Vec<FileSnapshot>) -> Vec<FileSnapshot> {
    let merged: IndexMap<String, FileSnapshot> = earlier.into_iter().chain(later).map(|snapshot| (snapshot.posix_path(), snapshot)).collect();
    merged.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn replay<'a>(checkpoints: impl IntoIterator<Item = &'a [FileSnapshot]>) -> Tree {
        let mut tree = Tree::new();
        checkpoints.into_iter().for_each(|files| apply(&mut tree, files));
        tree
    }

    fn snapshots(files: Value) -> Vec<FileSnapshot> {
        serde_json::from_value(files).unwrap()
    }

    fn contents(tree: &Tree) -> Vec<(&str, &str, &str)> {
        tree.iter().map(|(path, file)| (path.as_str(), file.content.as_deref().unwrap_or_default(), file.encoding.as_str())).collect()
    }

    #[test]
    fn creates_changes_and_deletions_give_the_whole_state() {
        let first = snapshots(json!([
            {"relativePath": "a.ts", "content": "v1", "encoding": "utf8", "changeType": "created"},
            {"relativePath": "b.ts", "content": "keep", "encoding": "utf8", "changeType": "created"},
        ]));
        let second = snapshots(json!([
            {"relativePath": "a.ts", "content": "v2", "encoding": "utf8", "changeType": "modified"},
            {"relativePath": "b.ts", "content": "", "encoding": "utf8", "deleted": true, "changeType": "deleted"},
            {"relativePath": "c.ts", "content": "new", "encoding": "base64", "changeType": "created"},
            {"relativePath": "x.md", "content": "# hi"},
        ]));
        let tree = replay([&first[..], &second]);
        assert_eq!(contents(&tree), [("a.ts", "v2", "utf8"), ("c.ts", "new", "base64"), ("x.md", "# hi", "utf8")]);
    }

    #[test]
    fn windows_paths_are_the_same_files() {
        let old = snapshots(json!([{"relativePath": "src\\b.ts", "content": "world\n", "encoding": "utf8"}]));
        assert_eq!(contents(&replay([&old[..]])), [("src/b.ts", "world\n", "utf8")]);
        let new = snapshots(json!([{"relativePath": "src/b.ts", "content": "new", "encoding": "utf8"}]));
        assert_eq!(fold(old, new.clone()), new);
    }

    #[test]
    fn folding_a_checkpoint_into_the_next_keeps_the_state() {
        let older = snapshots(json!([
            {"relativePath": "kept.ts", "hash": "aaa", "encoding": "utf8", "changeType": "created"},
            {"relativePath": "overridden.ts", "hash": "bbb-old", "encoding": "utf8", "changeType": "created"},
            {"relativePath": "deleted.ts", "hash": "ccc", "encoding": "utf8", "changeType": "created"},
        ]));
        let newer = snapshots(json!([
            {"relativePath": "overridden.ts", "hash": "bbb-new", "encoding": "utf8", "changeType": "modified"},
            {"relativePath": "deleted.ts", "encoding": "utf8", "deleted": true, "changeType": "deleted"},
            {"relativePath": "only-newer.ts", "hash": "ddd", "encoding": "utf8", "changeType": "created"},
        ]));
        let folded = fold(older.clone(), newer.clone());
        assert_eq!(folded.iter().map(|file| file.relative_path.as_str()).collect::<Vec<_>>(), ["kept.ts", "overridden.ts", "deleted.ts", "only-newer.ts"]);
        let tree = replay([&folded[..]]);
        assert_eq!(tree, replay([&older[..], &newer]));
        assert_eq!(tree["kept.ts"].hash.as_deref(), Some("aaa"));
    }
}
