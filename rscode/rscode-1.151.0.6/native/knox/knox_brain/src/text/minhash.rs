// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MinHash signatures (MEM-58): how much two memories repeat each other, from the hashes of their own words.
//!
//! The share of equal numbers in two signatures estimates the Jaccard similarity of their word triples. A signature is
//! computed once, when a memory is written, and stored as little-endian `u32`s. It is no embedding and ranks nothing.

use crate::config::MemoryConfig;
use knox_util::js;
use std::collections::HashSet;

/// In the signature of a text without words, which matches nothing, itself included.
const EMPTY: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Params {
    pub permutations: usize,
    pub shingle: usize,
}

impl Default for Params {
    fn default() -> Self {
        Self { permutations: 128, shingle: 3 }
    }
}

impl From<&MemoryConfig> for Params {
    fn from(config: &MemoryConfig) -> Self {
        let count = |value: f64, max: f64, fallback| if value.is_finite() && value.trunc() >= 1.0 { value.trunc().min(max) as usize } else { fallback };
        let default = Self::default();
        Self { permutations: count(config.minhash_permutations, 1024.0, default.permutations), shingle: count(config.minhash_shingle, 8.0, default.shingle) }
    }
}

/// The word k-tuples of a text. Fewer than k words are one tuple, so short memories compare too.
pub fn shingles(text: &str, k: usize) -> HashSet<String> {
    let lower = text.to_lowercase();
    // `\p{L}\p{N}_`: `char::is_alphanumeric` also takes other alphabetic marks, which 2.x split at.
    static WORD: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| js::regex(r"[\p{L}\p{N}_]+"));
    let words: Vec<&str> = WORD.find_iter(&lower).map(|word| word.as_str()).collect();
    match words.len() {
        0 => HashSet::new(),
        count if count <= k => HashSet::from([words.join(" ")]),
        _ => words.windows(k).map(|tuple| tuple.join(" ")).collect(),
    }
}

/// FNV-1a over UTF-16 units.
pub(super) fn fnv1a(text: &str, seed: u32) -> u32 {
    text.encode_utf16().fold(0x811c_9dc5 ^ seed, |hash, unit| (hash ^ u32::from(unit)).wrapping_mul(0x0100_0193))
}

/// The finalizer of murmur3.
fn mix(mut h: u32) -> u32 {
    h ^= h >> 16;
    h = h.wrapping_mul(0x85eb_ca6b);
    h ^= h >> 13;
    h = h.wrapping_mul(0xc2b2_ae35);
    h ^ (h >> 16)
}

/// The seed of each permutation, the same on every machine.
fn seeds(count: usize) -> impl Iterator<Item = u32> {
    (1..=count as u32).map(|i| {
        let state = 0x9e37_79b9_u32.wrapping_mul(i.wrapping_add(1));
        mix(state ^ i.wrapping_mul(0x85eb_ca6b))
    })
}

pub fn signature(text: &str, params: Params) -> Vec<u32> {
    let mut signature = vec![EMPTY; params.permutations];
    let hashes: Vec<u32> = shingles(text, params.shingle).iter().map(|shingle| fnv1a(shingle, 0)).collect();
    for (slot, seed) in signature.iter_mut().zip(seeds(params.permutations)) {
        *slot = hashes.iter().map(|hash| mix(hash ^ seed)).min().unwrap_or(EMPTY);
    }
    signature
}

/// The estimated similarity, 0 to 1. An empty or a different-sized signature gives 0: callers then compare the words.
pub fn similarity(a: &[u32], b: &[u32]) -> f64 {
    let empty = |signature: &[u32]| signature.iter().all(|value| *value == EMPTY);
    if a.len() != b.len() || empty(a) || empty(b) {
        return 0.0;
    }
    a.iter().zip(b).filter(|(a, b)| a == b).count() as f64 / a.len() as f64
}

/// What the `minhash` column holds; `None` for a text without words.
pub fn encode(text: &str, params: Params) -> Option<Vec<u8>> {
    let signature = signature(text, params);
    signature.iter().any(|value| *value != EMPTY).then(|| signature.iter().flat_map(|value| value.to_le_bytes()).collect())
}

pub fn decode(bytes: &[u8]) -> Option<Vec<u32>> {
    let (values, rest) = bytes.as_chunks::<4>();
    (!values.is_empty() && rest.is_empty()).then(|| values.iter().map(|value| u32::from_le_bytes(*value)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::fixture;

    const TEXT: &str = "The auth service issues JWT access tokens and refreshes them every fifteen minutes using the oauth refresh flow";

    fn sig(text: &str) -> Vec<u32> {
        signature(text, Params::default())
    }

    #[test]
    fn similarity_estimates_the_shared_triples() {
        assert_eq!(sig(TEXT).len(), 128);
        assert_eq!(similarity(&sig(TEXT), &sig(&TEXT.to_uppercase().replace(' ', "  "))), 1.0);
        let near = format!("{TEXT} today");
        let truth = crate::text::words::jaccard(&shingles(TEXT, 3), &shingles(&near, 3));
        assert!(truth > 0.85);
        assert!((similarity(&sig(TEXT), &sig(&near)) - truth).abs() < 0.15);
        let other = "grocery list: eggs, butter, flour, sugar and two ripe bananas for the weekend";
        assert!(similarity(&sig(TEXT), &sig(other)) < 0.1);
        assert_eq!(similarity(&sig("use bun"), &sig("Use  BUN")), 1.0);
        assert_eq!(similarity(&sig("use bun"), &sig("use npm")), 0.0);
        assert_eq!(similarity(&sig(""), &sig("")), 0.0);
        assert_eq!(encode("   ", Params::default()), None);
    }

    #[test]
    fn signatures_round_trip_as_bytes() {
        assert_eq!(decode(&encode(TEXT, Params::default()).unwrap()).unwrap(), sig(TEXT));
        assert_eq!(decode(&[1, 2, 3]), None);
        assert_eq!(decode(&[]), None);
    }

    /// Signatures are stored, so every number must be that of 2.x.
    #[test]
    fn same_signatures_as_typescript() {
        let cases: Vec<(String, usize, usize, Vec<u32>)> = fixture("text/minhash.json");
        assert!(cases.len() >= 8);
        for (text, permutations, shingle, expected) in cases {
            assert_eq!(signature(&text, Params { permutations, shingle }), expected, "{text}");
        }
    }
}
