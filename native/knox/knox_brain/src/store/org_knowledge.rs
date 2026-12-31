// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a Department landing does to the brain, and what undoing it takes back (ORG-184, ORG-185). Knowledge is corrected row
//! by row with the validity columns, never rolled back (`docs/org/memory-checkpoint.md`, section 4).
//!
//! Every statement touches only rows that the Department's own session wrote: never a user's fact, a row of another project,
//! or an id that was used again after a wipe.

use super::{Db, attribution, is_constraint, list, scope_tags};
use crate::provenance::{MemorySrc, can_supersede};
use crate::types::{CiteKind, MemoryKind};
use anyhow::Result;
use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClosedRow {
    pub id: i64,
    /// A reopen has to match it.
    pub closed_at: String,
}

/// Closes the rows filed from tickets whose landings are all undone. A row that also has a ticket that stands stays open.
pub fn close<S: AsRef<str>>(db: &Db, session_id: &str, ids: &[i64], dead_tickets: &[S]) -> Result<Vec<ClosedRow>> {
    let dead: HashSet<String> = dead_tickets.iter().filter_map(|ticket| scope_tags::tag(&format!("ticket:{}", ticket.as_ref()))).collect();
    let tags = scope_tags::of(db, MemoryKind::Semantic, ids)?;
    db.atomic(|| {
        let mut closed = Vec::new();
        for id in ids.iter().copied().collect::<BTreeSet<_>>() {
            let mut tickets = tags.get(&id).into_iter().flatten().filter(|tag| tag.starts_with("scope:ticket:")).peekable();
            if tickets.peek().is_none() || tickets.any(|ticket| !dead.contains(ticket)) {
                continue;
            }
            let changed = db.run(
                "UPDATE brain_semantic SET valid_to = datetime('now'), closed_at = datetime('now')
                  WHERE id = ? AND source_session_id = ? AND COALESCE(src, 'assistant') <> 'user'
                    AND tombstoned_at IS NULL AND (valid_to IS NULL OR datetime(valid_to) > datetime('now'))",
                (id, session_id),
            )?;
            if changed > 0 {
                let closed_at = db.value("SELECT closed_at FROM brain_semantic WHERE id = ?", [id])?.unwrap_or_default();
                closed.push(ClosedRow { id, closed_at });
            }
        }
        Ok(closed)
    })
}

/// A write that fails because the same fact was filed again meanwhile (one scope, one content) changed nothing.
fn unless_filed_again(changed: Result<u64>) -> Result<bool> {
    match changed {
        Ok(changed) => Ok(changed > 0),
        Err(error) if is_constraint(&error) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Reopens exactly these closures; the ids that are open again. One that was closed again since, superseded, or filed anew
/// stays closed.
pub fn reopen(db: &Db, session_id: &str, rows: &[ClosedRow]) -> Result<Vec<i64>> {
    let mut opened = Vec::new();
    for ClosedRow { id, closed_at } in rows {
        let changed = db.run(
            "UPDATE brain_semantic SET valid_to = NULL, closed_at = NULL
              WHERE id = ? AND source_session_id = ? AND closed_at = ? AND tombstoned_at IS NULL
                AND id NOT IN (SELECT old_id FROM brain_memory_supersessions)",
            (id, session_id, closed_at),
        );
        if unless_filed_again(changed)? {
            opened.push(*id);
        }
    }
    Ok(opened)
}

/// Whether the Department's row `new_id` may replace its row `old_id` (the order of trust, MEM-48).
pub fn may_supersede(db: &Db, session_id: &str, old_id: i64, new_id: i64) -> Result<bool> {
    let src = |id: i64| -> Result<Option<Option<MemorySrc>>> {
        let row: Option<(Option<String>,)> =
            db.row("SELECT src FROM brain_semantic WHERE id = ? AND source_session_id = ? AND tombstoned_at IS NULL", (id, session_id))?;
        Ok(row.map(|(src,)| src.as_deref().and_then(MemorySrc::parse)))
    };
    Ok(match (src(old_id)?, src(new_id)?) {
        (Some(old), Some(new)) if old_id != new_id => old != Some(MemorySrc::User) && can_supersede(new, old),
        _ => false,
    })
}

/// Undoes one supersession of a row of the Department; whether the row is open again.
pub fn unsupersede(db: &Db, session_id: &str, old_id: i64, new_id: i64) -> Result<bool> {
    let removed = db.run(
        "DELETE FROM brain_memory_supersessions WHERE old_id = ?1 AND new_id = ?2
            AND EXISTS (SELECT 1 FROM brain_semantic s WHERE s.id = ?1 AND s.source_session_id = ?3)",
        (old_id, new_id, session_id),
    )?;
    if removed == 0 {
        return Ok(false);
    }
    unless_filed_again(db.run(
        "UPDATE brain_semantic SET valid_to = NULL, closed_at = NULL WHERE id = ? AND source_session_id = ? AND tombstoned_at IS NULL",
        (old_id, session_id),
    ))
}

/// The titles of those that are not erased, for a prompt that lists memories by id.
pub fn titles(db: &Db, ids: &[i64]) -> Result<HashMap<i64, String>> {
    let rows: Vec<(i64, String)> =
        db.rows("SELECT id, title FROM brain_semantic WHERE id IN (SELECT value FROM json_each(?)) AND tombstoned_at IS NULL", [list(ids)])?;
    Ok(rows.into_iter().collect())
}

/// Takes back the credit of a turn whose landing was reverted; for how many memories. They go back to "cited, outcome
/// unknown": a revert alone does not say that a memory was wrong. What FSRS added stays and decays by itself.
pub fn withdraw_credit(db: &Db, turn_id: &str) -> Result<usize> {
    db.atomic(|| {
        let mut withdrawn = 0;
        for row in attribution::of_turn(db, turn_id)?.into_iter().filter(|row| row.helpful == Some(true)) {
            db.run("UPDATE brain_attribution SET helpful = NULL WHERE id = ?", [row.id])?;
            let kind = match row.mem_type {
                CiteKind::Recipe => None,
                CiteKind::Semantic => Some(MemoryKind::Semantic),
                CiteKind::Episodic => Some(MemoryKind::Episodic),
            };
            match (kind, row.mem_id.parse()) {
                (Some(kind), Ok(id)) => attribution::count_use(db, kind, id, -1.0, 0.0)?,
                (Some(_), Err(_)) => None,
                (None, _) => attribution::count_recipe_use(db, &row.mem_id, -1.0, 0.0)?,
            };
            withdrawn += 1;
        }
        Ok(withdrawn)
    })
}

/// Gives the pointer of a checkpoint that was made with no chat open, and so belongs to no project, to the Department.
pub fn adopt_checkpoint_leaf(db: &Db, leaf_id: i64, session_id: &str) -> Result<()> {
    db.run("UPDATE brain_episodic SET session_id = ? WHERE id = ? AND session_id LIKE 'checkpoint:%' AND tombstoned_at IS NULL", (session_id, leaf_id))?;
    Ok(())
}
