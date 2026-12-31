// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Levenshtein distance of texts in UTF-16 units, as the package `fastest-levenshtein` counts it.

use knox_util::js;

/// How much the lengths go into the largest distance that still counts as similar.
#[derive(Clone, Copy)]
pub(super) enum RelativeTo {
    Longer,
    Shorter,
}

/// Whether `distance(a, b) / length <= limit`. False for two empty texts, as `0 / 0` is not a number.
pub(super) fn within(a: &str, b: &str, limit: f64, relative_to: RelativeTo) -> bool {
    let (a_len, b_len) = (js::len(a), js::len(b));
    let length = match relative_to {
        RelativeTo::Longer => a_len.max(b_len),
        RelativeTo::Shorter => a_len.min(b_len),
    } as f64;
    // The distance is at least the difference in length, which saves the count for most pairs.
    a_len.abs_diff(b_len) as f64 / length <= limit && distance(a, b) as f64 / length <= limit
}

fn distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<u16>, Vec<u16>) = (a.encode_utf16().collect(), b.encode_utf16().collect());
    let start = a.iter().zip(&b).take_while(|(a, b)| a == b).count();
    let end = a[start..].iter().rev().zip(b[start..].iter().rev()).take_while(|(a, b)| a == b).count();
    let (a, b) = (&a[start..a.len() - end], &b[start..b.len() - end]);

    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (at, a) in a.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = at + 1;
        for (at, b) in b.iter().enumerate() {
            let substituted = diagonal + usize::from(a != b);
            diagonal = row[at + 1];
            row[at + 1] = substituted.min(diagonal + 1).min(row[at] + 1);
        }
    }
    row[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_edits() {
        for (a, b, edits) in [("", "", 0), ("", "abc", 3), ("kitten", "sitting", 3), ("flaw", "lawn", 2), ("a😀", "a", 2), ("same", "same", 0), ("ab", "ba", 2)]
        {
            assert_eq!(distance(a, b), edits, "{a:?} {b:?}");
            assert_eq!(distance(b, a), edits, "{b:?} {a:?}");
        }
    }

    #[test]
    fn compares_with_the_length() {
        assert!(within("kitten", "sitting", 0.43, RelativeTo::Longer));
        assert!(!within("kitten", "sitting", 0.43, RelativeTo::Shorter));
        assert!(!within("", "", 1.0, RelativeTo::Longer));
        assert!(!within("", "a", 1.0, RelativeTo::Shorter));
    }
}
