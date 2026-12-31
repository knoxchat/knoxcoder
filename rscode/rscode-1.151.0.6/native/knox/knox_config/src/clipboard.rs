// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The texts that were copied last, for `@clipboard` (`core/util/clipboardCache.ts`).

use knox_util::crypto;
use std::collections::VecDeque;

const MAX: usize = 30;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Copied {
    pub id: String,
    pub content: String,
}

/// From new to old.
#[derive(Debug, Default)]
pub struct Clipboard(VecDeque<Copied>);

impl Clipboard {
    /// Whether there is something new to show. A text that was copied before moves to the front; 2.x forgot it.
    pub fn add(&mut self, content: &str) -> bool {
        if content.is_empty() {
            return false;
        }
        self.0.retain(|copied| copied.content != content);
        self.0.truncate(MAX - 1);
        self.0.push_front(Copied { id: crypto::uuid(), content: content.into() });
        true
    }

    pub fn recent(&self, count: usize) -> impl Iterator<Item = &Copied> {
        self.0.iter().take(count)
    }

    /// The text with this id, which is then the first.
    pub fn select(&mut self, id: &str) -> Option<&str> {
        let at = self.0.iter().position(|copied| copied.id == id)?;
        let copied = self.0.remove(at)?;
        self.0.push_front(copied);
        self.0.front().map(|copied| copied.content.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_texts_are_kept() {
        let mut clipboard = Clipboard::default();
        assert!(!clipboard.add(""));
        for number in 0..40 {
            assert!(clipboard.add(&number.to_string()));
        }
        let texts = |clipboard: &Clipboard, count| clipboard.recent(count).map(|copied| copied.content.clone()).collect::<Vec<_>>();
        assert_eq!((texts(&clipboard, 2), texts(&clipboard, 99).len()), (vec!["39".into(), "38".into()], 30));

        assert!(clipboard.add("20"));
        let oldest = clipboard.recent(99).last().unwrap().id.clone();
        assert_eq!(clipboard.select(&oldest), Some("10"));
        assert_eq!((texts(&clipboard, 3), texts(&clipboard, 99).len()), (vec!["10".into(), "20".into(), "39".into()], 30));
        assert_eq!(clipboard.select("other"), None);
    }
}
