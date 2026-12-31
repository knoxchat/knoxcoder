// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Lays out and paints the text of a field.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ContentMask, Element, ElementId, ElementInputHandler, Entity, GlobalElementId, InspectorElementId, LayoutId,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollEvent, SharedString, Size, Style, TextRun, UnderlineStyle, Window, fill, point, px, relative, size,
};

use super::{CoverChip, FieldStyle, TextField};
use crate::text_lines::{Place, TextLines};
use knox_view::input::doc::Inline;

/// Stands for a character of a password.
pub const DOT: char = '•';

/// What a chip's box adds on each side of its text.
const CHIP_PADDING: f32 = 2.;
const CARET_WIDTH: f32 = 1.;

/// The shaped lines and where they were drawn last.
#[derive(Default)]
pub struct Layout {
    /// The revision and the width that the lines are for.
    shaped: Option<(u64, Option<Pixels>)>,
    pub text: TextLines,
    /// The top left corner of the text in the window, scrolled as it is.
    pub origin: Point<Pixels>,
    scroll: Point<Pixels>,
    pub caret: Option<Bounds<Pixels>>,
    /// The next frame scrolls to the caret.
    pub reveals_caret: bool,
}

impl Layout {
    fn shape(&mut self, content: &Content, width: Option<Pixels>, window: &Window) {
        if self.shaped != Some((content.revision, width)) {
            self.text = TextLines::shape(content.text.clone(), content.style.size, content.style.line_height, &content.runs, width, window);
            self.shaped = Some((content.revision, width));
        }
    }
}

struct Content {
    revision: u64,
    text: SharedString,
    runs: Vec<TextRun>,
    style: FieldStyle,
}

pub struct FieldText {
    field: Entity<TextField>,
    content: Rc<Content>,
    layout: Rc<RefCell<Layout>>,
    selection: Range<usize>,
    chips: Vec<Range<usize>>,
    covers: Option<(CoverChip, Vec<Inline>)>,
    /// Where the caret is, and whether this half second shows it.
    caret: Place,
    shows_caret: bool,
    is_multiline: bool,
    rows: (usize, usize),
}

impl FieldText {
    pub fn new(field: &TextField, entity: Entity<TextField>) -> Self {
        let style = field.style.clone();
        let is_empty = field.text().is_empty();
        let text: SharedString = if is_empty {
            field.placeholder.clone()
        } else if field.options.is_password {
            field.text().chars().map(|_| DOT).collect::<String>().into()
        } else {
            field.text().to_owned().into()
        };
        let shown = |range: Range<usize>| field.display_offset(range.start)..field.display_offset(range.end);
        let chips: Vec<Range<usize>> = field.buffer.chips().iter().map(|chip| shown(chip.range.clone())).collect();
        let runs = runs(&text, &chips, field.buffer.marked().map(shown), &style, if is_empty { style.placeholder } else { style.color }, field.accent.clone());
        Self {
            field: entity,
            content: Rc::new(Content { revision: field.revision, text, runs, style }),
            layout: field.layout.clone(),
            selection: shown(field.buffer.selection()),
            chips,
            covers: field.cover_chip.clone().map(|cover| (cover, field.buffer.chips().iter().map(|chip| chip.value.clone()).collect())),
            caret: field.caret_place(),
            shows_caret: field.shows_caret && !field.is_disabled,
            is_multiline: field.options.is_multiline,
            rows: field.options.rows,
        }
    }
}

impl FieldText {
    fn lay_out(&self, bounds: Bounds<Pixels>, window: &Window) {
        let mut layout = self.layout.borrow_mut();
        let layout = &mut *layout;
        layout.shape(&self.content, self.is_multiline.then_some(bounds.size.width), window);
        let caret = if self.content.text.is_empty() { Point::default() } else { layout.text.position_of(self.caret) };
        if std::mem::take(&mut layout.reveals_caret) {
            let reveal = |scroll: Pixels, start: Pixels, length: Pixels, view: Pixels| scroll.max(start + length - view).min(start);
            layout.scroll.x = reveal(layout.scroll.x, caret.x, px(CARET_WIDTH), bounds.size.width);
            layout.scroll.y = reveal(layout.scroll.y, caret.y, layout.text.row_height, bounds.size.height);
        }
        let width = if self.is_multiline { px(0.) } else { layout.text.width() + px(CARET_WIDTH) };
        layout.scroll.x = layout.scroll.x.min(width - bounds.size.width).max(px(0.));
        layout.scroll.y = layout.scroll.y.min(layout.text.height() - bounds.size.height).max(px(0.));
        layout.origin = bounds.origin - layout.scroll;
        layout.caret = Some(Bounds::new(layout.origin + caret, size(px(CARET_WIDTH), layout.text.row_height)));
    }
}

/// The box of a chip in the window, from that of its text.
fn chip_box(origin: Point<Pixels>, text: Bounds<Pixels>) -> Bounds<Pixels> {
    Bounds::new(origin + text.origin - point(px(CHIP_PADDING), px(-1.)), text.size + size(px(2. * CHIP_PADDING), px(-2.)))
}

/// The parts of the text that look different. They cover all of it.
fn runs(
    text: &str,
    chips: &[Range<usize>],
    marked: Option<Range<usize>>,
    style: &FieldStyle,
    color: gpui::Rgba,
    accent: Option<(Range<usize>, gpui::Rgba)>,
) -> Vec<TextRun> {
    let accented = accent.as_ref().map(|(range, _)| range);
    let mut edges: Vec<usize> = chips
        .iter()
        .chain(&marked)
        .chain(accented)
        .flat_map(|range| [range.start, range.end])
        .chain([0, text.len()])
        .filter(|edge| *edge <= text.len())
        .collect();
    edges.sort_unstable();
    edges.dedup();
    let run = |edge: &[usize]| {
        let is_in = |range: &Range<usize>| range.start <= edge[0] && edge[1] <= range.end;
        let accent = accent.as_ref().filter(|(range, _)| is_in(range)).map(|(_, color)| *color);
        let color = if chips.iter().any(is_in) { style.chip.0 } else { accent.unwrap_or(color) };
        let underline = marked.as_ref().is_some_and(is_in).then(|| UnderlineStyle { thickness: px(1.), color: Some(color.into()), wavy: false });
        TextRun { len: edge[1] - edge[0], font: style.font.clone(), color: color.into(), background_color: None, underline, strikethrough: None }
    };
    edges.windows(2).map(run).collect()
}

impl Element for FieldText {
    type RequestLayoutState = ();
    /// The covers of the chips that show.
    type PrepaintState = Vec<AnyElement>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, _: &mut App) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let (content, layout, is_multiline, rows) = (self.content.clone(), self.layout.clone(), self.is_multiline, self.rows);
        let id = window.request_measured_layout(style, move |known: Size<Option<Pixels>>, available, window, _| {
            let width = known.width.or(match available.width {
                AvailableSpace::Definite(width) => Some(width),
                _ => None,
            });
            let mut layout = layout.borrow_mut();
            layout.shape(&content, width.filter(|_| is_multiline), window);
            let shown = layout.text.rows.clamp(rows.0.max(1), rows.1.max(rows.0).max(1));
            size(width.unwrap_or_else(|| layout.text.width()), layout.text.row_height * shown as f32)
        });
        (id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<AnyElement> {
        self.lay_out(bounds, window);
        let Some((cover, values)) = &self.covers else { return Vec::new() };
        let boxes = |chip| {
            let layout = self.layout.borrow();
            let first = layout.text.boxes(chip).into_iter().next()?;
            Some(chip_box(layout.origin, first)).filter(|chip| bounds.intersects(chip))
        };
        let shown = self.chips.iter().zip(values).enumerate().filter_map(|(index, (chip, value))| Some((index, value, boxes(chip)?)));
        shown
            .map(|(index, value, chip)| {
                let mut element = cover(index, value, chip.size, window, cx);
                element.prepaint_as_root(chip.origin, chip.size.into(), window, cx);
                element
            })
            .collect()
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        covers: &mut Vec<AnyElement>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.field.read(cx).focus.clone();
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.field.clone()), cx);
        let is_focused = focus.is_focused(window);
        // The boxes of chips at the edge of the text, and the caret at its end, are a little outside of it.
        let mask = Bounds::new(bounds.origin - point(px(CHIP_PADDING), px(0.)), bounds.size + size(px(2. * CHIP_PADDING), px(0.)));
        window.with_content_mask(Some(ContentMask { bounds: mask, ..Default::default() }), |window| {
            let layout = self.layout.borrow();
            let style = &self.content.style;
            for chip in self.chips.iter().flat_map(|chip| layout.text.boxes(chip)) {
                window.paint_quad(fill(chip_box(layout.origin, chip), style.chip.1).corner_radii(px(3.)));
            }
            if is_focused {
                for selected in layout.text.boxes(&self.selection) {
                    window.paint_quad(fill(Bounds::new(layout.origin + selected.origin, selected.size), style.selection));
                }
            }
            layout.text.paint(layout.origin, bounds, window, cx);
            for cover in covers {
                cover.paint(window, cx);
            }
            if let Some(caret) = layout.caret.filter(|_| is_focused && self.shows_caret && self.selection.is_empty()) {
                window.paint_quad(fill(caret, style.caret));
            }
        });

        let field = self.field.downgrade();
        if self.field.read(cx).is_selecting {
            window.on_mouse_event({
                let field = field.clone();
                move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase.capture() {
                        let _ = field.update(cx, |field, cx| if event.dragging() { field.drag_to(event.position, cx) } else { field.is_selecting = false });
                    }
                }
            });
            window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                if phase.capture() {
                    let _ = field.update(cx, |field, _| field.is_selecting = false);
                }
            });
        }
        let (layout, row_height, view) = (self.layout.clone(), px(self.content.style.line_height), window.current_view());
        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            let mut layout = layout.borrow_mut();
            let furthest = (layout.text.height() - bounds.size.height).max(px(0.));
            if !phase.bubble() || furthest == px(0.) || !bounds.contains(&event.position) || window.default_prevented() {
                return;
            }
            let scroll = (layout.scroll.y - event.delta.pixel_delta(row_height).y).clamp(px(0.), furthest);
            // At an end, what is around the field scrolls on.
            if scroll != layout.scroll.y {
                layout.scroll.y = scroll;
                cx.stop_propagation();
                cx.notify(view);
            }
        });
    }
}
