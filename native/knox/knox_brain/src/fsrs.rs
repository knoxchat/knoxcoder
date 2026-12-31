// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! FSRS: use, and nothing else, changes the stability S and difficulty D of a memory (MEM-14).
//!
//! Helpful: S' = S · (1 + a (11 − D) S^(-b) (e^(g(1−R)) − 1)), D − 0.5. Harmful: 0.3 S, D + 1. After either, D moves 5 %
//! toward D₀. One use multiplies S by at most 10, and S stays under ten years (MEM-56). Being retrieved or injected
//! without being used changes nothing; attribution (MEM-17) is the only live caller.

use crate::config::MemoryConfig;
use crate::forgetting::{Curve, DEFAULT_DIFFICULTY, Leaf, Vitals, resolve_stability};
use crate::value::clamp01;

const HARMFUL_FACTOR: f64 = 0.3;
const MIN_DIFFICULTY: f64 = 1.0;
const MAX_DIFFICULTY: f64 = 10.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Helpful,
    Harmful,
    Unused,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Params {
    pub a: f64,
    pub b: f64,
    pub g: f64,
    pub curve: Curve,
    /// ρ_max: one use multiplies S by at most this.
    pub gain_cap: f64,
    pub stability_max: f64,
    /// The floor after a harmful use, in days.
    pub stability_min: f64,
    /// The pull of D toward `difficulty_initial` after every update.
    pub reversion: f64,
    pub helpful_step: f64,
    pub difficulty_initial: f64,
}

impl Default for Params {
    fn default() -> Self {
        Self::from(&MemoryConfig::default())
    }
}

impl From<&MemoryConfig> for Params {
    fn from(config: &MemoryConfig) -> Self {
        Self {
            a: config.fsrs_a,
            b: config.fsrs_b,
            g: config.fsrs_g,
            curve: Curve::from(config),
            gain_cap: config.stability_gain_cap,
            stability_max: config.stability_max_days,
            stability_min: config.stability_min_days,
            reversion: config.difficulty_reversion,
            helpful_step: config.difficulty_helpful_step,
            difficulty_initial: config.difficulty_initial,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct State {
    pub stability: f64,
    pub difficulty: f64,
}

fn positive_or(value: f64, fallback: f64) -> f64 {
    if value.is_finite() && value > 0.0 { value } else { fallback }
}

pub fn clamp_difficulty(difficulty: f64) -> f64 {
    if difficulty.is_finite() { difficulty.clamp(MIN_DIFFICULTY, MAX_DIFFICULTY) } else { DEFAULT_DIFFICULTY }
}

impl Params {
    /// D ← 0.95 D + 0.05 D₀.
    pub fn revert_difficulty(&self, difficulty: f64) -> f64 {
        let rho = if self.reversion.is_finite() { self.reversion.clamp(0.0, 1.0) } else { 0.05 };
        clamp_difficulty((1.0 - rho) * clamp_difficulty(difficulty) + rho * clamp_difficulty(self.difficulty_initial))
    }

    /// S after a helpful use at retrievability `r`: hardly more when it was fresh anyway, and less the larger S is.
    pub fn next_stability(&self, stability: f64, difficulty: f64, r: f64) -> f64 {
        let s = resolve_stability(Some(stability), Leaf::Episodic);
        let a = if self.a.is_finite() && self.a >= 0.0 { self.a } else { 1.5_f64.exp() };
        let b = if self.b.is_finite() && self.b >= 0.0 { self.b } else { 0.2 };
        let g = if self.g.is_finite() { self.g } else { 1.0 };
        let spacing = (g * (1.0 - clamp01(r))).exp() - 1.0;
        let gain = a * (11.0 - clamp_difficulty(difficulty)) * s.powf(-b) * spacing;
        let raw = s * (1.0 + gain);
        if !raw.is_finite() {
            return s;
        }
        // A row already above S_max does not grow, and a helpful use does not pull it down.
        let next = raw.min(positive_or(self.gain_cap, 10.0) * s).min(positive_or(self.stability_max, 3650.0).max(s));
        resolve_stability(Some(next), Leaf::Episodic)
    }

    pub fn apply(&self, state: State, r: f64, outcome: Outcome) -> State {
        let s = resolve_stability(Some(state.stability), Leaf::Episodic);
        let d = clamp_difficulty(state.difficulty);
        match outcome {
            Outcome::Unused => State { stability: s, difficulty: d },
            Outcome::Harmful => State {
                stability: resolve_stability(Some((s * HARMFUL_FACTOR).max(positive_or(self.stability_min, 0.1))), Leaf::Episodic),
                difficulty: self.revert_difficulty((d + 1.0).min(MAX_DIFFICULTY)),
            },
            Outcome::Helpful => {
                let step = if self.helpful_step.is_finite() { self.helpful_step.max(0.0) } else { 0.5 };
                State { stability: self.next_stability(s, d, r), difficulty: self.revert_difficulty((d - step).max(MIN_DIFFICULTY)) }
            }
        }
    }

    pub fn apply_to(&self, vitals: &Vitals<'_>, outcome: Outcome, now_ms: i64) -> State {
        let state = State { stability: vitals.stability(), difficulty: vitals.difficulty.unwrap_or(DEFAULT_DIFFICULTY) };
        self.apply(state, vitals.retrievability(self.curve, now_ms), outcome)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{assert_close, fixture};

    const STATE: State = State { stability: 14.0, difficulty: 5.0 };

    #[test]
    fn defaults_are_the_theorem() {
        let p = Params::default();
        assert_close(p.a, 1.5_f64.exp(), 1e-12);
        assert_eq!((p.b, p.g, p.gain_cap, p.stability_max, p.stability_min), (0.2, 1.0, 10.0, 3650.0, 0.1));
        assert_eq!((p.reversion, p.helpful_step, p.difficulty_initial), (0.05, 0.5, 5.0));
    }

    #[test]
    fn a_use_changes_stability_and_difficulty() {
        let p = Params::default();
        let expected = |s: f64, d: f64, r: f64| (s * (1.0 + p.a * (11.0 - d) * s.powf(-0.2) * ((1.0 - r).exp() - 1.0))).min(10.0 * s).min(3650.0);
        assert_close(p.next_stability(14.0, 5.0, 0.7), expected(14.0, 5.0, 0.7), 1e-10);
        assert_close(p.next_stability(14.0, 5.0, 1.0), 14.0, 1e-10);
        assert!(p.next_stability(14.0, 5.0, 0.3) > p.next_stability(14.0, 5.0, 0.9));

        let helpful = p.apply(STATE, 0.5, Outcome::Helpful);
        assert_close(helpful.stability, expected(14.0, 5.0, 0.5), 1e-10);
        assert_close(helpful.difficulty, 0.95 * 4.5 + 0.25, 1e-10);
        let harmful = p.apply(STATE, 0.5, Outcome::Harmful);
        assert_close(harmful.stability, 14.0 * 0.3, 1e-10);
        assert_close(harmful.difficulty, 0.95 * 6.0 + 0.25, 1e-10);
        assert_close(p.apply(State { difficulty: 10.0, ..STATE }, 0.5, Outcome::Harmful).difficulty, 0.95 * 10.0 + 0.25, 1e-10);
        assert_eq!(p.apply(STATE, 0.5, Outcome::Unused), STATE);
        assert_eq!(p.apply(State { difficulty: 7.0, ..STATE }, 0.4, Outcome::Unused).difficulty, 7.0);
        // The floor of D.
        assert_close(p.apply(State { difficulty: 1.0, ..STATE }, 0.5, Outcome::Helpful).difficulty, 1.2, 1e-12);
    }

    #[test]
    fn growth_is_capped() {
        let p = Params::default();
        assert!(1.0 + p.a * 10.0 * (1.0_f64.exp() - 1.0) > 70.0);
        assert_close(p.next_stability(1.0, 1.0, 0.0), 10.0, 1e-10);
        assert_eq!(p.next_stability(3650.0, 1.0, 0.0), 3650.0);
        assert_eq!(p.next_stability(3000.0, 1.0, 0.0), 3650.0);
        assert_eq!(Params { stability_max: 100.0, ..p }.next_stability(3650.0, 1.0, 0.0), 3650.0);
        assert_close(p.apply(State { stability: 0.2, ..STATE }, 0.5, Outcome::Harmful).stability, 0.1, 1e-12);
        for s in [0.1, 1.0, 14.0, 500.0, 3650.0] {
            for r in [0.0, 0.3, 0.9, 1.0] {
                assert!(p.next_stability(s, 5.0, r) >= s - 1e-12);
            }
        }
    }

    #[test]
    fn early_harm_does_not_stay() {
        let p = Params::default();
        let mut state = STATE;
        for _ in 0..2 {
            state = p.apply(state, 0.5, Outcome::Harmful);
        }
        assert!(state.difficulty < 10.0);
        let harmed = state.difficulty;
        for _ in 0..40 {
            state = p.apply(state, 0.5, Outcome::Helpful);
        }
        assert!(state.difficulty < harmed);
        assert_close((0..200).fold(10.0, |d, _| p.revert_difficulty(d)), 5.0, 5e-4);
    }

    #[test]
    fn same_numbers_as_typescript() {
        #[derive(serde::Deserialize)]
        struct Row {
            s: f64,
            d: f64,
            r: f64,
            helpful: (f64, f64),
            harmful: (f64, f64),
        }
        let rows: Vec<Row> = fixture("math/fsrs.json");
        assert!(rows.len() > 200);
        let p = Params::default();
        for row in rows {
            for (outcome, (stability, difficulty)) in [(Outcome::Helpful, row.helpful), (Outcome::Harmful, row.harmful)] {
                let next = p.apply(State { stability: row.s, difficulty: row.d }, row.r, outcome);
                assert_close(next.stability, stability, 1e-12);
                assert_close(next.difficulty, difficulty, 1e-12);
            }
        }
    }
}
