// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Shaped text of several lines: where an offset is, which offset is at a point, and the boxes behind a range.

use std::ops::Range;

use gpui::{App, Bounds, Pixels, Point, SharedString, TextAlign, TextRun, Window, WrappedLine, point, px, size};

/// Where a caret is. An offset at which a line wraps is the end of one row and the start of the next.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Place {
    pub offset: usize,
    pub ends_row: bool,
}

/// The offsets in a line at which it wraps.
fn wraps(line: &WrappedLine) -> impl Iterator<Item = usize> {
    line.wrap_boundaries.iter().map(|boundary| line.unwrapped_layout.runs[boundary.run_ix].glyphs[boundary.glyph_ix].index)
}

#[derive(Default)]
pub struct TextLines {
    lines: Vec<WrappedLine>,
    /// Of each line: its offset in the text, and the rows above it.
    starts: Vec<(usize, usize)>,
    pub rows: usize,
    pub row_height: Pixels,
}

impl TextLines {
    /// The lines wrap at `width`, unless it is `None`. Text that cannot be shaped is empty.
    pub fn shape(text: SharedString, font_size: f32, row_height: f32, runs: &[TextRun], width: Option<Pixels>, window: &Window) -> Self {
        let lines = window.text_system().shape_text(text, px(font_size), runs, width, None);
        let lines: Vec<WrappedLine> = lines.map(|lines| lines.into_iter().collect()).unwrap_or_default();
        let (mut starts, mut offset, mut rows) = (Vec::with_capacity(lines.len()), 0, 0);
        for line in &lines {
            starts.push((offset, rows));
            offset += line.len() + 1;
            rows += line.wrap_boundaries.len() + 1;
        }
        Self { lines, starts, rows, row_height: px(row_height) }
    }

    /// Paints the lines that `visible` shows. One that cannot be painted is left out; the next frame tries again.
    pub fn paint(&self, origin: Point<Pixels>, visible: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        for (line, (_, rows)) in self.lines.iter().zip(&self.starts) {
            let origin = origin + point(px(0.), self.row_height * *rows as f32);
            if origin.y < visible.bottom() && origin.y + self.row_height * (line.wrap_boundaries.len() + 1) as f32 > visible.top() {
                let _ = line.paint_background(origin, self.row_height, TextAlign::Left, None, window, cx);
                let _ = line.paint(origin, self.row_height, TextAlign::Left, None, window, cx);
            }
        }
    }

    pub fn height(&self) -> Pixels {
        self.row_height * self.rows.max(1) as f32
    }

    pub fn width(&self) -> Pixels {
        self.lines.iter().map(|line| line.unwrapped_layout.width).fold(px(0.), Pixels::max)
    }

    fn line_of(&self, offset: usize) -> usize {
        self.starts.partition_point(|(start, _)| *start <= offset).saturating_sub(1)
    }

    /// The top left corner of the caret, from the start of the text.
    pub fn position_of(&self, place: Place) -> Point<Pixels> {
        let index = self.line_of(place.offset);
        let (Some(line), Some((start, rows))) = (self.lines.get(index), self.starts.get(index)) else { return Point::default() };
        let offset = (place.offset - start).min(line.len());
        let (mut row, mut row_start) = (0, 0);
        for end in wraps(line).take_while(|end| *end < offset || *end == offset && !place.ends_row) {
            (row, row_start) = (row + 1, end);
        }
        let x = line.unwrapped_layout.x_for_index(offset) - line.unwrapped_layout.x_for_index(row_start);
        point(x, self.row_height * (rows + row) as f32)
    }

    /// The place nearest to a position, which may lie outside of the text.
    pub fn place_at(&self, position: Point<Pixels>) -> Place {
        if self.lines.is_empty() || position.y < px(0.) {
            return Place::default();
        }
        let row = (position.y / self.row_height) as usize;
        let index = self.starts.partition_point(|(_, rows)| *rows <= row).saturating_sub(1);
        let (line, (start, rows)) = (&self.lines[index], self.starts[index]);
        if row >= self.rows {
            return Place { offset: start + line.len(), ends_row: false };
        }
        let inside = point(position.x.max(px(0.)), position.y - self.row_height * rows as f32);
        let offset = line.closest_index_for_position(inside, self.row_height).unwrap_or_else(|end| end);
        Place { offset: start + offset, ends_row: wraps(line).nth(row - rows) == Some(offset) }
    }

    /// The two ends of the row that a place is in.
    pub fn row_at(&self, place: Place) -> [Place; 2] {
        let middle = self.position_of(place).y + self.row_height / 2.;
        [px(0.), px(f32::MAX)].map(|x| self.place_at(point(x, middle)))
    }

    /// The boxes of a range, one for each row that it touches. An empty line shows a little of a selection.
    pub fn boxes(&self, range: &Range<usize>) -> Vec<Bounds<Pixels>> {
        let mut boxes = Vec::new();
        for (line, (start, rows)) in self.lines.iter().zip(&self.starts) {
            let end = start + line.len();
            if range.start > end || range.end < *start || range.is_empty() {
                continue;
            }
            let has_break = range.end > end;
            let (from, to) = (range.start.max(*start) - start, range.end.min(end) - start);
            let mut row_start = 0;
            let row_ends =
                line.wrap_boundaries.iter().map(|boundary| line.unwrapped_layout.runs[boundary.run_ix].glyphs[boundary.glyph_ix].index).chain([line.len()]);
            for (row, row_end) in row_ends.enumerate() {
                let (left, right) = (from.max(row_start), to.min(row_end));
                let is_last = row_end == line.len();
                if left < right || is_last && has_break && left <= row_end {
                    let x = |index: usize| line.unwrapped_layout.x_for_index(index) - line.unwrapped_layout.x_for_index(row_start);
                    let left = x(left.min(row_end));
                    let right = x(right.max(row_start)).max(left) + if is_last && has_break { px(4.) } else { px(0.) };
                    let top = self.row_height * (rows + row) as f32;
                    boxes.push(Bounds::new(point(left, top), size(right - left, self.row_height)));
                }
                row_start = row_end;
            }
        }
        boxes
    }
}
