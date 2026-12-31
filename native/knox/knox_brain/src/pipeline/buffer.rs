// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! M₁, what came in during a turn (`SensoryBuffer.ts`, MEM-33): the message, and what the user typed in the editor meanwhile. The next
//! turn turns the working memory to it.

use knox_util::{clock, js};

#[derive(Clone, Debug, Default)]
pub struct Buffer {
    texts: Vec<String>,
    last_ms: i64,
}

impl Buffer {
    pub fn add(&mut self, text: &str) {
        let text = js::trim(text);
        if !text.is_empty() {
            self.texts.push(text.into());
            self.last_ms = clock::now_ms();
        }
    }

    /// All of it, and none is left.
    pub fn take(&mut self) -> Option<String> {
        (!self.texts.is_empty()).then(|| std::mem::take(&mut self.texts).join("\n"))
    }

    /// What was typed is over after `quiet_ms` (`sensory_buffer_ms`). 0, the default, waits for the turn.
    pub fn take_quiet(&mut self, quiet_ms: f64) -> Option<String> {
        let is_quiet = quiet_ms > 0.0 && (clock::now_ms() - self.last_ms) as f64 >= quiet_ms;
        if is_quiet { self.take() } else { None }
    }

    /// Estimated, for the Memory page.
    pub fn tokens(&self) -> usize {
        let breaks = self.texts.len().saturating_sub(1);
        (self.texts.iter().map(|text| js::len(text)).sum::<usize>() + breaks).div_ceil(4)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_holds_a_turn_until_the_next_one() {
        let mut buffer = Buffer::default();
        assert_eq!((buffer.take(), buffer.tokens()), (None, 0));
        buffer.add(" first ");
        buffer.add("  ");
        buffer.add("second");
        assert_eq!(buffer.tokens(), 3);
        assert_eq!(buffer.take().as_deref(), Some("first\nsecond"));
        assert_eq!((buffer.take(), buffer.tokens()), (None, 0));
    }

    #[test]
    fn a_pause_ends_it_only_when_that_is_set() {
        let mut buffer = Buffer::default();
        clock::set_for_test(Some(1_000));
        buffer.add("typed");
        clock::set_for_test(Some(1_100));
        assert_eq!((buffer.take_quiet(0.0), buffer.take_quiet(150.0)), (None, None));
        clock::set_for_test(Some(1_150));
        assert_eq!(buffer.take_quiet(150.0).as_deref(), Some("typed"));
        clock::set_for_test(None);
    }
}
