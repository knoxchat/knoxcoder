// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MEM-62: fits the settings of forgetting and ranking to what helped this user. Nothing leaves the brain.
//!
//! A bounded search over the attribution log, one group of settings at a time:
//!
//! - `fsrs`: F, c, a, b, g and D₀, by the Brier score of R(t, S) against "it helped" while the uses are replayed
//! - `eta`: η_U and η_R, by the AUC of rel · (1 + η_U U) (1 + η_R R)
//! - `omega`: ω, by the Brier score of the utility on what an ablation judged
//! - `theta`: θ, by the F1 of "show it when its chance is at least θ"
//!
//! A value is written only within a published range, with enough samples, and when the quarter of the log that the search did
//! not see does not get worse. The audit log keeps the value from before, so [`rollback`] can bring it back. The weights of
//! the channels have a closed form in [`crate::channel_refit`].

use crate::calibration::{self, Fit, Sample};
use crate::config::MemoryConfig;
use crate::forgetting::{Curve, Leaf, initial_stability};
use crate::fsrs::{Outcome, Params, State};
use crate::store::{Db, attribution, audit, list};
use crate::time;
use crate::types::{AttributionRow, CiteKind, SemanticCategory};
use anyhow::Result;
use indexmap::IndexMap;
use knox_util::js;
use serde::Serialize;
use serde_json::json;
use std::collections::{HashMap, HashSet};

const EPS: f64 = 1e-9;
const ROUNDS: usize = 2;
/// The newest samples that an AUC is counted over: it compares every pair.
const AUC_MAX: usize = 1500;

/// Settings by their key in `brain_config`.
pub type Values = IndexMap<&'static str, f64>;

#[derive(Clone, Copy, Debug)]
enum Step {
    Times(f64),
    Plus(f64),
}

/// A setting that may move, and how far.
#[derive(Clone, Copy, Debug)]
struct Knob {
    key: &'static str,
    min: f64,
    max: f64,
    step: Step,
}

const fn knob(key: &'static str, min: f64, max: f64, step: Step) -> Knob {
    Knob { key, min, max, step }
}

struct Group {
    name: &'static str,
    knobs: &'static [Knob],
    min_samples: usize,
}

const FSRS: Group = Group {
    name: "fsrs",
    knobs: &[
        knob("forgetting_F", 0.05, 1.0, Step::Times(0.25)),
        knob("forgetting_c", 0.2, 1.0, Step::Times(0.15)),
        knob("fsrs_a", 0.5, 10.0, Step::Times(0.25)),
        knob("fsrs_b", 0.05, 0.6, Step::Times(0.2)),
        knob("fsrs_g", 0.3, 2.5, Step::Times(0.2)),
        knob("difficulty_initial", 3.0, 7.0, Step::Plus(0.5)),
    ],
    min_samples: 50,
};
const ETA: Group =
    Group { name: "eta", knobs: &[knob("eta_utility", 0.0, 2.0, Step::Plus(0.1)), knob("eta_retrievability", 0.0, 2.0, Step::Plus(0.1))], min_samples: 100 };
const OMEGA: Group = Group { name: "omega", knobs: &[knob("utility_omega", 0.02, 0.5, Step::Times(0.25))], min_samples: 30 };
const THETA: Group = Group { name: "theta", knobs: &[knob("retrieval_threshold", 0.15, 0.85, Step::Plus(0.05))], min_samples: 100 };

/// The settings that the log says nothing about.
const SKIPPED: [Skipped; 2] = [
    Skipped { key: "w_mem_tokens", reason: "acts on the candidate set / token budget, not logged" },
    Skipped { key: "coverage_lambda", reason: "acts on the candidate set (redundancy), not logged" },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Skipped {
    pub key: &'static str,
    pub reason: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Applied,
    Unchanged,
    /// Too few samples.
    Skipped,
    RolledBack,
}

/// How good the values from before and the found ones are; more is better.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Scores {
    pub before: f64,
    pub after: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct GroupReport {
    pub group: &'static str,
    pub keys: Vec<&'static str>,
    pub samples: usize,
    pub status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub before: Values,
    pub after: Values,
    pub train: Scores,
    pub holdout: Scores,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Report {
    pub groups: Vec<GroupReport>,
    pub skipped_keys: Vec<Skipped>,
    /// What the applied groups found.
    pub changes: Values,
}

/// A report and what was written of it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Refit {
    pub report: Report,
    pub written: Values,
    pub previous: Values,
}

// ── Search ────────────────────────────────────────────────────────────────

/// Every fourth turn or memory. It depends on the name alone (FNV-1a), so a decision can be repeated.
fn is_held_out(name: &str) -> bool {
    let hash = name.encode_utf16().fold(2_166_136_261_u32, |hash, unit| (hash ^ u32::from(unit)).wrapping_mul(16_777_619));
    hash.is_multiple_of(4)
}

/// Climbs from `start`, one step of one setting at a time.
fn search(knobs: &[Knob], start: &[f64], score: &impl Fn(&[f64]) -> f64) -> (Vec<f64>, f64) {
    let mut values: Vec<f64> = knobs.iter().zip(start).map(|(knob, value)| value.clamp(knob.min, knob.max)).collect();
    let mut best = score(&values);
    for _ in 0..ROUNDS {
        let mut moved = false;
        for (at, knob) in knobs.iter().enumerate() {
            let value = values[at];
            let steps = match knob.step {
                Step::Times(step) => [value * (1.0 + step), value / (1.0 + step)],
                Step::Plus(step) => [value + step, value - step],
            };
            for candidate in steps.map(|candidate| candidate.clamp(knob.min, knob.max)) {
                let before = values[at];
                if (candidate - before).abs() < EPS {
                    continue;
                }
                values[at] = candidate;
                let found = score(&values);
                if found > best + EPS {
                    best = found;
                    moved = true;
                } else {
                    values[at] = before;
                }
            }
        }
        if !moved {
            break;
        }
    }
    (values, best)
}

impl Group {
    fn fit(&self, current: &[f64], samples: usize, train: impl Fn(&[f64]) -> f64, holdout: impl Fn(&[f64]) -> f64) -> GroupReport {
        let named = |values: &[f64]| self.knobs.iter().map(|knob| knob.key).zip(values.iter().copied()).collect::<Values>();
        let before = named(current);
        let mut report = GroupReport {
            group: self.name,
            keys: before.keys().copied().collect(),
            samples,
            status: Status::Skipped,
            reason: None,
            after: before.clone(),
            before,
            train: Scores::default(),
            holdout: Scores::default(),
        };
        if samples < self.min_samples {
            report.reason = Some(format!("needs ≥ {} samples, have {samples}", self.min_samples));
            return report;
        }
        let (found, score) = search(self.knobs, current, &train);
        report.train = Scores { before: train(current), after: score };
        report.holdout = Scores { before: holdout(current), after: holdout(&found) };
        report.status = if found.iter().zip(current).all(|(found, current)| (found - current).abs() <= EPS) {
            Status::Unchanged
        } else if report.holdout.after < report.holdout.before - EPS {
            report.reason = Some("held-out objective dropped".into());
            Status::RolledBack
        } else {
            report.after = named(&found);
            Status::Applied
        };
        report
    }
}

// ── What the log says ─────────────────────────────────────────────────────

/// A turn or fact of the log; recipes have no stability.
type Memory<'a> = (CiteKind, &'a str);

fn memory(row: &AttributionRow) -> Option<Memory<'_>> {
    (row.injected && row.mem_type != CiteKind::Recipe).then_some((row.mem_type, row.mem_id.as_str()))
}

fn name((kind, id): Memory<'_>) -> String {
    format!("{kind}:{id}")
}

/// The rows of turns that an ablation judged later. Its verdict counts instead.
struct Judged<'a>(HashSet<(&'a str, Memory<'a>)>);

impl<'a> Judged<'a> {
    fn of(rows: &'a [AttributionRow]) -> Self {
        let turn = |row: &'a AttributionRow| calibration::ablated_turn(row.turn_id.as_deref()?);
        let judged = rows.iter().filter(|row| row.is_ablation() && row.helpful.is_some());
        Self(judged.filter_map(|row| Some((turn(row)?, (row.mem_type, row.mem_id.as_str())))).collect())
    }

    fn has(&self, row: &AttributionRow) -> bool {
        !row.is_ablation() && row.turn_id.as_deref().is_some_and(|turn| self.0.contains(&(turn, (row.mem_type, row.mem_id.as_str()))))
    }
}

/// A use of a memory, or a time when it was shown and not used.
struct Use {
    /// Days since the one before; `None` for the first, which only sets the state.
    days: Option<f64>,
    outcome: Outcome,
    weight: f64,
}

struct Replayed {
    held_out: bool,
    /// S₀, `None` when the memory is gone.
    seed: Option<f64>,
    uses: Vec<Use>,
}

/// The uses of each memory in the order of time.
fn uses(rows: &[AttributionRow], seeds: &HashMap<String, f64>) -> Vec<Replayed> {
    let judged = Judged::of(rows);
    let mut memories: IndexMap<Memory<'_>, Vec<(i64, &AttributionRow)>> = IndexMap::new();
    for (index, row) in rows.iter().enumerate() {
        if let Some(memory) = memory(row) {
            let at = row.created_at.as_deref().and_then(time::parse).unwrap_or(index as i64 * 1000);
            memories.entry(memory).or_default().push((at, row));
        }
    }
    let replayed = memories.into_iter().map(|(memory, mut rows)| {
        rows.sort_by_key(|(at, _)| *at);
        let mut last = None;
        let mut uses = Vec::new();
        for (at, row) in rows {
            // Nothing is known yet of a cited one without an outcome.
            if judged.has(row) || (row.helpful.is_none() && (row.is_ablation() || row.cited)) {
                continue;
            }
            let outcome = match row.helpful {
                Some(true) => Outcome::Helpful,
                Some(false) if row.cited && !row.is_ablation() => Outcome::Harmful,
                _ => Outcome::Unused,
            };
            // FIX-35: the curve is fitted on uses. A memory that was shown and not used is not a failed recall: scoring it so
            // pushed F and c to their bounds whenever the model cited rarely.
            let weight = if last.is_none() || outcome == Outcome::Unused { 0.0 } else { calibration::weight(row.propensity) };
            uses.push(Use { days: last.map(|last| ((at - last) as f64 / time::DAY_MS).max(0.0)), outcome, weight });
            last = Some(at);
        }
        let name = name(memory);
        Replayed { held_out: is_held_out(&name), seed: seeds.get(&name).copied(), uses }
    });
    replayed.collect()
}

/// A weighted mean of squared errors, 1 without a sample.
#[derive(Default)]
struct Brier {
    sum: f64,
    weight: f64,
    n: usize,
}

impl Brier {
    fn add(&mut self, weight: f64, chance: f64, happened: bool) {
        self.sum += weight * (chance - f64::from(u8::from(happened))).powi(2);
        self.weight += weight;
        self.n += 1;
    }

    fn loss(&self) -> f64 {
        if self.weight > 0.0 { self.sum / self.weight } else { 1.0 }
    }
}

/// How well R(t, S) foretells what helped, with S and D replayed from the start of each memory.
fn replay(memories: &[Replayed], values: &[f64], held_out: bool) -> Brier {
    let &[f, c, a, b, g, difficulty] = values else { return Brier::default() };
    let params = Params { a, b, g, curve: Curve { f, c }, difficulty_initial: difficulty, ..Params::default() };
    let mut brier = Brier::default();
    for memory in memories.iter().filter(|memory| memory.held_out == held_out) {
        // FIX-35: from its own S₀. Replaying everything as a fact of 14 days scored turns and decisions by the wrong curve.
        let stability = memory.seed.unwrap_or_else(|| initial_stability(Leaf::Semantic(SemanticCategory::Fact), None));
        let mut state = State { stability, difficulty };
        for used in &memory.uses {
            let r = used.days.map_or(1.0, |days| params.curve.retrievability(days, state.stability));
            if used.weight > 0.0 {
                brier.add(used.weight, r, used.outcome == Outcome::Helpful);
            }
            if used.outcome != Outcome::Unused {
                state = params.apply(state, r, used.outcome);
            }
        }
    }
    brier
}

struct Ranked {
    rel: f64,
    utility: f64,
    r: f64,
    helpful: bool,
    weight: f64,
    held_out: bool,
}

fn ranked(rows: &[AttributionRow]) -> Vec<Ranked> {
    let turns = rows.iter().filter(|row| !row.is_ablation());
    let ranked = turns.filter_map(|row| {
        let (features, helpful) = (row.features?, calibration::label(row)?);
        let weight = calibration::weight(row.propensity) * if row.cited { 1.0 } else { calibration::UNCITED_WEIGHT };
        let held_out = is_held_out(row.turn_id.as_deref().unwrap_or_default());
        Some(Ranked { rel: features.rel, utility: features.u, r: features.r, helpful, weight, held_out })
    });
    ranked.collect()
}

/// The weighted chance that what helped scores higher than what did not; a tie counts half, and without both it is ½.
fn auc(items: &[(f64, bool, f64)]) -> f64 {
    let (helpful, other): (Vec<_>, Vec<_>) = items.iter().partition(|(_, helpful, _)| *helpful);
    let (mut won, mut all) = (0.0, 0.0);
    for (score, _, weight) in &helpful {
        for (against, _, other_weight) in &other {
            let weight = weight * other_weight;
            all += weight;
            won += weight
                * if *score > against + 1e-12 {
                    1.0
                } else if (score - against).abs() <= 1e-12 {
                    0.5
                } else {
                    0.0
                };
        }
    }
    if all > 0.0 { won / all } else { 0.5 }
}

fn ranking(rows: &[Ranked], values: &[f64], held_out: bool) -> f64 {
    let &[eta_u, eta_r] = values else { return 0.0 };
    let rows: Vec<_> = rows.iter().filter(|row| row.held_out == held_out).collect();
    let newest = &rows[rows.len().saturating_sub(AUC_MAX)..];
    let scored = newest.iter().map(|row| (row.rel * (1.0 + eta_u * row.utility) * (1.0 + eta_r * row.r), row.helpful, row.weight));
    auc(&scored.collect::<Vec<_>>())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Helpful,
    Harmful,
    Uncited,
    /// An ablation asked again without the memory: did the answer need it?
    Needed(bool),
}

struct Judgement {
    memory: String,
    verdict: Verdict,
    weight: f64,
    held_out: bool,
}

fn judgements(rows: &[AttributionRow]) -> Vec<Judgement> {
    let judged = Judged::of(rows);
    let judgements = rows.iter().filter_map(|row| {
        let memory = name(memory(row)?);
        let verdict = match row.helpful {
            helpful if row.is_ablation() => Verdict::Needed(helpful?),
            helpful if row.cited => {
                if helpful? {
                    Verdict::Helpful
                } else {
                    Verdict::Harmful
                }
            }
            _ if judged.has(row) => return None,
            _ => Verdict::Uncited,
        };
        Some(Judgement { held_out: is_held_out(&memory), memory, verdict, weight: calibration::weight(row.propensity) })
    });
    judgements.collect()
}

/// How well the utility foretells what an ablation finds, with h and u replayed.
fn utility(judgements: &[Judgement], omega: f64, kappa: f64, held_out: bool) -> Brier {
    let mut counts: HashMap<&str, (f64, f64)> = HashMap::new();
    let mut brier = Brier::default();
    for judgement in judgements {
        let (h, u) = counts.entry(&judgement.memory).or_default();
        match judgement.verdict {
            Verdict::Helpful => *h += 1.0,
            Verdict::Harmful => *u += 1.0,
            Verdict::Uncited => *u += omega,
            Verdict::Needed(needed) => {
                if judgement.held_out == held_out {
                    brier.add(judgement.weight, (*h + kappa * 0.5) / (*h + *u + kappa), needed);
                }
                if needed {
                    *h += 1.0;
                    *u = (*u - omega).max(0.0);
                }
            }
        }
    }
    brier
}

/// The weighted F1 of showing what has a chance of at least θ.
fn threshold<'a>(fit: &Fit, samples: impl IntoIterator<Item = &'a Sample>, theta: f64) -> f64 {
    let (mut right, mut wrong, mut missed) = (0.0, 0.0, 0.0);
    for sample in samples {
        match (fit.predict(sample.score) >= theta, sample.helpful) {
            (true, true) => right += sample.weight,
            (true, false) => wrong += sample.weight,
            (false, true) => missed += sample.weight,
            (false, false) => {}
        }
    }
    let all = 2.0 * right + wrong + missed;
    if all > 0.0 { 2.0 * right / all } else { 0.0 }
}

// ── Public ────────────────────────────────────────────────────────────────

/// Fits every group to the log (`computeRefit`). `seeds` holds the S₀ of a memory by `semantic:12`; one without is replayed as
/// a fact.
pub fn compute(rows: &[AttributionRow], config: &MemoryConfig, seeds: &HashMap<String, f64>) -> Report {
    let c = config;
    let memories = uses(rows, seeds);
    let current = [c.forgetting_f, c.forgetting_c, c.fsrs_a, c.fsrs_b, c.fsrs_g, c.difficulty_initial];
    let score = |held_out| {
        let memories = &memories;
        move |values: &[f64]| -replay(memories, values, held_out).loss()
    };
    let fsrs = FSRS.fit(&current, replay(&memories, &current, false).n, score(false), score(true));

    let ranked = ranked(rows);
    let score = |held_out| {
        let ranked = &ranked;
        move |values: &[f64]| ranking(ranked, values, held_out)
    };
    let eta = ETA.fit(&[c.eta_utility, c.eta_retrievability], ranked.len(), score(false), score(true));

    let judgements = judgements(rows);
    let kappa = if c.utility_kappa.is_finite() && c.utility_kappa > 0.0 { c.utility_kappa } else { 5.0 };
    let score = |held_out| {
        let judgements = &judgements;
        move |values: &[f64]| -utility(judgements, values[0], kappa, held_out).loss()
    };
    let omega = OMEGA.fit(&[c.utility_omega], utility(&judgements, c.utility_omega, kappa, false).n, score(false), score(true));

    let samples = calibration::samples(rows);
    let (held_out, train): (Vec<&Sample>, Vec<&Sample>) = samples.iter().partition(|sample| is_held_out(&sample.turn_id));
    let fit = Fit::of(train.iter().copied());
    let score = |samples: Vec<&Sample>| {
        let fit = &fit;
        let samples: Vec<Sample> = samples.into_iter().cloned().collect();
        move |values: &[f64]| threshold(fit, &samples, values[0])
    };
    let theta = THETA.fit(&[c.retrieval_threshold], samples.len(), score(train), score(held_out));

    let groups = vec![fsrs, eta, omega, theta];
    let applied = groups.iter().filter(|group| group.status == Status::Applied);
    let changes = applied.flat_map(|group| group.after.iter().map(|(key, value)| (*key, *value))).collect();
    Report { groups, skipped_keys: SKIPPED.to_vec(), changes }
}

/// S₀ of every memory in the log, from its category and first importance.
fn seeds(db: &Db, rows: &[AttributionRow]) -> Result<HashMap<String, f64>> {
    let ids = |kind| list(rows.iter().filter(|row| row.mem_type == kind).filter_map(|row| row.mem_id.parse::<i64>().ok()).collect::<HashSet<_>>());
    let facts: Vec<(i64, SemanticCategory, Option<f64>)> =
        db.rows("SELECT id, category, i0 FROM brain_semantic WHERE id IN (SELECT value FROM json_each(?))", [ids(CiteKind::Semantic)])?;
    let turns: Vec<(i64, Option<f64>)> =
        db.rows("SELECT id, i0 FROM brain_episodic WHERE id IN (SELECT value FROM json_each(?))", [ids(CiteKind::Episodic)])?;
    let facts = facts.into_iter().map(|(id, category, i0)| (CiteKind::Semantic, id, initial_stability(Leaf::Semantic(category), i0)));
    let turns = turns.into_iter().map(|(id, i0)| (CiteKind::Episodic, id, initial_stability(Leaf::Episodic, i0)));
    Ok(facts.chain(turns).map(|(kind, id, stability)| (format!("{kind}:{id}"), stability)).collect())
}

/// Fits the settings to the log of this brain and writes what got better (`runRefit`).
pub fn run(db: &Db) -> Result<Refit> {
    let config = db.config();
    let rows = attribution::log(db)?;
    let report = compute(&rows, &config, &seeds(db, &rows)?);
    let written = report.changes.clone();
    let before = report.groups.iter().flat_map(|group| &group.before);
    let previous: Values = before.filter(|(key, _)| written.contains_key(*key)).map(|(key, value)| (*key, *value)).collect();
    let groups: Vec<_> = report
        .groups
        .iter()
        .map(|group| {
            let mut entry = json!({
                "group": group.group, "status": group.status, "samples": group.samples,
                "before": group.before, "after": group.after, "holdout": group.holdout,
            });
            if let Some(reason) = &group.reason {
                entry["reason"] = json!(reason);
            }
            entry
        })
        .collect();
    write(db, &written)?;
    audit::record(db, "refit", "params", "", &json!({ "groups": groups, "skipped_keys": report.skipped_keys, "previous": previous, "written": written }));
    Ok(Refit { report, written, previous })
}

/// Brings the values back that a run replaced.
pub fn rollback(db: &Db, previous: &Values) -> Result<()> {
    write(db, previous)
}

fn write(db: &Db, values: &Values) -> Result<()> {
    for (key, value) in values.iter().filter(|(_, value)| value.is_finite()) {
        db.save_config(key, &js::number_to_string(*value))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::REFIT_KEYS;
    use crate::parity::{assert_equal, insert_attribution};
    use crate::testing::{TestBrain, audited, packed_fixture};
    use crate::thompson::{Rng, Seeded};
    use crate::types::{AttributionFeatures, AttributionSource};
    use serde::Deserialize;
    use serde_json::{Map, Value};

    fn row(turn: String, memory: usize) -> AttributionRow {
        AttributionRow {
            turn_id: Some(turn),
            mem_id: memory.to_string(),
            injected: true,
            cited: true,
            helpful: Some(true),
            channel: Some("lexical".into()),
            score: Some(0.5),
            ..AttributionRow::default()
        }
    }

    fn compute(rows: &[AttributionRow]) -> Report {
        super::compute(rows, &MemoryConfig::default(), &HashMap::new())
    }

    fn group<'a>(report: &'a Report, name: &str) -> &'a GroupReport {
        report.groups.iter().find(|group| group.group == name).unwrap()
    }

    #[test]
    fn finds_what_2x_found() {
        #[derive(Deserialize)]
        struct Input {
            current: HashMap<String, f64>,
            kappa: f64,
            #[serde(default)]
            seeds: Vec<(String, f64)>,
        }
        #[derive(Deserialize)]
        struct Case {
            rows: Vec<Map<String, Value>>,
            input: Input,
            report: Value,
        }
        for case in packed_fixture::<Vec<Case>>("math/refit.json.gz") {
            let test = TestBrain::new();
            let db = test.db();
            for row in &case.rows {
                insert_attribution(&db, row).unwrap();
            }
            let mut config = MemoryConfig { utility_kappa: case.input.kappa, ..MemoryConfig::default() };
            for (key, value) in &case.input.current {
                assert!(config.set(key, &js::number_to_string(*value)), "{key}");
            }
            let report = super::compute(&attribution::log(&db).unwrap(), &config, &case.input.seeds.into_iter().collect());
            assert_equal(serde_json::to_value(report).unwrap(), case.report, &format!("{} rows", case.rows.len()));
        }
    }

    #[test]
    fn every_setting_is_fitted_or_has_a_reason() {
        let fitted = [FSRS, ETA, OMEGA, THETA].into_iter().flat_map(|group| group.knobs).map(|knob| knob.key);
        let mut keys: Vec<&str> = fitted.chain(SKIPPED.map(|skipped| skipped.key)).chain(["w_lexical", "w_ripgrep", "w_graph", "w_tree"]).collect();
        keys.sort_unstable();
        let mut expected = REFIT_KEYS;
        expected.sort_unstable();
        assert_eq!(keys, expected);
        let held_out = (0..400).filter(|turn| is_held_out(&format!("turn-{turn}"))).count();
        assert!((60..140).contains(&held_out), "{held_out} of 400");
    }

    #[test]
    fn the_search_climbs_within_the_range() {
        let (values, _) = search(ETA.knobs, &[0.5, 0.3], &|v| -(v[0] - 0.9).powi(2) - (v[1] - 5.0).powi(2));
        assert!(values[0] > 0.5 && values[0] <= 1.0 && values[1] > 0.3 && values[1] <= 2.0, "{values:?}");
        assert_eq!(search(THETA.knobs, &[3.0], &|_| 0.0).0, [0.85]);
    }

    #[test]
    fn guard_rails() {
        let up = |v: &[f64]| v[0];
        let few = ETA.fit(&[0.5, 0.3], ETA.min_samples - 1, up, up);
        assert_eq!((few.status, &few.after), (Status::Skipped, &few.before));
        let worse = ETA.fit(&[0.5, 0.3], 1000, up, |v| -v[0]);
        assert_eq!((worse.status, &worse.after, worse.reason.as_deref()), (Status::RolledBack, &worse.before, Some("held-out objective dropped")));
        let better = ETA.fit(&[0.5, 0.3], 1000, up, up);
        assert!(better.status == Status::Applied && better.after["eta_utility"] > 0.5);
    }

    #[test]
    fn auc_counts_weighted_pairs() {
        assert_eq!(auc(&[(0.9, true, 1.0), (0.1, false, 1.0)]), 1.0);
        assert_eq!(auc(&[(-0.9, true, 1.0), (-0.1, false, 1.0)]), 0.0);
        assert_eq!(auc(&[(0.5, true, 1.0), (0.5, false, 1.0)]), 0.5);
        assert_eq!(auc(&[(1.0, true, 1.0)]), 0.5);
        assert!((auc(&[(0.9, true, 1.0), (0.5, false, 1.0), (0.95, false, 9.0)]) - 0.1).abs() < 1e-10);
    }

    /// Turns where utility alone tells what helped.
    fn by_utility(prefix: &str, seed: u32) -> Vec<AttributionRow> {
        let mut random = Seeded::new(seed);
        let rows = (0..400).map(|i| {
            let u = if random.next() < 0.5 { 0.9 } else { 0.1 };
            let features = Some(AttributionFeatures { rel: 0.01 + random.next() * 0.02, u, r: 0.5 });
            AttributionRow { helpful: Some(u > 0.5), features, ..row(format!("{prefix}-{i}"), i + 1) }
        });
        rows.collect()
    }

    #[test]
    fn utility_weighs_more_when_it_tells_what_helps() {
        let rows = by_utility("eta", 21);
        let ranked = ranked(&rows);
        assert_eq!(ranked.len(), 400);
        assert!(ranking(&ranked, &[2.0, 0.3], false) > ranking(&ranked, &[0.0, 0.3], false));
        let report = compute(&rows);
        let eta = group(&report, "eta");
        assert_eq!(eta.status, Status::Applied);
        assert!(eta.after["eta_utility"] > 0.5);
        assert_eq!(report.changes["eta_utility"], eta.after["eta_utility"]);
    }

    #[test]
    fn omega_rises_when_uncited_memories_do_not_matter() {
        let mut rows = Vec::new();
        for memory in 1..=80 {
            let uncited = |turn: String| AttributionRow { cited: false, helpful: None, ..row(turn, memory) };
            rows.extend((0..4).map(|k| uncited(format!("o-{memory}-{k}"))));
            let turn = calibration::ablation_turn_id(&format!("o-{memory}-3"));
            rows.push(AttributionRow { helpful: Some(false), source: AttributionSource::Ablation, ..uncited(turn) });
        }
        let report = compute(&rows);
        let omega = group(&report, "omega");
        assert!(omega.samples >= OMEGA.min_samples && omega.status == Status::Applied, "{omega:?}");
        assert!(omega.after["utility_omega"] > 0.1 && omega.after["utility_omega"] <= 0.5);
    }

    #[test]
    fn what_helps_after_long_gaps_is_forgotten_slower() {
        let mut rows = Vec::new();
        for memory in 1..=30 {
            for k in 0..4 {
                let at = time::to_sqlite(1_704_067_200_000 + k * 20 * 86_400_000);
                rows.push(AttributionRow { created_at: Some(at), ..row(format!("f-{memory}-{k}"), memory) });
            }
        }
        let memories = uses(&rows, &HashMap::new());
        let c = MemoryConfig::default();
        let loss = |f: f64| replay(&memories, &[f, c.forgetting_c, c.fsrs_a, c.fsrs_b, c.fsrs_g, c.difficulty_initial], false).loss();
        assert!(loss(0.05) < loss(c.forgetting_f));
        let report = compute(&rows);
        let fsrs = group(&report, "fsrs");
        assert_ne!(fsrs.status, Status::Skipped);
        if fsrs.status == Status::Applied {
            assert!(fsrs.after["forgetting_F"] < c.forgetting_f && fsrs.holdout.after >= fsrs.holdout.before - EPS);
        }
    }

    /// FIX-35.
    #[test]
    fn only_uses_are_scored_from_the_start_of_each_memory() {
        let c = MemoryConfig::default();
        let on = |day: i64, cited: bool, helpful: Option<bool>| AttributionRow {
            created_at: Some(time::to_sqlite(1_767_225_600_000 + day * 86_400_000)),
            cited,
            helpful,
            ..row(format!("turn-{day}"), 1)
        };
        let rows = [on(0, true, Some(true)), on(5, false, None), on(9, true, Some(true)), on(20, true, Some(false))];
        let found = uses(&rows, &HashMap::new());
        let scored: Vec<(Outcome, bool)> = found[0].uses.iter().map(|used| (used.outcome, used.weight > 0.0)).collect();
        assert_eq!(scored, [(Outcome::Helpful, false), (Outcome::Unused, false), (Outcome::Helpful, true), (Outcome::Harmful, true)]);

        // After 20 days a memory of 60 days is still likely recalled; one of a day is not.
        let loss = |days: f64| {
            let memories = uses(&[on(0, false, None), on(20, true, Some(true))], &HashMap::from([("semantic:1".to_owned(), days)]));
            let values = [c.forgetting_f, c.forgetting_c, c.fsrs_a, c.fsrs_b, c.fsrs_g, c.difficulty_initial];
            replay(&memories, &values, false).loss() * replay(&memories, &values, true).loss()
        };
        assert!(loss(60.0) < loss(14.0) && loss(14.0) < loss(1.0));
    }

    #[test]
    fn an_empty_log_changes_nothing() {
        let report = compute(&[]);
        assert!(report.groups.iter().all(|group| group.status == Status::Skipped));
        assert!(report.changes.is_empty());
    }

    #[test]
    fn writes_with_an_entry_and_rolls_back() {
        let test = TestBrain::new();
        let db = test.db();
        for row in by_utility("p", 5) {
            db.run(
                "INSERT INTO brain_attribution (turn_id, mem_type, mem_id, injected, cited, helpful, score, source, features)
                 VALUES (?, 'semantic', ?, 1, 1, ?, 0.5, 'turn', ?)",
                (row.turn_id, row.mem_id, row.helpful, serde_json::to_string(&row.features).unwrap()),
            )
            .unwrap();
        }
        let done = run(&db).unwrap();
        assert!(done.written["eta_utility"] > 0.5);
        assert_eq!(done.previous["eta_utility"], 0.5);
        assert_eq!(db.config().eta_utility, done.written["eta_utility"]);
        assert_eq!(audited(&db, "refit")[0]["previous"]["eta_utility"], 0.5);
        rollback(&db, &done.previous).unwrap();
        assert_eq!(db.config().eta_utility, 0.5);
    }
}
