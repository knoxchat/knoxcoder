// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Power-law forgetting (MEM-12): R(t, S) = (1 + F · t / S)^(-c), with F = 19/81 and c = 0.5.
//!
//! S is the stability in days. A new memory starts at the S₀ of its category, scaled by its importance (MEM-55); only use
//! changes it afterwards ([`crate::fsrs`]). 2.x also had an "Ebbinghaus" curve with S from the access count: nothing live
//! read it.

use crate::config::MemoryConfig;
use crate::time;
use crate::types::{EpisodicMemory, SemanticCategory, SemanticMemory};

pub const STABILITY_EPSILON: f64 = 1e-6;
pub const DEFAULT_DIFFICULTY: f64 = 5.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Curve {
    pub f: f64,
    pub c: f64,
}

impl Default for Curve {
    fn default() -> Self {
        Self { f: 19.0 / 81.0, c: 0.5 }
    }
}

impl From<&MemoryConfig> for Curve {
    fn from(config: &MemoryConfig) -> Self {
        Self { f: config.forgetting_f, c: config.forgetting_c }
    }
}

impl Curve {
    /// R(t, S), from 1 for a memory just used down to 0.
    pub fn retrievability(self, days: f64, stability: f64) -> f64 {
        let default = Self::default();
        let f = if self.f.is_finite() { self.f.max(0.0) } else { default.f };
        let c = if self.c.is_finite() { self.c.max(0.0) } else { default.c };
        let r = (1.0 + (f * days.max(0.0)) / clamp_stability(stability)).powf(-c);
        if r.is_finite() { r.clamp(0.0, 1.0) } else { 0.0 }
    }
}

/// What a memory is, for S₀.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Leaf {
    /// A turn of a conversation.
    #[default]
    Episodic,
    Semantic(SemanticCategory),
}

/// What decides how alive a memory is: when it was last used, how stable it became, what its use taught.
#[derive(Clone, Copy, Debug, Default)]
pub struct Vitals<'a> {
    pub leaf: Leaf,
    pub stability: Option<f64>,
    pub difficulty: Option<f64>,
    pub i0: Option<f64>,
    pub importance: Option<f64>,
    pub helpful: f64,
    pub unhelpful: f64,
    pub last_accessed_at: Option<&'a str>,
    pub created_at: Option<&'a str>,
}

impl<'a> From<&'a SemanticMemory> for Vitals<'a> {
    fn from(memory: &'a SemanticMemory) -> Self {
        Self {
            leaf: Leaf::Semantic(memory.category),
            stability: memory.stability,
            difficulty: Some(memory.difficulty),
            i0: memory.i0,
            importance: Some(memory.importance_score),
            helpful: memory.helpful_count,
            unhelpful: memory.unhelpful_count,
            last_accessed_at: memory.last_accessed_at.as_deref(),
            created_at: Some(&memory.created_at),
        }
    }
}

impl<'a> From<&'a EpisodicMemory> for Vitals<'a> {
    fn from(memory: &'a EpisodicMemory) -> Self {
        Self {
            leaf: Leaf::Episodic,
            stability: memory.stability,
            difficulty: Some(memory.difficulty),
            i0: memory.i0,
            importance: Some(memory.importance_score),
            helpful: memory.helpful_count,
            unhelpful: memory.unhelpful_count,
            last_accessed_at: memory.last_accessed_at.as_deref(),
            created_at: Some(&memory.created_at),
        }
    }
}

impl Vitals<'_> {
    /// Stored S, or S₀ of the category for a row from before MEM-12.
    pub fn stability(&self) -> f64 {
        resolve_stability(self.stability, self.leaf)
    }

    /// Days since the last use, else since it was written. A row without a time counts as new.
    pub fn age_days(&self, now_ms: i64) -> f64 {
        let at = [self.last_accessed_at, self.created_at].into_iter().flatten().find(|at| !at.is_empty());
        at.map_or(0.0, |at| time::days_since(at, now_ms))
    }

    pub fn retrievability(&self, curve: Curve, now_ms: i64) -> f64 {
        curve.retrievability(self.age_days(now_ms), self.stability())
    }
}

/// S₀ in days. A summary or insight does not depend on importance; one that stands for a tree node inherits the stability
/// of its leaves, see [`inherited_stability`].
pub fn initial_stability(leaf: Leaf, i0: Option<f64>) -> f64 {
    use SemanticCategory as C;
    let days = match leaf {
        Leaf::Semantic(C::Summary | C::Insight) => return 14.0,
        Leaf::Episodic => 1.0,
        Leaf::Semantic(C::Fact | C::ErrorFix | C::CodePattern) => 14.0,
        Leaf::Semantic(C::Preference | C::Workflow) => 30.0,
        Leaf::Semantic(C::Decision | C::ProjectContext) => 60.0,
    };
    days * importance_factor(i0)
}

/// S₀ of a summary or insight that is linked to leaves of stability `leaves`; `None` when it keeps its own.
pub fn inherited_stability(leaf: Leaf, leaves: Option<f64>) -> Option<f64> {
    matches!(leaf, Leaf::Semantic(SemanticCategory::Summary | SemanticCategory::Insight))
        .then_some(leaves)
        .flatten()
        .filter(|stability| stability.is_finite() && *stability > 0.0)
        .map(clamp_stability)
}

/// 2^(2(I₀ − 0.5)), from 1/2 to 2 (MEM-55).
pub fn importance_factor(i0: Option<f64>) -> f64 {
    match i0 {
        Some(i0) if i0.is_finite() => (2.0 * (i0.clamp(0.0, 1.0) - 0.5)).exp2(),
        _ => 1.0,
    }
}

pub fn clamp_stability(stability: f64) -> f64 {
    if stability.is_finite() { stability.max(STABILITY_EPSILON) } else { STABILITY_EPSILON }
}

pub fn resolve_stability(stability: Option<f64>, leaf: Leaf) -> f64 {
    match stability {
        Some(stability) if stability.is_finite() && stability > 0.0 => clamp_stability(stability),
        _ => initial_stability(leaf, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{assert_close, fixture};
    use SemanticCategory as C;

    #[test]
    fn retrievability_follows_the_theorem() {
        let curve = Curve::default();
        assert_close(curve.retrievability(1.0, 1.0), 0.9, 1e-12);
        assert_close(curve.retrievability(4.4, 1.0), 0.7, 5e-3);
        assert_close(curve.retrievability(43.0, 1.0), 0.3, 5e-3);
        let none = curve.retrievability(10.0, 0.0);
        assert!(none > 0.0 && none < 1.0);
        assert_eq!(clamp_stability(0.0), STABILITY_EPSILON);
    }

    #[test]
    fn initial_stability_is_by_category_and_importance() {
        for (leaf, days) in [
            (Leaf::Episodic, 1.0),
            (Leaf::Semantic(C::Fact), 14.0),
            (Leaf::Semantic(C::ErrorFix), 14.0),
            (Leaf::Semantic(C::CodePattern), 14.0),
            (Leaf::Semantic(C::Preference), 30.0),
            (Leaf::Semantic(C::Workflow), 30.0),
            (Leaf::Semantic(C::Decision), 60.0),
            (Leaf::Semantic(C::ProjectContext), 60.0),
            (Leaf::Semantic(C::Summary), 14.0),
            (Leaf::Semantic(C::Insight), 14.0),
        ] {
            assert_eq!(initial_stability(leaf, None), days, "{leaf:?}");
            assert_eq!(resolve_stability(None, leaf), days, "{leaf:?}");
            assert_eq!(resolve_stability(Some(0.0), leaf), days, "{leaf:?}");
        }
        for (leaf, i0, days) in [
            (Leaf::Semantic(C::Fact), 0.5, 14.0),
            (Leaf::Semantic(C::Fact), 1.0, 28.0),
            (Leaf::Semantic(C::Fact), 0.0, 7.0),
            (Leaf::Semantic(C::Fact), 5.0, 28.0),
            (Leaf::Semantic(C::Fact), -3.0, 7.0),
            (Leaf::Semantic(C::Fact), f64::NAN, 14.0),
            (Leaf::Semantic(C::Decision), 1.0, 120.0),
            (Leaf::Semantic(C::Preference), 1.0, 60.0),
            (Leaf::Semantic(C::Summary), 1.0, 14.0),
            (Leaf::Semantic(C::Insight), 0.0, 14.0),
            (Leaf::Episodic, 0.0, 0.5),
        ] {
            assert_close(initial_stability(leaf, Some(i0)), days, 1e-12);
        }
        assert_eq!(inherited_stability(Leaf::Semantic(C::Insight), Some(60.0)), Some(60.0));
        assert_eq!(inherited_stability(Leaf::Semantic(C::Fact), Some(60.0)), None);
        assert_eq!(inherited_stability(Leaf::Semantic(C::Summary), Some(0.0)), None);
    }

    /// `Math.pow` of V8 and `powf` differ in the last digits.
    #[test]
    fn same_numbers_as_typescript() {
        #[derive(serde::Deserialize)]
        struct Row {
            t: f64,
            s: f64,
            f: f64,
            c: f64,
            r: f64,
        }
        let rows: Vec<Row> = fixture("math/retrievability.json");
        assert!(rows.len() > 200);
        for row in rows {
            assert_close(Curve { f: row.f, c: row.c }.retrievability(row.t, row.s), row.r, 1e-12);
        }
        let factors: Vec<(f64, f64)> = fixture("math/importance-factor.json");
        for (i0, factor) in factors {
            assert_close(importance_factor(Some(i0)), factor, 1e-12);
        }
    }
}
