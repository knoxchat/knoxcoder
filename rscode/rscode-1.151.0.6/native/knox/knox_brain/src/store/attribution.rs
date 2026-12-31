// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The attribution log (MEM-17) and the counts h and u of a memory (MEM-18).
//!
//! A row is one memory in one turn: shown, cited, and in the end helpful or not. It is the only feed of utility, FSRS, the
//! channel weights and the calibration.

use super::Db;
use crate::types::{AttributionFeatures, AttributionRow, AttributionSource, CiteKind, MemoryKind};
use anyhow::Result;
use knox_util::js;

#[derive(Clone, Copy, Debug, Default)]
pub struct NewAttribution<'a> {
    pub turn_id: &'a str,
    pub session_id: Option<&'a str>,
    pub mem_type: CiteKind,
    pub mem_id: &'a str,
    pub injected: bool,
    pub cited: bool,
    /// `None` leaves what the row has.
    pub helpful: Option<bool>,
    pub channel: Option<&'a str>,
    pub score: Option<f64>,
    pub source: AttributionSource,
    pub propensity: Option<f64>,
    pub scope_key: Option<&'a str>,
    pub features: Option<AttributionFeatures>,
}

const COLUMNS: &str =
    "id, turn_id, session_id, mem_type, mem_id, injected, cited, helpful, channel, score, source, propensity, scope_key, features, created_at";

pub fn of_turn(db: &Db, turn_id: &str) -> Result<Vec<AttributionRow>> {
    db.rows(&format!("SELECT {COLUMNS} FROM brain_attribution WHERE turn_id = ? ORDER BY id ASC"), [js::trim(turn_id)])
}

pub fn log(db: &Db) -> Result<Vec<AttributionRow>> {
    db.rows(&format!("SELECT {COLUMNS} FROM brain_attribution ORDER BY id ASC"), [])
}

/// The newest attributed turn of a session. A probe (MEM-59) writes after the turn it asked about and is none.
pub fn latest_turn_id(db: &Db, session_id: &str) -> Result<Option<String>> {
    db.value(
        "SELECT turn_id FROM brain_attribution WHERE session_id = ? AND turn_id IS NOT NULL AND turn_id != '' AND source IS NOT 'ablation'
            AND turn_id NOT LIKE 'tool-attribute:%' AND turn_id NOT LIKE 'recipe-hint:%'
          ORDER BY datetime(created_at) DESC, id DESC LIMIT 1",
        [js::trim(session_id)],
    )
}

/// The rows of the newest attributed turn of a session.
pub fn latest_turn(db: &Db, session_id: &str) -> Result<Option<(String, Vec<AttributionRow>)>> {
    let turn = latest_turn_id(db, session_id)?;
    turn.map(|turn| of_turn(db, &turn).map(|rows| (turn, rows))).transpose()
}

/// Writes one memory of one turn. On a row that exists, shown and cited only become true, and the rest fills what is empty,
/// except the outcome and the channel with its score, which are replaced. `None` when the turn or the memory has no id.
pub fn upsert(db: &Db, new: &NewAttribution<'_>) -> Result<Option<AttributionRow>> {
    let (turn, memory) = (js::trim(new.turn_id), js::trim(new.mem_id));
    if turn.is_empty() || memory.is_empty() {
        return Ok(None);
    }
    let finite = |number: Option<f64>| number.filter(|number| number.is_finite());
    let channel = new.channel.map(js::trim).filter(|channel| !channel.is_empty());
    let propensity = finite(new.propensity).filter(|propensity| *propensity > 0.0).map(|propensity| propensity.min(1.0));
    let features = new.features.filter(|f| [f.rel, f.u, f.r].iter().all(|number| number.is_finite())).map(|f| js::stringify(&f)).transpose()?;
    db.atomic(|| {
        let row: Option<i64> = db.value("SELECT id FROM brain_attribution WHERE turn_id = ? AND mem_type = ? AND mem_id = ?", (turn, new.mem_type, memory))?;
        let id = match row {
            Some(id) => {
                db.run(
                    "UPDATE brain_attribution SET
                       injected = MAX(injected, ?), cited = MAX(cited, ?), helpful = COALESCE(?, helpful), channel = COALESCE(?, NULLIF(channel, '')),
                       score = COALESCE(?, score), session_id = COALESCE(session_id, ?), propensity = COALESCE(propensity, ?),
                       scope_key = COALESCE(scope_key, ?), features = COALESCE(features, ?)
                     WHERE id = ?",
                    rusqlite::params![
                        new.injected,
                        new.cited,
                        new.helpful,
                        channel,
                        finite(new.score),
                        new.session_id,
                        propensity,
                        new.scope_key,
                        features,
                        id
                    ],
                )?;
                id
            }
            None => db.insert(
                "INSERT INTO brain_attribution
                   (turn_id, session_id, mem_type, mem_id, injected, cited, helpful, channel, score, source, propensity, scope_key, features)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                rusqlite::params![
                    turn,
                    new.session_id,
                    new.mem_type,
                    memory,
                    new.injected,
                    new.cited,
                    new.helpful,
                    channel,
                    finite(new.score),
                    new.source,
                    propensity,
                    new.scope_key,
                    features
                ],
            )?,
        };
        db.row(&format!("SELECT {COLUMNS} FROM brain_attribution WHERE id = ?"), [id])
    })
}

/// Adds to h and u, which may be fractions: a memory that was shown and not cited adds 0.1 to u (MEM-57). Returns both.
pub fn count_use(db: &Db, kind: MemoryKind, id: i64, helpful: f64, unhelpful: f64) -> Result<Option<(f64, f64)>> {
    db.run(
        &format!("UPDATE {} SET helpful_count = COALESCE(helpful_count, 0) + ?, unhelpful_count = COALESCE(unhelpful_count, 0) + ? WHERE id = ?", kind.table()),
        (helpful, unhelpful, id),
    )?;
    db.row(&format!("SELECT helpful_count + 0.0, unhelpful_count + 0.0 FROM {} WHERE id = ?", kind.table()), [id])
}

/// MEM-39: h and u of a recipe that was only a hint. What its replays did is counted apart, and Value adds both.
pub fn count_recipe_use(db: &Db, recipe_id: &str, helpful: f64, unhelpful: f64) -> Result<Option<(f64, f64)>> {
    let id = js::trim(recipe_id);
    db.run(
        "UPDATE brain_recipes SET helpful_count = MAX(COALESCE(helpful_count, 0) + ?, 0), unhelpful_count = MAX(COALESCE(unhelpful_count, 0) + ?, 0),
           updated_at = datetime('now') WHERE id = ?",
        (helpful, unhelpful, id),
    )?;
    db.row("SELECT helpful_count + 0.0, unhelpful_count + 0.0 FROM brain_recipes WHERE id = ?", [id])
}

/// The share of the newest shown memories that were cited, until a benchmark publishes a measured recall.
pub fn recent_cite_rate(db: &Db, limit: i64) -> Result<Option<f64>> {
    db.value(
        "SELECT AVG(cited = 1) FROM (SELECT cited FROM brain_attribution WHERE injected = 1 ORDER BY datetime(created_at) DESC, id DESC LIMIT ?)",
        [limit.clamp(1, 500)],
    )
}
