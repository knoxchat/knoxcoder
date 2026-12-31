// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the nodes of the summary tree know about the leaves below them (MEM-53).
//!
//! A node keeps a Bloom filter of the exact terms of all its leaves, which has no false negatives, so a routed search never
//! drops the right branch, and the counts of its most frequent terms. A leaf keeps its own list of terms, from its full text.

use super::minhash::fnv1a;
use super::words::{content_words, is_stopword};
use indexmap::IndexMap;
use knox_util::js;
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

const MIN_TERM_LEN: usize = 3;
/// Terms kept for a leaf.
pub const LEAF_TERMS: usize = 200;
/// Counts kept for a node.
pub const NODE_TERMS: usize = 128;
const PRUNE_AT: usize = 256;
pub const SKETCH_WEIGHT: f64 = 0.5;
pub const TOP_TERM_WEIGHT: f64 = 0.1;

/// The distinct lower-case terms of a text: its content words, then the raw words, which keep paths and dotted names.
pub fn terms(text: &str) -> Vec<String> {
    static RAW: LazyLock<Regex> = LazyLock::new(|| js::regex(r"[\p{L}\p{N}_][\p{L}\p{N}_./-]*"));
    let lower = text.to_lowercase();
    let raw = RAW.find_iter(&lower).map(|word| word.as_str()).filter(|word| !is_stopword(word)).map(str::to_owned);
    let mut seen = HashSet::new();
    let long = content_words(text).into_iter().chain(raw).filter(|term| js::len(term) >= MIN_TERM_LEN);
    long.filter(|term| seen.insert(term.clone())).take(LEAF_TERMS).collect()
}

/// A Bloom filter with three bits per term. Its size follows from the height of the node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bloom(Vec<u8>);

impl Bloom {
    /// Height 0 holds leaves directly.
    pub fn for_height(height: u32) -> Self {
        let bits = 2048_u32.saturating_mul(4_u32.saturating_pow(height)).min(1 << 17);
        Self(vec![0; bits as usize / 8])
    }

    pub fn from_bytes(bytes: Vec<u8>) -> Option<Self> {
        (!bytes.is_empty()).then_some(Self(bytes))
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    fn positions(&self, term: &str) -> [usize; 3] {
        let bits = self.0.len() as u64 * 8;
        let (h1, h2) = (fnv1a(term, 0), fnv1a(term, 0x9e37_79b9) | 1);
        [0, 1, 2].map(|i: u32| (u64::from(h1.wrapping_add(i.wrapping_mul(h2))) % bits) as usize)
    }

    pub fn add(&mut self, term: &str) {
        for position in self.positions(term) {
            self.0[position >> 3] |= 1 << (position & 7);
        }
    }

    pub fn has(&self, term: &str) -> bool {
        self.positions(term).into_iter().all(|position| self.0[position >> 3] & (1 << (position & 7)) != 0)
    }
}

/// Term counts in the order a JavaScript object keeps them: whole numbers first and rising, then as they came. The order
/// decides nothing but the stored text, which a 2.x window compares and hashes. (There the term "constructor" also found the
/// one every object has, and its count was stored as `"function Object() …1"`; that reads as no count here.)
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TermCounts(IndexMap<String, f64>);

fn array_index(key: &str) -> Option<u32> {
    let index = key.parse::<u32>().ok()?;
    (index != u32::MAX && index.to_string() == key).then_some(index)
}

impl TermCounts {
    pub(crate) fn from_entries(entries: impl Iterator<Item = (String, f64)>) -> Self {
        let mut counts: IndexMap<String, f64> = entries.collect();
        // Stable, so the other keys stay in place behind the numbers.
        counts.sort_by_cached_key(|key, _| array_index(key).map_or((1, 0), |index| (0, index)));
        Self(counts)
    }

    pub fn parse(json: Option<&str>) -> Self {
        let parsed: Option<IndexMap<String, serde_json::Value>> = json.and_then(|json| serde_json::from_str(json).ok());
        let number = |value: &serde_json::Value| value.as_f64().or_else(|| value.as_str().and_then(crate::config::js_number)).filter(|n| *n > 0.0);
        Self::from_entries(parsed.into_iter().flatten().filter_map(|(term, count)| Some((term, number(&count)?))))
    }

    pub fn has(&self, term: &str) -> bool {
        self.0.contains_key(term)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, f64)> {
        self.0.iter().map(|(term, count)| (term.as_str(), *count))
    }

    pub fn add<'a>(&mut self, terms: impl IntoIterator<Item = &'a str>) {
        for term in terms {
            *self.0.entry(term.into()).or_insert(0.0) += 1.0;
        }
        let counts = std::mem::take(self);
        *self = if counts.0.len() > PRUNE_AT { counts.pruned() } else { Self::from_entries(counts.0.into_iter()) };
    }

    /// The most frequent terms.
    fn pruned(self) -> Self {
        let mut entries: Vec<_> = Self::from_entries(self.0.into_iter()).0.into_iter().collect();
        entries.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| js::locale_compare(&a.0, &b.0)));
        entries.truncate(NODE_TERMS);
        Self::from_entries(entries.into_iter())
    }

    pub fn to_json(&self) -> serde_json::Result<String> {
        js::stringify(&self.clone().pruned().0)
    }
}

/// How well a node fits a query, from 0 to 0.6: the share of its terms somewhere below, and among the frequent ones.
pub fn node_score(query: &[String], bloom: Option<&Bloom>, counts: &TermCounts) -> f64 {
    if query.is_empty() {
        return 0.0;
    }
    let share = |hits: usize| hits as f64 / query.len() as f64;
    let below = query.iter().filter(|term| bloom.is_some_and(|bloom| bloom.has(term))).count();
    let frequent = query.iter().filter(|term| counts.has(term)).count();
    SKETCH_WEIGHT * share(below) + TOP_TERM_WEIGHT * share(frequent)
}

pub fn leaf_score(query: &[String], leaf_terms: &[String]) -> f64 {
    if query.is_empty() || leaf_terms.is_empty() {
        return 0.0;
    }
    let have: HashSet<&String> = leaf_terms.iter().collect();
    SKETCH_WEIGHT * (query.iter().filter(|term| have.contains(term)).count() as f64 / query.len() as f64)
}

/// The `leaf_terms` column.
pub fn parse_leaf_terms(json: Option<&str>) -> Vec<String> {
    let parsed: Vec<serde_json::Value> = json.and_then(|json| serde_json::from_str(json).ok()).unwrap_or_default();
    parsed.into_iter().filter_map(|term| term.as_str().map(str::to_owned)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::fixture;

    #[test]
    fn a_node_finds_every_term_below_it() {
        let leaf = terms("fetchWithRetry in src/net/http.ts retries 3 times; see README.md");
        assert!(leaf.contains(&"src/net/http.ts".into()) && leaf.contains(&"fetchwithretry".into()));
        let mut bloom = Bloom::for_height(0);
        let mut counts = TermCounts::default();
        leaf.iter().for_each(|term| bloom.add(term));
        counts.add(leaf.iter().map(String::as_str));
        assert!(leaf.iter().all(|term| bloom.has(term)));
        assert!((node_score(&leaf, Some(&bloom), &counts) - 0.6).abs() < 1e-12);
        assert_eq!(node_score(&leaf, None, &TermCounts::default()), 0.0);
        assert_eq!(leaf_score(&leaf, &leaf), 0.5);
        assert_eq!(Bloom::for_height(9).as_bytes().len(), (1 << 17) / 8);
    }

    #[test]
    fn same_sketches_as_typescript() {
        #[derive(serde::Deserialize)]
        struct Case {
            texts: Vec<String>,
            height: u32,
            terms: Vec<Vec<String>>,
            /// Hex.
            bloom: String,
            counts: String,
            reparsed: String,
        }
        let cases: Vec<Case> = fixture("text/sketches.json");
        assert!(cases.len() >= 4);
        for case in cases {
            let mut bloom = Bloom::for_height(case.height);
            let mut counts = TermCounts::default();
            for (text, expected) in case.texts.iter().zip(&case.terms) {
                let terms = terms(text);
                assert_eq!(&terms, expected);
                terms.iter().for_each(|term| bloom.add(term));
                counts.add(terms.iter().map(String::as_str));
            }
            assert_eq!(knox_util::crypto::hex(bloom.as_bytes()), case.bloom);
            let json = counts.to_json().unwrap();
            assert_eq!(json, case.counts);
            assert_eq!(TermCounts::parse(Some(&json)).to_json().unwrap(), case.reparsed);
        }
    }
}
