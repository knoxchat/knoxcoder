use std::cmp::Ordering;
use std::ops::Range;
use std::sync::Arc;

use gpui_sum_tree::{Bias, ContextLessSummary, Item, SeekTarget, SumTree};

const LINES_PER_CHUNK: usize = 128;

/// Caches line lengths independently of the model's line ending.
pub(super) struct Utf16Offsets(SumTree<Chunk>);

#[derive(Clone)]
struct Chunk(Arc<[usize]>);

#[derive(Clone, Default)]
struct Totals {
    lines: usize,
    units: usize,
}

impl ContextLessSummary for Totals {
    fn zero() -> Self {
        Self::default()
    }

    fn add_summary(&mut self, other: &Self) {
        self.lines += other.lines;
        self.units += other.units;
    }
}

impl Item for Chunk {
    type Summary = Totals;

    fn summary(&self, (): ()) -> Totals {
        Totals { lines: self.0.len(), units: self.0.iter().sum() }
    }
}

struct Line(usize);

impl SeekTarget<'_, Totals, Totals> for Line {
    fn cmp(&self, totals: &Totals, (): ()) -> Ordering {
        self.0.cmp(&totals.lines)
    }
}

struct Offset {
    units: usize,
    eol_len: usize,
}

impl SeekTarget<'_, Totals, Totals> for Offset {
    fn cmp(&self, totals: &Totals, (): ()) -> Ordering {
        self.units.cmp(&(totals.units + totals.lines * self.eol_len))
    }
}

impl Utf16Offsets {
    pub(super) fn new(lines: &[String]) -> Self {
        Self(SumTree::from_iter(lines.chunks(LINES_PER_CHUNK).map(|lines| Chunk(lines.iter().map(|line| utf16_len(line)).collect())), ()))
    }

    pub(super) fn line_start(&self, line: usize, eol_len: usize) -> usize {
        if line == 0 {
            return 0;
        }
        let mut cursor = self.0.cursor::<Totals>(());
        cursor.seek(&Line(line), Bias::Right);
        let before = cursor.start();
        let within_chunk = cursor.item().map_or(0, |chunk| chunk.0[..line - before.lines].iter().sum());
        before.units + within_chunk + line * eol_len
    }

    /// Returns the line and its UTF-16 column. Offsets in a line ending land at the end of that line.
    pub(super) fn line_and_column(&self, offset: usize, eol_len: usize) -> (usize, usize) {
        let total = self.0.summary();
        let offset = offset.min(total.units + (total.lines - 1) * eol_len);
        let mut cursor = self.0.cursor::<Totals>(());
        cursor.seek(&Offset { units: offset, eol_len }, Bias::Right);
        let before = cursor.start();
        let mut remaining = offset - (before.units + before.lines * eol_len);
        let lengths = &cursor.item().expect("offset is within the model").0;
        for (index, &length) in lengths.iter().enumerate() {
            if remaining < length + eol_len {
                return (before.lines + index, remaining.min(length));
            }
            remaining -= length + eol_len;
        }
        unreachable!("the cursor selected the chunk containing the offset")
    }

    /// Rebuild the touched chunks and keep the summaries of the untouched subtrees.
    pub(super) fn replace<'a>(&mut self, range: Range<usize>, lines: impl Iterator<Item = &'a str>) {
        let mut first = self.0.cursor::<Totals>(());
        first.seek(&Line(range.start), Bias::Right);
        let first_start = first.start().lines;
        let first_lengths = &first.item().expect("edit starts on a model line").0;
        let mut new_lengths = lines.map(utf16_len);
        let first_new = new_lengths.next().expect("a replacement always leaves a line");
        let second_new = new_lengths.next();
        if range.len() == 1 && second_new.is_none() {
            let index = range.start - first_start;
            if first_lengths[index] == first_new {
                return;
            }
            let first_chunk = first_start == 0;
            let last_chunk = first_start + first_lengths.len() == self.0.summary().lines;
            // The tree can refresh its first and last chunks in place.
            if first_chunk || last_chunk {
                drop(first);
                let update = |chunk: &mut Chunk| Arc::make_mut(&mut chunk.0)[index] = first_new;
                if first_chunk {
                    self.0.update_first(update, ());
                } else {
                    self.0.update_last(update, ());
                }
                return;
            }
        }

        let mut last = self.0.cursor::<Totals>(());
        let (last_lengths, last_start) = if range.end <= first_start + first_lengths.len() {
            (first_lengths, first_start)
        } else {
            last.seek(&Line(range.end), Bias::Left);
            (&last.item().expect("edit ends on a model line").0, last.start().lines)
        };
        let last_end = last_start + last_lengths.len();
        let prefix = &first_lengths[..range.start - first_start];
        let suffix = &last_lengths[range.end - last_start..];
        let lengths: Vec<usize> = prefix.iter().copied().chain([first_new]).chain(second_new).chain(new_lengths).chain(suffix.iter().copied()).collect();
        drop(first);
        drop(last);
        // Balance the replacement chunks so a single inserted newline cannot leave a one-line chunk.
        let chunk_size = lengths.len().div_ceil(lengths.len().div_ceil(LINES_PER_CHUNK));
        let changed = SumTree::from_iter(lengths.chunks(chunk_size).map(|lengths| Chunk(Arc::from(lengths))), ());
        let mut cursor = self.0.cursor::<Totals>(());
        let mut updated = cursor.slice(&Line(first_start), Bias::Right);
        cursor.seek_forward(&Line(last_end), Bias::Right);
        updated.append(changed, ());
        updated.append(cursor.suffix(), ());
        drop(cursor);
        self.0 = updated;
    }
}

fn utf16_len(line: &str) -> usize {
    if line.is_ascii() { line.len() } else { line.encode_utf16().count() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_offsets_follow_chunk_boundaries_and_line_count_changes() {
        let mut lines: Vec<_> = (0..400).map(|line| format!("{line} é😀")).collect();
        let mut index = Utf16Offsets::new(&lines);
        for (range, replacement) in [(0..1, "x"), (127..259, "😀\n\nx"), (128..129, "one\ntwo\nthree"), (269..271, "😀"), (0..270, "é\n😀")] {
            index.replace(range.clone(), replacement.split('\n'));
            lines.splice(range, replacement.split('\n').map(String::from));
            for eol_len in [1, 2] {
                let mut expected = 0;
                for (line, text) in lines.iter().enumerate() {
                    assert_eq!(index.line_start(line, eol_len), expected, "line {line}");
                    let length = text.encode_utf16().count();
                    for column in 0..length + eol_len {
                        assert_eq!(index.line_and_column(expected + column, eol_len), (line, column.min(length)));
                    }
                    expected += length + eol_len;
                }
            }
        }
    }
}
