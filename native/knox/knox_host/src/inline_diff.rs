// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A change Knox proposes in an open editor: old lines stay in the text, in red, above the new ones in green, until the
//! user accepts or rejects them. This holds which lines are which; the window applies the edits and draws the lines.

use knox_types::{DiffLine, DiffLineType};
use knox_util::line_diff;
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// Lines of the text before the change, red.
    Old,
    /// Lines of the change, green.
    New,
}

/// Lines of one side, counted from 0.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub side: Side,
    pub lines: Range<usize>,
}

/// Red and green lines next to each other: what one Accept or Reject is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub lines: Range<usize>,
}

/// Whole lines to put in the place of `lines`, which is empty for lines to insert above `lines.start`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineEdit {
    pub lines: Range<usize>,
    pub text: Vec<String>,
}

/// An edit somebody else made in the document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Change {
    /// The lines of the replaced range's start and end.
    pub start: usize,
    pub end: usize,
    /// The line breaks in the new text.
    pub added: usize,
    /// The replaced range starts at the start of its line.
    pub from_line_start: bool,
    /// Nothing follows the new text in its line.
    pub to_line_end: bool,
    /// Nothing was replaced.
    pub inserted: bool,
}

#[derive(Clone, Debug)]
pub struct InlineDiff {
    /// The lines the change is for that are in the text now.
    region: Range<usize>,
    /// The next line of the region the stream is about.
    cursor: usize,
    /// Every line that came, until the stream ends.
    received: Option<Vec<DiffLine>>,
    /// Somebody else edited the region.
    touched: bool,
    /// In order, without gaps between those of one block.
    spans: Vec<Span>,
}

impl InlineDiff {
    pub fn new(region: Range<usize>) -> Self {
        Self { cursor: region.start, region, received: Some(Vec::new()), touched: false, spans: Vec::new() }
    }

    pub fn spans(&self) -> &[Span] {
        &self.spans
    }

    pub fn blocks(&self) -> Vec<Block> {
        let mut blocks: Vec<Block> = Vec::new();
        for span in &self.spans {
            match blocks.last_mut() {
                Some(block) if block.lines.end == span.lines.start => block.lines.end = span.lines.end,
                _ => blocks.push(Block { lines: span.lines.clone() }),
            }
        }
        blocks
    }

    pub fn span_at(&self, line: usize) -> Option<&Span> {
        let index = self.spans.partition_point(|span| span.lines.end <= line);
        self.spans.get(index).filter(|span| span.lines.start <= line)
    }

    /// The line the stream is at and the lines it has yet to reach.
    pub fn progress(&self) -> Option<(usize, Range<usize>)> {
        (self.received.is_some() && self.cursor < self.region.end).then(|| (self.cursor, self.cursor + 1..self.region.end))
    }

    /// The next line of the stream. `is_there` answers whether a line of the document has its text: after an edit of the
    /// user, the lines of the stream are looked for, so that none of the user's is taken for one of them.
    pub fn push(&mut self, line: DiffLine, is_there: impl Fn(usize) -> bool) -> Option<LineEdit> {
        if self.touched && line.kind != DiffLineType::New {
            match (self.cursor..self.region.end).find(|at| is_there(*at)) {
                Some(at) => self.cursor = at,
                None => return None,
            }
        }
        let at = self.cursor;
        let edit = match line.kind {
            DiffLineType::Same => None,
            DiffLineType::Old => {
                self.mark(Side::Old, at);
                None
            }
            DiffLineType::New => {
                self.insert_lines(at, 1);
                self.mark(Side::New, at);
                Some(LineEdit { lines: at..at, text: vec![line.line.clone()] })
            }
        };
        self.cursor = at + 1;
        self.region.end = self.region.end.max(self.cursor);
        self.received.as_mut()?.push(line);
        edit
    }

    /// The stream has ended. Models and the matching of their lines while they come make clumsy hunks, so the lines are
    /// compared again, unless somebody else worked on them meanwhile.
    pub fn finish(&mut self) -> Option<LineEdit> {
        let received = self.received.take()?;
        if self.touched {
            return None;
        }
        let side = |other: DiffLineType| received.iter().filter(|line| line.kind != other).map(|line| line.line.as_str()).collect::<Vec<_>>();
        let (old, new) = (side(DiffLineType::New), side(DiffLineType::Old));
        let result = line_diff::diff_lines(&old, &new);
        let start = self.region.start;
        self.spans.clear();
        for (index, line) in result.iter().enumerate() {
            match line.kind {
                DiffLineType::Same => {}
                DiffLineType::Old => self.mark(Side::Old, start + index),
                DiffLineType::New => self.mark(Side::New, start + index),
            }
        }
        let lines = start..self.cursor;
        self.region.end = self.region.end - self.cursor + start + result.len();
        self.cursor = start + result.len();
        (result != received).then(|| LineEdit { lines, text: result.into_iter().map(|line| line.line).collect() })
    }

    /// Accepts or rejects a block. The edits are in the order to apply them, the last lines first.
    pub fn resolve(&mut self, block: &Block, accept: bool) -> Vec<LineEdit> {
        self.settle(accept, |span| block.lines.start <= span.lines.start && span.lines.end <= block.lines.end)
    }

    /// Accepts or rejects everything there is.
    pub fn resolve_all(&mut self, accept: bool) -> Vec<LineEdit> {
        self.settle(accept, |_| true)
    }

    fn settle(&mut self, accept: bool, chosen: impl Fn(&Span) -> bool) -> Vec<LineEdit> {
        let (settled, kept) = std::mem::take(&mut self.spans).into_iter().partition::<Vec<_>, _>(chosen);
        self.spans = kept;
        let loser = if accept { Side::Old } else { Side::New };
        let edits: Vec<_> = settled.into_iter().rev().filter(|span| span.side == loser).map(|span| LineEdit { lines: span.lines, text: Vec::new() }).collect();
        for edit in &edits {
            let count = edit.lines.len();
            self.move_boundaries(|line| if line >= edit.lines.end { line - count } else { line.min(edit.lines.start) });
        }
        edits
    }

    /// The document or the change is gone: nothing is left to settle.
    pub fn forget(&mut self) {
        self.spans.clear();
        self.received = None;
    }

    /// Follows an edit of somebody else: what was typed between two lines of a span belongs to it, and what was typed
    /// before or after it does not.
    pub fn changed(&mut self, change: Change) {
        let Change { start, end, added, from_line_start, to_line_end, inserted } = change;
        let moved = |line: usize| line - end + start + added;
        let first = |line: usize| match line {
            line if line > end || (line == start && inserted && from_line_start) => moved(line),
            line if line <= start => line,
            // The line itself went, or what is left of it hangs on a line before the span.
            _ if added == 0 && !from_line_start => start + 1,
            _ => start + added,
        };
        let after = |line: usize| match line {
            line if line == start + 1 && inserted && to_line_end && !from_line_start => line,
            line if line > end => moved(line),
            line if line <= start => line,
            _ if added == 0 && !from_line_start => start + 1,
            _ => start + added,
        };
        if end >= self.region.start && start < self.region.end {
            self.touched = true;
        }
        for span in &mut self.spans {
            span.lines = first(span.lines.start)..after(span.lines.end);
        }
        self.spans.retain(|span| span.lines.start < span.lines.end);
        self.region = first(self.region.start)..after(self.region.end);
        self.cursor = after(self.cursor).max(self.region.start);
    }

    fn mark(&mut self, side: Side, line: usize) {
        match self.spans.last_mut() {
            Some(last) if last.side == side && last.lines.end == line => last.lines.end += 1,
            _ => self.spans.push(Span { side, lines: line..line + 1 }),
        }
    }

    fn insert_lines(&mut self, at: usize, count: usize) {
        self.move_boundaries(|line| if line > at { line + count } else { line });
    }

    fn move_boundaries(&mut self, to: impl Fn(usize) -> usize) {
        for span in &mut self.spans {
            span.lines = to(span.lines.start)..to(span.lines.end);
        }
        self.cursor = to(self.cursor);
        self.region = to(self.region.start)..to(self.region.end);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(kind: DiffLineType, text: &str) -> DiffLine {
        DiffLine { kind, line: text.to_owned() }
    }

    fn apply(text: &mut Vec<String>, edits: impl IntoIterator<Item = LineEdit>) {
        for edit in edits {
            text.splice(edit.lines, edit.text);
        }
    }

    /// `text` with each line's sign: ` `, `-` or `+`.
    fn shown(diff: &InlineDiff, text: &[String]) -> Vec<String> {
        let side =
            |index: usize| diff.spans().iter().find(|span| span.lines.contains(&index)).map_or(' ', |span| if span.side == Side::Old { '-' } else { '+' });
        text.iter().enumerate().map(|(index, line)| format!("{}{line}", side(index))).collect()
    }

    fn text(lines: &str) -> Vec<String> {
        lines.split_whitespace().map(str::to_owned).collect()
    }

    /// Streams the change of `text`'s `region`; a stream says `=a`, `-a` or `+a`.
    fn stream(text: &mut Vec<String>, region: Range<usize>, lines: &str) -> InlineDiff {
        let mut diff = InlineDiff::new(region);
        push(&mut diff, text, lines);
        diff
    }

    fn push(diff: &mut InlineDiff, text: &mut Vec<String>, lines: &str) {
        for item in lines.split_whitespace() {
            let kind = match &item[..1] {
                "=" => DiffLineType::Same,
                "-" => DiffLineType::Old,
                _ => DiffLineType::New,
            };
            let edit = diff.push(line(kind, &item[1..]), |at| text[at] == item[1..]);
            apply(text, edit);
        }
    }

    #[test]
    fn shows_old_lines_above_new_ones() {
        let mut file = text("a b c d");
        let mut diff = stream(&mut file, 0..4, "=a -b +B +B2 =c -d");
        assert_eq!(shown(&diff, &file), [" a", "-b", "+B", "+B2", " c", "-d"]);
        assert_eq!(diff.finish(), None, "the lines are where the comparison wants them");
        assert_eq!(diff.blocks(), [Block { lines: 1..4 }, Block { lines: 5..6 }]);
    }

    #[test]
    fn says_how_far_the_stream_is() {
        let mut file = text("a b c d e");
        let mut diff = InlineDiff::new(1..4);
        assert_eq!(diff.progress(), Some((1, 2..4)));
        push(&mut diff, &mut file, "+x =b");
        assert_eq!(diff.progress(), Some((3, 4..5)));
        push(&mut diff, &mut file, "=c =d");
        assert_eq!(diff.progress(), None);
    }

    #[test]
    fn compares_again_at_the_end() {
        let mut file = text("top a b c end");
        let mut diff = stream(&mut file, 1..4, "+a -a =b +x -c +c");
        assert_eq!(shown(&diff, &file), [" top", "+a", "-a", " b", "+x", "-c", "+c", " end"]);
        let edit = diff.finish();
        apply(&mut file, edit);
        assert_eq!(shown(&diff, &file), [" top", " a", " b", "+x", " c", " end"]);
    }

    #[test]
    fn settles_one_block_or_all() {
        let start = || {
            let mut file = text("a b c d");
            let mut diff = stream(&mut file, 0..4, "-a +A =b -c +C +C2 =d +e");
            assert_eq!(diff.finish(), None);
            (diff, file)
        };
        for (accept, expected) in [(true, "A b C C2 d e"), (false, "a b c d")] {
            let (mut diff, mut file) = start();
            apply(&mut file, diff.resolve_all(accept));
            assert_eq!((file, diff.blocks()), (text(expected), Vec::new()));
        }
        let (mut diff, mut file) = start();
        let block = diff.blocks().remove(1);
        apply(&mut file, diff.resolve(&block, true));
        assert_eq!(shown(&diff, &file), ["-a", "+A", " b", " C", " C2", " d", "+e"]);
        let block = diff.blocks().remove(0);
        apply(&mut file, diff.resolve(&block, false));
        assert_eq!(shown(&diff, &file), [" a", " b", " C", " C2", " d", "+e"]);
    }

    #[test]
    fn a_rejected_stream_leaves_the_old_text() {
        let mut file = text("a b c d");
        let mut diff = stream(&mut file, 0..4, "-a -b +X");
        apply(&mut file, diff.resolve_all(false));
        assert_eq!(file, text("a b c d"));
    }

    /// Replaces from one (line, column) to another as an editor does.
    fn type_text(diff: &mut InlineDiff, file: &mut Vec<String>, start: (usize, usize), end: (usize, usize), new: &str) {
        let replaced = format!("{}{new}{}", &file[start.0][..start.1], &file[end.0][end.1..]);
        let change = Change {
            start: start.0,
            end: end.0,
            added: new.matches('\n').count(),
            from_line_start: start.1 == 0,
            to_line_end: end.1 == file[end.0].len(),
            inserted: start == end,
        };
        file.splice(start.0..=end.0, replaced.split('\n').map(str::to_owned));
        diff.changed(change);
    }

    #[test]
    fn follows_what_the_user_types() {
        for (start, end, new, expected) in [
            // Around the block.
            ((0, 0), (0, 0), "x\n", vec![" x", " aa", "-bb", "+B1", "+B2", " cc"]),
            ((0, 2), (0, 2), "\nx", vec![" aa", " x", "-bb", "+B1", "+B2", " cc"]),
            ((1, 0), (1, 0), "x\n", vec![" aa", " x", "-bb", "+B1", "+B2", " cc"]),
            ((3, 2), (3, 2), "\nx", vec![" aa", "-bb", "+B1", "+B2", " x", " cc"]),
            ((4, 0), (4, 0), "x\n", vec![" aa", "-bb", "+B1", "+B2", " x", " cc"]),
            // In it.
            ((2, 1), (2, 1), "x", vec![" aa", "-bb", "+Bx1", "+B2", " cc"]),
            ((2, 1), (2, 1), "\n", vec![" aa", "-bb", "+B", "+1", "+B2", " cc"]),
            ((2, 2), (2, 2), "\nx", vec![" aa", "-bb", "+B1", "+x", "+B2", " cc"]),
            ((3, 0), (3, 2), "x\ny", vec![" aa", "-bb", "+B1", "+x", "+y", " cc"]),
            ((2, 0), (3, 0), "", vec![" aa", "-bb", "+B2", " cc"]),
            ((2, 0), (3, 2), "x", vec![" aa", "-bb", "+x", " cc"]),
            // Across its edges.
            ((0, 2), (1, 0), "", vec![" aabb", "+B1", "+B2", " cc"]),
            ((0, 0), (2, 0), "", vec!["+B1", "+B2", " cc"]),
            ((3, 0), (4, 0), "", vec![" aa", "-bb", "+B1", " cc"]),
            ((0, 0), (4, 2), "x", vec![" x"]),
        ] {
            let mut file = text("aa bb cc");
            let mut diff = stream(&mut file, 0..3, "=aa -bb +B1 +B2 =cc");
            diff.finish();
            type_text(&mut diff, &mut file, start, end, new);
            assert_eq!(shown(&diff, &file), expected, "{start:?} {end:?} {new:?}");
        }
    }

    #[test]
    fn typing_during_the_stream_keeps_the_lines_apart() {
        let mut file = text("a b c d");
        let mut diff = stream(&mut file, 0..4, "=a -b");
        // Above, where the stream was, and below, where it will be.
        type_text(&mut diff, &mut file, (0, 0), (0, 0), "mine\n");
        type_text(&mut diff, &mut file, (3, 0), (3, 0), "too\n");
        push(&mut diff, &mut file, "+B -c +C =d");
        assert_eq!(diff.finish(), None, "the user's lines stay");
        assert_eq!(shown(&diff, &file), [" mine", " a", "-b", "+B", " too", "-c", "+C", " d"]);
        apply(&mut file, diff.resolve_all(true));
        assert_eq!(file, text("mine a B too C d"));
    }

    #[test]
    fn a_region_can_be_empty_or_grow_at_the_end() {
        let mut file = text("a b");
        let mut diff = stream(&mut file, 1..1, "+x +y");
        assert_eq!(diff.finish(), None);
        assert_eq!(shown(&diff, &file), [" a", "+x", "+y", " b"]);
        apply(&mut file, diff.resolve_all(true));
        assert_eq!(file, text("a x y b"));
    }
}
