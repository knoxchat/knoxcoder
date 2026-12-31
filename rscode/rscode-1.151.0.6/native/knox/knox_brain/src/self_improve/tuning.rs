// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MC-47, MEM-43: thresholds that would have done better in the recorded history (`thresholdTuning.ts`).
//!
//! Nothing here writes a setting. The caller writes what [`Tuning::approved`] returns, and that has only what the user named.

use super::{brain_file::Attribution, r3};
use crate::channel_refit::{Channel, Counts, Current, PerChannel, refit};
use crate::recipes::matcher::REPLAY_THRESHOLD;
use crate::types::{AttributionRow, text_enum};
use knox_util::js;
use serde::Deserialize;
use std::fmt;

const LEXICAL_BARS: &[f64] = &[0.1, 0.15, 0.2, 0.25, 0.3, 0.35, 0.4, 0.5];
const REPLAY_BARS: &[f64] = &[0.7, 0.75, 0.8, 0.85, 0.9, 0.95, 1.0];
/// At most this share of the replays may go wrong.
const MAX_WRONG_APPLY: f64 = 0.02;
/// Fewer samples are noise.
const MIN_SAMPLES: usize = 20;
/// Fewer outcomes do not move θ, as in [`refit`].
const MIN_OUTCOMES: usize = 8;

/// What the gate of retrieval saw of a memory.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GateInput {
    pub query: String,
    pub title: String,
    pub keywords: String,
    pub content: String,
    pub fts5: f64,
    pub trigram: f64,
    pub pinned: bool,
    pub query_entities: Vec<String>,
    pub demoted: bool,
    pub verified: bool,
    pub mismatch_count: i64,
}

/// A memory that was found, and whether it was of use: kept by the user, or part of a turn that was verified.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Recalled {
    pub input: GateInput,
    pub relevant: bool,
}

text_enum! {
    ReplayEnd { Ok = "ok", Reverted = "reverted", FailedVerify = "failed_verify" } else Ok
}

/// A replay: the score that chose the recipe, and how it ended.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
pub struct Replayed {
    pub score: f64,
    pub outcome: ReplayEnd,
}

/// The relevance gate of retrieval.
pub trait Gate {
    /// The lowest lexical score that is evidence by itself, as it is now.
    fn bar(&self) -> f64;
    /// Whether a memory would pass with another bar.
    fn passes(&self, input: &GateInput, bar: f64) -> bool;
}

text_enum! {
    Setting {
        LexicalBar = "relevance.lexicalScoreMin",
        ReplayThreshold = "recipes.replayThreshold",
        Theta = "retrieval.theta",
        ChannelWeights = "fusion.channelWeights",
    } else Theta
}

#[derive(Clone, Debug, PartialEq)]
pub struct Proposal<T, M> {
    pub current: T,
    /// `None` when the value should stay.
    pub proposed: Option<T>,
    pub before: M,
    pub after: M,
    pub samples: usize,
    /// Why this value, or why none.
    pub reason: String,
}

impl<T, M: Clone> Proposal<T, M> {
    fn keep(current: T, metrics: M, samples: usize, reason: impl Into<String>) -> Self {
        Self { current, proposed: None, after: metrics.clone(), before: metrics, samples, reason: reason.into() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Relevance {
    pub recall: f64,
    pub precision: f64,
    pub false_inject_rate: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Replays {
    /// The share of the attempts that would still be replayed.
    pub coverage: f64,
    pub wrong_apply_rate: f64,
    pub replayed: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Helpful {
    pub rate: f64,
    pub outcomes: usize,
}

fn text(value: f64) -> String {
    js::number_to_string(value)
}

impl fmt::Display for Relevance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "recall {}, precision {}, falseInjectRate {}", text(self.recall), text(self.precision), text(self.false_inject_rate))
    }
}

impl fmt::Display for Replays {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "coverage {}, wrongApplyRate {}, replayed {}", text(self.coverage), text(self.wrong_apply_rate), self.replayed)
    }
}

impl fmt::Display for Helpful {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "helpfulRate {}, calibrationN {}", text(self.rate), self.outcomes)
    }
}

fn share(part: usize, whole: usize, none: f64) -> f64 {
    if whole == 0 { none } else { r3(part as f64 / whole as f64) }
}

pub fn relevance(samples: &[Recalled], gate: &dyn Gate, bar: f64) -> Relevance {
    let (mut kept, mut lost, mut wrong, mut refused) = (0, 0, 0, 0);
    for sample in samples {
        *(match (sample.relevant, gate.passes(&sample.input, bar)) {
            (true, true) => &mut kept,
            (true, false) => &mut lost,
            (false, true) => &mut wrong,
            (false, false) => &mut refused,
        }) += 1;
    }
    Relevance { recall: share(kept, kept + lost, 1.0), precision: share(kept, kept + wrong, 1.0), false_inject_rate: share(wrong, wrong + refused, 0.0) }
}

fn replays(samples: &[Replayed], threshold: f64) -> Replays {
    let taken: Vec<_> = samples.iter().filter(|sample| sample.score >= threshold).collect();
    let wrong = taken.iter().filter(|sample| sample.outcome != ReplayEnd::Ok).count();
    Replays { coverage: share(taken.len(), samples.len(), 0.0), wrong_apply_rate: share(wrong, taken.len(), 0.0), replayed: taken.len() }
}

/// The bar that lets in the fewest memories of no use and loses none that is; the one nearest to the current wins a tie.
pub fn tune_relevance(samples: &[Recalled], gate: &dyn Gate) -> Proposal<f64, Relevance> {
    let current = gate.bar();
    let before = relevance(samples, gate, current);
    if samples.len() < MIN_SAMPLES {
        let reason = format!("only {} samples (need {MIN_SAMPLES}); not enough history to tune", samples.len());
        return Proposal::keep(current, before, samples.len(), reason);
    }
    let mut best = (current, before);
    for &bar in LEXICAL_BARS {
        let after = relevance(samples, gate, bar);
        let (rate, best_rate) = (after.false_inject_rate, best.1.false_inject_rate);
        if after.recall >= before.recall && (rate < best_rate || (rate == best_rate && (bar - current).abs() < (best.0 - current).abs())) {
            best = (bar, after);
        }
    }
    let (bar, after) = best;
    if after.false_inject_rate >= before.false_inject_rate {
        let reason = "no value lowers false injection without losing recall; keep the current bar";
        return Proposal::keep(current, before, samples.len(), reason);
    }
    let (from, to) = (text(before.false_inject_rate), text(after.false_inject_rate));
    let reason = format!("false-inject {from} -> {to} with recall held at {}", text(after.recall));
    Proposal { current, proposed: Some(bar), before, after, samples: samples.len(), reason }
}

/// The lowest threshold with few enough wrong replays, else the strictest.
pub fn tune_replay(samples: &[Replayed]) -> Proposal<f64, Replays> {
    let current = REPLAY_THRESHOLD;
    let before = replays(samples, current);
    if samples.len() < MIN_SAMPLES {
        let reason = format!("only {} replays (need {MIN_SAMPLES}); not enough history to tune", samples.len());
        return Proposal::keep(current, before, samples.len(), reason);
    }
    let safe = REPLAY_BARS.iter().copied().find(|bar| {
        let after = replays(samples, *bar);
        after.replayed > 0 && after.wrong_apply_rate <= MAX_WRONG_APPLY
    });
    let proposed = safe.unwrap_or(1.0);
    let after = replays(samples, proposed);
    let (from, to) = (text(before.wrong_apply_rate), text(after.wrong_apply_rate));
    let reason = match safe {
        Some(bar) if bar == current => "current threshold already gives the most coverage under the wrong-apply target".to_owned(),
        Some(_) => format!("wrong-apply {from} -> {to}, coverage {} -> {}", text(before.coverage), text(after.coverage)),
        None if after.wrong_apply_rate >= before.wrong_apply_rate => {
            "no threshold meets the wrong-apply target; keep the current one and review quarantined recipes".into()
        }
        None => format!("no threshold reaches {}; the strictest one cuts wrong-apply {from} -> {to}", text(MAX_WRONG_APPLY)),
    };
    let is_better = safe.is_some_and(|bar| bar != current) || (safe.is_none() && after.wrong_apply_rate < before.wrong_apply_rate);
    if !is_better {
        return Proposal::keep(current, before, samples.len(), reason);
    }
    Proposal { current, proposed: Some(proposed), before, after, samples: samples.len(), reason }
}

/// θ as the share of the memories that helped when they were shown (MEM-18).
pub fn tune_theta(rows: &[AttributionRow], current: f64) -> Proposal<f64, Helpful> {
    let found = refit(rows, &Current { theta: current, ..Current::default() });
    let metrics = Helpful { rate: r3(found.helpful_rate), outcomes: found.calibration_n };
    let theta = r3(found.theta);
    let reason = if found.calibration_n < MIN_OUTCOMES {
        format!("only {} injected outcomes (need {MIN_OUTCOMES}); not enough attribution to fit θ", found.calibration_n)
    } else if found.theta_updated {
        format!("P(helpful | injected) {} -> proposed θ {}", text(metrics.rate), text(theta))
    } else {
        "fitted θ matches the current bar".into()
    };
    Proposal { proposed: found.theta_updated.then_some(theta), ..Proposal::keep(current, metrics, found.calibration_n, reason) }
}

fn weights_text(weights: &PerChannel<f64>) -> String {
    Channel::ALL.iter().map(|channel| format!("{channel} {}", text(r3(*weights.get(*channel))))).collect::<Vec<_>>().join(", ")
}

/// The weights of the channels from the memories that were cited (MEM-18).
pub fn tune_weights(rows: &[AttributionRow], current: PerChannel<f64>) -> Proposal<PerChannel<f64>, PerChannel<Counts>> {
    let found = refit(rows, &Current { weights: current, ..Current::default() });
    let samples = Channel::ALL.iter().map(|channel| found.channel_counts.get(*channel)).map(|counts| counts.helpful + counts.unhelpful).sum();
    let reason = if samples == 0 {
        "no cited channel outcomes in brain_attribution; keep current w_s".into()
    } else if found.channel_updated {
        format!("refit w_s from cited+helpful vs unhelpful: {} -> {}", weights_text(&current), weights_text(&found.channel_weights))
    } else {
        "fitted w_s matches the current weights".into()
    };
    let keep = Proposal::keep(current, found.channel_counts, samples, reason);
    Proposal { proposed: found.channel_updated.then_some(found.channel_weights), ..keep }
}

/// What the recorded history has.
#[derive(Clone, Copy, Debug, Default)]
pub struct History<'a> {
    pub recalled: &'a [Recalled],
    pub replays: &'a [Replayed],
    pub attribution: Option<&'a Attribution>,
}

impl History<'_> {
    pub fn is_empty(&self) -> bool {
        self.recalled.is_empty() && self.replays.is_empty() && self.attribution.is_none_or(|log| log.rows.is_empty())
    }
}

/// A new value for a setting.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Change {
    Number(Setting, f64),
    ChannelWeights(PerChannel<f64>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tuning {
    pub theta: Proposal<f64, Helpful>,
    pub weights: Proposal<PerChannel<f64>, PerChannel<Counts>>,
    pub relevance: Proposal<f64, Relevance>,
    pub replay: Proposal<f64, Replays>,
}

impl Tuning {
    pub fn of(history: &History<'_>, gate: &dyn Gate) -> Self {
        let none = Attribution::default();
        let Attribution { rows, current } = history.attribution.unwrap_or(&none);
        Self {
            theta: tune_theta(rows, current.theta),
            weights: tune_weights(rows, current.weights),
            relevance: tune_relevance(history.recalled, gate),
            replay: tune_replay(history.replays),
        }
    }

    /// The new values of the settings that the user approved.
    pub fn approved(&self, settings: &[Setting]) -> Vec<Change> {
        let number = |setting, value: Option<f64>| value.map(|value| (setting, Change::Number(setting, value)));
        let changes = [
            number(Setting::Theta, self.theta.proposed),
            number(Setting::LexicalBar, self.relevance.proposed),
            number(Setting::ReplayThreshold, self.replay.proposed),
            self.weights.proposed.map(|weights| (Setting::ChannelWeights, Change::ChannelWeights(weights))),
        ];
        changes.into_iter().flatten().filter(|(setting, _)| settings.contains(setting)).map(|(_, change)| change).collect()
    }

    pub fn report(&self, generated_at: &str) -> String {
        format!("# Threshold tuning proposal\n\n{}", self.text(generated_at))
    }

    /// The report without its title.
    pub(super) fn text(&self, generated_at: &str) -> String {
        fn block<M: fmt::Display>(label: &str, setting: Setting, found: &Proposal<f64, M>) -> String {
            format!(
                "### {label} (`{setting}`)\n\n- Current: {}\n- Proposed: {}\n- Before: {}\n- After: {}\n- Samples: {}\n- Why: {}\n",
                text(found.current),
                found.proposed.map_or_else(|| "no change".into(), text),
                found.before,
                found.after,
                found.samples,
                found.reason
            )
        }
        let weights = format!(
            "### Channel weights w_s (`{}`)\n\n- Current: {}\n- Proposed: {}\n- Samples: {}\n- Why: {}\n",
            Setting::ChannelWeights,
            weights_text(&self.weights.current),
            self.weights.proposed.as_ref().map_or_else(|| "no change".into(), weights_text),
            self.weights.samples,
            self.weights.reason
        );
        [
            format!(
                "Generated {generated_at}. Fits θ and w_s from brain_attribution / outcomes; leftover lexical and replay sweeps stay available. \
                 **No setting was changed**; apply a value only after you approve it.\n"
            ),
            block("Retrieval θ", Setting::Theta, &self.theta),
            weights,
            block("Relevance gate score bar", Setting::LexicalBar, &self.relevance),
            block("Replay threshold", Setting::ReplayThreshold, &self.replay),
        ]
        .join("\n")
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// Only the score counts, as for a memory that shares no word with the query.
    pub struct ByScore;

    impl Gate for ByScore {
        fn bar(&self) -> f64 {
            0.25
        }

        fn passes(&self, input: &GateInput, bar: f64) -> bool {
            input.fts5 + input.trigram >= bar
        }
    }

    fn recalled(relevant: bool, fts5: f64, count: usize) -> Vec<Recalled> {
        vec![Recalled { input: GateInput { query: "zzz".into(), title: "a".into(), fts5, ..GateInput::default() }, relevant }; count]
    }

    /// What is of no use has a weak score that only a higher bar refuses.
    fn weak() -> Vec<Recalled> {
        [recalled(true, 0.6, 12), recalled(false, 0.28, 12)].concat()
    }

    fn replayed() -> Vec<Replayed> {
        let of = |score, outcome, count| vec![Replayed { score, outcome }; count];
        [of(0.95, ReplayEnd::Ok, 20), of(0.86, ReplayEnd::Reverted, 5), of(0.86, ReplayEnd::Ok, 5)].concat()
    }

    pub fn cited(channel: &str, helpful: usize, count: usize) -> Vec<AttributionRow> {
        let row = |n| AttributionRow { injected: true, cited: true, helpful: Some(n < helpful), channel: Some(channel.into()), ..AttributionRow::default() };
        (0..count).map(row).collect()
    }

    #[test]
    fn a_higher_bar_keeps_out_what_is_of_no_use() {
        let found = tune_relevance(&weak(), &ByScore);
        assert_eq!((found.current, found.proposed, found.reason.as_str()), (0.25, Some(0.3), "false-inject 1 -> 0 with recall held at 1"));
        assert_eq!((found.before.false_inject_rate, found.after.false_inject_rate, found.after.recall), (1.0, 0.0, found.before.recall));
        // A bar that would lose what is of use is no gain.
        let history = [weak(), recalled(true, 0.27, 4)].concat();
        let found = tune_relevance(&history, &ByScore);
        assert_eq!((found.proposed, found.after), (None, found.before));
        assert_eq!(found.reason, "no value lowers false injection without losing recall; keep the current bar");
    }

    #[test]
    fn the_replay_threshold_keeps_wrong_replays_rare() {
        let found = tune_replay(&replayed());
        assert!(found.before.wrong_apply_rate > 0.02);
        assert_eq!((found.proposed, found.after.wrong_apply_rate), (Some(0.9), 0.0));
        assert_eq!(found.reason, "wrong-apply 0.167 -> 0, coverage 1 -> 0.667");

        let ends = |score, ok, wrong| {
            [vec![Replayed { score, outcome: ReplayEnd::Ok }; ok], vec![Replayed { score, outcome: ReplayEnd::FailedVerify }; wrong]].concat()
        };
        let found = tune_replay(&[ends(1.0, 9, 1), ends(0.9, 5, 5)].concat());
        assert_eq!((found.proposed, found.reason.as_str()), (Some(1.0), "no threshold reaches 0.02; the strictest one cuts wrong-apply 0.3 -> 0.1"));
        let found = tune_replay(&ends(1.0, 10, 10));
        assert_eq!((found.proposed, found.reason.starts_with("no threshold meets the wrong-apply target")), (None, true));
        let found = tune_replay(&[ends(0.86, 20, 0), ends(0.8, 0, 9)].concat());
        assert_eq!((found.proposed, found.reason.starts_with("current threshold already gives")), (None, true));
    }

    #[test]
    fn too_little_history_changes_nothing() {
        let found = tune_replay(&replayed()[..5]);
        assert_eq!((found.proposed, found.reason.as_str()), (None, "only 5 replays (need 20); not enough history to tune"));
        assert!(tune_relevance(&weak()[..5], &ByScore).reason.starts_with("only 5 samples (need 20)"));
        assert_eq!(tune_theta(&cited("lexical", 1, 7), 0.35).reason, "only 7 injected outcomes (need 8); not enough attribution to fit θ");
    }

    #[test]
    fn theta_and_weights_come_from_the_attribution() {
        let row = |cited, helpful, channel: &str| AttributionRow { injected: true, cited, helpful, channel: Some(channel.into()), ..AttributionRow::default() };
        let few = [cited("lexical", 3, 3), vec![row(true, Some(false), "graph")], vec![row(false, None, "graph"); 6]].concat();
        let theta = tune_theta(&few, 0.35);
        assert_eq!((theta.proposed, theta.before.outcomes, theta.reason.as_str()), (Some(0.3), 10, "P(helpful | injected) 0.3 -> proposed θ 0.3"));
        assert_eq!(tune_theta(&few, 0.3).reason, "fitted θ matches the current bar");
        // FIX-37: four citations are not enough for a weight.
        let weights = tune_weights(&few, Current::default().weights);
        assert_eq!((weights.proposed, weights.samples, weights.reason.as_str()), (None, 4, "fitted w_s matches the current weights"));
        assert_eq!(tune_weights(&[], Current::default().weights).reason, "no cited channel outcomes in brain_attribution; keep current w_s");

        let enough = [cited("lexical", 16, 20), cited("graph", 4, 20)].concat();
        let found = tune_weights(&enough, Current::default().weights);
        let weights = found.proposed.unwrap();
        assert!(weights.lexical > 1.0 && weights.graph < 0.3);
        assert_eq!(
            found.reason,
            "refit w_s from cited+helpful vs unhelpful: lexical 1, ripgrep 1, graph 0.3, tree 0.3 -> lexical 1.3, ripgrep 1, graph 0.21, tree 0.3"
        );
    }

    #[test]
    fn the_report_says_that_nothing_changed() {
        let (recalled, replays) = (weak(), replayed());
        let text = Tuning::of(&History { recalled: &recalled, replays: &replays, attribution: None }, &ByScore).report("2026-10-13");
        assert!(text.starts_with("# Threshold tuning proposal\n\nGenerated 2026-10-13. Fits θ and w_s") && text.contains("**No setting was changed**"));
        assert!(text.contains(
            "### Relevance gate score bar (`relevance.lexicalScoreMin`)\n\n- Current: 0.25\n- Proposed: 0.3\n\
             - Before: recall 1, precision 0.5, falseInjectRate 1\n- After: recall 1, precision 1, falseInjectRate 0\n- Samples: 24\n"
        ));
        assert!(
            text.contains("### Channel weights w_s (`fusion.channelWeights`)\n\n- Current: lexical 1, ripgrep 1, graph 0.3, tree 0.3\n- Proposed: no change\n")
        );
        assert!(text.contains("\n### Retrieval θ (`retrieval.theta`)\n\n- Current: 0.35\n- Proposed: no change\n- Before: helpfulRate 0, calibrationN 0\n"));
    }

    #[test]
    fn only_what_the_user_approved_changes() {
        let (recalled, replays) = (weak(), replayed());
        let tuning = Tuning::of(&History { recalled: &recalled, replays: &replays, attribution: None }, &ByScore);
        assert_eq!(tuning.approved(&[]), []);
        assert_eq!(tuning.approved(&[Setting::ReplayThreshold, Setting::Theta]), [Change::Number(Setting::ReplayThreshold, 0.9)]);
        let log = Attribution { rows: cited("lexical", 6, 20), current: Current::default() };
        let tuning = Tuning::of(&History { attribution: Some(&log), ..History::default() }, &ByScore);
        let changes = tuning.approved(&[Setting::ChannelWeights, Setting::Theta]);
        assert_eq!(changes, [Change::Number(Setting::Theta, 0.3), Change::ChannelWeights(tuning.weights.proposed.unwrap())]);
    }
}
