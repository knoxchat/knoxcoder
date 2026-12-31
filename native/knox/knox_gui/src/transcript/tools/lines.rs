// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Long texts in colours. Only the lines near those that show are drawn, so a tree of thousands costs no more than a short one.

use std::ops::Range;
use std::rc::Rc;

use gpui::{AnyElement, FontWeight, InteractiveElement, IntoElement, ParentElement, Rgba, SharedString, StatefulInteractiveElement, Styled, div, px, rgb};
use knox_view::tools::ansi::{DARK, LIGHT, Painted};

use super::super::Drawing;
use crate::look::fade;
use crate::rich_text::RichText;
use crate::ui::Ui;

/// Lines that are drawn as one text.
const BLOCK: usize = 50;

pub struct Lines {
    painted: Painted,
    /// Where each line starts, in bytes.
    starts: Vec<usize>,
}

impl Lines {
    pub fn new(painted: Painted) -> Self {
        let starts = std::iter::once(0).chain(painted.text.match_indices('\n').map(|(at, _)| at + 1)).collect();
        Self { painted, starts }
    }

    pub fn text(&self) -> &str {
        &self.painted.text
    }

    pub fn count(&self) -> usize {
        self.starts.len()
    }

    /// Without the last line end.
    fn bytes(&self, lines: Range<usize>) -> Range<usize> {
        let end = self.starts.get(lines.end).map_or(self.painted.text.len(), |next| next - 1);
        self.starts[lines.start]..end
    }

    /// Adds these lines to a text.
    pub fn push(&self, ui: &Ui, lines: Range<usize>, color: Rgba, text: &mut RichText) {
        let palette = if ui.kind.is_light() { &LIGHT } else { &DARK };
        let whole = self.bytes(lines);
        let mut at = whole.start;
        let first = self.painted.styles.partition_point(|(range, _)| range.end <= whole.start);
        for (range, style) in self.painted.styles[first..].iter().take_while(|(range, _)| range.start < whole.end) {
            let range = range.start.max(whole.start)..range.end.min(whole.end);
            text.push(&self.painted.text[at..range.start], ui.code_font.clone(), color);
            let own = style.color.map_or(color, |color| rgb(palette.rgb(color)));
            let own = if style.dim { fade(own, 0.65) } else { own };
            let weight = if style.bold { FontWeight::BOLD } else { ui.code_font.weight };
            text.push(&self.painted.text[range.clone()], gpui::Font { weight, ..ui.code_font.clone() }, own);
            at = range.end;
        }
        text.push(&self.painted.text[at..whole.end], ui.code_font.clone(), color);
    }
}

/// The blocks of lines to draw in a box of this height that is scrolled down by `offset`.
fn blocks_shown(count: usize, offset: f32, height: f32, row_height: f32) -> Range<usize> {
    let rows = |pixels: f32| (pixels.max(0.) / row_height) as usize;
    let blocks = count.div_ceil(BLOCK);
    let start = (rows(offset) / BLOCK).saturating_sub(1).min(blocks);
    start..(rows(offset + height) / BLOCK + 2).min(blocks)
}

impl Drawing<'_, '_> {
    /// A box of this height with all lines, which scrolls in both directions.
    pub(super) fn lines(&mut self, name: String, lines: &Lines, height: f32, size: f32) -> AnyElement {
        let ui = self.ui;
        let row_height = (size * 1.4).round();
        let scroll = self.scroll_of(name.clone(), false);
        let shown = blocks_shown(lines.count(), -f32::from(scroll.offset().y), height, row_height);
        let first = self.keys.next_of(lines.count().div_ceil(BLOCK));
        let color = ui.first(&["editor.foreground", "foreground"], 0xcccccc);
        let block = |block: usize| {
            let own = block * BLOCK..((block + 1) * BLOCK).min(lines.count());
            let mut text = RichText::new(size, row_height).without_wrapping();
            lines.push(ui, own, color, &mut text);
            Rc::new(text).draw(crate::rich_text::TextKey(first.0, first.1 + block), &ui.selection)
        };
        let space = |rows: usize| div().h(px(rows as f32 * row_height));
        let below = lines.count().saturating_sub(shown.end * BLOCK);
        let content =
            div().flex_none().px(px(12.)).py(px(8.)).child(space(shown.start * BLOCK)).children(shown.map(block).collect::<Vec<_>>()).child(space(below));
        div()
            .id(SharedString::from(name))
            .w_full()
            .h(px(height))
            .overflow_scroll()
            .track_scroll(&scroll)
            .child(div().flex().min_w_full().child(content))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use knox_view::tools::ansi::Color;

    use super::*;

    #[test]
    fn only_the_blocks_around_what_shows_are_drawn() {
        assert_eq!(blocks_shown(10, 0., 300., 15.), 0..1);
        assert_eq!(blocks_shown(5000, 0., 300., 15.), 0..2);
        assert_eq!(blocks_shown(5000, 15000., 300., 15.), 19..22);
        assert_eq!(blocks_shown(5000, 75000., 300., 15.), 99..100);
        assert_eq!(blocks_shown(5000, -40., 300., 15.), 0..2);
        // Fewer lines than when it was scrolled.
        assert_eq!(blocks_shown(20, 9000., 300., 15.), 1..1);
    }

    #[test]
    fn a_part_of_the_lines() {
        let mut painted = Painted::default();
        painted.push("one\ntwo ", Color::Foreground);
        painted.push("three\nfour", Color::RED);
        let lines = Lines::new(painted);
        assert_eq!(lines.count(), 3);
        let of = |range: Range<usize>| &lines.text()[lines.bytes(range)];
        assert_eq!((of(0..1), of(1..2), of(1..3), of(0..3)), ("one", "two three", "two three\nfour", "one\ntwo three\nfour"));
    }
}
