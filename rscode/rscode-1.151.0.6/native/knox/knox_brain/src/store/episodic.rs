// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Episodic memory: the turns of the conversations, and the pointers that a checkpoint or a tool leaves among them.

use super::lexical::{Document, Terms, rank};
use super::{Db, Filter, compression, filters, fts, like, sessions};
use crate::forgetting::{DEFAULT_DIFFICULTY, Leaf, initial_stability};
use crate::provenance::MemorySrc;
use crate::text::{ident, minhash, sanitize, valence};
use crate::tiers::classify_new;
use crate::types::{EmotionalValence, EpisodicMemory, EpisodicType, MemoryKind};
use crate::value;
use anyhow::Result;
use knox_util::js;
use serde_json::{Map, Value};

#[derive(Clone, Debug, Default)]
pub struct NewTurn<'a> {
    pub session_id: &'a str,
    pub kind: EpisodicType,
    pub role: &'a str,
    pub content: &'a str,
    pub token_count: i64,
    /// 0.5 when absent.
    pub importance: Option<f64>,
    /// `src` in it says where the content is from; else the role does.
    pub metadata: Map<String, Value>,
    pub valence: Option<EmotionalValence>,
    pub salience: Option<f64>,
}

/// Records a turn. The scanner cleans the text and never refuses it: the conversation itself is no instruction to the brain.
pub fn add(db: &Db, turn: &NewTurn<'_>) -> Result<i64> {
    let content = sanitize::scan(turn.content).cleaned;
    let importance = turn.importance.unwrap_or(0.5);
    let valence = turn.valence.unwrap_or_else(|| valence::feeling(&content));
    let salience = turn.salience.unwrap_or_else(|| valence::salience(&content, turn.role, importance));
    let stability = initial_stability(Leaf::Episodic, Some(importance));
    let config = db.config();
    let tier = classify_new(Leaf::Episodic, importance, Some(stability), &value::Params::from(&*config));
    let named = turn.metadata.get("src").and_then(Value::as_str).and_then(MemorySrc::normalize);
    let src = named.unwrap_or_else(|| MemorySrc::from_role(turn.role, turn.kind.as_str()));
    db.atomic(|| {
        if sessions::get(db, turn.session_id)?.is_none() {
            sessions::create(db, turn.session_id, "Auto-created session", "")?;
        }
        let id = db.insert(
            "INSERT INTO brain_episodic (session_id, type, role, content, token_count, importance_score, emotional_valence, salience, metadata,
               stability, difficulty, i0, valid_from, tier, src, recorded_at, minhash, lex_extra)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, datetime('now'), ?, ?, datetime('now'), ?, ?)",
            (
                turn.session_id,
                turn.kind,
                turn.role,
                &content,
                turn.token_count,
                importance,
                valence,
                salience,
                js::stringify(&turn.metadata)?,
                stability,
                DEFAULT_DIFFICULTY,
                importance,
                tier,
                src,
                minhash::encode(&content, minhash::Params::from(&*config)),
                ident::parts_text(&[&content]),
            ),
        )?;
        db.run("UPDATE brain_sessions SET message_count = message_count + 1, updated_at = datetime('now') WHERE id = ?", [turn.session_id])?;
        Ok(id)
    })
}

pub fn get(db: &Db, id: i64) -> Result<Option<EpisodicMemory>> {
    db.row("SELECT * FROM brain_episodic WHERE id = ?", [id])
}

/// MEM-38: a file checkpoint has one pointer leaf.
pub fn checkpoint_leaf(db: &Db, workspace_checkpoint_id: &str) -> Result<Option<EpisodicMemory>> {
    let id = js::trim(workspace_checkpoint_id);
    if id.is_empty() {
        return Ok(None);
    }
    db.row(
        "SELECT * FROM brain_episodic WHERE tombstoned_at IS NULL AND json_extract(metadata, '$.kind') = 'checkpoint'
            AND json_extract(metadata, '$.workspaceCheckpointId') = ? ORDER BY id ASC LIMIT 1",
        [id],
    )
}

/// The parts of a turn that change with its text; `None` leaves one as it is.
#[derive(Clone, Debug, Default)]
pub struct Rewrite<'a> {
    pub content: &'a str,
    pub metadata: Option<&'a Map<String, Value>>,
    pub token_count: Option<i64>,
    pub importance: Option<f64>,
}

/// Replaces the text of a turn, and what was derived from it; whether it was there.
pub fn rewrite(db: &Db, id: i64, new: &Rewrite<'_>) -> Result<bool> {
    let content = sanitize::scan(new.content).cleaned;
    let changed = db.run(
        "UPDATE brain_episodic SET content = ?, minhash = ?, lex_extra = ?, metadata = COALESCE(?, metadata), token_count = COALESCE(?, token_count),
           importance_score = COALESCE(?, importance_score)
         WHERE id = ? AND tombstoned_at IS NULL",
        (
            &content,
            minhash::encode(&content, minhash::Params::from(&*db.config())),
            ident::parts_text(&[&content]),
            new.metadata.map(js::stringify).transpose()?,
            new.token_count.map(|count| count.max(0)),
            new.importance.filter(|importance| importance.is_finite()),
            id,
        ),
    )?;
    Ok(changed > 0)
}

/// The turns of a session, oldest first.
pub fn of_session(db: &Db, session_id: &str, limit: i64) -> Result<Vec<EpisodicMemory>> {
    let sql = format!("SELECT * FROM brain_episodic WHERE session_id = ? AND {} ORDER BY created_at ASC LIMIT ?", filters::live(""));
    db.rows(&sql, (session_id, limit))
}

/// The last turns of a session, oldest first.
pub fn newest_of_session(db: &Db, session_id: &str, limit: i64) -> Result<Vec<EpisodicMemory>> {
    let sql = format!("SELECT * FROM brain_episodic WHERE session_id = ? AND {} ORDER BY created_at DESC, id DESC LIMIT ?", filters::live(""));
    let mut turns: Vec<EpisodicMemory> = db.rows(&sql, (session_id, limit))?;
    turns.reverse();
    Ok(turns)
}

/// What the user said last in a session, newest first (REL-01).
pub fn last_user_messages(db: &Db, session_id: &str, limit: i64) -> Result<Vec<String>> {
    let sql = format!(
        "SELECT content FROM brain_episodic WHERE session_id = ? AND role = 'user' AND {} ORDER BY created_at DESC, id DESC LIMIT ?",
        filters::live("")
    );
    let messages: Vec<String> = db.values(&sql, (session_id, limit))?;
    Ok(messages.into_iter().map(compression::decompress).collect())
}

/// The turns that share words with a query, best first, of one session or of all. A query without words lists the newest.
pub fn search(db: &Db, query: &str, session_id: Option<&str>, limit: usize) -> Result<Vec<EpisodicMemory>> {
    let terms = Terms::of(query);
    let fetched = (limit * 3).max(30) as i64;
    let mut filter = Filter::new(filters::current(MemoryKind::Episodic, "e"));
    if let Some(session_id) = session_id.filter(|id| !id.is_empty()) {
        filter.and_with("e.session_id = ?", session_id.to_owned());
    }
    let rows: Vec<EpisodicMemory> = if let Some(wanted) = terms.fts_query(true) {
        // MATCH first, in a CTE: with a session SQLite otherwise walks its turns and asks the index once for each.
        // CROSS JOIN, because SQLite 3.55 reads every live row and looks for it in the hits.
        let sql = format!(
            "WITH hits AS (SELECT rowid AS id, bm25({fts}) AS rank FROM {fts} WHERE {fts} MATCH ? ORDER BY rank LIMIT ?)
             SELECT e.* FROM hits CROSS JOIN brain_episodic e ON e.id = hits.id WHERE {} ORDER BY hits.rank, e.id DESC LIMIT ?",
            filter.sql(),
            fts = fts::EPISODIC
        );
        fts::search(db, || db.rows(&sql, filter.params_after([wanted.clone().into(), (fetched * 10).into()], [fetched])))?
    } else {
        filter.and_any(r"LOWER(e.content) LIKE ? ESCAPE '\'", terms.iter().map(like));
        db.rows(&format!("SELECT e.* FROM brain_episodic e WHERE {} ORDER BY e.id DESC LIMIT ?", filter.sql()), filter.params([fetched]))?
    };
    Ok(rank(rows, &terms, limit, |turn| Document { title: String::new(), text: turn.content.to_lowercase(), length: js::len(&turn.content), boost: 0.0 }))
}
