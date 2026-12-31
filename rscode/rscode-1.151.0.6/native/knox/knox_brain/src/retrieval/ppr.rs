// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Personalized PageRank from the entities of a question (MEM-25), with hubs damped.
//!
//! ```text
//! π = α e + (1 − α) π P,   P(u, v) ∝ weight(u, v) / log(2 + degree(v))
//! ```
//!
//! `e` is spread evenly over the entities of the question. The damping keeps a node that everything is linked to from
//! leading everywhere. Residual mass is pushed on while it is at least ε, which touches O(1/(αε)) nodes however large the
//! graph is. The scores are a probability distribution.

use anyhow::Result;
use indexmap::IndexMap;
use std::cmp::Ordering;
use std::collections::{HashSet, VecDeque};
use std::rc::Rc;

const PUSHES_MAX: usize = 20_000;

/// The neighbours of a node with the weight of the way there, each once and without the node itself.
pub type Neighbours = Rc<IndexMap<i64, f64>>;

#[derive(Clone, Debug, Default)]
pub struct Ranks {
    pub scores: IndexMap<i64, f64>,
    /// Hops from the nearest start, for every node that was touched.
    pub depths: IndexMap<i64, usize>,
    pub pushes: usize,
}

impl Ranks {
    pub fn score(&self, id: i64) -> f64 {
        self.scores.get(&id).copied().unwrap_or(0.0)
    }

    /// The best nodes over `min_score`, at most `limit`.
    pub fn top(&self, limit: usize, min_score: f64) -> Vec<(i64, f64)> {
        let mut top: Vec<(i64, f64)> = self.scores.iter().map(|(id, score)| (*id, *score)).filter(|(_, score)| *score > min_score).collect();
        top.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(Ordering::Equal).then(a.0.cmp(&b.0)));
        top.truncate(limit);
        top
    }
}

/// The chance of each step from a node.
fn steps(neighbours: &Neighbours, look: &mut dyn FnMut(i64) -> Result<Neighbours>) -> Result<Vec<(i64, f64)>> {
    let mut steps = Vec::with_capacity(neighbours.len());
    for (id, weight) in neighbours.iter() {
        steps.push((*id, weight / (2.0 + look(*id)?.len() as f64).ln()));
    }
    let total: f64 = steps.iter().map(|(_, share)| share).sum();
    steps.iter_mut().for_each(|(_, share)| *share /= total);
    Ok(steps)
}

/// Pushes the mass of `starts` through the graph that `look` reads (`pushPersonalizedPageRank`). It reads only the nodes it
/// pushes from and their neighbours. A node without a neighbour gives its mass back to the starts.
pub fn push(starts: &[i64], alpha: f64, epsilon: f64, look: &mut dyn FnMut(i64) -> Result<Neighbours>) -> Result<Ranks> {
    let mut walk = Walk { epsilon, ..Walk::default() };
    let mut mass: IndexMap<i64, f64> = IndexMap::new();
    for id in starts {
        *mass.entry(*id).or_default() += 1.0 / starts.len() as f64;
    }
    for (id, share) in &mass {
        walk.add(*id, *share, 0);
    }
    let pushes_max = PUSHES_MAX.min((1.0 / (alpha * epsilon)).ceil() as usize);
    while walk.ranks.pushes < pushes_max
        && let Some((node, residual)) = walk.next()
    {
        *walk.ranks.scores.entry(node).or_default() += alpha * residual;
        let rest = (1.0 - alpha) * residual;
        let depth = walk.ranks.depths[&node] + 1;
        let steps = steps(&look(node)?, look)?;
        for (id, share) in if steps.is_empty() { mass.iter().map(|(id, share)| (*id, *share)).collect() } else { steps } {
            walk.add(id, rest * share, depth);
        }
        walk.ranks.pushes += 1;
    }
    Ok(walk.ranks)
}

#[derive(Default)]
struct Walk {
    epsilon: f64,
    ranks: Ranks,
    residual: IndexMap<i64, f64>,
    queue: VecDeque<i64>,
    queued: HashSet<i64>,
}

impl Walk {
    fn add(&mut self, id: i64, amount: f64, depth: usize) {
        if amount > 0.0 {
            let residual = self.residual.entry(id).or_default();
            *residual += amount;
            self.ranks.depths.entry(id).or_insert(depth);
            if *residual >= self.epsilon && self.queued.insert(id) {
                self.queue.push_back(id);
            }
        }
    }

    /// The node that waited longest, and its residual, which is gone then.
    fn next(&mut self) -> Option<(i64, f64)> {
        let id = self.queue.pop_front()?;
        self.queued.remove(&id);
        Some((id, self.residual.insert(id, 0.0).unwrap_or(0.0)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::assert_close;
    use std::collections::HashMap;

    type Graph = HashMap<i64, Neighbours>;

    fn graph(edges: impl IntoIterator<Item = (i64, i64)>) -> Graph {
        let mut rows: HashMap<i64, IndexMap<i64, f64>> = HashMap::new();
        for (a, b) in edges {
            *rows.entry(a).or_default().entry(b).or_default() += 1.0;
            *rows.entry(b).or_default().entry(a).or_default() += 1.0;
        }
        rows.into_iter().map(|(id, row)| (id, Rc::new(row))).collect()
    }

    fn look(graph: &Graph, id: i64) -> Result<Neighbours> {
        Ok(graph.get(&id).cloned().unwrap_or_default())
    }

    fn ranks(graph: &Graph, starts: &[i64], epsilon: f64) -> Ranks {
        push(starts, 0.15, epsilon, &mut |id| look(graph, id)).unwrap()
    }

    /// The equation itself, iterated.
    fn exact(graph: &Graph, start: i64) -> HashMap<i64, f64> {
        let mut pi = HashMap::from([(start, 1.0)]);
        for _ in 0..200 {
            let mut next = HashMap::from([(start, 0.15)]);
            for (id, mass) in pi {
                for (to, share) in steps(&graph[&id], &mut |id| look(graph, id)).unwrap() {
                    *next.entry(to).or_default() += 0.85 * mass * share;
                }
            }
            pi = next;
        }
        pi
    }

    #[test]
    fn a_hub_gets_less_than_a_leaf() {
        // 1 leads to the hub 2 and to the leaf 3.
        let graph = graph([(1, 2), (1, 3)].into_iter().chain((10..18).map(|id| (2, id))));
        let steps: HashMap<i64, f64> = steps(&graph[&1], &mut |id| look(&graph, id)).unwrap().into_iter().collect();
        assert!(steps[&3] > steps[&2]);
        assert_close(steps.values().sum(), 1.0, 1e-12);
        let ranks = ranks(&graph, &[1], 1e-5);
        assert!(ranks.score(3) > 0.0 && ranks.score(2) > 0.0 && ranks.score(10) < ranks.score(3));
    }

    #[test]
    fn pushing_is_near_the_exact_ranks() {
        let graph = graph([(1, 2), (2, 3)]);
        let (exact, near) = (exact(&graph, 1), ranks(&graph, &[1], 1e-6));
        assert!(exact[&1] > exact[&3] && exact[&3] > 0.0);
        assert_close(exact.values().sum(), 1.0, 1e-8);
        for id in 1..=3 {
            assert!((near.score(id) - exact[&id]).abs() < 5e-4, "{id}");
            assert_eq!(near.depths[&id] as i64, id - 1);
        }
        assert_eq!(near.top(2, 0.0).len(), 2);
        assert_eq!(near.top(9, 1.0), []);
    }

    #[test]
    fn the_cost_does_not_grow_with_the_rest_of_the_graph() {
        let graph = graph(std::iter::once((1, 2)).chain((100..300).map(|id| (id, id + 1))));
        let ranks = ranks(&graph, &[1], 1e-4);
        assert!(!ranks.scores.contains_key(&100) && ranks.score(1) > 0.0 && ranks.pushes < 200);
        assert_eq!(ranks.depths.len(), 2);
    }

    #[test]
    fn the_mass_is_spread_over_the_starts() {
        let alone = ranks(&Graph::new(), &[7, 7, 9], 1e-4);
        assert_close(alone.score(7) / alone.score(9), 2.0, 1e-3);
        assert!(ranks(&Graph::new(), &[], 1e-4).scores.is_empty());
    }
}
