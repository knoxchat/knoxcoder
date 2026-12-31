// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Tags and collections: how the user sorts memories.

use super::{Db, archive, fts, list};
use crate::types::{CollectionItem, MemoryCollection, MemoryKind, MemoryTag, MemoryTier, TaggedType};
use anyhow::{Context as _, Result};
use knox_util::js;
use std::collections::BTreeSet;

/// A pinned fact is always shown, and age, forget and TTL leave it alone.
pub const PINNED: &str = "pinned";
/// REL-14: the user said "Not relevant".
pub const MISMATCH: &str = "mismatch";

fn normalized(tag: &str) -> String {
    js::trim(&tag.to_lowercase()).to_owned()
}

/// The id of the tag, which may be there already.
pub fn add_tag(db: &Db, kind: TaggedType, id: i64, tag: &str) -> Result<i64> {
    let tag = normalized(tag);
    db.run("INSERT OR IGNORE INTO brain_tags (memory_type, memory_id, tag) VALUES (?, ?, ?)", (kind, id, &tag))?;
    db.value("SELECT id FROM brain_tags WHERE memory_type = ? AND memory_id = ? AND tag = ?", (kind, id, &tag))?.context("the new tag is gone")
}

pub fn remove_tag(db: &Db, kind: TaggedType, id: i64, tag: &str) -> Result<bool> {
    Ok(db.run("DELETE FROM brain_tags WHERE memory_type = ? AND memory_id = ? AND tag = ?", (kind, id, normalized(tag)))? > 0)
}

pub fn has_tag(db: &Db, kind: TaggedType, id: i64, tag: &str) -> Result<bool> {
    db.exists("SELECT 1 FROM brain_tags WHERE memory_type = ? AND memory_id = ? AND tag = ?", (kind, id, tag))
}

/// Pins facts: they are live, hot, important and always shown. How many of `ids` there are; a forgotten one has nothing left
/// to pin.
pub fn pin(db: &Db, ids: &[i64]) -> Result<usize> {
    db.atomic(|| {
        let mut pinned = 0;
        for id in ids.iter().copied().collect::<BTreeSet<_>>() {
            archive::restore_forgotten(db, MemoryKind::Semantic, id, Some(MemoryTier::Hot))?;
            let live = db.run(
                "UPDATE brain_semantic SET importance_score = MAX(importance_score, 0.95), tier = 'hot', archived_at = NULL, mismatch_until = NULL,
                   last_accessed_at = datetime('now')
                 WHERE id = ? AND tombstoned_at IS NULL",
                [id],
            )?;
            if live > 0 {
                fts::thaw(db, MemoryKind::Semantic, &[id])?;
                add_tag(db, TaggedType::Semantic, id, PINNED)?;
                remove_tag(db, TaggedType::Semantic, id, MISMATCH)?;
                pinned += 1;
            }
        }
        Ok(pinned)
    })
}

/// Takes the pin off facts; how many had it.
pub fn unpin(db: &Db, ids: &[i64]) -> Result<u64> {
    db.run("DELETE FROM brain_tags WHERE memory_type = 'semantic' AND tag = ? AND memory_id IN (SELECT value FROM json_each(?))", (PINNED, list(ids)))
}

pub fn tags_of(db: &Db, kind: TaggedType, id: i64) -> Result<Vec<MemoryTag>> {
    db.rows("SELECT * FROM brain_tags WHERE memory_type = ? AND memory_id = ?", (kind, id))
}

/// What has the tag.
pub fn tagged(db: &Db, tag: &str, kind: Option<TaggedType>, limit: i64) -> Result<Vec<MemoryTag>> {
    db.rows("SELECT * FROM brain_tags WHERE tag = ?1 AND (?2 IS NULL OR memory_type = ?2) LIMIT ?3", (normalized(tag), kind, limit))
}

pub fn create_collection(db: &Db, name: &str, description: &str) -> Result<i64> {
    db.insert("INSERT INTO brain_collections (name, description) VALUES (?, ?)", (name, description))
}

pub fn collections(db: &Db, limit: i64) -> Result<Vec<MemoryCollection>> {
    db.rows(
        "SELECT c.*, COUNT(ci.id) AS item_count
           FROM brain_collections c LEFT JOIN brain_collection_items ci ON c.id = ci.collection_id
          GROUP BY c.id ORDER BY c.updated_at DESC LIMIT ?",
        [limit],
    )
}

/// The id of the item, which may be there already.
pub fn add_to_collection(db: &Db, collection_id: i64, kind: TaggedType, id: i64) -> Result<i64> {
    db.atomic(|| {
        db.run("INSERT OR IGNORE INTO brain_collection_items (collection_id, memory_type, memory_id) VALUES (?, ?, ?)", (collection_id, kind, id))?;
        db.run("UPDATE brain_collections SET updated_at = datetime('now') WHERE id = ?", [collection_id])?;
        db.value("SELECT id FROM brain_collection_items WHERE collection_id = ? AND memory_type = ? AND memory_id = ?", (collection_id, kind, id))?
            .context("the new item is gone")
    })
}

pub fn collection_items(db: &Db, collection_id: i64) -> Result<Vec<CollectionItem>> {
    db.rows("SELECT * FROM brain_collection_items WHERE collection_id = ? ORDER BY added_at DESC", [collection_id])
}
