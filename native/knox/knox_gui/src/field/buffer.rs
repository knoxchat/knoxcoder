// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The text of a field with its chips, selection and history. Knows nothing of drawing. All offsets are bytes.
//!
//! A chip (a file, a slash command) is a part of the text that the caret passes and an edit removes as a whole.

use std::ops::Range;
use std::rc::Rc;

use knox_view::input::CodeBlock;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Debug, PartialEq)]
pub struct Chip<T> {
    pub range: Range<usize>,
    pub value: T,
}

/// Where a key moves the caret. The rows of a wrapped line are known to the view, which gives an offset instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    Left,
    Right,
    WordLeft,
    WordRight,
    LineStart,
    LineEnd,
    Start,
    End,
}

#[derive(Clone, Debug, PartialEq)]
struct Snapshot<T> {
    text: String,
    chips: Vec<Chip<T>>,
    cards: Rc<Vec<CodeBlock>>,
    anchor: usize,
    head: usize,
}

impl<T> Snapshot<T> {
    fn new(text: String, chips: Vec<Chip<T>>, cards: Rc<Vec<CodeBlock>>) -> Self {
        let end = text.len();
        Self { text, chips, cards, anchor: end, head: end }
    }
}

/// Steps that can be undone, and how close together changes are one step, in milliseconds.
const DEPTH: usize = 100;
const GROUP_MS: i64 = 500;

#[derive(Clone, Debug)]
pub struct Buffer<T> {
    now: Snapshot<T>,
    /// What an input method composes at the moment.
    marked: Option<Range<usize>>,
    undo: Vec<Snapshot<T>>,
    redo: Vec<Snapshot<T>>,
    changed_at: Option<i64>,
}

impl<T> Default for Buffer<T> {
    fn default() -> Self {
        Self { now: Snapshot::new(String::new(), Vec::new(), Rc::default()), marked: None, undo: Vec::new(), redo: Vec::new(), changed_at: None }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum CharKind {
    Space,
    Word,
    Other,
}

fn kind(c: char) -> CharKind {
    match c {
        c if c.is_whitespace() => CharKind::Space,
        c if c.is_alphanumeric() || c == '_' => CharKind::Word,
        _ => CharKind::Other,
    }
}

/// The word, the gap or the signs at an offset, within its line.
pub fn word_at(text: &str, offset: usize) -> Range<usize> {
    let line = text[..offset].rfind('\n').map_or(0, |index| index + 1)..text[offset..].find('\n').map_or(text.len(), |index| offset + index);
    let (before, after) = (&text[line.start..offset], &text[offset..line.end]);
    let Some(at) = after.chars().next().or_else(|| before.chars().next_back()).map(kind) else { return offset..offset };
    let start = offset - before.chars().rev().take_while(|c| kind(*c) == at).map(char::len_utf8).sum::<usize>();
    start..offset + after.chars().take_while(|c| kind(*c) == at).map(char::len_utf8).sum::<usize>()
}

impl<T: Clone + PartialEq> Buffer<T> {
    pub fn text(&self) -> &str {
        &self.now.text
    }

    pub fn chips(&self) -> &[Chip<T>] {
        &self.now.chips
    }

    /// Code that stands above the text. The field does not show it, but takes it back with what is undone.
    pub fn cards(&self) -> &Rc<Vec<CodeBlock>> {
        &self.now.cards
    }

    pub fn head(&self) -> usize {
        self.now.head
    }

    pub fn selection(&self) -> Range<usize> {
        self.now.anchor.min(self.now.head)..self.now.anchor.max(self.now.head)
    }

    pub fn is_reversed(&self) -> bool {
        self.now.head < self.now.anchor
    }

    pub fn marked(&self) -> Option<Range<usize>> {
        self.marked.clone()
    }

    pub fn unmark(&mut self) {
        self.marked = None;
    }

    /// Other text, for example of another session. The caret goes to its end, and nothing before it can be undone.
    pub fn reset(&mut self, text: String, chips: Vec<Chip<T>>) {
        *self = Self { now: Snapshot::new(text, chips, Rc::default()), ..Self::default() };
    }

    /// Everything is another one, as one step that can be undone.
    pub fn replace_all(&mut self, text: String, chips: Vec<Chip<T>>, cards: Rc<Vec<CodeBlock>>, head: usize) {
        let before = std::mem::replace(&mut self.now, Snapshot::new(text, chips, cards));
        self.remember(before);
        self.marked = None;
        self.move_to(head, false);
    }

    fn remember(&mut self, before: Snapshot<T>) {
        self.undo.push(before);
        if self.undo.len() > DEPTH {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    /// The offset, or the nearer end of the chip or character that it is in.
    fn snap(&self, offset: usize) -> usize {
        let mut offset = offset.min(self.now.text.len());
        while !self.now.text.is_char_boundary(offset) {
            offset -= 1;
        }
        match self.now.chips.iter().find(|chip| chip.range.start < offset && offset < chip.range.end) {
            Some(chip) if offset - chip.range.start < chip.range.end - offset => chip.range.start,
            Some(chip) => chip.range.end,
            None => offset,
        }
    }

    /// Moves the caret; `extend` keeps the other end of the selection.
    pub fn move_to(&mut self, offset: usize, extend: bool) {
        self.now.head = self.snap(offset);
        if !extend {
            self.now.anchor = self.now.head;
        }
        self.changed_at = None;
    }

    pub fn select(&mut self, range: Range<usize>) {
        (self.now.anchor, self.now.head) = (self.snap(range.start), self.snap(range.end));
        self.changed_at = None;
    }

    /// The word, the gap or the chip at the offset, as a double click selects it.
    pub fn word_at(&self, offset: usize) -> Range<usize> {
        if let Some(chip) = self.now.chips.iter().find(|chip| chip.range.contains(&offset)) {
            return chip.range.clone();
        }
        let offset = self.snap(offset);
        let word = word_at(&self.now.text, offset);
        // Not into a chip beside it.
        let start = self.now.chips.iter().filter(|chip| chip.range.end <= offset).map(|chip| chip.range.end).fold(word.start, usize::max);
        let end = self.now.chips.iter().filter(|chip| chip.range.start >= offset).map(|chip| chip.range.start).fold(word.end, usize::min);
        start..end
    }

    /// The line at the offset, without its line break.
    pub fn line_at(&self, offset: usize) -> Range<usize> {
        let text = &self.now.text;
        let start = text[..offset].rfind('\n').map_or(0, |index| index + 1);
        start..text[offset..].find('\n').map_or(text.len(), |index| offset + index)
    }

    fn before(&self, offset: usize) -> usize {
        if let Some(chip) = self.now.chips.iter().find(|chip| chip.range.end == offset) {
            return chip.range.start;
        }
        self.now.text[..offset].graphemes(true).next_back().map_or(0, |cluster| offset - cluster.len())
    }

    fn after(&self, offset: usize) -> usize {
        if let Some(chip) = self.now.chips.iter().find(|chip| chip.range.start == offset) {
            return chip.range.end;
        }
        self.now.text[offset..].graphemes(true).next().map_or(offset, |cluster| offset + cluster.len())
    }

    fn kind_before(&self, offset: usize) -> Option<CharKind> {
        self.now.text[..offset].chars().next_back().map(kind)
    }

    fn kind_after(&self, offset: usize) -> Option<CharKind> {
        self.now.text[offset..].chars().next().map(kind)
    }

    pub fn target(&self, motion: Motion) -> usize {
        let head = self.now.head;
        let is_chip_end =
            |offset: usize, ahead: bool| self.now.chips.iter().any(|chip| if ahead { chip.range.start == offset } else { chip.range.end == offset });
        match motion {
            Motion::Left => self.before(head),
            Motion::Right => self.after(head),
            Motion::Start => 0,
            Motion::End => self.now.text.len(),
            Motion::LineStart => self.line_at(head).start,
            Motion::LineEnd => self.line_at(head).end,
            Motion::WordLeft => {
                let mut offset = head;
                while !is_chip_end(offset, false) && self.kind_before(offset) == Some(CharKind::Space) {
                    offset = self.before(offset);
                }
                if is_chip_end(offset, false) {
                    return self.before(offset);
                }
                let word = self.kind_before(offset);
                while word.is_some() && self.kind_before(offset) == word && !is_chip_end(offset, false) {
                    offset = self.before(offset);
                }
                offset
            }
            Motion::WordRight => {
                let mut offset = head;
                while !is_chip_end(offset, true) && self.kind_after(offset) == Some(CharKind::Space) {
                    offset = self.after(offset);
                }
                if is_chip_end(offset, true) {
                    return self.after(offset);
                }
                let word = self.kind_after(offset);
                while word.is_some() && self.kind_after(offset) == word && !is_chip_end(offset, true) {
                    offset = self.after(offset);
                }
                offset
            }
        }
    }

    /// An arrow key without Shift first goes to the end of a selection.
    pub fn move_by(&mut self, motion: Motion, extend: bool) {
        let selection = self.selection();
        let offset = match motion {
            Motion::Left if !extend && !selection.is_empty() => selection.start,
            Motion::Right if !extend && !selection.is_empty() => selection.end,
            _ => self.target(motion),
        };
        self.move_to(offset, extend);
    }

    /// Deletes the selection, or up to `offset` when there is none.
    pub fn delete_to(&mut self, offset: usize, now: i64) {
        if self.selection().is_empty() {
            self.now.anchor = self.snap(offset);
        }
        self.replace(None, "", now);
    }

    /// Replaces the range, else what an input method composes, else the selection. The caret goes behind the text.
    pub fn replace(&mut self, range: Option<Range<usize>>, text: &str, now: i64) -> Range<usize> {
        let range = range.or_else(|| self.marked.clone()).unwrap_or_else(|| self.selection());
        let is_grouped = self.marked.is_some() || self.changed_at.is_some_and(|at| now - at < GROUP_MS);
        self.marked = None;
        self.splice(range, text, None, now, is_grouped)
    }

    /// Puts a chip in the place of the range, and the caret behind it.
    pub fn insert_chip(&mut self, range: Range<usize>, label: &str, value: T, now: i64) {
        self.marked = None;
        self.splice(range, label, Some(value), now, false);
        self.changed_at = None;
    }

    /// Text that an input method still changes. `selected` is in it, from its start.
    pub fn replace_and_mark(&mut self, range: Option<Range<usize>>, text: &str, selected: Option<Range<usize>>, now: i64) {
        let inserted = self.replace(range, text, now);
        if let Some(selected) = selected {
            (self.now.anchor, self.now.head) = (self.snap(inserted.start + selected.start), self.snap(inserted.start + selected.end));
        }
        self.marked = (!inserted.is_empty()).then_some(inserted);
    }

    fn splice(&mut self, range: Range<usize>, text: &str, chip: Option<T>, now: i64, is_grouped: bool) -> Range<usize> {
        // All of the chips that the range touches.
        let mut range = self.snap(range.start)..self.snap(range.end.max(range.start));
        for chip in &self.now.chips {
            if chip.range.start < range.end && range.start < chip.range.end {
                range = range.start.min(chip.range.start)..range.end.max(chip.range.end);
            }
        }
        if range.is_empty() && text.is_empty() {
            self.now.anchor = self.now.head;
            return range;
        }
        if !is_grouped || self.undo.is_empty() {
            self.remember(self.now.clone());
        }
        self.redo.clear();
        self.changed_at = Some(now);
        self.now.text.replace_range(range.clone(), text);
        let inserted = range.start..range.start + text.len();
        self.now.chips.retain(|chip| chip.range.end <= range.start || chip.range.start >= range.end);
        for chip in self.now.chips.iter_mut().filter(|chip| chip.range.start >= range.end) {
            chip.range = chip.range.start - range.end + inserted.end..chip.range.end - range.end + inserted.end;
        }
        if let Some(value) = chip.filter(|_| !inserted.is_empty()) {
            let index = self.now.chips.iter().take_while(|chip| chip.range.end <= inserted.start).count();
            self.now.chips.insert(index, Chip { range: inserted.clone(), value });
        }
        (self.now.anchor, self.now.head) = (inserted.end, inserted.end);
        inserted
    }

    /// What was there before cannot be undone any more.
    pub fn forget_history(&mut self) {
        (self.undo, self.redo, self.changed_at) = (Vec::new(), Vec::new(), None);
    }

    /// The next change can be undone without this one, however soon it comes.
    pub fn end_step(&mut self) {
        self.changed_at = None;
    }

    /// Whether there is something to undo and to redo.
    pub fn has_steps(&self) -> (bool, bool) {
        (!self.undo.is_empty(), !self.redo.is_empty())
    }

    pub fn undo(&mut self) -> bool {
        self.marked = None;
        let Some(before) = self.undo.pop() else { return false };
        self.redo.push(std::mem::replace(&mut self.now, before));
        self.changed_at = None;
        true
    }

    pub fn redo(&mut self) -> bool {
        self.marked = None;
        let Some(after) = self.redo.pop() else { return false };
        self.undo.push(std::mem::replace(&mut self.now, after));
        self.changed_at = None;
        true
    }
}

/// UTF-16 units, in which the platforms count.
pub fn to_utf16(text: &str, offset: usize) -> usize {
    text[..offset].encode_utf16().count()
}

/// The offset of a UTF-16 position; one in the middle of a character is its start.
pub fn from_utf16(text: &str, units: usize) -> usize {
    let mut count = 0;
    for (index, c) in text.char_indices() {
        count += c.len_utf16();
        if count > units {
            return index;
        }
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buffer(text: &str) -> Buffer<u8> {
        let mut buffer = Buffer::default();
        buffer.reset(text.into(), Vec::new());
        buffer
    }

    /// `see [file] now`, with the chip in brackets.
    fn with_chip() -> Buffer<u8> {
        let mut buffer = buffer("see  now");
        buffer.insert_chip(4..4, "file", 1, 0);
        assert_eq!((buffer.text(), buffer.head(), buffer.chips()), ("see file now", 8, &[Chip { range: 4..8, value: 1 }][..]));
        buffer
    }

    #[test]
    fn a_character_of_several_code_points_is_one_step() {
        let mut buffer = buffer("a👨‍👩‍👧é");
        buffer.move_by(Motion::Left, false);
        buffer.move_by(Motion::Left, false);
        assert_eq!(buffer.head(), 1);
        buffer.delete_to(buffer.target(Motion::Right), 0);
        assert_eq!(buffer.text(), "aé");
    }

    #[test]
    fn words_and_lines() {
        let mut buffer = buffer("one two.three\n  four");
        let mut stops = Vec::new();
        for _ in 0..6 {
            buffer.move_by(Motion::WordLeft, false);
            stops.push(buffer.head());
        }
        assert_eq!(stops, [16, 8, 7, 4, 0, 0]);
        buffer.move_by(Motion::LineEnd, true);
        assert_eq!(buffer.selection(), 0..13);
        buffer.move_by(Motion::Right, false);
        assert_eq!(buffer.head(), 13, "to the end of the selection");
        buffer.move_by(Motion::WordRight, false);
        assert_eq!(buffer.head(), 20);
        assert_eq!((buffer.word_at(5), buffer.word_at(7), buffer.word_at(14), buffer.line_at(15)), (4..7, 7..8, 14..16, 14..20));
    }

    #[test]
    fn a_chip_is_passed_and_removed_as_a_whole() {
        let mut buffer = with_chip();
        buffer.move_by(Motion::Left, false);
        assert_eq!(buffer.head(), 4);
        buffer.move_by(Motion::WordRight, false);
        assert_eq!(buffer.head(), 8);
        buffer.move_to(5, false);
        assert_eq!(buffer.head(), 4, "never inside of it");
        assert_eq!(buffer.word_at(6), 4..8);
        buffer.replace(Some(0..3), "look at", 10_000);
        assert_eq!((buffer.text(), &buffer.chips()[0].range), ("look at file now", &(8..12)));
        buffer.select(9..14);
        buffer.replace(None, "", 20_000);
        assert_eq!((buffer.text(), buffer.chips().len()), ("look at ow", 0));
        assert!(buffer.undo());
        assert_eq!((buffer.text(), buffer.chips().len()), ("look at file now", 1));
    }

    #[test]
    fn typing_is_one_step_until_a_pause_or_a_move() {
        let mut buffer = buffer("");
        for (text, at) in [("a", 10_000), ("b", 10_100), ("c", 11_000)] {
            buffer.replace(None, text, at);
        }
        buffer.move_to(0, false);
        buffer.replace(None, "x", 11_100);
        assert_eq!(buffer.text(), "xabc");
        let mut texts = Vec::new();
        while buffer.undo() {
            texts.push(buffer.text().to_owned());
        }
        assert_eq!(texts, ["abc", "ab", ""]);
        assert!(buffer.redo() && buffer.redo());
        assert_eq!(buffer.text(), "abc");
        buffer.replace(None, "!", 12_000);
        assert!(!buffer.redo(), "a change drops what was undone");
    }

    #[test]
    fn an_input_method_replaces_what_it_composes() {
        let mut buffer = buffer("ab");
        buffer.move_to(1, false);
        buffer.replace_and_mark(None, "ni", Some(2..2), 0);
        buffer.replace_and_mark(None, "你", Some(3..3), 5000);
        assert_eq!((buffer.text(), buffer.marked(), buffer.head()), ("a你b", Some(1..4), 4));
        buffer.replace(None, "你好", 9000);
        assert_eq!((buffer.text(), buffer.marked()), ("a你好b", None));
        assert!(buffer.undo());
        assert_eq!(buffer.text(), "ab", "the whole composition is one step");
    }

    #[test]
    fn utf_16_offsets() {
        let text = "a😀b";
        assert_eq!([0, 1, 5, 6].map(|offset| to_utf16(text, offset)), [0, 1, 3, 4]);
        assert_eq!([0, 1, 2, 3, 4, 9].map(|units| from_utf16(text, units)), [0, 1, 1, 5, 6, 6]);
    }
}
