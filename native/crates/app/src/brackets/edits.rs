//! beforeEditPositionMapper.ts and combineTextEditInfos.ts: the edits between the bracket tree's parses and the
//! offsets before them.

use std::collections::VecDeque;

use super::length::Length;

/// `TextEditInfo`: the text from `start` to `end` (offsets before the edit) replaced by text of `new_length`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextEditInfo {
    pub start: Length,
    pub end: Length,
    pub new_length: Length,
}

/// `BeforeEditPositionMapper`: maps increasing offsets after edits, sorted and disjoint, to offsets before them.
pub struct BeforeEditPositionMapper<'a> {
    edits: &'a [TextEditInfo],
    next_edit: usize,
    delta_lines: isize,
    delta_columns: isize,
    /// The line, before the edits, whose columns `delta_columns` shifts.
    delta_line_in_old: Option<usize>,
}

impl<'a> BeforeEditPositionMapper<'a> {
    pub fn new(edits: &'a [TextEditInfo]) -> Self {
        BeforeEditPositionMapper { edits, next_edit: 0, delta_lines: 0, delta_columns: 0, delta_line_in_old: None }
    }

    pub fn offset_before_change(&mut self, offset: Length) -> Length {
        self.adjust_next_edit(offset);
        self.current_to_old(offset)
    }

    /// The length from `offset` to the next edit, none after the last one.
    pub fn distance_to_next_change(&mut self, offset: Length) -> Option<Length> {
        self.adjust_next_edit(offset);
        let next = self.edits.get(self.next_edit)?;
        Some(offset.until(self.old_to_current(next.start)))
    }

    fn old_to_current(&self, old: Length) -> Length {
        let lines = shift(old.lines, self.delta_lines);
        match self.delta_line_in_old == Some(old.lines) {
            true => Length::new(lines, shift(old.columns, self.delta_columns)),
            false => Length::new(lines, old.columns),
        }
    }

    fn current_to_old(&self, current: Length) -> Length {
        let lines = shift(current.lines, -self.delta_lines);
        match self.delta_line_in_old == Some(lines) {
            true => Length::new(lines, shift(current.columns, -self.delta_columns)),
            false => Length::new(lines, current.columns),
        }
    }

    fn adjust_next_edit(&mut self, offset: Length) {
        while let Some(edit) = self.edits.get(self.next_edit) {
            let end_after = self.old_to_current(edit.start + edit.new_length);
            if end_after > offset {
                break;
            }
            self.next_edit += 1;
            let end_before = self.old_to_current(edit.end);
            self.delta_lines += end_after.lines as isize - end_before.lines as isize;
            let previous_columns = if self.delta_line_in_old == Some(edit.end.lines) { self.delta_columns } else { 0 };
            self.delta_columns = previous_columns + end_after.columns as isize - end_before.columns as isize;
            self.delta_line_in_old = Some(edit.end.lines);
        }
    }
}

fn shift(value: usize, delta: isize) -> usize {
    value.checked_add_signed(delta).expect("an edit shifts no offset before the document start")
}

/// `combineTextEditInfos`: the edits from the text before `first` to the text after `second`.
pub fn combine_text_edit_infos(first: &[TextEditInfo], second: &[TextEditInfo]) -> Vec<TextEditInfo> {
    if first.is_empty() {
        return second.to_vec();
    }
    if second.is_empty() {
        return first.to_vec();
    }
    let mut s0_to_s1 = Mappings { queue: length_mappings(first).into(), current: None };
    s0_to_s1.current = s0_to_s1.queue.pop_front();
    let mut result: Vec<TextEditInfo> = Vec::new();
    let mut push_edit = |start: Length, end: Length, new_length: Length| match result.last_mut() {
        Some(last) if last.end == start => *last = TextEditInfo { start: last.start, end, new_length: last.new_length + new_length },
        _ => result.push(TextEditInfo { start, end, new_length }),
    };
    let mut s0_offset = Length::ZERO;
    // The last step copies what is left of the first edits.
    for s1_to_s2 in length_mappings(second).into_iter().map(Some).chain([None]) {
        let s0_items = s0_to_s1.take(s1_to_s2.map(|mapping| mapping.before));
        if let Some(mapping) = s1_to_s2.filter(|mapping| mapping.modified) {
            let s0_end = s0_offset + s0_items.iter().fold(Length::ZERO, |sum, item| sum + item.before);
            push_edit(s0_offset, s0_end, mapping.after);
            s0_offset = s0_end;
            continue;
        }
        for item in s0_items {
            let start = s0_offset;
            s0_offset = s0_offset + item.before;
            if item.modified {
                push_edit(start, s0_offset, item.after);
            }
        }
    }
    result
}

#[derive(Clone, Copy)]
struct LengthMapping {
    modified: bool,
    before: Length,
    after: Length,
}

impl LengthMapping {
    fn split_at(self, after: Length) -> (LengthMapping, Option<LengthMapping>) {
        let remaining = after.until(self.after);
        if remaining.is_zero() {
            return (self, None);
        }
        match self.modified {
            true => (LengthMapping { after, ..self }, Some(LengthMapping { modified: true, before: Length::ZERO, after: remaining })),
            false => (LengthMapping { modified: false, before: after, after }, Some(LengthMapping { modified: false, before: remaining, after: remaining })),
        }
    }
}

struct Mappings {
    queue: VecDeque<LengthMapping>,
    current: Option<LengthMapping>,
}

impl Mappings {
    /// `nextS0ToS1MapWithS1LengthOf`: the mappings covering the next `s1_length` after them, all the rest for none.
    fn take(&mut self, s1_length: Option<Length>) -> Vec<LengthMapping> {
        let Some(mut s1_length) = s1_length else {
            return self.current.take().into_iter().chain(self.queue.drain(..)).collect();
        };
        let mut result = Vec::new();
        while let Some(current) = self.current
            && !s1_length.is_zero()
        {
            let (item, remaining) = current.split_at(s1_length);
            result.push(item);
            s1_length = item.after.until(s1_length);
            self.current = remaining.or_else(|| self.queue.pop_front());
        }
        if !s1_length.is_zero() {
            result.push(LengthMapping { modified: false, before: s1_length, after: s1_length });
        }
        result
    }
}

fn length_mappings(edits: &[TextEditInfo]) -> Vec<LengthMapping> {
    let mut result = Vec::new();
    let mut last_offset = Length::ZERO;
    for edit in edits {
        let space = last_offset.until(edit.start);
        if !space.is_zero() {
            result.push(LengthMapping { modified: false, before: space, after: space });
        }
        result.push(LengthMapping { modified: true, before: edit.start.until(edit.end), after: edit.new_length });
        last_offset = edit.end;
    }
    result
}

#[cfg(test)]
mod tests;
