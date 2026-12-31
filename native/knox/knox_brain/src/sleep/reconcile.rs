// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Merging facts that say the same and closing those that a later one replaced. Nothing is deleted: a fact is closed with a
//! link to the one that stays, so it can be explained and undone.

use super::{Cancelled, done, rest};
use crate::llm::{Ask, NoAnswer};
use crate::project::is_user_global;
use crate::provenance::{Trust, can_supersede};
use crate::store::conflicts::{self, CHECKS_PER_RUN, CONFIDENCE_MIN, Opinion, ReviewStatus, Subject, Verdict};
use crate::store::supersession::{self, CONTRADICTS, Claim};
use crate::store::{Db, FromRow, reconcile};
use anyhow::Result;

/// From here on two facts are the same one.
const DUPLICATE: f64 = 0.85;
const NEEDS: usize = 400;
const MAX_TOKENS: u64 = 60;

struct Fact {
    claim: Claim,
    keywords: String,
    pinned: bool,
}

const OPEN: &str = "tombstoned_at IS NULL AND valid_to IS NULL AND id NOT IN (SELECT old_id FROM brain_memory_supersessions)";

impl FromRow for Fact {
    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        let claim = Claim {
            id: row.get("id")?,
            category: row.get("category")?,
            title: row.get("title")?,
            content: row.get("content")?,
            created_at: None,
            src: row.get("src")?,
            scope_key: row.get("scope")?,
        };
        Ok(Self { claim, keywords: row.get("words")?, pinned: row.get("pinned")? })
    }
}

fn facts(db: &Db, which: &str, value: impl rusqlite::ToSql) -> Result<Vec<Fact>> {
    let sql = format!(
        "SELECT id, category, title, content, src, COALESCE(keywords, '') AS words, COALESCE(scope_key, '') AS scope,
           EXISTS (SELECT 1 FROM brain_tags t WHERE t.memory_type = 'semantic' AND t.memory_id = brain_semantic.id AND t.tag = 'pinned') AS pinned
         FROM brain_semantic WHERE {which} ORDER BY id ASC"
    );
    db.rows(&sql, [value])
}

/// The open facts to look at: those of a conversation, else the newest 400. A new duplicate or contradiction involves a new
/// fact, and the oldest 400 never change (FIX-16).
fn window(db: &Db, session_id: Option<&str>) -> Result<Vec<Fact>> {
    match session_id {
        Some(session_id) => facts(db, &format!("{OPEN} AND source_session_id = ?"), session_id),
        None => facts(db, &format!("id IN (SELECT id FROM brain_semantic WHERE {OPEN} ORDER BY id DESC LIMIT ?)"), 400),
    }
}

/// The fact, unless it was closed or forgotten meanwhile.
fn open(db: &Db, id: i64) -> Result<Option<Fact>> {
    Ok(facts(db, "id = ? AND tombstoned_at IS NULL AND valid_to IS NULL", id)?.pop())
}

/// The one to keep first: the pinned one, else the more trusted one, else the older, which carries the outcomes.
fn survivor<'a>(a: &'a Fact, b: &'a Fact) -> (&'a Fact, &'a Fact) {
    let trust = Trust::default();
    let [of_a, of_b] = [a, b].map(|fact| fact.claim.src.unwrap_or_default());
    let keep_a = if a.pinned != b.pinned {
        a.pinned
    } else if trust.of(of_a) != trust.of(of_b) {
        trust.more_trusted(of_a, of_b)
    } else {
        a.claim.id < b.claim.id
    };
    if keep_a { (a, b) } else { (b, a) }
}

/// Merges near duplicates of one project (φ₇.1); how many were closed.
pub async fn merge_duplicates(ask: &Ask<'_>, session_id: Option<&str>) -> Result<usize, Cancelled> {
    let window = done("merging duplicates", ask.brain.db().and_then(|db| window(&db, session_id)));
    let mut merged = 0;
    for fact in window {
        merged += done("merging duplicates", ask.brain.db().and_then(|db| merge_into_one(&db, fact.claim.id)));
        rest(ask.cancel).await?;
    }
    Ok(merged)
}

fn merge_into_one(db: &Db, id: i64) -> Result<usize> {
    db.atomic(|| {
        let mut merged = 0;
        let Some(fact) = open(db, id)? else { return Ok(0) };
        let claim = &fact.claim;
        for duplicate in reconcile::duplicates(db, &claim.title, &fact.keywords, Some(claim.category), claim.scope_key.as_deref())? {
            if duplicate.id == id || duplicate.similarity < DUPLICATE {
                continue;
            }
            let Some(other) = open(db, duplicate.id)? else { continue };
            let (keep, close) = survivor(&fact, &other);
            if close.pinned {
                continue;
            }
            supersession::mark(db, close.claim.id, keep.claim.id, "duplicate")?;
            merged += 1;
            if close.claim.id == id {
                break;
            }
        }
        Ok(merged)
    })
}

/// Closes the facts that a later one contradicts (φ₇.2); how many.
pub async fn close_contradicted(ask: &Ask<'_>, session_id: Option<&str>) -> Result<usize, Cancelled> {
    let facts = done("looking for contradictions", ask.brain.db().and_then(|db| window(&db, session_id)));
    let (mut checks, mut closed) = (0, 0);
    for (at, older) in facts.iter().enumerate() {
        if older.pinned || !supersession::can_contradict(older.claim.category) {
            continue;
        }
        for newer in &facts[at + 1..] {
            if may_replace(&newer.claim, &older.claim) && done("a contradiction", close_if_replaced(ask, &older.claim, &newer.claim, &mut checks).await) {
                closed += 1;
                break;
            }
        }
        rest(ask.cancel).await?;
    }
    Ok(closed)
}

fn may_replace(newer: &Claim, older: &Claim) -> bool {
    let comparable = newer.category == older.category && (is_user_global(older.category) || newer.scope_key == older.scope_key);
    comparable && supersession::contradicts(newer, older) && can_supersede(newer.src, older.src)
}

/// NEW-06: the overlap of the titles only finds the pair. A model says whether both can be true before the older one is closed;
/// over the budget of this run both stay valid and the pair waits. Without an answer the overlap decides, as before.
async fn close_if_replaced(ask: &Ask<'_>, older: &Claim, newer: &Claim, checks: &mut usize) -> Result<bool> {
    if matches!(conflicts::status(&*ask.brain.db()?, older.id, newer.id)?, Some(ReviewStatus::Compatible | ReviewStatus::Pending)) {
        return Ok(false);
    }
    if *checks >= CHECKS_PER_RUN {
        return Ok(false);
    }
    *checks += 1;
    let opinion = match ask.complete(&conflicts::prompt(&subject(older), &subject(newer))?, NEEDS, MAX_TOKENS).await {
        // One that cannot be read is an unsure opinion, not a missing model.
        Ok(answer) => Some(conflicts::parse_opinion(&answer).unwrap_or_default()),
        Err(NoAnswer::Cancelled) => return Ok(false),
        Err(reason) => {
            reason.note("no opinion about a contradiction");
            None
        }
    };
    let db = ask.brain.db()?;
    db.atomic(|| {
        for claim in [older, newer] {
            // Edited, closed or forgotten meanwhile: the opinion is about something else.
            if open(&db, claim.id)?.is_none_or(|now| now.claim != *claim) {
                return Ok(false);
            }
        }
        if let Some(opinion) = opinion {
            let status = judge(opinion);
            conflicts::record(&db, older.id, newer.id, opinion, status)?;
            if status != ReviewStatus::Resolved {
                return Ok(false);
            }
        }
        supersession::mark(&db, older.id, newer.id, CONTRADICTS)?;
        Ok(true)
    })
}

/// Resolved: the older one is closed. Pending: the user decides.
fn judge(opinion: Opinion) -> ReviewStatus {
    match opinion.verdict {
        Verdict::Conflict if opinion.confidence >= CONFIDENCE_MIN => ReviewStatus::Resolved,
        Verdict::Compatible if opinion.confidence >= CONFIDENCE_MIN => ReviewStatus::Compatible,
        _ => ReviewStatus::Pending,
    }
}

fn subject(claim: &Claim) -> Subject {
    Subject { id: claim.id, category: claim.category.to_string(), title: claim.title.clone(), content: claim.content.clone() }
}
