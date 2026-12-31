// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MEM-18: channel weights and the threshold θ from the attribution log. Counting, no model.

use crate::types::{AttributionRow, text_enum};
use serde::Serialize;

pub const THETA_DEFAULT: f64 = 0.35;
const THETA_MIN_SAMPLES: usize = 8;
const THETA_MIN: f64 = 0.15;
const THETA_MAX: f64 = 0.85;
/// Settled citations before the weight of a channel moves at all.
const WEIGHT_MIN_EVIDENCE: usize = 20;
/// A weight stays within this share of its default, either way.
const WEIGHT_SPREAD: f64 = 0.5;

text_enum! {
    /// Where a candidate came from. Recency and importance are priors, not channels.
    Channel { Lexical = "lexical", Ripgrep = "ripgrep", Graph = "graph", Tree = "tree" } else Lexical
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct PerChannel<T> {
    pub lexical: T,
    pub ripgrep: T,
    pub graph: T,
    pub tree: T,
}

impl<T> PerChannel<T> {
    pub const fn get(&self, channel: Channel) -> &T {
        match channel {
            Channel::Lexical => &self.lexical,
            Channel::Ripgrep => &self.ripgrep,
            Channel::Graph => &self.graph,
            Channel::Tree => &self.tree,
        }
    }

    pub const fn get_mut(&mut self, channel: Channel) -> &mut T {
        match channel {
            Channel::Lexical => &mut self.lexical,
            Channel::Ripgrep => &mut self.ripgrep,
            Channel::Graph => &mut self.graph,
            Channel::Tree => &mut self.tree,
        }
    }
}

/// The weights that ship (FIX-29).
pub const DEFAULT_WEIGHTS: PerChannel<f64> = PerChannel { lexical: 1.0, ripgrep: 1.0, graph: 0.3, tree: 0.3 };

/// The channel with the highest score, if one has any (`winningChannel`).
pub fn winner(scores: &PerChannel<f64>) -> Option<Channel> {
    let mut best = (None, 0.0);
    for channel in Channel::ALL {
        let score = *scores.get(*channel);
        if score.is_finite() && score > best.1 {
            best = (Some(*channel), score);
        }
    }
    best.0
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Counts {
    pub helpful: usize,
    pub unhelpful: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Current {
    pub theta: f64,
    pub weights: PerChannel<f64>,
}

impl Default for Current {
    fn default() -> Self {
        Self { theta: THETA_DEFAULT, weights: DEFAULT_WEIGHTS }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Refit {
    pub rows: usize,
    pub calibration_n: usize,
    pub helpful_n: usize,
    pub helpful_rate: f64,
    pub theta: f64,
    pub theta_updated: bool,
    pub channel_counts: PerChannel<Counts>,
    pub channel_weights: PerChannel<f64>,
    pub channel_updated: bool,
}

/// `computeAttributionRefit`. θ is how often a shown memory helped; one that was not cited counts as not helpful, one that
/// waits for its outcome does not count. FIX-37: a weight is its default · (1 + 0.5 (h − u) / (h + u)) of its citations.
pub fn refit(rows: &[AttributionRow], current: &Current) -> Refit {
    let shown: Vec<_> = rows.iter().filter(|row| row.injected && !(row.cited && row.helpful.is_none())).collect();
    let helpful_n = shown.iter().filter(|row| row.helpful == Some(true)).count();
    let helpful_rate = if shown.is_empty() { 0.0 } else { helpful_n as f64 / shown.len() as f64 };

    let mut counts = PerChannel::<Counts>::default();
    for row in rows.iter().filter(|row| row.cited) {
        if let (Some(helpful), Some(channel)) = (row.helpful, row.channel.as_deref().and_then(Channel::parse)) {
            let count = counts.get_mut(channel);
            *(if helpful { &mut count.helpful } else { &mut count.unhelpful }) += 1;
        }
    }
    let mut weights = current.weights;
    let mut channel_updated = false;
    for channel in Channel::ALL {
        let Counts { helpful, unhelpful } = *counts.get(*channel);
        let settled = helpful + unhelpful;
        if settled >= WEIGHT_MIN_EVIDENCE {
            let next = DEFAULT_WEIGHTS.get(*channel) * (1.0 + (WEIGHT_SPREAD * (helpful as f64 - unhelpful as f64)) / settled as f64);
            channel_updated |= (next - weights.get(*channel)).abs() > 1e-9;
            *weights.get_mut(*channel) = next;
        }
    }

    let enough = shown.len() >= THETA_MIN_SAMPLES;
    let theta = if enough { helpful_rate.clamp(THETA_MIN, THETA_MAX) } else { current.theta };
    Refit {
        rows: rows.len(),
        calibration_n: shown.len(),
        helpful_n,
        helpful_rate,
        theta,
        theta_updated: enough && (theta - current.theta).abs() > 1e-9,
        channel_counts: counts,
        channel_weights: weights,
        channel_updated,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::assert_close;

    fn rows(outcomes: &[(&str, bool, Option<bool>)]) -> Vec<AttributionRow> {
        let row = |(channel, cited, helpful): &(&str, bool, Option<bool>)| AttributionRow {
            injected: true,
            cited: *cited,
            helpful: *helpful,
            channel: Some((*channel).into()),
            ..AttributionRow::default()
        };
        outcomes.iter().map(row).collect()
    }

    #[test]
    fn the_strongest_channel_wins() {
        let winner_of = |lexical, graph, tree| winner(&PerChannel { lexical, graph, tree, ripgrep: 0.0 });
        assert_eq!(winner_of(0.8, 0.1, 0.0), Some(Channel::Lexical));
        assert_eq!(winner_of(0.1, 0.6, 0.0), Some(Channel::Graph));
        assert_eq!(winner_of(0.0, 0.0, 0.1), Some(Channel::Tree));
        assert_eq!(winner_of(0.0, f64::NAN, 0.0), None);
    }

    #[test]
    fn a_citation_that_waits_does_not_count() {
        let rows = rows(&[
            ("lexical", true, Some(true)),
            ("lexical", true, Some(true)),
            ("lexical", false, None),
            ("graph", true, Some(false)),
            ("graph", true, None),
        ]);
        let refit = refit(&rows, &Current::default());
        assert_eq!((refit.rows, refit.calibration_n, refit.helpful_n, refit.helpful_rate), (5, 4, 2, 0.5));
        // Too few to move θ or a weight.
        assert!(!refit.theta_updated && !refit.channel_updated);
        assert_eq!((refit.theta, refit.channel_weights), (THETA_DEFAULT, DEFAULT_WEIGHTS));
    }

    #[test]
    fn a_weight_moves_around_its_default() {
        let mut outcomes = Vec::new();
        for (channel, helpful, unhelpful) in [("lexical", 15, 5), ("graph", 0, 40), ("tree", 19, 0)] {
            outcomes.extend(std::iter::repeat_n((channel, true, Some(true)), helpful));
            outcomes.extend(std::iter::repeat_n((channel, true, Some(false)), unhelpful));
        }
        let refit = refit(&rows(&outcomes), &Current::default());
        assert_close(refit.channel_weights.lexical, 1.25, 1e-12);
        // The floor of the band, however long the log is.
        assert_close(refit.channel_weights.graph, 0.15, 1e-12);
        // One citation short of the evidence.
        assert_eq!((refit.channel_weights.tree, refit.channel_weights.ripgrep, refit.channel_updated), (0.3, 1.0, true));
        assert_eq!(refit.channel_counts.graph, Counts { helpful: 0, unhelpful: 40 });
    }

    #[test]
    fn theta_is_how_often_a_shown_memory_helped() {
        let outcomes: Vec<_> = (0..10).map(|i| ("lexical", i < 3, (i < 3).then_some(true))).collect();
        let refit = refit(&rows(&outcomes), &Current::default());
        assert_eq!((refit.calibration_n, refit.theta_updated), (10, true));
        assert_close(refit.theta, 0.3, 1e-12);
    }
}
