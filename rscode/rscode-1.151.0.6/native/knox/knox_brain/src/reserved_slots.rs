// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Places among the candidates that rank fusion cannot take away: for the leaves the summary tree routed to (MEM-66), and
//! for memories that hold every term of the question (NEW-07).

use crate::types::MemoryRef;
use std::collections::HashSet;

/// NEW-07: rows with every term of the question kept beyond the cut. The lexical channel ranks them first, and the hits of
/// the other channels, the priors or a calibrated θ could still push them below it.
pub const LEXICAL_RESERVED_SLOTS: usize = 4;
/// A share this close to 1 is "every term", allowing for rounding.
pub const FULL_COVERAGE_MIN: f64 = 0.999;
/// With one term, "holds every term" says no more than any lexical hit.
pub const FULL_COVERAGE_MIN_TERMS: usize = 2;

/// A fused candidate.
pub trait Ranked {
    fn key(&self) -> MemoryRef;
    fn score(&self) -> f64;
    fn pinned(&self) -> bool;
}

/// `tree_reserved_slots`, or beam × branching when that is 0.
pub fn tree_slots(configured: f64, beam: f64, branching: f64) -> usize {
    if configured.is_finite() && configured > 0.0 {
        return configured as usize;
    }
    (beam as usize).max(1) * (branching as usize).max(1)
}

/// The first `cap` of `ranked`, then up to `reserved` rows of `tree_keys` that this dropped, in rank order.
pub fn merge_tree<T: Ranked>(ranked: Vec<T>, cap: usize, tree_keys: &HashSet<MemoryRef>, reserved: usize) -> Vec<T> {
    let mut rows = ranked.into_iter();
    let mut out: Vec<T> = rows.by_ref().take(cap.max(1)).collect();
    let mut seen: HashSet<MemoryRef> = out.iter().map(Ranked::key).collect();
    out.extend(rows.filter(|row| tree_keys.contains(&row.key()) && seen.insert(row.key())).take(reserved));
    out
}

/// `kept` after the cut, plus up to `reserved` rows of `ranked` with every term (`full_keys`) that the cut dropped, by
/// score. Over `limit`, the lowest rows that are neither reserved nor pinned give way.
pub fn keep_full_coverage<T: Ranked + Clone>(ranked: &[T], kept: Vec<T>, full_keys: &HashSet<MemoryRef>, limit: usize, reserved: usize) -> Vec<T> {
    let have: HashSet<MemoryRef> = kept.iter().map(Ranked::key).collect();
    let added: Vec<T> = ranked.iter().filter(|row| full_keys.contains(&row.key()) && !have.contains(&row.key())).take(reserved).cloned().collect();
    if added.is_empty() {
        return kept;
    }
    let protected: HashSet<MemoryRef> = added.iter().map(Ranked::key).collect();
    let mut out = kept;
    out.extend(added);
    out.sort_by(|a, b| b.score().total_cmp(&a.score()));
    let mut excess = out.len().saturating_sub(limit.max(1));
    for at in (0..out.len()).rev() {
        if excess == 0 {
            break;
        }
        if !out[at].pinned() && !protected.contains(&out[at].key()) {
            out.remove(at);
            excess -= 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Debug, PartialEq)]
    struct Row(&'static str, f64, bool);

    impl Ranked for Row {
        fn key(&self) -> MemoryRef {
            key(self.0)
        }
        fn score(&self) -> f64 {
            self.1
        }
        fn pinned(&self) -> bool {
            self.2
        }
    }

    fn key(name: &str) -> MemoryRef {
        MemoryRef::semantic(name.as_bytes()[0].into())
    }

    fn rows() -> Vec<Row> {
        vec![Row("a", 0.9, false), Row("b", 0.8, false), Row("c", 0.7, true), Row("d", 0.6, false), Row("e", 0.5, false), Row("f", 0.4, false)]
    }

    fn keys(keys: &[&str]) -> HashSet<MemoryRef> {
        keys.iter().map(|name| key(name)).collect()
    }

    fn names(rows: &[Row]) -> String {
        rows.iter().map(|row| row.0).collect()
    }

    #[test]
    fn number_of_tree_slots() {
        assert_eq!(tree_slots(0.0, 4.0, 8.0), 32);
        assert_eq!(tree_slots(5.7, 4.0, 8.0), 5);
        assert_eq!(tree_slots(-1.0, 0.0, f64::NAN), 1);
    }

    #[test]
    fn routed_leaves_are_added_and_never_evict() {
        assert_eq!(names(&merge_tree(rows(), 2, &keys(&["b", "d", "f"]), 32)), "abdf");
        assert_eq!(names(&merge_tree(rows(), 2, &keys(&["d", "f"]), 1)), "abd");
        assert_eq!(names(&merge_tree(rows(), 2, &keys(&["d", "f"]), 0)), "ab");
        assert_eq!(names(&merge_tree(rows(), 0, &keys(&[]), 9)), "a");
    }

    #[test]
    fn rows_with_every_term_survive_the_cut() {
        let kept = rows()[..4].to_vec();
        assert_eq!(names(&keep_full_coverage(&rows(), kept.clone(), &keys(&["f"]), 9, 4)), "abcdf");
        // Over the limit, "d" and then "b" go; "c" is pinned.
        assert_eq!(names(&keep_full_coverage(&rows(), kept.clone(), &keys(&["f"]), 4, 4)), "abcf");
        assert_eq!(names(&keep_full_coverage(&rows(), kept.clone(), &keys(&["e", "f"]), 4, 4)), "acef");
        assert_eq!(names(&keep_full_coverage(&rows(), kept.clone(), &keys(&["a"]), 2, 4)), "abcd");
        assert_eq!(names(&keep_full_coverage(&rows(), kept, &keys(&["f"]), 2, 0)), "abcd");
    }
}
