// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which candidates enter the prompt (MEM-29).
//!
//! All sources compete for one budget on F(X) = Σ score(m) + λ · Σ score(c) · max similarity of c to X: a second memory that
//! says the same adds almost nothing. A lazy greedy search by gain and one by gain per token are run, and the better set is
//! taken. The best items go to the start and the end of the block, where a model reads best.

use super::item::InjectedMemoryItem;
use super::trigrams::Trigrams;
use crate::text::minhash::{self, Params};
use crate::types::text_enum;
use knox_util::js;
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashSet};

/// λ, without the setting `coverage_lambda`.
pub const LAMBDA: f64 = 0.5;
const EPSILON: f64 = 1e-12;

text_enum! {
    CandidateKind {
        Semantic = "semantic", Episodic = "episodic", Entity = "entity", Procedure = "procedure", Pattern = "pattern", Summary = "summary",
        Recipe = "recipe",
    } else Semantic
}

/// What two candidates are compared by (`CoverageFeatures`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Features {
    text: String,
    signature: Vec<u32>,
    entities: HashSet<String>,
}

impl Features {
    /// `stored` is the signature of the row, which saves computing one.
    pub fn new<S: AsRef<str>>(text: &str, entities: impl IntoIterator<Item = S>, stored: Option<&[u8]>, params: Params) -> Self {
        Self {
            signature: stored.and_then(minhash::decode).unwrap_or_else(|| minhash::signature(text, params)),
            entities: entities.into_iter().map(|name| js::trim(name.as_ref()).to_lowercase()).filter(|name| !name.is_empty()).collect(),
            text: text.to_owned(),
        }
    }

    /// How much alike two are, 0 to 1 (`coverageSimilarity`).
    pub fn similarity(&self, other: &Self) -> f64 {
        let texts = if self.signature.len() == other.signature.len() {
            minhash::similarity(&self.signature, &other.signature)
        } else {
            // A signature from before the settings changed.
            Trigrams::of(&self.text).similarity(&Trigrams::of(&other.text))
        };
        if self.entities.is_empty() || other.entities.is_empty() {
            return texts;
        }
        let shared = self.entities.intersection(&other.entities).count();
        texts.max(shared as f64 / (self.entities.len() + other.entities.len() - shared) as f64)
    }
}

/// Something that may enter the prompt (`ContextCandidate`).
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    /// `type:id`; the first of a key wins.
    pub key: String,
    pub kind: CandidateKind,
    pub score: f64,
    pub tokens: u64,
    /// The line of the prompt.
    pub text: String,
    pub features: Features,
    pub item: InjectedMemoryItem,
    /// Taken after the others as long as it fits.
    pub must_keep: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strategy {
    Value,
    ValuePerToken,
}

/// The candidates that were taken, in the order of the prompt.
#[derive(Clone, Debug)]
pub struct Selection {
    pub ordered: Vec<Candidate>,
    pub tokens: u64,
    pub strategy: Strategy,
    /// F of the set.
    pub objective: f64,
}

/// The score of a place in a list of its own, in the size of a fused score: overlap / (k₀ + rank).
pub fn rank_score(rank: usize, overlap: f64, k0: f64) -> f64 {
    let k0 = if k0.is_finite() && k0 > 0.0 { k0 } else { 60.0 };
    overlap.clamp(0.0, 1.0) / (k0 + rank.max(1) as f64)
}

/// The indices of `scored`, the best first, the second best last, and so on inwards (`sandwichOrder`).
fn sandwich(scored: &[(f64, &str)]) -> Vec<usize> {
    let mut ranked: Vec<usize> = (0..scored.len()).collect();
    ranked.sort_by(|&a, &b| scored[b].0.total_cmp(&scored[a].0).then_with(|| js::compare(scored[a].1, scored[b].1)));
    let front = ranked.iter().step_by(2);
    let back: Vec<&usize> = ranked.iter().skip(1).step_by(2).collect();
    front.chain(back.into_iter().rev()).copied().collect()
}

struct Entry<'a> {
    bound: f64,
    key: &'a str,
    index: usize,
    /// How many were selected when the bound was computed.
    selected: usize,
}

impl Ord for Entry<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.bound.total_cmp(&other.bound).then_with(|| js::compare(other.key, self.key))
    }
}

impl PartialOrd for Entry<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Entry<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Entry<'_> {}

struct Pool {
    candidates: Vec<Candidate>,
    /// The similarity of each pair.
    similar: Vec<Vec<f64>>,
    budget: u64,
    lambda: f64,
}

impl Pool {
    fn new(candidates: Vec<Candidate>, budget: u64, lambda: f64) -> Self {
        let mut seen = HashSet::new();
        let mut kept: Vec<Candidate> = Vec::new();
        for mut candidate in candidates {
            if candidate.key.is_empty() || candidate.tokens == 0 || !seen.insert(candidate.key.clone()) {
                continue;
            }
            candidate.score = if candidate.score.is_finite() { candidate.score.max(0.0) } else { 0.0 };
            if candidate.tokens <= budget {
                kept.push(candidate);
            }
        }
        let mut similar = vec![vec![0.0; kept.len()]; kept.len()];
        for a in 0..kept.len() {
            for b in a..kept.len() {
                let similarity = kept[a].features.similarity(&kept[b].features);
                (similar[a][b], similar[b][a]) = (similarity, similarity);
            }
        }
        Self { candidates: kept, similar, budget, lambda: if lambda.is_finite() { lambda.max(0.0) } else { LAMBDA } }
    }

    fn tokens(&self, selected: &[usize]) -> u64 {
        selected.iter().map(|&index| self.candidates[index].tokens).sum()
    }

    /// F(X) (`submodularObjective`).
    fn objective(&self, selected: &[usize]) -> f64 {
        let relevance: f64 = selected.iter().map(|&index| self.candidates[index].score).sum();
        let nearest = |of: usize| selected.iter().map(|&index| self.similar[of][index]).fold(0.0, f64::max);
        let coverage: f64 = self.candidates.iter().enumerate().map(|(index, candidate)| candidate.score * nearest(index)).sum();
        relevance + self.lambda * coverage
    }

    /// The best next item is on top as long as its bound is of this round; F never grows by more later than now, so an old
    /// bound only has to be computed again when it comes to the top.
    fn greedy(&self, strategy: Strategy) -> Vec<usize> {
        let mut nearest = vec![0.0_f64; self.candidates.len()];
        let bound = |index: usize, nearest: &[f64]| {
            let covered = |(other, candidate): (usize, &Candidate)| candidate.score * (self.similar[other][index] - nearest[other]).max(0.0);
            let gain = self.candidates[index].score + self.lambda * self.candidates.iter().enumerate().map(covered).sum::<f64>();
            match strategy {
                Strategy::Value => gain,
                Strategy::ValuePerToken => gain / self.candidates[index].tokens as f64,
            }
        };
        let entry = |index: usize, nearest: &[f64], selected: usize| Entry { bound: bound(index, nearest), key: &self.candidates[index].key, index, selected };
        let mut heap: BinaryHeap<Entry<'_>> = (0..self.candidates.len()).map(|index| entry(index, &nearest, 0)).collect();
        let mut selected = Vec::new();
        let mut used = 0;
        while used < self.budget
            && let Some(top) = heap.pop()
        {
            let tokens = self.candidates[top.index].tokens;
            if used + tokens > self.budget || top.bound <= EPSILON {
                continue;
            }
            if top.selected != selected.len() {
                heap.push(entry(top.index, &nearest, selected.len()));
                continue;
            }
            selected.push(top.index);
            used += tokens;
            for (nearest, similar) in nearest.iter_mut().zip(&self.similar[top.index]) {
                *nearest = nearest.max(*similar);
            }
        }
        selected
    }

    fn add_kept(&self, selected: &mut Vec<usize>) {
        let mut used = self.tokens(selected);
        for (index, candidate) in self.candidates.iter().enumerate() {
            if candidate.must_keep && !selected.contains(&index) && used + candidate.tokens <= self.budget {
                selected.push(index);
                used += candidate.tokens;
            }
        }
    }
}

/// Takes the candidates for `budget` tokens (`selectBudgetedSubmodular`).
pub fn select(candidates: Vec<Candidate>, budget: u64, lambda: f64) -> Selection {
    let mut pool = Pool::new(candidates, budget, lambda);
    let (by_value, by_density) = (pool.greedy(Strategy::Value), pool.greedy(Strategy::ValuePerToken));
    let difference = pool.objective(&by_density) - pool.objective(&by_value);
    let smaller = by_density.len() > by_value.len() || pool.tokens(&by_density) < pool.tokens(&by_value);
    let (strategy, mut selected) =
        if difference > EPSILON || (difference.abs() <= EPSILON && smaller) { (Strategy::ValuePerToken, by_density) } else { (Strategy::Value, by_value) };
    pool.add_kept(&mut selected);

    let (tokens, objective) = (pool.tokens(&selected), pool.objective(&selected));
    let scored: Vec<(f64, &str)> = selected.iter().map(|&index| (pool.candidates[index].score, pool.candidates[index].key.as_str())).collect();
    let order: Vec<usize> = sandwich(&scored).into_iter().map(|place| selected[place]).collect();
    let mut candidates: Vec<Option<Candidate>> = std::mem::take(&mut pool.candidates).into_iter().map(Some).collect();
    Selection { ordered: order.into_iter().filter_map(|index| candidates[index].take()).collect(), tokens, strategy, objective }
}

#[cfg(test)]
mod tests {
    use super::super::item::ItemKind;
    use super::*;
    use crate::config::MemoryConfig;

    fn features(text: &str) -> Features {
        Features::new(text, [""; 0], None, Params::from(&MemoryConfig::default()))
    }

    fn stub(key: &str, score: f64, tokens: u64, text: &str) -> Candidate {
        let item = InjectedMemoryItem::new(ItemKind::Semantic, key, "test");
        Candidate { key: key.into(), kind: CandidateKind::Semantic, score, tokens, text: text.into(), features: features(text), item, must_keep: false }
    }

    fn keys(selection: &Selection) -> Vec<&str> {
        let mut keys: Vec<&str> = selection.ordered.iter().map(|candidate| candidate.key.as_str()).collect();
        keys.sort_unstable();
        keys
    }

    #[test]
    fn nothing_fits_an_empty_budget() {
        assert_eq!(MemoryConfig::default().coverage_lambda, LAMBDA);
        for (candidates, budget) in [(vec![], 100), (vec![stub("a", 1.0, 50, "alpha")], 0), (vec![stub("a", 1.0, 80, "alpha")], 40)] {
            assert!(select(candidates, budget, LAMBDA).ordered.is_empty());
        }
    }

    #[test]
    fn the_same_again_adds_nothing() {
        let same = "oauth jwt refresh token login service rotating cookies";
        let pool = [stub("oauth-a", 1.0, 5, same), stub("oauth-b", 0.9, 5, same), stub("readme-c", 0.7, 5, "readme badges shields docs header layout")];
        assert_eq!(pool[0].features.similarity(&pool[1].features), 1.0);
        assert!(pool[0].features.similarity(&pool[2].features) < 0.2);
        let selection = select(pool.to_vec(), 10, LAMBDA);
        assert_eq!((keys(&selection), selection.tokens), (vec!["oauth-a", "readme-c"], 10));
    }

    #[test]
    fn many_small_ones_can_be_worth_more_than_a_large_one() {
        let mut pool = vec![stub("bulky", 10.0, 10, "unique bulky alpha token")];
        pool.extend(
            ["one", "two", "three"]
                .iter()
                .zip(["x", "y", "z"])
                .map(|(name, mark)| stub(&format!("cheap-{name}"), 4.0, 3, &format!("distinct {name} {mark} topic {name}"))),
        );
        let selection = select(pool.clone(), 10, LAMBDA);
        assert_eq!(selection.strategy, Strategy::ValuePerToken);
        assert_eq!(keys(&selection), ["cheap-one", "cheap-three", "cheap-two"]);
        let alone = Pool::new(pool, 10, LAMBDA);
        assert!(selection.objective > alone.objective(&[0]));
        assert_eq!(alone.greedy(Strategy::Value), [0]);
    }

    #[test]
    fn the_best_are_first_and_last() {
        let pool = vec![stub("high", 0.9, 4, "high item"), stub("mid", 0.5, 4, "mid item"), stub("low", 0.2, 4, "low item")];
        let order: Vec<String> = select(pool, 20, LAMBDA).ordered.into_iter().map(|candidate| candidate.key).collect();
        assert_eq!(order, ["high", "low", "mid"]);
        assert_eq!(sandwich(&[(0.1, "e"), (0.5, "a"), (0.4, "b"), (0.3, "c"), (0.2, "d")]), [1, 3, 0, 4, 2]);
    }

    #[test]
    fn pins_take_what_is_left() {
        let pin = Candidate { must_keep: true, ..stub("pin", 0.0, 4, "garden watering tomato") };
        let of = |budget| select(vec![stub("fact", 1.0, 6, "readme badges layout"), pin.clone()], budget, LAMBDA);
        assert_eq!((keys(&of(12)), keys(&of(9))), (vec!["fact", "pin"], vec!["fact"]));
    }

    #[test]
    fn texts_are_compared_by_letters_when_a_signature_is_from_other_settings() {
        let old = |text: &str| Features { signature: vec![1, 2, 3], ..features(text) };
        assert_eq!(old("AuthService").similarity(&features("AuthService")), 1.0);
        assert!(old("AuthService").similarity(&features("grocery list")) < 0.2);
        let named = |names: &[&str]| Features::new("", names, None, Params::from(&MemoryConfig::default()));
        assert_eq!(named(&["Redis", " auth "]).similarity(&named(&["redis", "Auth"])), 1.0);
    }

    /// Nearly the same text adds nearly nothing, whether its signature is computed or comes from the row.
    #[test]
    fn what_is_alike_is_worth_less_together() {
        let first = "The auth service issues JWT access tokens and refreshes them every fifteen minutes using the oauth refresh flow";
        let texts = [first, &format!("{first} today"), "grocery list eggs butter flour sugar bananas weekend", "use bun for packages"];
        let all = texts.map(features);
        for (a, b) in all.iter().flat_map(|a| all.iter().map(move |b| (a, b))) {
            assert!((0.0..=1.0).contains(&a.similarity(b)) && a.similarity(b) == b.similarity(a));
        }
        let [a, same, other] = [("a", texts[0]), ("dup", texts[1]), ("other", texts[2])].map(|(key, text)| stub(key, 1.0, 10, text));
        let pool = Pool::new(vec![a.clone(), same.clone(), other.clone()], 20, LAMBDA);
        let worth = |selected: &[usize]| pool.objective(selected);
        assert!(worth(&[0, 2]) >= worth(&[0]));
        assert!(worth(&[0, 1]) - worth(&[0]) <= worth(&[1]) - worth(&[]) + 1e-9);
        let selection = select(vec![a, same, other], 20, LAMBDA);
        let kept = keys(&selection);
        assert!(kept.contains(&"other") && kept.iter().filter(|key| ["a", "dup"].contains(key)).count() == 1, "{kept:?}");

        let params = Params::from(&MemoryConfig::default());
        let text = "alpha beta gamma delta epsilon zeta eta theta";
        let stored = minhash::encode(text, params);
        let of_row = Features::new("totally different words here today", &[] as &[&str], stored.as_deref(), params);
        assert_eq!(of_row.similarity(&features(text)), 1.0);
    }

    #[test]
    fn a_place_is_scored_like_a_fused_one() {
        assert_eq!([rank_score(1, 1.0, 60.0), rank_score(0, 2.0, 0.0), rank_score(2, 0.5, 60.0)], [1.0 / 61.0, 1.0 / 61.0, 0.5 / 62.0]);
    }
}
