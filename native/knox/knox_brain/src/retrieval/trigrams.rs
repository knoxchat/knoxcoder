// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Runs of three characters, for texts that share no whole word: a part of a name, a typo.

use knox_util::js;
use std::cmp::Ordering;

/// The distinct runs of a text, sorted, each packed into one number.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Trigrams(Vec<u64>);

impl Trigrams {
    /// White space counts as one space, and there is one at each end.
    pub fn of(text: &str) -> Self {
        let mut units: Vec<u16> = vec![u16::from(b' ')];
        for word in text.split(js::is_space).filter(|word| !word.is_empty()) {
            units.extend(word.encode_utf16());
            units.push(u16::from(b' '));
        }
        let mut runs: Vec<u64> = units.windows(3).map(|run| run.iter().fold(0, |packed, unit| packed << 16 | u64::from(*unit))).collect();
        runs.sort_unstable();
        runs.dedup();
        Self(runs)
    }

    pub const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The Jaccard similarity.
    pub fn similarity(&self, other: &Self) -> f64 {
        if self.is_empty() || other.is_empty() {
            return 0.0;
        }
        let (mut at, mut there, mut shared) = (0, 0, 0);
        while at < self.0.len() && there < other.0.len() {
            match self.0[at].cmp(&other.0[there]) {
                Ordering::Less => at += 1,
                Ordering::Greater => there += 1,
                Ordering::Equal => {
                    shared += 1;
                    at += 1;
                    there += 1;
                }
            }
        }
        f64::from(shared) / (self.0.len() + other.0.len() - shared as usize) as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_are_compared_by_their_runs() {
        assert_eq!(Trigrams::of("ab").0.len(), 2);
        assert_eq!(Trigrams::of("a \n b"), Trigrams::of(" a b "));
        assert!(Trigrams::of(" \n").is_empty() && Trigrams::of("").is_empty());
        assert_eq!(Trigrams::of("jwt").similarity(&Trigrams::of("jwt")), 1.0);
        assert_eq!(Trigrams::of("jwt").similarity(&Trigrams::of("")), 0.0);
        assert_eq!(Trigrams::of("abc").similarity(&Trigrams::of("abd")), 0.2);
        assert_eq!(Trigrams::of("登录").0.len(), 2);
    }
}
