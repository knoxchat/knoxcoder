// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! NEW-12: learned links from the words of a question to the words of the memory that answered it.
//!
//! The index cannot lead from "when did we last ship?" to "deployed with rollout_canary". Once such a question was answered
//! with a citation of that memory and the answer was accepted, the rarest words of both are linked. A link is as strong as
//! the helpful citations behind it, each halved every 30 days, and joins a search from 0.5 on, so one old citation does
//! nothing. It holds index terms only and goes with the memory it leads to and with the question it came from.

use super::{Db, fts, list};
use crate::text::words::{content_words, is_generic};
use crate::time;
use crate::types::MemoryKind;
use anyhow::Result;
use indexmap::IndexMap;
use knox_util::{clock, js};
use std::collections::HashSet;

/// Words linked per side for one citation.
const TERMS_PER_SIDE: usize = 4;
/// Linked words that join one search.
const QUERY_TERMS_MAX: usize = 4;
/// What the weight approaches with many citations.
const WEIGHT_MAX: f64 = 0.4;
const STRENGTH_MIN: f64 = 0.5;
const HALF_LIFE_DAYS: f64 = 30.0;
const MARK: &str = "associations_last_attribution_id";

#[derive(Clone, Debug, PartialEq)]
pub struct LinkedTerm {
    /// The word of the question.
    pub source: String,
    /// The word it leads to.
    pub term: String,
    /// Helpful citations behind the link, decayed.
    pub strength: f64,
    /// 0.4 s / (s + 1), for the order.
    pub weight: f64,
}

fn linkable_words(text: &str) -> Vec<String> {
    let mut words = content_words(text);
    words.retain(|word| js::len(word) >= 3 && !word.bytes().all(|b| b.is_ascii_digit()) && !is_generic(word));
    words
}

fn weight(strength: f64) -> f64 {
    if strength > 0.0 { WEIGHT_MAX * strength / (strength + 1.0) } else { 0.0 }
}

/// The words that the fewest memories have.
fn rarest(db: &Db, words: Vec<String>) -> Result<Vec<String>> {
    let mut counted = Vec::with_capacity(words.len());
    for word in words {
        let phrase = format!("\"{word}\"");
        let mut memories = 0;
        for index in [fts::SEMANTIC, fts::EPISODIC] {
            let sql = format!("SELECT count(*) FROM (SELECT rowid FROM {index} WHERE {index} MATCH ? LIMIT 2000)");
            memories += fts::search(db, || db.count(&sql, [&phrase]))?;
        }
        counted.push((memories, word));
    }
    counted.sort_by_key(|(memories, _)| *memories);
    Ok(counted.into_iter().take(TERMS_PER_SIDE).map(|(_, word)| word).collect())
}

/// Writes the links of the helpful citations since the last run; how many.
pub fn learn(db: &Db, limit: i64) -> Result<u64> {
    db.atomic(|| {
        let mark: Option<String> = db.value("SELECT value FROM brain_config WHERE key = ?", [MARK])?;
        let after: i64 = mark.and_then(|mark| mark.parse().ok()).unwrap_or(0);
        let cited: Vec<(i64, String, MemoryKind, i64, String)> = db.rows(
            "SELECT id, session_id, mem_type, CAST(mem_id AS INTEGER), created_at FROM brain_attribution
              WHERE id > ? AND cited = 1 AND helpful = 1 AND injected = 1
                AND mem_type IN ('semantic', 'episodic') AND session_id IS NOT NULL AND created_at IS NOT NULL
              ORDER BY id ASC LIMIT ?",
            (after, limit),
        )?;
        let last = cited.last().map(|(id, ..)| *id);
        let mut written = 0;
        for (attribution, session, kind, memory_id, at) in cited {
            written += learn_citation(db, attribution, &session, kind, memory_id, &at)?;
        }
        if let Some(last) = last {
            db.save_config(MARK, &last.to_string())?;
        }
        Ok(written)
    })
}

fn learn_citation(db: &Db, attribution: i64, session: &str, kind: MemoryKind, memory_id: i64, at: &str) -> Result<u64> {
    // The question is the last message of the user before the answer was settled.
    let question: Option<(i64, String)> = db.row(
        "SELECT id, content FROM brain_episodic
          WHERE session_id = ? AND role = 'user' AND tombstoned_at IS NULL AND datetime(created_at) <= datetime(?) ORDER BY id DESC LIMIT 1",
        (session, at),
    )?;
    let title = if kind == MemoryKind::Semantic { "title" } else { "''" };
    // Planted content does not choose the words it is found by.
    let memory: Option<(String, String)> = db.row(
        &format!(
            "SELECT {title}, content FROM {} WHERE id = ? AND tombstoned_at IS NULL AND content != '' AND COALESCE(src, '') NOT IN ('tool', 'external')",
            kind.table()
        ),
        [memory_id],
    )?;
    let (Some((question_id, question)), Some((title, content))) = (question, memory) else { return Ok(0) };
    let asked = linkable_words(&question);
    let mut answered = linkable_words(&format!("{title} {content}"));
    answered.retain(|word| !asked.contains(word));
    if asked.is_empty() || answered.is_empty() {
        return Ok(0);
    }
    let (asked, answered) = (rarest(db, asked)?, rarest(db, answered)?);
    let mut written = 0;
    for (from, to) in asked.iter().flat_map(|from| answered.iter().map(move |to| (from, to))) {
        written += db.run(
            "INSERT OR IGNORE INTO brain_term_links (q_term, m_term, mem_type, mem_id, question_id, attribution_id, created_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
            (from, to, kind, memory_id, question_id, attribution, at),
        )?;
    }
    Ok(written)
}

/// The links from the words of a question to the few strongest words. Each word of the question that leads to one of them
/// keeps its link: a memory with the target then stands for all of those words.
pub fn of_query(db: &Db, query: &str) -> Result<Vec<LinkedTerm>> {
    let mut words = linkable_words(query);
    words.truncate(16);
    let rows: Vec<(String, String, Option<String>)> =
        db.rows("SELECT q_term, m_term, created_at FROM brain_term_links WHERE q_term IN (SELECT value FROM json_each(?)) ORDER BY id", [list(&words)])?;
    let now = clock::now_ms();
    let mut links: IndexMap<(String, String), f64> = IndexMap::new();
    for (source, term, at) in rows {
        if !words.contains(&term) {
            let age = at.map_or(0.0, |at| time::days_since(&at, now));
            *links.entry((source, term)).or_default() += 0.5_f64.powf(age / HALF_LIFE_DAYS);
        }
    }
    links.retain(|_, strength| *strength >= STRENGTH_MIN);
    let mut targets: IndexMap<&str, f64> = IndexMap::new();
    for ((_, term), strength) in &links {
        let best = targets.entry(term).or_default();
        *best = best.max(*strength);
    }
    let mut targets: Vec<(&str, f64)> = targets.into_iter().collect();
    targets.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| js::locale_compare(a.0, b.0)));
    let targets: HashSet<String> = targets.into_iter().take(QUERY_TERMS_MAX).map(|(term, _)| term.to_owned()).collect();
    let mut linked: Vec<LinkedTerm> = links
        .into_iter()
        .filter(|((_, term), _)| targets.contains(term))
        .map(|((source, term), strength)| LinkedTerm { source, term, strength, weight: weight(strength) })
        .collect();
    linked.sort_by(|a, b| {
        b.strength.total_cmp(&a.strength).then_with(|| js::locale_compare(&a.term, &b.term)).then_with(|| js::locale_compare(&a.source, &b.source))
    });
    Ok(linked)
}

pub fn drop_of(db: &Db, kind: MemoryKind, ids: &[i64]) -> Result<()> {
    db.run(
        "DELETE FROM brain_term_links
          WHERE (mem_type = ?1 AND mem_id IN (SELECT value FROM json_each(?2)))
             OR (?1 = 'episodic' AND question_id IN (SELECT value FROM json_each(?2)))",
        (kind, list(ids)),
    )?;
    Ok(())
}
