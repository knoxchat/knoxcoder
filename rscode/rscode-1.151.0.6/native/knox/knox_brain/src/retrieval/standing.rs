// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The preferences that hold whatever is asked (NEW-09).
//!
//! "Answer in British English" applies to questions that share no word with it, so no topical channel finds it. On a turn of
//! the chat this channel returns the standing preferences by their value alone. It is the one exception to the rule that
//! relevance dominates, so it has limits of its own. A preference about "the project" stands only in the project where it was
//! stated, and what a tool or a web page wrote never stands.

use crate::store::Db;
use crate::store::filters;
use crate::types::{MemoryKind, SemanticMemory};
use crate::value::Params;
use anyhow::Result;
use knox_util::{clock, js};

pub const PREFERENCES_MAX: usize = 6;
pub const TOKENS_MAX: usize = 300;
/// Rows that are ranked; nobody has more preferences.
const SCAN: i64 = 200;

fn tokens(memory: &SemanticMemory) -> usize {
    (js::len(&memory.title) + 2 + js::len(&memory.content)).div_ceil(4) + 8
}

/// The standing preferences for a call in the project `scope_key`, by id so that they are a stable prefix
/// (`standingPreferences`).
pub fn preferences(db: &Db, scope_key: &str) -> Result<Vec<SemanticMemory>> {
    let sql = format!(
        "SELECT * FROM brain_semantic s
          WHERE s.category = 'preference' AND s.archived_at IS NULL AND {} AND {}
            AND COALESCE(s.src, 'assistant') IN ('user', 'assistant')
            AND (s.slot_key IS NULL OR s.slot_key NOT LIKE 'project/%' OR COALESCE(s.scope_key, '') = ?)
          ORDER BY s.id DESC LIMIT ?",
        filters::not_expired("s"),
        filters::current(MemoryKind::Semantic, "s"),
    );
    let params = Params::from(&*db.config());
    let now = clock::now_ms();
    let memories: Vec<SemanticMemory> = db.rows(&sql, (scope_key, SCAN))?;
    let mut ranked: Vec<(f64, SemanticMemory)> = memories.into_iter().map(|memory| (params.value_of(&(&memory).into(), now), memory)).collect();
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.id.cmp(&b.1.id)));
    let mut used = 0;
    // The limit cuts the ranking: the first that does not fit ends it.
    let mut kept: Vec<SemanticMemory> = ranked
        .into_iter()
        .map(|(_, memory)| memory)
        .take(PREFERENCES_MAX)
        .take_while(|memory| {
            used += tokens(memory);
            used <= TOKENS_MAX
        })
        .collect();
    kept.sort_by_key(|memory| memory.id);
    Ok(kept)
}
