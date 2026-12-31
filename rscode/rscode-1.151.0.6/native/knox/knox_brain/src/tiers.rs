// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Tiers from R and Value only (MEM-15, MEM-75), computed when memories are written, used or consolidated, not by a clock.
//!
//! Active: of a session touched within the last half hour, or in working memory. Hot: R ≥ 0.9. Warm: R ≥ 0.7. Cold:
//! R ≥ 0.3. Frozen: below, or Value < θ_arch; its index entries move to a slower segment, but it stays reachable.

use crate::forgetting::{Leaf, Vitals, initial_stability};
use crate::types::{MemoryKind, MemoryRef, MemoryTier};
use crate::value::Params;
use serde_json::{Map, Value};

const HOT: f64 = 0.9;
const WARM: f64 = 0.7;
const COLD: f64 = 0.3;

#[derive(Clone, Copy, Debug, Default)]
pub struct Circumstances {
    /// In working memory, or of a session in use: Active.
    pub active: bool,
    /// A pinned memory is never Frozen.
    pub pinned: bool,
}

/// The tier of a memory that is not active.
pub fn ranked_tier(r: f64, value: f64, archive_threshold: f64) -> MemoryTier {
    let theta = if archive_threshold.is_finite() { archive_threshold } else { 0.05 };
    let finite = |number: f64| if number.is_finite() { number } else { 0.0 };
    let (r, value) = (finite(r), finite(value));
    if r < COLD || value < theta {
        MemoryTier::Frozen
    } else if r >= HOT {
        MemoryTier::Hot
    } else if r >= WARM {
        MemoryTier::Warm
    } else {
        MemoryTier::Cold
    }
}

pub fn classify(vitals: &Vitals<'_>, circumstances: Circumstances, params: &Params, now_ms: i64) -> MemoryTier {
    if circumstances.active {
        return MemoryTier::Active;
    }
    match ranked_tier(vitals.retrievability(params.curve, now_ms), params.value_of(vitals, now_ms), params.archive_threshold) {
        MemoryTier::Frozen if circumstances.pinned => MemoryTier::Cold,
        tier => tier,
    }
}

/// The tier of a memory at the moment it is written.
pub fn classify_new(leaf: Leaf, importance: f64, stability: Option<f64>, params: &Params) -> MemoryTier {
    let stability = Some(stability.unwrap_or_else(|| initial_stability(leaf, Some(importance))));
    classify(&Vitals { leaf, stability, i0: Some(importance), ..Vitals::default() }, Circumstances::default(), params, 0)
}

/// The stored memory a slot of working memory stands for: named by its metadata, by an id like `semantic:42`, or by its
/// source and a plain id.
pub fn working_memory_leaf(id: &str, source: &str, metadata: Option<&Map<String, Value>>) -> Option<MemoryRef> {
    let positive = |value: &Value| match value {
        Value::Number(number) => number.as_f64().map(|n| n.trunc() as i64),
        Value::String(text) => leading_id(text),
        _ => None,
    };
    let named = |keys: [&str; 3]| metadata.and_then(|metadata| keys.into_iter().find_map(|key| metadata.get(key).filter(|value| !value.is_null())));
    let kind_of = |text: &str| MemoryKind::parse(&text.to_lowercase());
    let kind = named(["memory_type", "kind", "mem_type"]).and_then(Value::as_str).and_then(kind_of);
    let meta_id = named(["memory_id", "mem_id", "id"]).and_then(positive).filter(|id| *id > 0);
    if let (Some(kind), Some(id)) = (kind, meta_id) {
        return Some(MemoryRef { kind, id });
    }
    let id = id.trim();
    if let Some((prefix, digits)) = id.split_once(':')
        && let (Some(kind), Ok(id)) = (kind_of(prefix), digits.parse::<u32>())
    {
        return Some(MemoryRef { kind, id: i64::from(id) });
    }
    Some(MemoryRef { kind: kind_of(source)?, id: leading_id(id).filter(|id| *id > 0)? })
}

fn leading_id(text: &str) -> Option<i64> {
    crate::config::js_number(text).map(|number| number.trunc() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::SemanticCategory;
    use knox_util::js;
    use serde_json::json;

    const NOW: i64 = 1_800_000_000_000;

    #[test]
    fn bands() {
        use MemoryTier::{Cold, Frozen, Hot, Warm};
        for (r, value, tier) in [
            (0.9, 0.9, Hot),
            (0.89, 0.8, Warm),
            (0.7, 0.7, Warm),
            (0.69, 0.5, Cold),
            (0.3, 0.3, Cold),
            (0.29, 0.2, Frozen),
            (1.0, 0.049, Frozen),
            (1.0, 0.05, Hot),
        ] {
            assert_eq!(ranked_tier(r, value, 0.05), tier, "{r} {value}");
        }
        let low = Vitals { stability: Some(14.0), i0: Some(0.04), ..Vitals::default() };
        assert_eq!(classify(&low, Circumstances::default(), &Params::default(), NOW), Frozen);
    }

    #[test]
    fn a_turn_ages_through_the_tiers() {
        use MemoryTier::{Active, Cold, Frozen, Hot, Warm};
        let params = Params::default();
        for (days, tier) in [(1.0, Hot), (4.4, Warm), (43.0, Cold), (50.0, Frozen)] {
            let at = js::iso_string(NOW - (days * 86_400_000.0) as i64);
            let vitals = Vitals { stability: Some(1.0), i0: Some(1.0), created_at: Some(&at), ..Vitals::default() };
            assert_eq!(classify(&vitals, Circumstances::default(), &params, NOW), tier, "{days}");
        }
        let at = js::iso_string(NOW - 500 * 86_400_000);
        let stale =
            Vitals { leaf: Leaf::Semantic(SemanticCategory::Fact), stability: Some(1.0), i0: Some(0.2), last_accessed_at: Some(&at), ..Vitals::default() };
        for (circumstances, tier) in
            [(Circumstances::default(), Frozen), (Circumstances { pinned: true, active: false }, Cold), (Circumstances { pinned: true, active: true }, Active)]
        {
            assert_eq!(classify(&stale, circumstances, &params, NOW), tier);
        }
        assert_eq!(classify_new(Leaf::Episodic, 0.5, None, &params), Hot);
        assert_eq!(classify_new(Leaf::Episodic, 0.01, None, &params), Frozen);
    }

    #[test]
    fn working_memory_slots_name_their_leaf() {
        let meta = |value: Value| value.as_object().cloned();
        for (id, source, metadata, leaf) in [
            ("semantic:42", "semantic", None, Some(MemoryRef::semantic(42))),
            ("Episodic:7", "user", None, Some(MemoryRef::episodic(7))),
            ("7", "episodic", None, Some(MemoryRef::episodic(7))),
            ("x", "user", meta(json!({"memory_type": "semantic", "memory_id": "9"})), Some(MemoryRef::semantic(9))),
            ("x", "user", meta(json!({"kind": "semantic", "id": 3.0})), Some(MemoryRef::semantic(3))),
            ("5", "semantic", meta(json!({"kind": "semantic", "id": 0})), Some(MemoryRef::semantic(5))),
            ("wm-1", "user", None, None),
            ("0", "semantic", None, None),
        ] {
            assert_eq!(working_memory_leaf(id, source, metadata.as_ref()), leaf, "{id} {source}");
        }
    }
}
