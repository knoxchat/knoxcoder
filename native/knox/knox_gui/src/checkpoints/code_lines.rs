// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Lines of code that are drawn one by one, for files that are too long to be one text.

use std::ops::Range;
use std::rc::Rc;

use gpui::{App, Bounds, Div, HighlightStyle, IntoElement, ParentElement, Pixels, Rgba, Styled, Window, canvas, div, px};

use crate::code::code_style;
use crate::look::Look;
use crate::rich_text::RichText;
use crate::shell::Highlighter;
use crate::widgets::{ScrollArea, Shift};

/// Space after a line that is longer than its room.
pub(super) const PADDING: f32 = 8.;
/// Above this a file is coloured line by line, so that its end costs as little as its start.
const LONG_FILE: usize = 5_000;

pub(super) fn line_height(look: &Look) -> f32 {
    (look.code_size * 1.5).round().max(20.)
}

/// The colours of lines.
#[derive(Default)]
pub(super) struct LineColors {
    highlighter: Option<Box<dyn Highlighter>>,
    /// The whole file, when a line has the colours that the lines before it give it.
    file: Option<Rc<Vec<String>>>,
}

impl LineColors {
    /// Each line by itself, as 2.x colours a comparison.
    pub(super) fn alone(highlighter: Option<Box<dyn Highlighter>>) -> Self {
        Self { highlighter, file: None }
    }

    pub(super) fn of_file(mut highlighter: Option<Box<dyn Highlighter>>, lines: &Rc<Vec<String>>) -> Self {
        let file = (lines.len() <= LONG_FILE).then(|| lines.clone());
        if let Some((highlighter, lines)) = highlighter.as_mut().zip(file.as_ref()) {
            highlighter.changed(lines, 0);
        }
        Self { highlighter, file }
    }

    pub(super) fn styles(&mut self, index: usize, line: &str) -> Vec<(Range<usize>, HighlightStyle)> {
        let Some(highlighter) = &mut self.highlighter else { return Vec::new() };
        if let Some(file) = &self.file {
            return highlighter.styles(file, index);
        }
        let lines = [line.to_owned()];
        highlighter.changed(&lines, 0);
        highlighter.styles(&lines, 0)
    }
}

/// One line of code. Its `words` have another ground.
pub(super) fn code_text(look: &Look, line: &str, styles: Vec<(Range<usize>, HighlightStyle)>, words: (&[Range<usize>], Rgba), wraps: bool) -> Rc<RichText> {
    let text = RichText::new(look.code_size, line_height(look));
    let mut text = if wraps { text } else { text.without_wrapping() };
    let base = code_style(look);
    let (words, ground) = words;
    let mut cuts: Vec<usize> = styles.iter().map(|(range, _)| range).chain(words).flat_map(|range| [range.start, range.end]).collect();
    cuts.extend([0, line.len()]);
    cuts.retain(|cut| line.is_char_boundary(*cut));
    cuts.sort_unstable();
    cuts.dedup();
    let mut styles = styles.into_iter().peekable();
    for part in cuts.windows(2).map(|ends| ends[0]..ends[1]) {
        while styles.next_if(|(range, _)| range.end <= part.start).is_some() {}
        let style = styles.peek().filter(|(range, _)| range.start <= part.start);
        let mut run = style.map_or_else(|| base.clone(), |(_, style)| base.clone().highlight(*style)).to_run(0);
        if words.iter().any(|word| word.start <= part.start && part.end <= word.end) {
            run.background_color = Some(ground.into());
        }
        text.push_run(&line[part], run);
    }
    Rc::new(text)
}

/// How wide a line is, in letters of a font whose letters are all as wide.
pub(super) fn letters(line: &str) -> usize {
    line.chars().map(|letter| if letter == '\t' { 4 } else { 1 + usize::from(letter as u32 >= 0x1100) }).sum()
}

/// Moves lines that do not wrap to the side, all of them together.
#[derive(Clone, Default)]
pub(super) struct SideScroll(Shift);

impl SideScroll {
    pub(super) fn reset(&self) {
        self.0.set_most(px(0.));
    }

    pub(super) fn draw_line(&self, text: impl IntoElement) -> Div {
        div().flex_1().min_w_0().overflow_hidden().child(div().relative().left(-self.0.at()).child(text))
    }

    /// Lets the list of the lines scroll to the side, too. The longest line has `longest` letters, and `room` is what is left for a line
    /// of the whole width.
    pub(super) fn moves(&self, list: ScrollArea, look: &Look, longest: usize, room: impl Fn(f32) -> f32 + 'static) -> ScrollArea {
        let (shift, font, code_size) = (self.0.clone(), look.code_font.clone(), look.code_size);
        let measure = move |bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App| {
            let system = window.text_system();
            let letter = system.advance(system.resolve_font(&font), px(code_size), 'm');
            let letter = letter.map_or(code_size * 0.6, |size| size.width.into());
            let most = longest as f32 * letter + PADDING - room(bounds.size.width.into());
            let before = shift.at();
            shift.set_most(px(if most < 1. { 0. } else { most }));
            if shift.at() != before {
                // The lines of this frame are still where there was less room.
                let view = window.current_view();
                window.defer(cx, move |_, cx| cx.notify(view));
            }
        };
        list.shifts(&self.0).child(canvas(measure, |_, (), _, _| ()).absolute().top_0().left_0().w_full().h_0())
    }
}
