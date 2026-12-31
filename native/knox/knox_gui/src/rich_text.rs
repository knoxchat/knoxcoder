// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Text in several styles, with links, that the mouse selects across everything a view shows, as in a web page.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ops::Range;
use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ClickEvent, CursorStyle, Element, ElementId, Font, GlobalElementId, Hitbox, HitboxBehavior, Hsla,
    InspectorElementId, InteractiveElement, IntoElement, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Rgba, Role,
    SharedString, Size, StatefulInteractiveElement, Style, Styled, TextRun, Window, accesskit, canvas, div, fill, point, px, size,
};

use crate::field::buffer::word_at;
use crate::look::tooltip;
use crate::text_lines::{Place, TextLines};
use crate::widgets::reveals;

/// Where a text stands in its view, which is the order in which it is selected and copied: the row, then the place in it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TextKey(pub usize, pub usize);

/// More texts than a part of a row can have.
pub(crate) const TEXTS_OF_PART: usize = 1 << 20;

/// Counts the texts of a row, in the order in which they are read.
#[derive(Clone, Copy, Debug)]
pub struct Keys(TextKey);

impl Keys {
    pub fn of_row(row: usize) -> Self {
        Self(TextKey(row, 0))
    }

    /// Of a part of a row that is drawn apart from its other parts. `part` is its place among all that the row can have.
    pub fn of_part(row: usize, part: usize) -> Self {
        Self(TextKey(row, part * TEXTS_OF_PART))
    }

    pub fn next(&mut self) -> TextKey {
        self.next_of(1)
    }

    /// The first of this many keys, for texts of which not all are drawn.
    pub fn next_of(&mut self, count: usize) -> TextKey {
        let key = self.0;
        self.0.1 += count;
        key
    }
}

type Open = Rc<dyn Fn(&mut Window, &mut App)>;

#[derive(Clone)]
pub struct Link {
    pub range: Range<usize>,
    pub tooltip: SharedString,
    pub open: Open,
}

/// Draws a picture of the given size in the place of some spaces.
type Picture = Rc<dyn Fn(f32, &App) -> AnyElement>;

/// Spaces that make room for a picture. How wide they are is up to the font. A line does not break at them, so the picture stays with its
/// name.
pub const PICTURE_SPACE: &str = "\u{2007}\u{2007}";

/// Between a picture and the text after it.
const PICTURE_GAP: f32 = 2.;

pub struct RichText {
    text: String,
    runs: Vec<TextRun>,
    size: f32,
    row_height: f32,
    wraps: bool,
    links: Vec<Link>,
    pictures: Vec<(Range<usize>, Picture)>,
    cursor: Option<Rgba>,
}

impl RichText {
    pub fn new(size: f32, row_height: f32) -> Self {
        Self { text: String::new(), runs: Vec::new(), size, row_height, wraps: true, links: Vec::new(), pictures: Vec::new(), cursor: None }
    }

    /// Long lines go on to the right instead.
    pub fn without_wrapping(mut self) -> Self {
        self.wraps = false;
        self
    }

    /// A bar after the last letter: more is coming.
    pub fn with_cursor(mut self, color: Rgba) -> Self {
        self.cursor = Some(color);
        self
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// `style.len` does not matter.
    pub fn push_run(&mut self, text: &str, style: TextRun) {
        self.text.push_str(text);
        match self.runs.last_mut() {
            Some(last) if (TextRun { len: last.len, ..style.clone() }) == *last => last.len += text.len(),
            _ => self.runs.push(TextRun { len: text.len(), ..style }),
        }
    }

    pub fn push(&mut self, text: &str, font: Font, color: Rgba) {
        self.push_run(text, plain(font, color));
    }

    /// Makes what was added since `start` a link.
    pub fn link_from(&mut self, start: usize, tooltip: SharedString, open: Open) {
        if start < self.text.len() {
            self.links.push(Link { range: start..self.text.len(), tooltip, open });
        }
    }

    /// `style` is of the text that it belongs to.
    pub fn push_picture(&mut self, style: TextRun, picture: Picture) {
        let start = self.text.len();
        self.push_run(PICTURE_SPACE, TextRun { underline: None, ..style });
        self.pictures.push((start..self.text.len(), picture));
    }

    fn color_at(&self, offset: usize) -> Hsla {
        let mut end = 0;
        let run = self.runs.iter().find(|run| {
            end += run.len;
            offset < end
        });
        run.map(|run| run.color).unwrap_or_default()
    }

    /// Draws it as a part of the view that `selection` is of.
    pub fn draw(self: &Rc<Self>, key: TextKey, selection: &Selection) -> SelectableText {
        SelectableText { key, content: self.clone(), selection: selection.clone() }
    }
}

pub fn plain(font: Font, color: Rgba) -> TextRun {
    TextRun { len: 0, font, color: color.into(), background_color: None, underline: None, strikethrough: None }
}

/// A place in one of the texts.
type Spot = (TextKey, usize);

struct Shown {
    key: TextKey,
    bounds: Bounds<Pixels>,
    lines: Rc<RefCell<TextLines>>,
    content: Rc<RichText>,
}

#[derive(Default)]
struct Selected {
    /// Behind the selected text.
    color: Rgba,
    ends: Option<(Spot, Spot)>,
    is_dragging: bool,
    /// What the last frame drew.
    shown: Vec<Shown>,
    /// The texts that were drawn since the selection began: those that scrolled away are copied too.
    texts: BTreeMap<TextKey, Rc<RichText>>,
}

/// The selection of a view. The view calls [`Self::begin_frame`] when it renders, and has [`Self::listener`] in it.
#[derive(Clone, Default)]
pub struct Selection(Rc<RefCell<Selected>>);

/// See [`Selection::pieces`].
pub(crate) struct Pieces {
    pub start: TextKey,
    pub end: TextKey,
    pub texts: BTreeMap<TextKey, String>,
}

impl Pieces {
    /// Each text on lines of its own, and an empty line between the rows of the view.
    pub fn join(self) -> Option<String> {
        let mut copied = String::new();
        let mut before: Option<TextKey> = None;
        for (key, text) in self.texts {
            if let Some(before) = before.replace(key) {
                copied.push_str(if before.0 == key.0 { "\n" } else { "\n\n" });
            }
            copied.push_str(&text);
        }
        Some(copied.replace(PICTURE_SPACE, "")).filter(|text| !text.is_empty())
    }
}

impl Selected {
    fn ordered(&self) -> Option<(Spot, Spot)> {
        self.ends.map(|(anchor, head)| (anchor.min(head), anchor.max(head))).filter(|(start, end)| start != end)
    }

    fn range_in(&self, key: TextKey, text: &str) -> Range<usize> {
        let Some((start, end)) = self.ordered().filter(|(start, end)| start.0 <= key && key <= end.0) else { return 0..0 };
        // The text may have changed since.
        let place = |offset: usize| (0..=offset.min(text.len())).rev().find(|offset| text.is_char_boundary(*offset)).unwrap_or(0);
        (if start.0 == key { place(start.1) } else { 0 })..(if end.0 == key { place(end.1) } else { text.len() })
    }

    /// The place in a text that is nearest to a point: in the text at that height, else in the one before.
    fn spot_at(&self, position: Point<Pixels>) -> Option<Spot> {
        let distance = |shown: &&Shown| {
            let Bounds { origin, .. } = shown.bounds;
            let away = |at: Pixels, start: Pixels, end: Pixels| (start - at).max(at - end).max(px(0.));
            let down = away(position.y, origin.y, shown.bounds.bottom());
            (down, away(position.x, origin.x, shown.bounds.right()))
        };
        let nearest = self.shown.iter().min_by(|a, b| distance(a).partial_cmp(&distance(b)).unwrap_or(std::cmp::Ordering::Equal))?;
        let place = nearest.lines.borrow().place_at(position - nearest.bounds.origin);
        Some((nearest.key, place.offset))
    }

    fn begin(&mut self, spot: Spot, event: &MouseDownEvent) {
        let content = self.shown.iter().find(|shown| shown.key == spot.0).map(|shown| shown.content.clone());
        let Some(content) = content else { return };
        self.is_dragging = event.click_count < 2;
        let around = |range: Range<usize>| Some(((spot.0, range.start), (spot.0, range.end)));
        self.ends = match event.click_count {
            2 => around(word_at(&content.text, spot.1)),
            3.. => {
                let text = &content.text;
                around(text[..spot.1].rfind('\n').map_or(0, |index| index + 1)..text[spot.1..].find('\n').map_or(text.len(), |index| spot.1 + index))
            }
            _ => Some((self.ends.filter(|_| event.modifiers.shift).map_or(spot, |(anchor, _)| anchor), spot)),
        };
        if !event.modifiers.shift {
            self.texts.clear();
        }
        self.texts.extend(self.shown.iter().map(|shown| (shown.key, shown.content.clone())));
    }
}

impl Selection {
    pub fn begin_frame(&self, color: Rgba) {
        let mut selected = self.0.borrow_mut();
        selected.shown.clear();
        selected.color = color;
    }

    pub fn is_empty(&self) -> bool {
        self.0.borrow().ordered().is_none()
    }

    pub fn is_dragging(&self) -> bool {
        self.0.borrow().is_dragging
    }

    /// True when something was selected.
    pub fn clear(&self) -> bool {
        let mut selected = self.0.borrow_mut();
        selected.texts.clear();
        selected.is_dragging = false;
        selected.ends.take().is_some_and(|(anchor, head)| anchor != head)
    }

    /// The texts from the first selected to the last, with what is selected of each, and the ends. The view knows best what it has left out,
    /// because it scrolled past.
    pub(crate) fn pieces(&self) -> Option<Pieces> {
        let selected = self.0.borrow();
        let (start, end) = selected.ordered()?;
        let texts = selected.texts.range(start.0..=end.0);
        let texts = texts.map(|(key, content)| (*key, content.text[selected.range_in(*key, &content.text)].to_owned())).collect();
        Some(Pieces { start: start.0, end: end.0, texts })
    }

    /// Selects from the start of one text to the start of another, whether they are drawn or not.
    pub(crate) fn select_between(&self, start: TextKey, end: TextKey) {
        let mut selected = self.0.borrow_mut();
        selected.texts = selected.shown.iter().map(|shown| (shown.key, shown.content.clone())).collect();
        selected.ends = Some(((start, 0), (end, 0)));
    }

    /// The mouse waits at this place while what is below it scrolls. `true`: more is selected now.
    pub(crate) fn drag_to(&self, position: Point<Pixels>) -> bool {
        let mut selected = self.0.borrow_mut();
        let Some((spot, (anchor, head))) = selected.spot_at(position).zip(selected.ends).filter(|_| selected.is_dragging) else { return false };
        selected.ends = Some((anchor, spot));
        spot != head
    }

    /// Selects every text that the view shows.
    pub fn select_all(&self) {
        let mut selected = self.0.borrow_mut();
        let ends = selected.shown.iter().map(|shown| (shown.key, shown.content.clone()));
        selected.texts = ends.collect();
        let ends = selected.texts.first_key_value().zip(selected.texts.last_key_value()).map(|(first, last)| ((*first.0, 0), (*last.0, last.1.text.len())));
        selected.ends = ends;
    }

    pub fn text(&self) -> Option<String> {
        self.pieces()?.join()
    }

    /// Follows the mouse while it drags, and ends a selection when it presses elsewhere in the view.
    pub fn listener(&self) -> impl IntoElement + use<> {
        let selection = self.clone();
        let paint = move |_: Bounds<Pixels>, hitbox: Hitbox, window: &mut Window, _: &mut App| {
            let view = window.current_view();
            window.on_mouse_event({
                let selection = selection.clone();
                move |event: &MouseDownEvent, phase, window, cx| {
                    // A text that was pressed has begun its own by the time the event comes back up. A menu over the view keeps the selection,
                    // because it may copy it.
                    let is_new = phase.capture() && !event.modifiers.shift && event.button == MouseButton::Left && hitbox.is_hovered(window);
                    if is_new && selection.clear() {
                        cx.notify(view);
                    }
                }
            });
            window.on_mouse_event({
                let selection = selection.clone();
                move |event: &MouseMoveEvent, phase, _, cx| {
                    let mut selected = selection.0.borrow_mut();
                    if !phase.capture() || !selected.is_dragging {
                        return;
                    }
                    if !event.dragging() {
                        selected.is_dragging = false;
                    } else if let Some((spot, (_, head))) = selected.spot_at(event.position).zip(selected.ends)
                        && spot != head
                    {
                        selected.ends = selected.ends.map(|(anchor, _)| (anchor, spot));
                        cx.notify(view);
                    }
                }
            });
            window.on_mouse_event(move |_: &MouseUpEvent, phase, _, _| {
                if phase.capture() {
                    selection.0.borrow_mut().is_dragging = false;
                }
            });
        };
        canvas(|bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal), paint).absolute().inset_0()
    }
}

pub struct SelectableText {
    key: TextKey,
    content: Rc<RichText>,
    selection: Selection,
}

pub struct Prepared {
    hitbox: Hitbox,
    over: Vec<AnyElement>,
}

impl SelectableText {
    fn shape(&self, width: Option<Pixels>, window: &Window) -> TextLines {
        let RichText { text, runs, size, row_height, wraps, .. } = &*self.content;
        TextLines::shape(text.clone().into(), *size, *row_height, runs, width.filter(|_| *wraps), window)
    }
}

impl Element for SelectableText {
    type RequestLayoutState = Rc<RefCell<TextLines>>;
    type PrepaintState = Prepared;

    fn id(&self) -> Option<ElementId> {
        Some(ElementId::NamedInteger("text".into(), ((self.key.0 as u64) << 32) | self.key.1 as u64))
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn a11y_role(&self) -> Option<Role> {
        Some(Role::Label)
    }

    fn write_a11y_info(&self, node: &mut accesskit::Node) {
        node.set_value(self.content.text.replace(PICTURE_SPACE, ""));
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        _: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let lines = Rc::new(RefCell::new(TextLines::default()));
        let (shaped, own) = (lines.clone(), Self { key: self.key, content: self.content.clone(), selection: self.selection.clone() });
        let id = window.request_measured_layout(Style::default(), move |known: Size<Option<Pixels>>, available, window, _| {
            let width = known.width.or(match available.width {
                AvailableSpace::Definite(width) => Some(width),
                _ => None,
            });
            *shaped.borrow_mut() = own.shape(width, window);
            let lines = shaped.borrow();
            // Rounded up, so that the last word does not wrap for a fraction of a pixel.
            size(known.width.unwrap_or_else(|| lines.width().ceil().min(width.unwrap_or(px(f32::MAX)))), lines.height())
        });
        (id, lines)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        lines: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Prepared {
        // The width that was measured last need not be the one that it got.
        *lines.borrow_mut() = self.shape(Some(bounds.size.width), window);
        {
            let mut selected = self.selection.0.borrow_mut();
            selected.shown.push(Shown { key: self.key, bounds, lines: lines.clone(), content: self.content.clone() });
            if selected.ends.is_some() {
                selected.texts.insert(self.key, self.content.clone());
            }
        }
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let lines = lines.borrow();
        let text = self.content.text.as_str();
        let links = self.content.links.iter().enumerate().flat_map(|(index, link)| {
            let color = self.content.color_at(link.range.end - 1);
            let draw = move |(row, bounds): (usize, Bounds<Pixels>)| {
                let open = link.open.clone();
                let area = reveals(div().id(("link", index * 1000 + row)))
                    // It is one stop for Tab, however many rows it goes over.
                    .when(row == 0, |area| area.tab_index(0))
                    .rounded(px(2.))
                    .focus_visible(move |style| style.border_1().border_color(color))
                    .w(bounds.size.width)
                    .h(bounds.size.height)
                    .cursor_pointer()
                    .role(Role::Link)
                    .aria_label(text[link.range.clone()].replace(PICTURE_SPACE, ""))
                    .on_click(move |event, window, cx| {
                        // A drag that began here selected something.
                        let is_drag = matches!(event, ClickEvent::Mouse(mouse) if mouse.down.position != mouse.up.position);
                        if !is_drag {
                            open(window, cx);
                        }
                    });
                let area = if link.tooltip.is_empty() { area } else { area.tooltip(tooltip(link.tooltip.clone())) };
                (area.into_any_element(), bounds)
            };
            lines.boxes(&link.range).into_iter().enumerate().map(draw).collect::<Vec<_>>()
        });
        let pictures = self.content.pictures.iter().filter_map(|(range, picture)| {
            let room = lines.boxes(range).into_iter().next()?;
            let side = (f32::from(room.size.width) - PICTURE_GAP).min(self.content.row_height);
            let above = (room.size.height - px(side)) / 2.;
            Some((picture(side, cx), Bounds::new(room.origin + point(px(0.), above), size(px(side), px(side)))))
        });
        let mut over = Vec::new();
        for (mut element, place) in links.chain(pictures).collect::<Vec<_>>() {
            element.prepaint_as_root(bounds.origin + place.origin, place.size.map(AvailableSpace::Definite), window, cx);
            over.push(element);
        }
        Prepared { hitbox, over }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        lines: &mut Self::RequestLayoutState,
        prepared: &mut Prepared,
        window: &mut Window,
        cx: &mut App,
    ) {
        let shaped = lines.borrow();
        let (selected, color) = {
            let selected = self.selection.0.borrow();
            (selected.range_in(self.key, &self.content.text), selected.color)
        };
        for area in shaped.boxes(&selected) {
            window.paint_quad(fill(Bounds::new(bounds.origin + area.origin, area.size), color));
        }
        shaped.paint(bounds.origin, window.content_mask().bounds, window, cx);
        if let Some(color) = self.content.cursor {
            let end = shaped.position_of(Place { offset: self.content.text.len(), ..Place::default() });
            let (row, height) = (self.content.row_height, self.content.size);
            let origin = bounds.origin + end + point(px(1.), px((row - height) / 2.));
            window.paint_quad(fill(Bounds::new(origin, size(px(2.), px(height))), color));
        }
        window.set_cursor_style(CursorStyle::IBeam, &prepared.hitbox);
        for element in &mut prepared.over {
            element.paint(window, cx);
        }
        let (selection, key, lines, hitbox, view) = (self.selection.clone(), self.key, lines.clone(), prepared.hitbox.clone(), window.current_view());
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase.bubble() && event.button == MouseButton::Left && hitbox.is_hovered(window) {
                let Place { offset, .. } = lines.borrow().place_at(event.position - bounds.origin);
                selection.0.borrow_mut().begin((key, offset), event);
                cx.notify(view);
            }
        });
    }
}

/// Text in one style that can be selected.
pub fn selectable(key: TextKey, text: impl Into<String>, font: Font, size: f32, row_height: f32, color: Rgba, selection: &Selection) -> SelectableText {
    let mut content = RichText::new(size, row_height);
    content.push(&text.into(), font, color);
    Rc::new(content).draw(key, selection)
}

#[cfg(test)]
mod tests;
