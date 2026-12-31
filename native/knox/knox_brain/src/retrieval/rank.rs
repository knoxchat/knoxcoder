// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Reciprocal rank fusion (MEM-20): `rel(m, q) = Σ w / (k₀ + rank(m))` over the channels that found `m`.
//!
//! The scores of the channels are on different scales, so only their order counts.

use crate::channel_refit::{Channel, PerChannel};
use crate::types::MemoryRef;
use serde::Serialize;
use std::cmp::Ordering;
use std::collections::HashMap;

/// The place of a memory in each channel, from 1. Hits that a channel cannot tell apart share one, so it can be a half.
pub type Ranks = PerChannel<Option<f64>>;

/// How strong a hit is in each channel; 0 when it is not in it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Strengths {
    /// The two parts of the lexical channel: BM25 in the unit interval, and the similarity of trigrams.
    pub words: f64,
    pub trigrams: f64,
    pub ripgrep: f64,
    pub graph: f64,
    pub tree: f64,
}

/// The order of the keys (`semantic:12`) of 2.x, which breaks ties: by kind, then by the digits of the id.
pub fn key_order(a: MemoryRef, b: MemoryRef) -> Ordering {
    a.kind.as_str().cmp(b.kind.as_str()).then_with(|| a.id.to_string().cmp(&b.id.to_string()))
}

/// BM25 without a sign, in the unit interval and independent of the other hits.
pub fn normalize_bm25(raw: f64) -> f64 {
    if raw.is_finite() && raw > 0.0 { 1.0 - (-raw).exp() } else { 0.0 }
}

/// Where the weights of the channels lead for these ranks, per channel.
fn shares(ranks: &Ranks, weights: &PerChannel<f64>, k0: f64) -> PerChannel<f64> {
    let mut shares = PerChannel::default();
    for channel in Channel::ALL {
        let weight = *weights.get(*channel);
        if let Some(rank) = *ranks.get(*channel)
            && weight.is_finite()
            && k0.is_finite()
            && k0 > 0.0
        {
            *shares.get_mut(*channel) = weight / (k0 + rank);
        }
    }
    shares
}

/// `rel(m, q)` (`rrfScore`).
pub fn relevance(ranks: &Ranks, weights: &PerChannel<f64>, k0: f64) -> f64 {
    let shares = shares(ranks, weights, k0);
    Channel::ALL.iter().map(|channel| shares.get(*channel)).sum()
}

/// The channel that gives the most, for the attribution (`winningRrfChannel`).
pub fn winner(ranks: &Ranks, weights: &PerChannel<f64>, k0: f64) -> Option<Channel> {
    crate::channel_refit::winner(&shares(ranks, weights, k0))
}

/// What a memory would get that is first in each of `channels` (`rrfCeiling`).
pub fn ceiling(weights: &PerChannel<f64>, k0: f64, channels: impl IntoIterator<Item = Channel>) -> f64 {
    if !k0.is_finite() || k0 <= 0.0 {
        return 0.0;
    }
    channels.into_iter().map(|channel| *weights.get(channel)).filter(|weight| weight.is_finite() && *weight > 0.0).map(|weight| weight / (k0 + 1.0)).sum()
}

/// Whether a score reaches the share `theta` of the ceiling (MEM-22). A pinned memory with any score does.
pub fn reaches(score: f64, theta: f64, ceiling: f64, pinned: bool) -> bool {
    score > 0.0 && (pinned || theta.is_nan() || theta <= 0.0 || ceiling <= 0.0 || score >= theta * ceiling)
}

/// The places in the lexical channel: by BM25, then by trigrams.
pub fn lexical_ranks(hits: impl IntoIterator<Item = (MemoryRef, Strengths)>) -> HashMap<MemoryRef, f64> {
    let mut hits: Vec<_> = hits.into_iter().filter(|(_, hit)| hit.words > 0.0 || hit.trigrams > 0.0).collect();
    hits.sort_by(|(a, x), (b, y)| y.words.total_cmp(&x.words).then(y.trigrams.total_cmp(&x.trigrams)).then_with(|| key_order(*a, *b)));
    hits.into_iter().zip(1..).map(|((memory, _), rank)| (memory, f64::from(rank))).collect()
}

/// The places in another channel (`assignScoreRanks`). Equal scores share the middle of their places: a channel that cannot
/// tell two hits apart must not turn the order it met them in into a judgement (FIX-29).
///
/// A tie that runs into `limit`, where the channel stopped, is dropped: which of them it returned says nothing.
pub fn score_ranks(hits: impl IntoIterator<Item = (MemoryRef, f64)>, limit: usize) -> HashMap<MemoryRef, f64> {
    let mut hits: Vec<_> = hits.into_iter().filter(|(_, score)| score.is_finite() && *score > 0.0).collect();
    hits.sort_by(|a, b| b.1.total_cmp(&a.1));
    if limit > 1
        && hits.len() >= limit
        && let Some((_, last)) = hits.last().copied()
    {
        let tied = hits.iter().rev().take_while(|(_, score)| *score == last).count();
        if tied > 1 {
            hits.truncate(hits.len() - tied);
        }
    }
    let mut ranks = HashMap::new();
    let mut before = 0;
    for tied in hits.chunk_by(|a, b| a.1 == b.1) {
        let shared = (2 * before + 1 + tied.len()) as f64 / 2.0;
        ranks.extend(tied.iter().map(|(memory, _)| (*memory, shared)));
        before += tied.len();
    }
    ranks
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::assert_close;

    const WEIGHTS: PerChannel<f64> = PerChannel { lexical: 1.0, ripgrep: 1.0, graph: 0.3, tree: 0.3 };

    fn ranks(places: &[(Channel, f64)]) -> Ranks {
        let mut ranks = Ranks::default();
        for (channel, place) in places {
            *ranks.get_mut(*channel) = Some(*place);
        }
        ranks
    }

    /// REL-02: the same raw score is always as strong.
    #[test]
    fn bm25_is_brought_into_the_unit_interval() {
        assert_eq!([0.0, -1.0, f64::NAN, f64::INFINITY].map(normalize_bm25), [0.0; 4]);
        let (weak, strong) = (normalize_bm25(0.15), normalize_bm25(2.5));
        assert!(weak > 0.0 && weak < 0.2 && strong > 0.9 && strong <= 1.0);
    }

    #[test]
    fn the_places_add_up_by_their_weights() {
        use Channel::{Graph, Lexical, Ripgrep, Tree};
        let of = |places: &[(Channel, f64)]| relevance(&ranks(places), &WEIGHTS, 60.0);
        for (places, expected) in [
            (&[][..], 0.0),
            (&[(Lexical, 1.0)], 1.0 / 61.0),
            (&[(Lexical, 2.0), (Graph, 1.0)], 1.0 / 62.0 + 0.3 / 61.0),
            (&[(Lexical, 1.0), (Ripgrep, 1.0), (Graph, 1.0), (Tree, 1.0)], 2.6 / 61.0),
            (&[(Tree, 1.0)], 0.3 / 61.0),
        ] {
            assert_close(of(places), expected, 1e-12);
        }
        // FIX-29: a second list lifts a memory, but not past the best of the words.
        assert!(of(&[(Lexical, 100.0), (Tree, 1.0)]) < of(&[(Lexical, 1.0)]) && of(&[(Lexical, 20.0), (Tree, 1.0)]) > of(&[(Lexical, 20.0)]));
        let first = ranks(&[(Lexical, 1.0)]);
        assert_close(relevance(&first, &PerChannel { lexical: 2.0, ..WEIGHTS }, 60.0), 2.0 / 61.0, 1e-12);
        assert_close(relevance(&first, &WEIGHTS, 10.0), 1.0 / 11.0, 1e-12);
        assert_eq!(relevance(&first, &WEIGHTS, 0.0), 0.0);
    }

    #[test]
    fn the_channel_that_gives_the_most_wins() {
        use Channel::{Graph, Lexical, Ripgrep};
        let of = |places: &[(Channel, f64)]| winner(&ranks(places), &WEIGHTS, 60.0);
        assert_eq!(of(&[(Lexical, 5.0), (Graph, 1.0)]), Some(Lexical));
        assert_eq!(of(&[(Lexical, 5.0), (Ripgrep, 1.0)]), Some(Ripgrep));
        assert_eq!((of(&[(Graph, 1.0)]), of(&[])), (Some(Graph), None));
    }

    /// MEM-22: θ is a share of what the best place in the channels that found something gives.
    #[test]
    fn the_cut_is_a_share_of_the_ceiling() {
        let best = ceiling(&WEIGHTS, 60.0, [Channel::Lexical]);
        assert_close(best, 1.0 / 61.0, 1e-12);
        assert_close(ceiling(&WEIGHTS, 60.0, Channel::ALL.iter().copied()), 2.6 / 61.0, 1e-12);
        assert!(reaches(best, 0.35, best, false) && !reaches(best * 0.3, 0.35, best, false) && !reaches(0.0, 0.35, best, true));
        assert!(reaches(best * 0.3, 0.35, best, true), "a pin");
        assert!(reaches(best * 0.3, 0.0, best, false) && reaches(best, 0.35, 0.0, false));
    }

    #[test]
    fn words_rank_before_trigrams() {
        let of = |id: i64, words: f64, trigrams: f64| (MemoryRef::semantic(id), Strengths { words, trigrams, graph: 1.0, ..Strengths::default() });
        let ranks = lexical_ranks([of(1, 0.0, 0.9), of(2, 0.8, 0.1), of(3, 0.4, 0.8), of(4, 0.0, 0.0)]);
        assert_eq!([2, 3, 1, 4].map(|id| ranks.get(&MemoryRef::semantic(id)).copied()), [Some(1.0), Some(2.0), Some(3.0), None]);
    }

    /// FIX-29.
    #[test]
    fn equal_scores_share_a_place() {
        let of = |scores: &[f64], limit: usize| {
            let ranks = score_ranks(scores.iter().zip(1..).map(|(score, id)| (MemoryRef::semantic(id), *score)), limit);
            (1..=scores.len() as i64).map(|id| ranks.get(&MemoryRef::semantic(id)).copied()).collect::<Vec<_>>()
        };
        assert_eq!(of(&[0.2, 0.9, 0.0], 0), [Some(2.0), Some(1.0), None]);
        assert_eq!(of(&[3.0, 1.0, 1.0, 1.0, 0.5, 0.0], 0), [Some(1.0), Some(3.0), Some(3.0), Some(3.0), Some(5.0), None]);
        assert_eq!(of(&[3.0, 2.0, 1.0, 1.0], 4), [Some(1.0), Some(2.0), None, None], "the channel stopped within a tie");
    }
}
