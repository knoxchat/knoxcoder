// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MEM-60: Thompson exploration, and how likely a memory was to be shown.
//!
//! 5 % of calls replace U(m) by a draw from Beta(h + κ I₀, u + κ (1 − I₀)). Every injection logs its probability, so the
//! calibration (MEM-61) can weight by its inverse.

/// Uniform numbers in [0, 1).
pub trait Rng {
    fn next(&mut self) -> f64;
}

impl<F: FnMut() -> f64> Rng for F {
    fn next(&mut self) -> f64 {
        self()
    }
}

/// mulberry32, the generator of 2.x: the same seed gives the same draws.
#[derive(Clone, Copy, Debug)]
pub struct Seeded(u32);

impl Seeded {
    pub const fn new(seed: u32) -> Self {
        Self(seed)
    }

    /// Seeded from the system, for live exploration.
    pub fn random() -> Self {
        let id = knox_util::crypto::uuid();
        Self(u32::from_str_radix(&id[..8], 16).unwrap_or_default())
    }
}

impl Rng for Seeded {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x6d2b_79f5);
        let a = self.0;
        let mut t = (a ^ (a >> 15)).wrapping_mul(a | 1);
        t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61));
        f64::from(t ^ (t >> 14)) / 4_294_967_296.0
    }
}

fn positive(rng: &mut dyn Rng) -> f64 {
    loop {
        let u = rng.next();
        if u > f64::EPSILON {
            return u;
        }
    }
}

fn normal(rng: &mut dyn Rng) -> f64 {
    let u = positive(rng);
    let v = rng.next();
    (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
}

/// Marsaglia and Tsang. A shape under 1 uses Gamma(a) = Gamma(a + 1) · U^(1/a).
pub fn sample_gamma(shape: f64, rng: &mut dyn Rng) -> f64 {
    let a = if shape.is_finite() && shape > 0.0 { shape } else { 1e-3 };
    if a < 1.0 {
        let u = positive(rng);
        return sample_gamma(a + 1.0, rng) * u.powf(1.0 / a);
    }
    let d = a - 1.0 / 3.0;
    let c = 1.0 / (9.0 * d).sqrt();
    // Bounded, so a broken generator cannot hang a retrieval.
    for _ in 0..200 {
        let (mut x, mut v) = (0.0, 0.0);
        for _ in 0..50 {
            x = normal(rng);
            v = 1.0 + c * x;
            if v > 0.0 {
                break;
            }
        }
        if v <= 0.0 {
            continue;
        }
        v = v * v * v;
        let u = rng.next();
        if u < 1.0 - 0.0331 * x.powi(4) || u.max(f64::EPSILON).ln() < 0.5 * x * x + d * (1.0 - v + v.ln()) {
            return d * v;
        }
    }
    d
}

pub fn sample_beta(alpha: f64, beta: f64, rng: &mut dyn Rng) -> f64 {
    let x = sample_gamma(alpha, rng);
    let sum = x + sample_gamma(beta, rng);
    if sum > 0.0 { x / sum } else { 0.5 }
}

/// One draw of U(m).
pub fn thompson_utility(helpful: f64, unhelpful: f64, i0: f64, kappa: f64, rng: &mut dyn Rng) -> f64 {
    let count = |value: f64| if value.is_finite() { value.max(0.0) } else { 0.0 };
    let i0 = if i0.is_finite() { i0.clamp(0.0, 1.0) } else { 0.5 };
    let k = if kappa.is_finite() && kappa > 0.0 { kappa } else { 5.0 };
    sample_beta(count(helpful) + k * i0, count(unhelpful) + k * (1.0 - i0), rng)
}

/// P(selected): the greedy ranking with probability 1 − ε, else a Thompson ranking, `explore_inclusion` of which keep it.
pub fn selection_propensity(greedy_kept: bool, explore_inclusion: f64, explore_rate: f64) -> f64 {
    let unit = |value: f64| if value.is_finite() { value.clamp(0.0, 1.0) } else { 0.0 };
    let (eps, q) = (unit(explore_rate), unit(explore_inclusion));
    ((1.0 - eps) * f64::from(u8::from(greedy_kept)) + eps * q).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{assert_close, fixture};

    #[test]
    fn draws_are_seeded() {
        let draw = || thompson_utility(3.0, 1.0, 0.5, 5.0, &mut Seeded::new(7));
        assert_eq!(draw(), draw());
        assert!(draw() > 0.0 && draw() < 1.0);
    }

    #[test]
    fn the_mean_is_that_of_the_beta() {
        let mut rng = Seeded::new(42);
        let sum: f64 = (0..4000).map(|_| thompson_utility(8.0, 2.0, 0.5, 5.0, &mut rng)).sum();
        assert_close(sum / 4000.0, 10.5 / 15.0, 0.05);
    }

    #[test]
    fn odd_generators_end() {
        assert!(sample_beta(0.1, 0.1, &mut Seeded::new(1)) >= 0.0);
        assert!(thompson_utility(0.0, 0.0, 0.0, 5.0, &mut || 1.0).is_finite());
    }

    #[test]
    fn propensity_is_the_mixture() {
        for (kept, q, rate, expected) in [(true, 0.0, 0.05, 0.95), (false, 1.0, 0.05, 0.05), (true, 1.0, 0.05, 1.0), (false, 0.0, 0.05, 0.0)] {
            assert_close(selection_propensity(kept, q, rate), expected, 1e-12);
        }
    }

    #[test]
    fn same_numbers_as_typescript() {
        #[derive(serde::Deserialize)]
        struct Rows {
            uniform: Vec<f64>,
            draws: Vec<(f64, f64, f64, f64)>,
        }
        let rows: Rows = fixture("math/thompson.json");
        let mut rng = Seeded::new(123);
        for value in rows.uniform {
            assert_eq!(rng.next(), value);
        }
        // One stream through all draws: a different number of steps in one would change every later one.
        let mut rng = Seeded::new(9);
        for (h, u, i0, value) in rows.draws {
            assert_close(thompson_utility(h, u, i0, 5.0, &mut rng), value, 1e-12);
        }
    }
}
