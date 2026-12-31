// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Semantic memory: facts, decisions, preferences and what else is worth keeping.
//!
//! Every write goes through [`super::reconcile`], which decides whether a text is a new fact. The functions here read, edit
//! and search.

use super::lexical::{Document, Terms, rank};
use super::reconcile::Draft;
use super::{Db, Filter, attribution, audit, filters, fts, is_constraint, like, list, organization, tiers};
use crate::forgetting::{self, DEFAULT_DIFFICULTY, Leaf, resolve_stability};
use crate::provenance::MemorySrc;
use crate::text::{ident, minhash, sanitize, valence, when};
use crate::tiers::classify_new;
use crate::types::{MemoryKind, MemoryRef, SemanticCategory, SemanticMemory, StoreInput, TaggedType, UpdateSemanticInput};
use crate::{slots, time, value};
use anyhow::Result;
use knox_util::{clock, js};
use serde_json::json;

pub fn get(db: &Db, id: i64) -> Result<Option<SemanticMemory>> {
    db.row("SELECT * FROM brain_semantic WHERE id = ?", [id])
}

/// What was learned in a session, oldest first.
pub fn of_session(db: &Db, session_id: &str, limit: i64) -> Result<Vec<SemanticMemory>> {
    let sql = format!("SELECT * FROM brain_semantic WHERE source_session_id = ? AND {} ORDER BY created_at ASC LIMIT ?", filters::live(""));
    db.rows(&sql, (session_id, limit))
}

/// Facts as they were (MEM-50), of these sessions or of all. A superseded fact is included when it was valid at the time.
pub fn as_of(db: &Db, time: &filters::Bitemporal, sessions: Option<&[String]>, limit: i64) -> Result<Vec<SemanticMemory>> {
    let mut filter = time.filter("");
    filter.and("tombstoned_at IS NULL");
    if let Some(sessions) = sessions {
        filter.and_with("source_session_id IN (SELECT value FROM json_each(?))", list(sessions));
    }
    db.rows(&format!("SELECT * FROM brain_semantic WHERE {} ORDER BY created_at ASC, id ASC LIMIT ?", filter.sql()), filter.params([limit.max(1)]))
}

/// Notes that these were put into a prompt, for the calibration (MEM-16, REL-12). Being shown is no use: it changes no
/// strength and no time of access. Only what passed the gate and reached the context counts, never a list of candidates.
pub fn count_inject(db: &Db, ids: &[i64]) -> Result<()> {
    db.run("UPDATE brain_semantic SET inject_count = COALESCE(inject_count, 0) + 1 WHERE id IN (SELECT value FROM json_each(?))", [list(ids)])?;
    Ok(())
}

pub fn is_pinned(db: &Db, id: i64) -> Result<bool> {
    organization::has_tag(db, TaggedType::Semantic, id, organization::PINNED)
}

// ── Writing ───────────────────────────────────────────────────────────────

/// The stability of the best of the memories that a summary or an insight stands for.
fn stability_of_sources(db: &Db, new: &StoreInput) -> Result<Option<f64>> {
    if !matches!(new.category, SemanticCategory::Summary | SemanticCategory::Insight) {
        return Ok(None);
    }
    let mut best: Option<f64> = None;
    let parent = new.parent_id.map(MemoryRef::semantic);
    for source in parent.iter().chain(&new.summary_of).filter(|source| source.id > 0) {
        let row: Option<(Option<f64>, Leaf)> = match source.kind {
            MemoryKind::Semantic => db
                .row::<(Option<f64>, SemanticCategory)>("SELECT stability, category FROM brain_semantic WHERE id = ?", [source.id])?
                .map(|(stability, category)| (stability, Leaf::Semantic(category))),
            MemoryKind::Episodic => {
                db.row::<(Option<f64>,)>("SELECT stability FROM brain_episodic WHERE id = ?", [source.id])?.map(|(stability,)| (stability, Leaf::Episodic))
            }
        };
        if let Some((stability, leaf)) = row {
            let stability = resolve_stability(stability, leaf);
            best = Some(best.map_or(stability, |best| best.max(stability)));
        }
    }
    Ok(best)
}

/// Writes a fact that is not known yet, without looking for one like it. The same text in the same project twice is one row
/// (MEM-51): the id of the one that is there.
pub fn insert(db: &Db, new: &StoreInput) -> Result<i64> {
    insert_draft(db, &Draft::new(db, new, new.src.unwrap_or_default())?)
}

pub(super) fn insert_draft(db: &Db, draft: &Draft<'_>) -> Result<i64> {
    let Draft { new, title, content, .. } = draft;
    if let Some(id) = draft.same(db)? {
        return Ok(id);
    }
    let now = clock::now_ms();
    let expires_at = new.ttl_days.filter(|days| days.is_finite() && *days != 0.0).map(|days| js::iso_string(now + (days * time::DAY_MS) as i64));
    let importance = new.importance.unwrap_or(0.5);
    let valence = new.emotional_valence.unwrap_or_else(|| valence::feeling(content));
    let salience = new.salience.unwrap_or_else(|| valence::salience(content, "assistant", importance));
    let session = new.session_id.as_deref().filter(|session| !session.is_empty());
    let topic = match (new.topic_id, session) {
        (None, Some(session)) => super::topics::latest_topic(db, session)?.map(|topic| topic.id),
        (topic, _) => topic,
    };
    let task = match (&new.task_id, session) {
        (None, Some(session)) => super::topics::current_task(db, session)?.map(|task| task.id),
        (task, _) => task.clone(),
    };
    let leaf = Leaf::Semantic(new.category);
    let inherited = forgetting::inherited_stability(leaf, stability_of_sources(db, new)?);
    let stability = inherited.unwrap_or_else(|| forgetting::initial_stability(leaf, Some(importance)));
    let config = db.config();
    let tier = classify_new(leaf, importance, Some(stability), &value::Params::from(&*config));
    let keywords = new.keywords.as_deref().unwrap_or_default();
    // NEW-03: "since March" is valid from March. `recorded_at` stays now: valid time is when it was true, transaction time
    // when it was learned.
    let valid_from = when::stated_valid_from(&format!("{title}. {content}"), now).map(time::to_sqlite);
    let inserted = db.insert(
        "INSERT INTO brain_semantic (category, title, content, source_session_id, keywords, importance_score, emotional_valence, salience, expires_at,
           topic_id, task_id, summary_of, parent_id, stability, difficulty, i0, valid_from, tier, src, recorded_at, content_hash, scope_key, minhash,
           lex_extra, slot_key, slot_single)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, COALESCE(?, datetime('now')), ?, ?, datetime('now'), ?, ?, ?, ?, ?, ?)",
        rusqlite::params![
            new.category,
            title,
            content,
            new.session_id,
            keywords,
            importance,
            valence,
            salience,
            expires_at,
            topic,
            task,
            super::tree::sources_json(&new.summary_of)?,
            new.parent_id,
            stability,
            DEFAULT_DIFFICULTY,
            importance,
            valid_from,
            tier,
            draft.src,
            draft.hash,
            draft.scope,
            minhash::encode(&format!("{title} {keywords} {content}"), minhash::Params::from(&*config)),
            ident::parts_text(&[title, content, keywords]),
            draft.slot.as_ref().map(|(key, _)| key),
            draft.slot.as_ref().map(|(_, single)| *single),
        ],
    );
    match inserted {
        // Another window wrote the same fact in between.
        Err(error) if is_constraint(&error) => draft.same(db)?.ok_or(error),
        inserted => inserted,
    }
}

/// Changes what a row says (T2); whether it exists. All that is derived from the text follows it (FIX-12, FIX-27).
pub fn update(db: &Db, edit: &UpdateSemanticInput) -> Result<bool> {
    let Some(before) = get(db, edit.id)? else { return Ok(false) };
    let title = sanitize::enforce(&edit.title, "semantic.title")?;
    let content = sanitize::enforce(&edit.content, "semantic.content")?;
    let keywords = edit.keywords.as_ref().unwrap_or(&before.keywords);
    let slot = slots::detect(edit.category, &title, &content).and_then(|slot| Some((slot.key()?, slot.single)));
    let signature = minhash::encode(&format!("{title} {keywords} {content}"), minhash::Params::from(&*db.config()));
    let write = |hash: Option<String>| {
        db.run(
            "UPDATE brain_semantic SET category = ?, title = ?, content = ?, keywords = ?, content_hash = ?, minhash = ?, lex_extra = ?,
               expansion_terms = NULL, slot_key = COALESCE(?, slot_key), slot_single = COALESCE(?, slot_single)
             WHERE id = ?",
            (
                edit.category,
                &title,
                &content,
                keywords,
                hash,
                &signature,
                ident::parts_text(&[&title, &content, keywords]),
                slot.as_ref().map(|(key, _)| key),
                slot.as_ref().map(|(_, single)| *single),
                edit.id,
            ),
        )
    };
    match write(Some(super::reconcile::content_hash(edit.category, &content))) {
        // Another valid fact of the project says the same, word for word: the edit stands and that row keeps the hash.
        Err(error) if is_constraint(&error) => write(None)?,
        written => written?,
    };
    audit::record(db, "update", "semantic", edit.id, &json!({ "category": edit.category, "title": title }));
    Ok(true)
}

/// REL-14: the user said that a memory is not relevant here. It is demoted for the topic until the time is over and counts
/// as one unhelpful use (FIX-39), but keeps its strength: it may be true and only off topic. Whether it exists.
pub fn mark_mismatch(db: &Db, id: i64, topic_id: Option<i64>, days: f64) -> Result<bool> {
    let until = js::iso_string(clock::now_ms() + (days * time::DAY_MS) as i64);
    db.atomic(|| {
        let marked = db.run(
            "UPDATE brain_semantic SET mismatch_count = COALESCE(mismatch_count, 0) + 1, mismatch_until = ?, mismatch_topic_id = ? WHERE id = ?",
            (until, topic_id, id),
        )?;
        if marked == 0 {
            return Ok(false);
        }
        organization::add_tag(db, TaggedType::Semantic, id, organization::MISMATCH)?;
        attribution::count_use(db, MemoryKind::Semantic, id, 0.0, 1.0)?;
        Ok(true)
    })
}

/// The same fact from a more trusted source is theirs now. Trust only ever rises here.
pub(super) fn raise_src(db: &Db, id: i64, src: MemorySrc) -> Result<()> {
    let Some(memory) = get(db, id)? else { return Ok(()) };
    if db.config().trust().more_trusted(src, memory.src.unwrap_or_default()) {
        db.run("UPDATE brain_semantic SET src = ? WHERE id = ?", (src, id))?;
    }
    Ok(())
}

// ── Search ────────────────────────────────────────────────────────────────

/// The facts that share words with a query, best first. A list of candidates: it changes nothing. A query without words
/// lists the newest.
pub fn search(db: &Db, query: &str, category: Option<SemanticCategory>, limit: usize) -> Result<Vec<SemanticMemory>> {
    let terms = Terms::of(query);
    // More than asked for, to rank them.
    let fetched = (limit * 3).max(30) as i64;
    let mut filter = Filter::new(filters::not_expired("s"));
    filter.and(filters::current(MemoryKind::Semantic, "s"));
    if let Some(category) = category {
        filter.and_with("s.category = ?", category.as_str().to_owned());
    }
    let rows: Vec<SemanticMemory> = if let Some(wanted) = terms.fts_query(false) {
        // MATCH first, in a CTE, and CROSS JOIN: the other conditions would walk the table (P1-5).
        let sql = format!(
            "WITH hits AS (
               SELECT rowid AS id, bm25({fts}, 5.0, 1.0, 3.0, 0.5) AS rank FROM {fts} WHERE {fts} MATCH ? ORDER BY rank LIMIT ?
             )
             SELECT s.* FROM hits CROSS JOIN brain_semantic s ON s.id = hits.id WHERE {} ORDER BY hits.rank LIMIT ?",
            filter.sql(),
            fts = fts::SEMANTIC
        );
        fts::search(db, || db.rows(&sql, filter.params_after([wanted.clone().into(), (fetched * 10).into()], [fetched])))?
    } else {
        filter.and_any(
            r"(LOWER(s.title) LIKE ? ESCAPE '\' OR LOWER(s.content) LIKE ? ESCAPE '\' OR LOWER(s.keywords) LIKE ? ESCAPE '\')",
            terms.iter().map(like),
        );
        db.rows(&format!("SELECT s.* FROM brain_semantic s WHERE {} ORDER BY s.id DESC LIMIT ?", filter.sql()), filter.params([fetched]))?
    };
    let pinned = tiers::pinned(db)?;
    Ok(rank(rows, &terms, limit, |memory| Document {
        title: memory.title.to_lowercase(),
        text: format!("{} {} {}", memory.title, memory.content, memory.keywords).to_lowercase(),
        length: js::len(&memory.title) + js::len(&memory.content) + js::len(&memory.keywords),
        // A pin wins ties. It is not strength (MEM-16, MEM-21).
        boost: if pinned.contains(&memory.id) { 2.0 } else { 0.0 },
    }))
}
