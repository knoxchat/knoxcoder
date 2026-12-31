// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! FIX-27: the parts of identifiers (`lex_extra`) for rows from before the column. Every update indexes its row again, so
//! a large brain is done in batches: one when it opens, one in every sleep cycle, until none is left.

use super::Db;
use crate::text::ident;
use anyhow::Result;

/// `LEX_BACKFILL_BATCH`, of a sleep cycle.
pub const BATCH: usize = 2000;
/// Small enough that opening the brain does not wait for it noticeably.
pub(super) const BATCH_AT_OPEN: usize = 500;

/// Fills in up to `limit` rows, half of them semantic. True when there may be more.
pub fn run(db: &Db, limit: usize) -> Result<bool> {
    let half = (limit / 2).max(1);
    let facts: Vec<(i64, Option<String>, Option<String>, Option<String>)> =
        db.rows("SELECT id, title, content, keywords FROM brain_semantic WHERE lex_extra IS NULL AND tombstoned_at IS NULL LIMIT ?", [half as i64])?;
    let turns: Vec<(i64, Option<String>)> = db
        .rows("SELECT id, content FROM brain_episodic WHERE lex_extra IS NULL AND tombstoned_at IS NULL LIMIT ?", [limit.saturating_sub(facts.len()) as i64])?;
    let done = facts.len() + turns.len();
    if done == 0 {
        return Ok(false);
    }
    db.atomic(|| {
        for (id, title, content, keywords) in &facts {
            let texts = [title, content, keywords].map(|text| text.as_deref().unwrap_or_default());
            db.run("UPDATE brain_semantic SET lex_extra = ? WHERE id = ?", (ident::parts_text(&texts), id))?;
        }
        for (id, content) in &turns {
            db.run("UPDATE brain_episodic SET lex_extra = ? WHERE id = ?", (ident::parts_text(&[content.as_deref().unwrap_or_default()]), id))?;
        }
        Ok(done >= limit)
    })
}
