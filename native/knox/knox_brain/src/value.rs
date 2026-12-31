// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a memory is worth (MEM-13): U = (h + κ I₀) / (h + u + κ), and Value = R · U, both from 0 to 1.
//!
//! I₀ is the prior; h and u count uses that helped and that did not (MEM-17, MEM-18). Value is derived, never a column.
//! U and R also modulate a retrieval score (MEM-21): rel · (1 + η_U U) · (1 + η_R R). As factors of at least 1 they
//! cannot bring back what the query does not match.
//!
//! A low Value puts a memory in the Frozen tier and lowers its rank. It does not hide it (FIX-31): only the user's archive
//! and an erase do that.

use crate::config::MemoryConfig;
use crate::forgetting::{Curve, Vitals};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Params {
    pub kappa: f64,
    /// θ_arch: below it a memory is Frozen.
    pub archive_threshold: f64,
    pub curve: Curve,
    pub eta_utility: f64,
    pub eta_retrievability: f64,
}

impl Default for Params {
    fn default() -> Self {
        Self::from(&MemoryConfig::default())
    }
}

impl From<&MemoryConfig> for Params {
    fn from(config: &MemoryConfig) -> Self {
        Self {
            kappa: config.utility_kappa,
            archive_threshold: config.archive_value_threshold,
            curve: Curve::from(config),
            eta_utility: config.eta_utility,
            eta_retrievability: config.eta_retrievability,
        }
    }
}

pub fn clamp01(value: f64) -> f64 {
    if value.is_finite() { value.clamp(0.0, 1.0) } else { 0.0 }
}

/// I₀: the stored prior, else the importance, else the default of the schema.
pub fn initial_importance(vitals: &Vitals<'_>) -> f64 {
    [vitals.i0, vitals.importance].into_iter().flatten().find(|value| value.is_finite()).map_or(0.5, clamp01)
}

/// U(m). Without evidence it is I₀.
pub fn utility(helpful: f64, unhelpful: f64, i0: f64, kappa: f64) -> f64 {
    let count = |value: f64| if value.is_finite() { value.max(0.0) } else { 0.0 };
    let (h, u) = (count(helpful), count(unhelpful));
    let k = if kappa.is_finite() { kappa.max(1e-9) } else { 5.0 };
    clamp01((h + k * clamp01(i0)) / (h + u + k))
}

/// (1 + η_U U) · (1 + η_R R): from 1 to 1.95 with the defaults. A negative η counts as 0, so a prior cannot invert relevance.
pub fn prior_factor(u: f64, r: f64, eta_utility: f64, eta_retrievability: f64) -> f64 {
    let eta = |value: f64, fallback: f64| if value.is_finite() { value.max(0.0) } else { fallback };
    let (eu, er) = (eta(eta_utility, 0.5), eta(eta_retrievability, 0.3));
    let raw = (1.0 + eu * clamp01(u)) * (1.0 + er * clamp01(r));
    if raw.is_finite() { raw.clamp(1.0, (1.0 + eu) * (1.0 + er)) } else { 1.0 }
}

/// `rel` with the priors. No relevance stays 0.
pub fn modulate(rel: f64, u: f64, r: f64, eta_utility: f64, eta_retrievability: f64) -> f64 {
    if rel.is_finite() && rel > 0.0 { rel * prior_factor(u, r, eta_utility, eta_retrievability) } else { 0.0 }
}

impl Params {
    pub fn utility_of(&self, vitals: &Vitals<'_>) -> f64 {
        utility(vitals.helpful, vitals.unhelpful, initial_importance(vitals), self.kappa)
    }

    /// Value(m, t) = R(t, S) · U(m).
    pub fn value(&self, days: f64, stability: f64, u: f64) -> f64 {
        clamp01(self.curve.retrievability(days, stability) * clamp01(u))
    }

    pub fn value_of(&self, vitals: &Vitals<'_>, now_ms: i64) -> f64 {
        clamp01(vitals.retrievability(self.curve, now_ms) * self.utility_of(vitals))
    }

    pub fn modulate_for(&self, rel: f64, vitals: &Vitals<'_>, now_ms: i64) -> f64 {
        modulate(rel, self.utility_of(vitals), vitals.retrievability(self.curve, now_ms), self.eta_utility, self.eta_retrievability)
    }

    /// Value < θ_arch.
    pub fn is_archived_by_value(&self, vitals: &Vitals<'_>, now_ms: i64) -> bool {
        let threshold = if self.archive_threshold.is_finite() { self.archive_threshold } else { 0.05 };
        self.value_of(vitals, now_ms) < threshold
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{assert_close, fixture};
    use knox_util::js;

    const NOW: i64 = 1_800_000_000_000;

    fn fact(i0: f64) -> Vitals<'static> {
        Vitals { i0: Some(i0), stability: Some(14.0), ..Vitals::default() }
    }

    #[test]
    fn utility_is_bounded_and_starts_at_the_prior() {
        let p = Params::default();
        assert_eq!((p.kappa, p.archive_threshold, p.eta_utility, p.eta_retrievability), (5.0, 0.05, 0.5, 0.3));
        for (h, u, i0, expected) in [
            (0.0, 0.0, 0.8, 0.8),
            (2.0, 8.0, 1.0, 7.0 / 15.0),
            (0.0, 0.0, 2.0, 1.0),
            (0.0, 0.0, -1.0, 0.0),
            (-3.0, -2.0, 0.5, 0.5),
            (100.0, 0.0, 1.0, 1.0),
            (0.0, 100.0, 1.0, 5.0 / 105.0),
        ] {
            assert_close(utility(h, u, i0, 5.0), expected, 1e-10);
        }
        assert_close(p.utility_of(&fact(0.6)), 0.6, 1e-10);
        assert_close(p.utility_of(&Vitals { importance: Some(0.4), ..Vitals::default() }), 0.4, 1e-10);
        assert_close(p.utility_of(&Vitals::default()), 0.5, 1e-10);
    }

    #[test]
    fn value_is_r_times_u() {
        let p = Params::default();
        let r = p.curve.retrievability(1.0, 1.0);
        assert_close(p.value(1.0, 1.0, 0.8), r * 0.8, 1e-10);
        let yesterday = js::iso_string(NOW - 86_400_000);
        let vitals = Vitals { i0: Some(0.8), stability: Some(1.0), last_accessed_at: Some(&yesterday), ..Vitals::default() };
        assert_close(p.value_of(&vitals, NOW), r * 0.8, 1e-10);
        assert_eq!(p.value(0.0, 1.0, 1.4), 1.0);
        assert_eq!(p.value(1.0, 1.0, 0.0), 0.0);
    }

    #[test]
    fn a_low_value_archives() {
        let p = Params::default();
        assert!(p.value_of(&fact(0.01), NOW) < 0.05);
        assert!(p.is_archived_by_value(&fact(0.01), NOW));
        assert!(!p.is_archived_by_value(&fact(0.8), NOW));
        assert!(p.is_archived_by_value(&Vitals { unhelpful: 100.0, ..fact(1.0) }, NOW));
    }

    #[test]
    fn same_numbers_as_typescript() {
        #[derive(serde::Deserialize)]
        struct Row {
            h: f64,
            u: f64,
            i0: f64,
            k: f64,
            r: f64,
            utility: f64,
            factor: f64,
            modulated: f64,
        }
        let rows: Vec<Row> = fixture("math/value.json");
        assert!(rows.len() > 200);
        for row in rows {
            let u = utility(row.h, row.u, row.i0, row.k);
            assert_eq!(u, row.utility);
            assert_eq!(prior_factor(u, row.r, 0.5, 0.3), row.factor);
            assert_eq!(modulate(0.37, u, row.r, 0.5, 0.3), row.modulated);
        }
    }
}
