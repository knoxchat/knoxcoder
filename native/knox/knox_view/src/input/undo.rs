// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Undo and redo of the composer (`knoxGuiInput/undo.ts`).

use super::doc::Doc;

const DEPTH: usize = 100;
const GROUP_MS: i64 = 500;

#[derive(Clone, Debug, PartialEq)]
pub struct Undo {
    /// Documents, the oldest first.
    stack: Vec<Doc>,
    current: usize,
    last_at: i64,
}

impl Default for Undo {
    fn default() -> Self {
        Self::new(Doc::default())
    }
}

impl Undo {
    pub fn new(doc: Doc) -> Self {
        Self { stack: vec![doc], current: 0, last_at: 0 }
    }

    /// Changes within half a second of each other are one step.
    pub fn record(&mut self, doc: &Doc, now: i64) {
        if self.stack.get(self.current) == Some(doc) {
            return;
        }
        self.stack.truncate(self.current + 1);
        if self.current > 0 && now - self.last_at < GROUP_MS {
            self.stack.pop();
        }
        self.stack.push(doc.clone());
        if self.stack.len() > DEPTH + 1 {
            self.stack.remove(0);
        }
        self.current = self.stack.len() - 1;
        self.last_at = now;
    }

    pub fn undo(&mut self) -> Option<Doc> {
        self.go_to(self.current.checked_sub(1)?)
    }

    pub fn redo(&mut self) -> Option<Doc> {
        self.go_to(self.current + 1)
    }

    fn go_to(&mut self, index: usize) -> Option<Doc> {
        let doc = self.stack.get(index)?.clone();
        self.current = index;
        // The next change starts a step of its own.
        self.last_at = 0;
        Some(doc)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_is_grouped_and_a_change_drops_what_was_undone() {
        let doc = Doc::from_text;
        let mut undo = Undo::default();
        undo.record(&doc("a"), 10_000);
        undo.record(&doc("ab"), 10_100);
        undo.record(&doc("abc"), 11_000);
        undo.record(&doc("abc"), 12_000);
        assert_eq!(undo.undo(), Some(doc("ab")));
        assert_eq!(undo.undo(), Some(doc("")));
        assert_eq!(undo.undo(), None);
        assert_eq!(undo.redo(), Some(doc("ab")));
        undo.record(&doc("x"), 12_001);
        assert_eq!(undo.redo(), None);
        assert_eq!(undo.undo(), Some(doc("ab")));
    }

    #[test]
    fn a_hundred_steps_are_kept() {
        let mut undo = Undo::default();
        for n in 1..=150 {
            undo.record(&Doc::from_text(&n.to_string()), n * 1000);
        }
        assert_eq!(std::iter::from_fn(|| undo.undo()).last(), Some(Doc::from_text("50")));
    }
}
