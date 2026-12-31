// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! NEW-02: what a memory was derived from.
//!
//! A derived memory takes the lowest trust among its sources, so content gains no trust by passing through a model. When a
//! source is forgotten, what was derived from it is forgotten too, transitively. A fact can be derived more than once (said
//! again in another conversation): it stays while one derivation has all its sources. A memory with no derivation on record
//! (stored by the user, imported) is never forgotten this way.

use super::{Db, list};
use crate::provenance::{MemorySrc, Trust};
use crate::types::{MemoryKind, MemoryRef};
use anyhow::Result;

/// Most sources recorded for one derivation.
pub const SOURCES_MAX: usize = 24;

fn distinct(sources: &[MemoryRef], own_id: Option<i64>) -> Vec<MemoryRef> {
    let mut refs: Vec<MemoryRef> = Vec::new();
    for source in sources {
        if source.id > 0 && own_id.map(MemoryRef::semantic) != Some(*source) && !refs.contains(source) {
            refs.push(*source);
        }
    }
    refs.truncate(SOURCES_MAX);
    refs
}

/// The least trusted among the writer and the sources.
pub fn lowest_trust(db: &Db, writer: MemorySrc, sources: &[MemoryRef]) -> Result<MemorySrc> {
    let trust = Trust::default();
    let mut lowest = writer;
    let sources = distinct(sources, None);
    for kind in [MemoryKind::Semantic, MemoryKind::Episodic] {
        let ids = list(sources.iter().filter(|source| source.kind == kind).map(|source| source.id));
        let of: Vec<(Option<MemorySrc>,)> = db.rows(&format!("SELECT src FROM {} WHERE id IN (SELECT value FROM json_each(?))", kind.table()), [ids])?;
        for (src,) in of {
            let src = src.unwrap_or_default();
            if trust.more_trusted(lowest, src) {
                lowest = src;
            }
        }
    }
    Ok(lowest)
}

/// Records one derivation of a fact. False when there was nothing to record.
pub fn add(db: &Db, memory_id: i64, sources: &[MemoryRef]) -> Result<bool> {
    let sources = distinct(sources, Some(memory_id));
    if sources.is_empty() {
        return Ok(false);
    }
    let derivation = 1 + db.count("SELECT COALESCE(MAX(derivation), 0) FROM brain_memory_sources WHERE memory_id = ?", [memory_id])?;
    for source in sources {
        db.run(
            "INSERT OR IGNORE INTO brain_memory_sources (memory_id, derivation, source_type, source_id) VALUES (?, ?, ?, ?)",
            (memory_id, derivation, source.kind, source.id),
        )?;
    }
    Ok(true)
}

pub fn is_derived(db: &Db, memory_id: i64) -> Result<bool> {
    db.exists("SELECT 1 FROM brain_memory_sources WHERE memory_id = ?", [memory_id])
}

/// Voids every derivation that used one of these sources, which were just forgotten. Returns the facts with none left.
pub fn void_sources(db: &Db, kind: MemoryKind, ids: &[i64]) -> Result<Vec<i64>> {
    let of_these = "source_type = ? AND source_id IN (SELECT value FROM json_each(?))";
    let used: Vec<i64> = db.values(&format!("SELECT DISTINCT memory_id FROM brain_memory_sources WHERE {of_these} ORDER BY memory_id"), (kind, list(ids)))?;
    db.run(
        &format!("DELETE FROM brain_memory_sources WHERE (memory_id, derivation) IN (SELECT memory_id, derivation FROM brain_memory_sources WHERE {of_these})"),
        (kind, list(ids)),
    )?;
    db.values("SELECT value FROM json_each(?) WHERE value NOT IN (SELECT memory_id FROM brain_memory_sources)", [list(used)])
}

/// A forgotten memory needs no derivations of its own.
pub fn drop_of(db: &Db, memory_ids: &[i64]) -> Result<()> {
    db.run("DELETE FROM brain_memory_sources WHERE memory_id IN (SELECT value FROM json_each(?))", [list(memory_ids)])?;
    Ok(())
}
