// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The longest common subsequence of lines, for merging and blame. There can be several of the same length; this is the one
//! that 2.x takes, so that both give the same merges and the same blame.

use std::collections::HashMap;

/// Pairs of lines that are compared at most, which takes a second and 64 MB. 2.x ran out of memory long before.
const LIMIT: usize = 1 << 29;

/// The lines that both texts have, as pairs of their positions. `None` when the texts are too large to compare.
pub fn matches(a: &[&str], b: &[&str]) -> Option<Vec<(usize, usize)>> {
    let same_end = a.iter().rev().zip(b.iter().rev()).take_while(|(a, b)| a == b).count();
    let end = (1..=same_end).map(|back| (a.len() - back, b.len() - back));
    let (a, b) = (&a[..a.len() - same_end], &b[..b.len() - same_end]);
    if a.len().checked_mul(b.len())? > LIMIT {
        return None;
    }
    let mut numbers = HashMap::new();
    let mut number = |line| {
        let next = numbers.len();
        *numbers.entry(line).or_insert(next)
    };
    let [a, b] = [a, b].map(|lines| lines.iter().copied().map(&mut number).collect::<Vec<usize>>());

    // One bit for each pair: whether the walk back goes on in `b`.
    let mut in_b = vec![0u64; (a.len() * b.len()).div_ceil(64)];
    let mut row = vec![0u32; b.len() + 1];
    for (at_a, line) in a.iter().enumerate() {
        let mut diagonal = 0;
        for (at_b, other) in b.iter().enumerate() {
            let (above, before) = (row[at_b + 1], row[at_b]);
            if before >= above {
                let bit = at_a * b.len() + at_b;
                in_b[bit / 64] |= 1 << (bit % 64);
            }
            row[at_b + 1] = if line == other { diagonal + 1 } else { above.max(before) };
            diagonal = above;
        }
    }
    let mut pairs: Vec<(usize, usize)> = end.collect();
    let (mut left_a, mut left_b) = (a.len(), b.len());
    while left_a > 0 && left_b > 0 {
        let bit = (left_a - 1) * b.len() + left_b - 1;
        if a[left_a - 1] == b[left_b - 1] {
            (left_a, left_b) = (left_a - 1, left_b - 1);
            pairs.push((left_a, left_b));
        } else if in_b[bit / 64] >> (bit % 64) & 1 == 1 {
            left_b -= 1;
        } else {
            left_a -= 1;
        }
    }
    pairs.reverse();
    Some(pairs)
}

#[cfg(test)]
mod tests {
    use super::matches;
    use crate::testing::fixture;
    use serde_json::Value;

    #[test]
    fn of_equal_ways_it_takes_that_of_2_x() {
        for case in fixture("lines-2x.json")["matches"].as_array().unwrap() {
            // One letter for each line.
            let [a, b] = ["a", "b"].map(|key| case[key].as_str().unwrap().split("").filter(|line| !line.is_empty()).collect::<Vec<_>>());
            let mut from = vec![Value::Null; b.len()];
            for (at_a, at_b) in matches(&a, &b).unwrap() {
                assert_eq!(a[at_a], b[at_b]);
                from[at_b] = at_a.into();
            }
            assert_eq!(Value::from(from), case["from"], "{case}");
        }
    }

    #[test]
    fn texts_without_end_are_not_compared() {
        let (a, b) = (vec!["a"; 40_000], vec!["b"; 40_000]);
        assert_eq!(matches(&a, &b), None);
        // Large files that differ only at the start are fine.
        assert_eq!(matches(&["x"].iter().chain(&a).copied().collect::<Vec<_>>(), &a).unwrap().len(), a.len());
    }
}
