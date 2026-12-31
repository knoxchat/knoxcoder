// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Archiving (MEM-72): out of the default search, reversible, nothing is lost. To forget is [`super::erasure`].

use super::{Db, audit, fts, list};
use crate::types::{MemoryKind, MemoryTier};
use anyhow::Result;
use serde_json::json;

/// Those of `ids` that the user did not pin.
pub fn without_pinned(db: &Db, ids: &[i64]) -> Result<Vec<i64>> {
    db.values(
        "SELECT DISTINCT value FROM json_each(?) WHERE value NOT IN (SELECT memory_id FROM brain_tags WHERE memory_type = 'semantic' AND tag = 'pinned')",
        [list(ids)],
    )
}

/// Archives the live ones of `ids`; how many. Pinned facts stay. `via` names the way in the audit log.
pub fn archive(db: &Db, kind: MemoryKind, ids: &[i64], via: &str) -> Result<usize> {
    let ids = if kind == MemoryKind::Semantic { without_pinned(db, ids)? } else { ids.to_vec() };
    db.atomic(|| {
        let live: Vec<(i64, String)> = db.rows(
            &format!("SELECT id, tier FROM {} WHERE id IN (SELECT value FROM json_each(?)) AND tombstoned_at IS NULL AND archived_at IS NULL", kind.table()),
            [list(&ids)],
        )?;
        let ids: Vec<i64> = live.iter().map(|(id, _)| *id).collect();
        db.run(
            &format!("UPDATE {} SET tier = 'frozen', archived_at = datetime('now') WHERE id IN (SELECT value FROM json_each(?))", kind.table()),
            [list(&ids)],
        )?;
        for (id, tier) in &live {
            audit::record(db, "archive", kind.as_str(), id, &json!({ "reason": "archive", "via": via, "previous_tier": tier }));
        }
        fts::freeze(db, kind, &ids)?;
        Ok(ids.len())
    })
}

fn tier_again(kind: MemoryKind, previous: Option<MemoryTier>) -> MemoryTier {
    previous.unwrap_or(if kind == MemoryKind::Semantic { MemoryTier::Hot } else { MemoryTier::Warm })
}

/// Makes an archived memory live again; whether it was archived.
pub fn restore(db: &Db, kind: MemoryKind, id: i64, previous: Option<MemoryTier>) -> Result<bool> {
    let tier = tier_again(kind, previous.filter(|tier| *tier != MemoryTier::Frozen));
    db.atomic(|| {
        let restored = db.run(
            &format!("UPDATE {} SET tier = ?, archived_at = NULL WHERE id = ? AND tombstoned_at IS NULL AND archived_at IS NOT NULL", kind.table()),
            (tier, id),
        )?;
        if restored > 0 {
            audit::record(db, "restore_archive", kind.as_str(), id, &json!({ "previous_tier": previous }));
            fts::thaw(db, kind, &[id])?;
        }
        Ok(restored > 0)
    })
}

/// Makes a memory live again that an old version marked as forgotten without blanking it. After MEM-73 a forgotten memory
/// has no text, and this does nothing.
pub fn restore_forgotten(db: &Db, kind: MemoryKind, id: i64, previous: Option<MemoryTier>) -> Result<bool> {
    let text = if kind == MemoryKind::Semantic { "title || content || keywords" } else { "content" };
    let restored = db.run(
        &format!(
            "UPDATE {} SET tombstoned_at = NULL, tombstone_reason = NULL, tier = ? WHERE id = ? AND tombstoned_at IS NOT NULL AND TRIM({text}) != ''",
            kind.table()
        ),
        (tier_again(kind, previous), id),
    )?;
    if restored > 0 {
        audit::record(db, "restore_tombstone", kind.as_str(), id, &json!({ "previous_tier": previous }));
    }
    Ok(restored > 0)
}
