//! smallImmutableSet.ts: a set of opening bracket ids as bits, keyed by one `DenseKeyProvider` for all languages.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// `DenseKeyProvider.getKey`: the bit of a `languageId:::text` bracket id, the same for the whole process.
pub fn key(id: &str) -> usize {
    static KEYS: OnceLock<Mutex<HashMap<String, usize>>> = OnceLock::new();
    let mut keys = KEYS.get_or_init(Mutex::default).lock().expect("no key lookup panics");
    let next = keys.len();
    *keys.entry(id.to_string()).or_insert(next)
}

/// Without trailing zero words, so equal sets compare equal.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BracketIds(Vec<u64>);

impl BracketIds {
    pub const EMPTY: BracketIds = BracketIds(Vec::new());

    pub fn of(ids: &[String]) -> Self {
        let mut set = BracketIds::default();
        for id in ids {
            set = set.add(key(id));
        }
        set
    }

    pub fn add(mut self, key: usize) -> Self {
        let word = key / 64;
        if self.0.len() <= word {
            self.0.resize(word + 1, 0);
        }
        self.0[word] |= 1 << (key % 64);
        self
    }

    pub fn has(&self, key: usize) -> bool {
        self.0.get(key / 64).is_some_and(|word| word & (1 << (key % 64)) != 0)
    }

    pub fn merge(&self, other: &BracketIds) -> BracketIds {
        let (longer, shorter) = if self.0.len() >= other.0.len() { (self, other) } else { (other, self) };
        let mut merged = longer.clone();
        for (word, other) in merged.0.iter_mut().zip(&shorter.0) {
            *word |= other;
        }
        merged
    }

    pub fn intersects(&self, other: &BracketIds) -> bool {
        self.0.iter().zip(&other.0).any(|(a, b)| a & b != 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// smallImmutableSet.test.ts "Basic".
    #[test]
    fn sets_of_the_same_ids_are_equal_whatever_the_order() {
        let empty = BracketIds::default();
        let items1 = empty.clone().add(key("set test:::item1"));
        let items12 = items1.clone().add(key("set test:::item2"));
        let items2 = empty.clone().add(key("set test:::item2"));
        let items21 = items2.clone().add(key("set test:::item1"));
        let items3 = empty.add(key("set test:::item3"));

        assert!(items12.intersects(&items1));
        assert!(items12.has(key("set test:::item1")));
        assert!(!items12.intersects(&items3));
        assert!(!items12.has(key("set test:::item3")));
        assert_eq!(items21, items12);
        assert_ne!(items21, items2);
    }

    /// smallImmutableSet.test.ts "Many Elements".
    #[test]
    fn a_set_holds_more_ids_than_one_word() {
        let mut set = BracketIds::default();
        for i in 0..100 {
            let key = key(&format!("many test:::item{i}"));
            if i % 2 == 0 {
                set = set.add(key);
            }
        }
        for i in 0..100 {
            assert_eq!(set.has(key(&format!("many test:::item{i}"))), i % 2 == 0);
        }
    }
}
