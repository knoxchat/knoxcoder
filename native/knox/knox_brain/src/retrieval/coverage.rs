// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! How much of a question a memory holds (FIX-24): the share of the question's weight, where a rare word weighs more.
//!
//! The fused score is made of ranks, so it cannot say that nothing fits: the best of unrelated memories still ranks first.
//! A memory whose only evidence is shared words must therefore hold a least share, [`floor`]. A word that no memory holds
//! still counts, at half weight, because in a small store it is often what the question is about ("mutex").
//!
//! Whether a memory holds a word is asked of the index itself, so stemming and CJK pairs apply to both sides alike.

use super::synonyms;
use crate::store::{Db, fts, list};
use crate::text::ident;
use crate::text::words::{content_words, is_generic};
use crate::types::{MemoryKind, MemoryRef};
use anyhow::Result;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

/// A longer question is measured by its first words.
const TERMS_MAX: usize = 24;
/// Memories with a word are counted up to this number, in each table.
const FREQUENCY_MAX: i64 = 5000;
/// Of a word that says what to do rather than what about: a small store cannot see that "build" is everywhere.
const GENERIC_WEIGHT: f64 = 0.25;
/// Of a word that no memory holds, next to one that a single memory holds.
const UNKNOWN_WEIGHT: f64 = 0.5;
/// "login" for "auth".
const SYNONYM_SHARE: f64 = 0.5;
/// FIX-27: "rate limiter" for `RateLimiter`.
const PARTS_SHARE: f64 = 0.8;
/// NEW-12: a word that a model wrote for the memory, which does not say it itself.
const EXPANSION_SHARE: f64 = 0.5;
/// A question with so many specific words needs more than one ordinary word in common.
const LONE_WORD_MIN_TERMS: usize = 5;

/// What a memory says itself, without the words written for it.
const OWN_COLUMNS: &str = "{title content keywords}";

/// Words that are common in all software work, so that one of them alone is weak evidence (NEW-22). A large store learns
/// this from its counts; a small one cannot. They are searched and ranked like any other.
static COMMON: LazyLock<HashSet<&str>> = LazyLock::new(|| {
    "git commit commits branch branches merge rebase push pull clone repo repository changes diff patch tag release releases version versions history \
     http https url api request requests response responses status header headers endpoint endpoints server servers client clients port host network socket \
     route routes handler handlers page pages browser cookie session sessions token \
     data database table tables row rows column columns query queries schema record records field fields key keys cache store storage queue event events \
     object objects array map type types format id \
     command commands script scripts shell terminal process service services job jobs task tasks deploy deployment install setup config configuration \
     settings option options flag flags environment env production staging local dev log logs output input result results time timeout start stop step steps \
     project projects module modules package library libraries dependency dependencies import imports export exports component components interface \
     parameter parameters argument arguments path paths folder directory document docs comment comments style rule rules convention pattern example default \
     user users account login password permission permissions role roles admin auth \
     way case state point part kind level mode source target current next previous different same other long short big small full empty open close \
     keep tree mean means exactly exact best right good bad"
        .split_whitespace()
        .collect()
});

/// A word of the question.
#[derive(Clone, Debug, PartialEq)]
pub struct Term {
    pub term: String,
    /// Memories that say it.
    pub frequency: i64,
    pub weight: f64,
}

/// What one memory holds of the question.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Held {
    /// 0 to 1.
    pub share: f64,
    /// The words: `term`, `+term` from the words written for the memory, `~term` through a synonym, `term→linked`, and
    /// `term≈"its parts"`.
    pub terms: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Coverage {
    pub terms: Vec<Term>,
    /// Words that some memory holds. With 0 there is nothing to measure against.
    pub known: usize,
    /// The least share for a memory that has no other evidence.
    pub floor: f64,
    pub held: HashMap<MemoryRef, Held>,
}

impl Coverage {
    pub fn share(&self, memory: MemoryRef) -> f64 {
        self.held.get(&memory).map_or(0.0, |held| held.share)
    }
}

/// `min(0.6, max(0.1, 1.2 / terms))`; 0 without terms.
pub fn floor(terms: usize) -> f64 {
    if terms == 0 { 0.0 } else { (1.2 / terms as f64).clamp(0.1, 0.6) }
}

/// The inverse document frequency of BM25.
fn idf(frequency: i64, documents: i64) -> f64 {
    let (frequency, documents) = (frequency as f64, documents.max(frequency) as f64);
    (1.0 + (documents - frequency + 0.5) / (frequency + 0.5)).ln()
}

/// Whether everything that a memory shares with a long question is one ordinary word. "How do I undo my last commit but keep
/// its changes" shares "commit" with a note on commit messages, which says nothing about it. A name, a number or an error
/// code is no ordinary word and stays full evidence.
fn is_lone_ordinary_word(held: &[String], specific_terms: usize) -> bool {
    if specific_terms < LONE_WORD_MIN_TERMS {
        return false;
    }
    let term = |entry: &str| entry.trim_start_matches(['+', '~']).split(['→', '≈']).next().unwrap_or_default().to_owned();
    let mut specific: Vec<String> = held.iter().map(|entry| term(entry)).filter(|term| !is_generic(term)).collect();
    specific.dedup();
    specific.len() == 1 && COMMON.contains(specific[0].as_str())
}

/// A learned word for a word of the question ([`crate::store::term_links`]).
#[derive(Clone, Copy, Debug)]
pub struct Link<'a> {
    pub source: &'a str,
    pub term: &'a str,
}

/// Measures `candidates` against `question` (`measureCoverage`), with two or more searches of the index per word and table;
/// no memory is read.
pub fn measure(db: &Db, question: &str, candidates: &[MemoryRef], links: &[Link<'_>]) -> Result<Coverage> {
    fts::search(db, || measure_once(db, question, candidates, links))
}

fn matching(term: &str, columns: &str) -> String {
    let term = format!("\"{}\"", term.replace('"', " "));
    if columns.is_empty() { term } else { format!("{columns} : {term}") }
}

/// One table with its candidates.
struct Side {
    kind: MemoryKind,
    own_columns: &'static str,
    count: String,
    probe: String,
    ids: String,
    is_empty: bool,
}

impl Side {
    fn new(kind: MemoryKind, candidates: &[MemoryRef]) -> Self {
        let (table, own_columns) = match kind {
            MemoryKind::Semantic => (fts::SEMANTIC, OWN_COLUMNS),
            MemoryKind::Episodic => (fts::EPISODIC, ""),
        };
        let ids: Vec<i64> = candidates.iter().filter(|memory| memory.kind == kind).map(|memory| memory.id).collect();
        Self {
            kind,
            own_columns,
            count: format!("SELECT count(*) FROM (SELECT rowid FROM {table} WHERE {table} MATCH ? LIMIT {FREQUENCY_MAX})"),
            // The `+` makes FTS5 read the list of the word once. Without it, it searches the whole index for each candidate.
            probe: format!("SELECT rowid FROM {table} WHERE {table} MATCH ? AND +rowid IN (SELECT value FROM json_each(?))"),
            is_empty: ids.is_empty(),
            ids: list(ids),
        }
    }

    fn frequency(&self, db: &Db, term: &str) -> Result<i64> {
        db.count(&self.count, [matching(term, self.own_columns)])
    }

    /// The candidates that have `term`.
    fn holders(&self, db: &Db, term: &str, columns: &str) -> Result<Vec<i64>> {
        db.values(&self.probe, (matching(term, columns), &self.ids))
    }
}

fn measure_once(db: &Db, question: &str, candidates: &[MemoryRef], links: &[Link<'_>]) -> Result<Coverage> {
    let mut words = content_words(question);
    words.truncate(TERMS_MAX);
    let phrases: HashMap<String, String> = ident::compounds(question).into_iter().map(|(name, parts)| (name.to_lowercase(), parts.join(" "))).collect();
    let documents =
        db.count(&format!("SELECT count(*) FROM {}_docsize", fts::SEMANTIC), [])? + db.count(&format!("SELECT count(*) FROM {}_docsize", fts::EPISODIC), [])?;
    let sides = [Side::new(MemoryKind::Semantic, candidates), Side::new(MemoryKind::Episodic, candidates)];

    let mut terms = Vec::new();
    let mut held: HashMap<MemoryRef, Vec<(String, f64)>> = HashMap::new();
    // Words that no memory says, but that a candidate was given or that lead to one.
    let mut found_otherwise: HashSet<String> = HashSet::new();
    for word in words {
        let frequency = sides[0].frequency(db, &word)? + sides[1].frequency(db, &word)?;
        let generic = if is_generic(&word) { GENERIC_WEIGHT } else { 1.0 };
        let unknown = if frequency > 0 { 1.0 } else { UNKNOWN_WEIGHT };
        let weight = idf(frequency.max(1), documents.max(2)) * generic * unknown;
        for side in sides.iter().filter(|side| !side.is_empty) {
            let mut has: HashSet<i64> = HashSet::new();
            let mut hold = |ids: Vec<i64>, label: &str, weight: f64| {
                let mut any = false;
                for id in ids {
                    if has.insert(id) {
                        held.entry(MemoryRef { kind: side.kind, id }).or_default().push((label.to_owned(), weight));
                        any = true;
                    }
                }
                any
            };
            if frequency > 0 {
                hold(side.holders(db, &word, side.own_columns)?, &word, weight);
            }
            if side.kind == MemoryKind::Semantic && hold(side.holders(db, &word, "expansion")?, &format!("+{word}"), weight * EXPANSION_SHARE) {
                found_otherwise.insert(word.clone());
            }
            if let Some(phrase) = phrases.get(&word) {
                hold(side.holders(db, phrase, "")?, &format!("{word}≈\"{phrase}\""), weight * PARTS_SHARE);
            }
            for link in links.iter().filter(|link| link.source == word) {
                // The linked word stands for the user's word: earlier questions with it were answered by the other.
                if hold(side.holders(db, link.term, "")?, &format!("{word}→{}", link.term), weight) {
                    found_otherwise.insert(word.clone());
                }
            }
            for synonym in synonyms::of(&word) {
                hold(side.holders(db, synonym, "")?, &format!("~{word}"), weight * SYNONYM_SHARE);
            }
        }
        terms.push(Term { term: word, frequency, weight });
    }

    let total: f64 = terms.iter().map(|term| term.weight).sum();
    let specific = terms.iter().filter(|term| !is_generic(&term.term)).count();
    let of = |memory: &MemoryRef| {
        let entries = held.remove(memory).unwrap_or_default();
        let sum: f64 = entries.iter().map(|(_, weight)| weight).sum();
        let terms: Vec<String> = entries.into_iter().map(|(term, _)| term).collect();
        let share = if total > 0.0 && !is_lone_ordinary_word(&terms, specific) { (sum / total).min(1.0) } else { 0.0 };
        (*memory, Held { share, terms })
    };
    let held = candidates.iter().collect::<HashSet<_>>().into_iter().map(of).collect();
    let known = terms.iter().filter(|term| term.frequency > 0 || found_otherwise.contains(&term.term)).count();
    Ok(Coverage { known, floor: floor(specific.max(1)), terms, held })
}

/// Drops the items under the floor (`keepAboveCoverageFloor`), for a search beside the fusion: it runs because the fusion
/// found nothing and must not bring back what the floor removed.
pub fn keep_above_floor<T>(db: &Db, question: &str, items: Vec<T>, memory: impl Fn(&T) -> MemoryRef) -> Result<Vec<T>> {
    if items.is_empty() {
        return Ok(items);
    }
    let coverage = measure(db, question, &items.iter().map(&memory).collect::<Vec<_>>(), &[])?;
    Ok(if coverage.known == 0 { items } else { items.into_iter().filter(|item| coverage.share(memory(item)) >= coverage.floor).collect() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_ordinary_word_is_weak_evidence_on_a_long_question() {
        let lone = |held: &[&str], terms| is_lone_ordinary_word(&held.iter().map(|&term| term.into()).collect::<Vec<_>>(), terms);
        for held in [&["commit"][..], &["commit", "last"], &["+commit"], &["~commit"], &["commit→branch"]] {
            assert!(lone(held, LONE_WORD_MIN_TERMS), "{held:?}");
        }
        assert!(!lone(&["commit"], LONE_WORD_MIN_TERMS - 1), "a short question");
        for held in [&["commit", "branch"][..], &["quokka"], &["err_quokka_lock"], &["47113"], &[]] {
            assert!(!lone(held, LONE_WORD_MIN_TERMS), "{held:?}");
        }
        for word in COMMON.iter() {
            assert!(word.bytes().all(|byte| byte.is_ascii_lowercase()) && !is_generic(word), "{word}");
        }
    }

    #[test]
    fn the_floor_falls_with_the_length_of_the_question() {
        assert_eq!([0, 1, 2, 3, 6, 100].map(floor), [0.0, 0.6, 0.6, 1.2 / 3.0, 1.2 / 6.0, 0.1]);
    }
}
