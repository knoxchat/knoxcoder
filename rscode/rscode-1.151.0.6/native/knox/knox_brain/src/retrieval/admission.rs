// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which fused candidates are kept, and how likely each of them was to be (MEM-60, MEM-61).
//!
//! With probability 1 − ε the greedy ranking holds, whose U comes from the counts, else one with a U that was drawn. So the
//! chance of a memory is `(1 − ε) · [greedy keeps it] + ε · q`, where q is the share of simulated draws that keep it. It is
//! logged when the memory is shown, and the calibration weights by its inverse.

use crate::reserved_slots::Ranked;
use crate::thompson::{Rng, selection_propensity, thompson_utility};
use crate::types::MemoryRef;
use crate::value::prior_factor;
use std::collections::{HashMap, HashSet};

const SIMULATIONS: u32 = 8;

#[derive(Clone, Debug)]
pub struct Item {
    pub memory: MemoryRef,
    /// The score of this search, with a drawn U if it explored.
    pub score: f64,
    /// (1 + η_U U)(1 + η_R R), which the score has in it.
    pub prior_factor: f64,
    pub retrievability: f64,
    /// U from the counts.
    pub utility: f64,
    pub helpful: f64,
    pub unhelpful: f64,
    pub i0: f64,
    pub pinned: bool,
}

/// A row of a ranking.
#[derive(Clone, Copy, Debug)]
pub struct Row {
    pub memory: MemoryRef,
    pub score: f64,
    pub pinned: bool,
}

impl Ranked for Row {
    fn key(&self) -> MemoryRef {
        self.memory
    }

    fn score(&self) -> f64 {
        self.score
    }

    fn pinned(&self) -> bool {
        self.pinned
    }
}

pub struct Policy<'a> {
    pub eta_utility: f64,
    pub eta_retrievability: f64,
    pub kappa: f64,
    pub limit: usize,
    /// The rows that a ranking keeps.
    pub cut: &'a dyn Fn(Vec<Row>) -> Vec<Row>,
}

/// How a search explores.
pub struct Exploration<'a> {
    /// ε.
    pub rate: f64,
    pub rng: &'a mut dyn Rng,
    /// This search ranks by drawn utilities.
    pub drawn: bool,
}

impl Policy<'_> {
    fn score(&self, item: &Item, utility: f64) -> f64 {
        if item.score > 0.0 {
            item.score / item.prior_factor.max(1.0) * prior_factor(utility, item.retrievability, self.eta_utility, self.eta_retrievability)
        } else {
            0.0
        }
    }

    fn kept(&self, items: &[Item], mut score: impl FnMut(&Item) -> f64) -> Vec<MemoryRef> {
        let mut rows: Vec<Row> =
            items.iter().map(|item| Row { memory: item.memory, score: score(item), pinned: item.pinned }).filter(|row| row.score > 0.0).collect();
        rows.sort_by(|a, b| b.score.total_cmp(&a.score));
        (self.cut)(rows).into_iter().take(self.limit).map(|row| row.memory).collect()
    }

    /// The kept memories, best first, each with its chance (`planAdmission`).
    pub fn plan(&self, items: &[Item], exploration: Option<Exploration<'_>>) -> Vec<(MemoryRef, f64)> {
        let greedy = self.kept(items, |item| self.score(item, item.utility));
        let Some(Exploration { rate, rng, drawn }) = exploration.filter(|exploration| exploration.rate > 0.0) else {
            return greedy.into_iter().map(|memory| (memory, 1.0)).collect();
        };
        let rate = rate.min(1.0);
        let mut inclusion: HashMap<MemoryRef, f64> = HashMap::new();
        for _ in 0..SIMULATIONS {
            for memory in self.kept(items, |item| self.score(item, thompson_utility(item.helpful, item.unhelpful, item.i0, self.kappa, rng))) {
                *inclusion.entry(memory).or_default() += 1.0 / f64::from(SIMULATIONS);
            }
        }
        let by_counts: HashSet<MemoryRef> = greedy.iter().copied().collect();
        let kept = if drawn { self.kept(items, |item| item.score) } else { greedy };
        let chance = |memory: &MemoryRef| {
            let chance = selection_propensity(by_counts.contains(memory), inclusion.get(memory).copied().unwrap_or(0.0), rate);
            // A row that was kept could be: its chance is at least that of one draw.
            chance.max(rate / f64::from(SIMULATIONS))
        };
        kept.into_iter().map(|memory| (memory, chance(&memory))).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::assert_close;
    use crate::thompson::Seeded;

    /// An item that the greedy ranking puts at `rel`.
    fn item(id: i64, rel: f64, helpful: f64, unhelpful: f64) -> Item {
        let utility = (helpful + 5.0 * 0.5) / (helpful + unhelpful + 5.0);
        let prior_factor = prior_factor(utility, 1.0, 0.5, 0.3);
        Item {
            memory: MemoryRef::semantic(id),
            score: rel * prior_factor,
            prior_factor,
            retrievability: 1.0,
            utility,
            helpful,
            unhelpful,
            i0: 0.5,
            pinned: false,
        }
    }

    fn plan(items: &[Item], exploration: Option<Exploration<'_>>) -> Vec<(i64, f64)> {
        let first = |mut rows: Vec<Row>| {
            rows.truncate(1);
            rows
        };
        let policy = Policy { eta_utility: 0.5, eta_retrievability: 0.3, kappa: 5.0, limit: 10, cut: &first };
        policy.plan(items, exploration).into_iter().map(|(memory, chance)| (memory.id, chance)).collect()
    }

    /// MEM-60.
    #[test]
    fn without_exploration_the_best_are_certain() {
        let items = [item(1, 1.0, 5.0, 0.0), item(2, 0.9, 0.0, 5.0)];
        assert_eq!(plan(&items, None), [(1, 1.0)]);
        assert_eq!(plan(&items, Some(Exploration { rate: 0.0, rng: &mut Seeded::new(1), drawn: false })), [(1, 1.0)]);
    }

    #[test]
    fn what_exploration_may_show_has_a_chance() {
        // The second is close and has no history, so a draw sometimes puts it first.
        let items = [item(1, 1.0, 3.0, 0.0), item(2, 0.97, 0.0, 0.0)];
        let greedy = plan(&items, Some(Exploration { rate: 0.5, rng: &mut Seeded::new(3), drawn: false }));
        assert_eq!(greedy[0].0, 1);
        assert!((0.5..=1.0).contains(&greedy[0].1), "greedy keeps it, so 1 − ε is certain: {greedy:?}");
        let drawn = Item { score: items[1].score * 2.0, ..items[1].clone() };
        let explored = plan(&[items[0].clone(), drawn], Some(Exploration { rate: 0.5, rng: &mut Seeded::new(3), drawn: true }));
        assert!(explored[0].0 == 2 && explored[0].1 > 0.0 && explored[0].1 <= 1.0, "{explored:?}");
        assert_close(items[0].score / items[0].prior_factor, 1.0, 1e-12);
    }
}
