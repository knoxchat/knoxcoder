// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which fact replaced which (MC-52, MEM-26, MEM-50). The old one stays queryable by id; retrieval leaves it out.

use super::{Db, list};
use crate::project::is_user_global;
use crate::provenance::{MemorySrc, can_supersede};
use crate::text::words::jaccard;
use crate::types::SemanticCategory;
use anyhow::Result;
use knox_util::js;
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

/// The reason stored with a supersession names no text of either memory (FIX-17), so erasing one erases what was said of it.
pub const CONTRADICTS: &str = "contradicts";
const SUBJECT_OVERLAP_MIN: f64 = 0.5;

/// A decision or preference that may replace, or be replaced.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Claim {
    pub id: i64,
    pub category: SemanticCategory,
    pub title: String,
    pub content: String,
    pub created_at: Option<String>,
    pub src: Option<MemorySrc>,
    /// The project of the fact; `None` when the caller does not know it.
    pub scope_key: Option<String>,
}

pub const fn can_contradict(category: SemanticCategory) -> bool {
    matches!(category, SemanticCategory::Decision | SemanticCategory::Preference)
}

fn title_words(text: &str) -> HashSet<String> {
    static OTHER: LazyLock<Regex> = LazyLock::new(|| js::regex(r"[^\p{L}\p{N}]+"));
    OTHER.split(&text.to_lowercase()).filter(|word| js::len(word) > 2).map(str::to_owned).collect()
}

/// The same kind of claim about the same subject, by the words of the title, with another content.
pub fn contradicts(next: &Claim, older: &Claim) -> bool {
    let same = |a: &str, b: &str| js::trim(&a.to_lowercase()) == js::trim(&b.to_lowercase());
    next.id != older.id
        && can_contradict(next.category)
        && next.category == older.category
        && !same(&next.content, &older.content)
        && (same(&next.title, &older.title) || jaccard(&title_words(&next.title), &title_words(&older.title)) >= SUBJECT_OVERLAP_MIN)
}

/// Closes the validity of `old_id` now. `closed_at` is when that was learned, so a question about what was known before
/// still sees the fact as open.
pub fn mark(db: &Db, old_id: i64, new_id: i64, reason: &str) -> Result<()> {
    if old_id == new_id {
        return Ok(());
    }
    db.atomic(|| {
        db.run(
            "INSERT INTO brain_memory_supersessions (old_id, new_id, reason) VALUES (?, ?, ?)
             ON CONFLICT(old_id) DO UPDATE SET new_id = excluded.new_id, reason = excluded.reason",
            (old_id, new_id, reason),
        )?;
        db.run(
            "UPDATE brain_semantic SET valid_to = COALESCE(valid_to, datetime('now')), closed_at = COALESCE(closed_at, datetime('now'))
              WHERE id = ? AND (valid_to IS NULL OR datetime(valid_to) > datetime('now'))",
            [old_id],
        )?;
        Ok(())
    })
}

/// Those of `ids` that were replaced.
pub fn superseded_among(db: &Db, ids: &[i64]) -> Result<HashSet<i64>> {
    let old = db.values("SELECT old_id FROM brain_memory_supersessions WHERE old_id IN (SELECT value FROM json_each(?))", [list(ids)])?;
    Ok(old.into_iter().collect())
}

/// Replaces the older claims that `next`, just stored, contradicts; their ids. A decision closes only decisions of its own
/// project (FIX-13), and a tool or a web page never closes what the user said (MEM-48).
pub fn replace_contradicted(db: &Db, next: &Claim) -> Result<Vec<i64>> {
    if !can_contradict(next.category) {
        return Ok(Vec::new());
    }
    let project = next.scope_key.as_deref().filter(|_| !is_user_global(next.category));
    let rows: Vec<(i64, SemanticCategory, String, String, Option<String>, Option<MemorySrc>)> = db.rows(
        "SELECT id, category, title, content, created_at, src FROM brain_semantic
          WHERE category = ?1 AND id != ?2 AND tombstoned_at IS NULL
            AND id NOT IN (SELECT old_id FROM brain_memory_supersessions)
            AND (?3 IS NULL OR COALESCE(scope_key, '') = ?3)",
        (next.category, next.id, project),
    )?;
    let mut replaced = Vec::new();
    for (id, category, title, content, created_at, src) in rows {
        let older = Claim { id, category, title, content, created_at, src, scope_key: None };
        let is_older = match (&older.created_at, &next.created_at) {
            (Some(older), Some(next)) => older <= next,
            _ => true,
        };
        if is_older && contradicts(next, &older) && can_supersede(next.src, older.src) {
            mark(db, id, next.id, CONTRADICTS)?;
            replaced.push(id);
        }
    }
    Ok(replaced)
}

/// FIX-17: older versions wrote part of the closed fact into the reason. The link stays, its text goes.
pub fn blank_reasons(db: &Db, ids: &[i64]) -> Result<()> {
    db.run(
        "UPDATE brain_memory_supersessions SET reason = ''
          WHERE old_id IN (SELECT value FROM json_each(?1)) OR new_id IN (SELECT value FROM json_each(?1))",
        [list(ids)],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claim(id: i64, category: SemanticCategory, title: &str, content: &str) -> Claim {
        Claim { id, category, title: title.into(), content: content.into(), ..Claim::default() }
    }

    #[test]
    fn the_same_subject_with_another_value_contradicts() {
        use SemanticCategory::{Decision, Fact, Preference};
        let next = claim(2, Decision, "Database engine choice", "Use PostgreSQL");
        for (older, found) in [
            (claim(1, Decision, "Database engine choice", "Use MySQL"), true),
            (claim(1, Decision, "database engine CHOICE ", "use postgresql"), false),
            (claim(1, Decision, "Choice of database engine", "Use MySQL"), true),
            (claim(1, Decision, "Logging format", "Use JSON"), false),
            (claim(1, Preference, "Database engine choice", "Use MySQL"), false),
            (claim(2, Decision, "Database engine choice", "Use MySQL"), false),
        ] {
            assert_eq!(contradicts(&next, &older), found, "{older:?}");
        }
        assert!(!contradicts(&claim(2, Fact, "Port", "80"), &claim(1, Fact, "Port", "81")));
    }
}
