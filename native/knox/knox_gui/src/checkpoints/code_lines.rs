// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Lines of code that are drawn one by one, for files that are too long to be one text.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, Div, EntityId, HighlightStyle, Hitbox, HitboxBehavior, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Rgba, ScrollEvent, Stateful, Styled, Window, canvas, div, fill, point, px, size,
};

use crate::code::code_style;
use crate::look::{Look, fade};
use crate::rich_text::RichText;
use crate::shell::Highlighter;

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

/// Scrolls lines that do not wrap to the side, all of them together.
#[derive(Clone, Default)]
pub(super) struct SideScroll {
    /// Where it is, and the most that it can be.
    at: Rc<Cell<(f32, f32)>>,
    grabbed: Rc<Cell<Option<Pixels>>>,
}

impl SideScroll {
    pub(super) fn reset(&self) {
        self.at.set((0., 0.));
    }

    pub(super) fn draw_line(&self, text: impl IntoElement) -> Div {
        div().flex_1().min_w_0().overflow_hidden().child(div().relative().left(px(-self.at.get().0)).child(text))
    }

    /// The wheel, with Shift or on a touchpad to the side.
    pub(super) fn on_wheel(&self, list: Stateful<Div>, view: EntityId) -> Stateful<Div> {
        let at = self.at.clone();
        list.on_scroll(move |event: &ScrollEvent, window, cx| {
            let delta = event.delta.pixel_delta(window.line_height());
            let by = if event.modifiers.shift && delta.x == px(0.) { delta.y } else { delta.x };
            if event.modifiers.shift || by.abs() > delta.y.abs() {
                let (now, most) = at.get();
                at.set(((now - f32::from(by)).clamp(0., most), most));
                cx.notify(view);
            }
        })
    }

    /// The scrollbar below the lines. Nothing shows when all of them fit: the longest one has `longest` letters, and `room` is what is
    /// left for a line of the whole width.
    pub(super) fn bar(&self, look: &Look, longest: usize, room: impl Fn(f32) -> f32 + 'static) -> AnyElement {
        const HEIGHT: f32 = 6.;
        let color = (look.theme)("scrollbarSlider.background").unwrap_or_else(|| fade(look.muted(), 0.4));
        let Self { at, grabbed } = self.clone();
        let (font, code_size) = (look.code_font.clone(), look.code_size);
        let shown = at.clone();
        let measure = move |bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App| {
            let system = window.text_system();
            let letter = system.advance(system.resolve_font(&font), px(code_size), 'm');
            let letter = letter.map_or(code_size * 0.6, |size| size.width.into());
            let most = (longest as f32 * letter + PADDING - room(bounds.size.width.into())).max(0.);
            let now = shown.get().0;
            shown.set((now.min(most), most));
            if now > most {
                // The lines of this frame are still where there was less room.
                let view = window.current_view();
                window.defer(cx, move |_, cx| cx.notify(view));
            }
            window.insert_hitbox(bounds, HitboxBehavior::Normal)
        };
        let paint = move |bounds: Bounds<Pixels>, hitbox: Hitbox, window: &mut Window, _: &mut App| {
            let ((now, most), width) = (at.get(), f32::from(bounds.size.width));
            if most < 1. || width <= 0. {
                return;
            }
            let length = (width * width / (width + most)).max(24.).min(width);
            let ratio = most / (width - length).max(1.);
            let thumb = Bounds::new(bounds.origin + point(px(now / ratio), px(0.)), size(px(length), px(HEIGHT)));
            window.paint_quad(fill(thumb, color).corner_radii(px(HEIGHT / 2.)));
            let (view, left) = (window.current_view(), bounds.origin.x);
            window.on_mouse_event({
                let grabbed = grabbed.clone();
                move |event: &MouseDownEvent, phase, window, cx| {
                    if phase.bubble() && event.button == MouseButton::Left && hitbox.is_hovered(window) {
                        cx.stop_propagation();
                        let is_on_thumb = thumb.contains(&event.position);
                        grabbed.set(Some(if is_on_thumb { event.position.x - thumb.origin.x } else { px(length / 2.) }));
                    }
                }
            });
            window.on_mouse_event({
                let grabbed = grabbed.clone();
                move |event: &MouseMoveEvent, phase, _, cx| {
                    let Some(held) = grabbed.get().filter(|_| phase.capture()) else { return };
                    if event.dragging() {
                        at.set(((f32::from(event.position.x - held - left) * ratio).clamp(0., most), most));
                    } else {
                        grabbed.set(None);
                    }
                    cx.stop_propagation();
                    cx.notify(view);
                }
            });
            window.on_mouse_event(move |_: &MouseUpEvent, phase, _, _| {
                if phase.capture() {
                    grabbed.set(None);
                }
            });
        };
        canvas(measure, paint).flex_none().w_full().h(px(HEIGHT)).into_any_element()
    }
}
