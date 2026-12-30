//! The text of an input element (base/browser/ui/inputbox/inputBox.ts; the find widget's textareas hold lines): the value, its selection
//! as the browser keeps it, and the element's own undo. The quick input and the Explorer's inline editor
//! each own one; workbench/input_box_view.rs draws it and maps keys to these edits.

/// Caret moves of a text input (macOS: Option+arrow by word, Cmd+Left and Right to the line's ends, Cmd+Up and
/// Down to the value's).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Motion {
    Left,
    Right,
    WordLeft,
    WordRight,
    Home,
    End,
    ValueStart,
    ValueEnd,
}

#[derive(Clone, Default, Debug)]
pub struct InputBox {
    pub value: String,
    /// Anchor and caret, char offsets into `value`.
    pub selection: (usize, usize),
    /// Values and selections before each edit, a run of typing as one step.
    undo_stack: Vec<(String, (usize, usize))>,
    redo_stack: Vec<(String, (usize, usize))>,
    typing: bool,
}

impl InputBox {
    pub fn new(value: String) -> InputBox {
        InputBox { value, ..InputBox::default() }
    }

    /// Assigning the element's value: the caret goes to its end.
    pub fn set_value(&mut self, value: String) {
        self.value = value;
        let end = self.len();
        self.selection = (end, end);
    }

    pub fn len(&self) -> usize {
        self.value.chars().count()
    }

    /// `setSelectionRange`, clamped to the value.
    pub fn select(&mut self, start: usize, end: usize) {
        let len = self.len();
        self.selection = (start.min(len), end.min(len));
    }

    pub fn selected_range(&self) -> std::ops::Range<usize> {
        self.selection.0.min(self.selection.1)..self.selection.0.max(self.selection.1)
    }

    /// Typing or pasting: the text replaces the selection (or `range`, char offsets) and the caret goes after it.
    pub fn insert(&mut self, range: Option<std::ops::Range<usize>>, text: &str) {
        let range = range.unwrap_or_else(|| self.selected_range());
        let typing = range.is_empty() && !text.is_empty();
        if !(typing && self.typing) {
            self.undo_stack.push((self.value.clone(), self.selection));
        }
        self.typing = typing;
        self.redo_stack.clear();
        let chars: Vec<char> = self.value.chars().collect();
        let end = range.end.min(chars.len());
        let start = range.start.min(end);
        self.value = chars[..start].iter().copied().chain(text.chars()).chain(chars[end..].iter().copied()).collect();
        let caret = start + text.chars().count();
        self.selection = (caret, caret);
    }

    /// Another replace of the edit just made, as at a second cursor: one undo takes back both, and the selection stays on
    /// its text.
    pub fn replace_too(&mut self, range: std::ops::Range<usize>, text: &str) {
        let chars: Vec<char> = self.value.chars().collect();
        self.value = chars[..range.start].iter().copied().chain(text.chars()).chain(chars[range.end..].iter().copied()).collect();
        let length = text.chars().count();
        let moved = |at: usize| if at >= range.end { at - range.len() + length } else { at.min(range.start + length) };
        self.selection = (moved(self.selection.0), moved(self.selection.1));
    }

    /// `pushStackElement`: the next edit is an undo step of its own.
    pub fn push_undo_stop(&mut self) {
        self.typing = false;
    }

    /// How many undo steps there are.
    pub fn undo_depth(&self) -> u32 {
        self.undo_stack.len() as u32
    }

    /// Moves the caret, or with `extend` the selection's moving end.
    pub fn move_caret(&mut self, motion: Motion, extend: bool) {
        let range = self.selected_range();
        let target = match motion {
            // Without shift an arrow collapses a selection to the side it points to.
            Motion::Left if !extend && !range.is_empty() => range.start,
            Motion::Right if !extend && !range.is_empty() => range.end,
            _ => self.motion_target(motion),
        };
        self.selection = if extend { (self.selection.0, target) } else { (target, target) };
        self.typing = false;
    }

    /// Cmd+Z and Shift+Cmd+Z in the input element.
    pub fn undo(&mut self, redo: bool) {
        let (from, to) = if redo { (&mut self.redo_stack, &mut self.undo_stack) } else { (&mut self.undo_stack, &mut self.redo_stack) };
        let Some((value, selection)) = from.pop() else { return };
        to.push((std::mem::replace(&mut self.value, value), self.selection));
        self.typing = false;
        self.selection = selection;
    }

    pub fn caret_at_end(&self) -> bool {
        let end = self.len();
        self.selection == (end, end)
    }

    /// Backspace and Delete with their word and line variants: the selection, else up to the motion's target.
    pub fn delete(&mut self, motion: Motion) {
        let range = self.selected_range();
        if range.is_empty() {
            let target = match motion {
                Motion::Left => {
                    let chars: Vec<char> = self.value.chars().collect();
                    crate::editor::graphemes::left_delete_offset(range.start.min(chars.len()), &chars)
                }
                _ => self.motion_target(motion),
            };
            self.insert(Some(target.min(range.start)..target.max(range.start)), "");
        } else {
            self.insert(Some(range), "");
        }
    }

    pub fn select_all(&mut self) {
        self.selection = (0, self.len());
    }

    /// A double click: the word at `index`.
    pub fn select_word_at(&mut self, index: usize) {
        self.selection = (index, index);
        self.move_caret(Motion::WordLeft, false);
        self.move_caret(Motion::WordRight, true);
    }

    pub fn selected_text(&self) -> String {
        let range = self.selected_range();
        self.value.chars().skip(range.start).take(range.len()).collect()
    }

    /// Returns `(clamped_char_index, byte_offset)` for `char_index` without allocating.
    fn char_offset_to_byte(&self, char_index: usize) -> (usize, usize) {
        let mut count = 0;
        for (byte, _) in self.value.char_indices() {
            if count == char_index {
                return (count, byte);
            }
            count += 1;
        }
        (count, self.value.len())
    }

    fn motion_target(&self, motion: Motion) -> usize {
        match motion {
            Motion::ValueStart => return 0,
            Motion::ValueEnd => return self.len(),
            _ => {}
        }
        let (caret, caret_byte) = self.char_offset_to_byte(self.selection.1);
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        match motion {
            Motion::Left => {
                let mut chars = self.value[..caret_byte].chars().rev();
                let Some(mut right) = chars.next() else { return caret };
                let mut at = caret - 1;
                for left in chars {
                    if crate::editor::graphemes::prev_char_length(&[left, right], 2) == 1 {
                        break;
                    }
                    right = left;
                    at -= 1;
                }
                at
            }
            Motion::Right => {
                let mut chars = self.value[caret_byte..].chars();
                let Some(mut left) = chars.next() else { return caret };
                let mut at = caret + 1;
                for right in chars {
                    if crate::editor::graphemes::next_char_length(&[left, right], 0) == 1 {
                        break;
                    }
                    left = right;
                    at += 1;
                }
                at
            }
            Motion::Home => self.value[..caret_byte].rfind('\n').map_or(0, |nl_byte| caret - self.value[nl_byte + 1..caret_byte].chars().count()),
            Motion::End => match self.value[caret_byte..].find('\n') {
                Some(rel_nl_byte) => caret + self.value[caret_byte..caret_byte + rel_nl_byte].chars().count(),
                None => caret + self.value[caret_byte..].chars().count(),
            },
            Motion::WordLeft => {
                let mut at = caret;
                let mut iter = self.value[..caret_byte].chars().rev().peekable();
                while iter.peek().is_some_and(|&c| !is_word(c)) {
                    iter.next();
                    at -= 1;
                }
                while iter.peek().is_some_and(|&c| is_word(c)) {
                    iter.next();
                    at -= 1;
                }
                at
            }
            Motion::WordRight => {
                let mut at = caret;
                let mut iter = self.value[caret_byte..].chars().peekable();
                while iter.peek().is_some_and(|&c| !is_word(c)) {
                    iter.next();
                    at += 1;
                }
                while iter.peek().is_some_and(|&c| is_word(c)) {
                    iter.next();
                    at += 1;
                }
                at
            }
            Motion::ValueStart | Motion::ValueEnd => unreachable!(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{InputBox, Motion};

    fn reference_motion_target(value: &str, caret: usize, motion: Motion) -> usize {
        let chars: Vec<char> = value.chars().collect();
        let caret = caret.min(chars.len());
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        match motion {
            Motion::Left if caret == 0 => 0,
            Motion::Left => caret - crate::editor::graphemes::prev_char_length(&chars, caret),
            Motion::Right if caret >= chars.len() => chars.len(),
            Motion::Right => caret + crate::editor::graphemes::next_char_length(&chars, caret),
            Motion::Home => chars[..caret].iter().rposition(|&c| c == '\n').map_or(0, |newline| newline + 1),
            Motion::End => chars[caret..].iter().position(|&c| c == '\n').map_or(chars.len(), |newline| caret + newline),
            Motion::ValueStart => 0,
            Motion::ValueEnd => chars.len(),
            Motion::WordLeft => {
                let mut at = caret;
                while at > 0 && !is_word(chars[at - 1]) {
                    at -= 1;
                }
                while at > 0 && is_word(chars[at - 1]) {
                    at -= 1;
                }
                at
            }
            Motion::WordRight => {
                let mut at = caret;
                while at < chars.len() && !is_word(chars[at]) {
                    at += 1;
                }
                while at < chars.len() && is_word(chars[at]) {
                    at += 1;
                }
                at
            }
        }
    }

    #[test]
    fn motion_target_matches_char_slice_reference_on_multiline_utf8() {
        let sample = "zażółć gęślą_jaźń!\n\n日本語 foo_bar 🚀✨ -- baz\nlast line";
        let len = sample.chars().count();
        let motions = [
            Motion::Left,
            Motion::Right,
            Motion::WordLeft,
            Motion::WordRight,
            Motion::Home,
            Motion::End,
            Motion::ValueStart,
            Motion::ValueEnd,
        ];
        // Include out-of-bounds caret positions to verify clamping matches too.
        for caret in 0..=len + 2 {
            let mut input = InputBox::new(sample.to_string());
            input.selection = (caret, caret);
            for motion in motions {
                assert_eq!(
                    input.motion_target(motion),
                    reference_motion_target(sample, caret, motion),
                    "mismatch for motion {motion:?} at caret {caret}"
                );
            }
        }
    }

    #[test]
    fn move_caret_and_selection_on_multiline_utf8() {
        let mut input = InputBox::new("a😀b\nc🚀_d e".to_string());
        input.selection = (0, 0);

        input.move_caret(Motion::Right, false);
        assert_eq!(input.selection, (1, 1));
        input.move_caret(Motion::End, false);
        assert_eq!(input.selection, (3, 3));
        input.move_caret(Motion::Right, false);
        assert_eq!(input.selection, (4, 4));
        input.move_caret(Motion::WordRight, true);
        assert_eq!(input.selection, (4, 5)); // "c"
        input.move_caret(Motion::WordRight, true);
        assert_eq!(input.selection, (4, 8)); // "c🚀_d"
        assert_eq!(input.selected_text(), "c🚀_d");
        // Collapsing selection with Left goes to selection start.
        input.move_caret(Motion::Left, false);
        assert_eq!(input.selection, (4, 4));
        input.move_caret(Motion::ValueEnd, false);
        assert_eq!(input.selection, (10, 10));
        input.move_caret(Motion::Home, false);
        assert_eq!(input.selection, (4, 4));
        input.move_caret(Motion::ValueStart, false);
        assert_eq!(input.selection, (0, 0));
    }

    #[test]
    fn caret_motion_steps_by_thai_grapheme_clusters() {
        let mut input = InputBox::default();
        input.set_value("ที่นี่".into());
        input.selection = (0, 0);

        input.move_caret(Motion::Right, false);
        assert_eq!(input.selection.1, 3);
        input.move_caret(Motion::Right, false);
        assert_eq!(input.selection.1, 6);

        input.move_caret(Motion::Left, false);
        assert_eq!(input.selection.1, 3);
        input.move_caret(Motion::Left, false);
        assert_eq!(input.selection.1, 0);

        // Backspace removes one combining codepoint, while forward Delete deletes the whole cluster.
        input.selection = (3, 3);
        input.delete(Motion::Left);
        assert_eq!(input.value, "ทีนี่");

        input.selection = (0, 0);
        input.delete(Motion::Right);
        assert_eq!(input.value, "นี่");
    }
}
