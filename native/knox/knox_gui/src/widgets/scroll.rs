// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What scrolls: its bars, the wheel over it, and the control that the keyboard goes to comes into view. All of it as in a browser.

use std::cell::Cell;
use std::ops::Deref;
use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    Along, AnyElement, App, Axis, Bounds, CursorStyle, Div, Element, ElementId, GlobalElementId, Hitbox, HitboxBehavior, InspectorElementId,
    InteractiveElement, Interactivity, IntoElement, LayoutId, ListState, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels,
    Point, RenderOnce, Rgba, ScrollEvent, ScrollHandle, Stateful, StatefulInteractiveElement, StyleRefinement, Styled, UniformList, UniformListScrollHandle,
    WeakFocusHandle, Window, div, fill, point, px, rgb, size,
};

use crate::look::{Look, fade};

/// Of a bar, and of one along a narrow row.
const WIDTH: f32 = 6.;
const THIN: f32 = 3.;
const SHORTEST_THUMB: f32 = 24.;
/// Between the edge and what came into view.
const MARGIN: f32 = 6.;

/// How far from its start the thumb of a bar is held.
type Grabbed = Rc<Cell<Option<(Axis, Pixels)>>>;

/// Where a part is scrolled to, for an owner that asks for it or changes it. It is kept from frame to frame.
#[derive(Clone, Default)]
pub struct Scroll {
    handle: ScrollHandle,
    grabbed: Grabbed,
    /// How much higher what is above the view became in this frame.
    grown: Rc<Cell<Pixels>>,
}

impl Deref for Scroll {
    type Target = ScrollHandle;

    fn deref(&self) -> &ScrollHandle {
        &self.handle
    }
}

impl Scroll {
    /// [`scrolls`], with its place kept here.
    pub fn area(&self, look: &Look, id: impl Into<ElementId>) -> ScrollArea {
        ScrollArea { place: Place::Kept(self.clone()), ..scrolls(look, id) }
    }

    pub fn to_start(&self) {
        self.handle.set_offset(point(px(0.), px(0.)));
    }

    /// What is above the view is so much higher than it was in the last layout. The view goes on with it, and what it shows stays in its
    /// place. Of several columns the one that changed most counts.
    pub fn grew(&self, by: Pixels, window: &mut Window, cx: &mut App) {
        if by.abs() > self.grown.get().abs() {
            self.grown.set(by);
        }
        let Self { handle, grown, .. } = self.clone();
        let view = window.current_view();
        window.defer(cx, move |_, cx| {
            let by = grown.take();
            if by != px(0.) {
                handle.set_offset(handle.offset() - point(px(0.), by));
                cx.notify(view);
            }
        });
    }
}

/// A part that scrolls down when its content is higher, with a bar. It takes styles, listeners and children like the `div` that it is.
pub fn scrolls(look: &Look, id: impl Into<ElementId>) -> ScrollArea {
    let color = |id: &str, fallback: Rgba| (look.theme)(id).unwrap_or(fallback);
    let colors = [
        color("scrollbarSlider.background", fade(rgb(0x797979), 0.4)),
        color("scrollbarSlider.hoverBackground", fade(rgb(0x646464), 0.7)),
        color("scrollbarSlider.activeBackground", fade(rgb(0xbfbfbf), 0.4)),
    ];
    ScrollArea { part: div().id(id), place: Place::Own, axes: [true, false], shift: None, colors, width: WIDTH, stays_in_view: false }
}

/// [`scrolls`] around rows of the same height, of which only those in view are drawn.
pub fn scrolls_rows(look: &Look, id: impl Into<ElementId>, rows: UniformList, handle: &UniformListScrollHandle) -> ScrollArea {
    let base = handle.0.borrow().base_handle.clone();
    ScrollArea { place: Place::Handle(base), ..scrolls(look, id) }.child(rows.track_scroll(handle))
}

/// Where the control is that a list scrolled to in this frame.
pub(super) type Asked = Rc<Cell<Option<Bounds<Pixels>>>>;

/// The bar of a long list, which scrolls by itself.
pub(super) fn scrolls_list(look: &Look, id: impl Into<ElementId>, list: &ListState, asked: &Asked) -> ScrollArea {
    ScrollArea { place: Place::List(list.clone(), asked.clone()), ..scrolls(look, id) }
}

enum Place {
    /// Kept as long as the part is drawn.
    Own,
    Kept(Scroll),
    /// Of something in the part that scrolls by itself.
    Handle(ScrollHandle),
    List(ListState, Asked),
}

#[derive(IntoElement)]
pub struct ScrollArea {
    part: Stateful<Div>,
    place: Place,
    /// Down, and to the side.
    axes: [bool; 2],
    /// Moves what is in the part to the side, instead of the part.
    shift: Option<Shift>,
    colors: [Rgba; 3],
    /// Of the bars. There are none when it is 0.
    width: f32,
    stays_in_view: bool,
}

/// How far lines are moved to the side that are drawn one by one, and the most that they can be.
#[derive(Clone, Default)]
pub struct Shift(Rc<Cell<(Pixels, Pixels)>>);

impl Shift {
    pub fn at(&self) -> Pixels {
        self.0.get().0
    }

    pub fn most(&self) -> Pixels {
        self.0.get().1
    }

    pub fn go_to(&self, at: Pixels) {
        self.0.set((at.clamp(px(0.), self.most()), self.most()));
    }

    pub fn set_most(&self, most: Pixels) {
        self.0.set((self.at().min(most), most));
    }

    /// The wheel, with Shift or on a touchpad to the side.
    fn follow_wheel(&self, room: Hitbox, window: &mut Window) {
        let (shift, view) = (self.clone(), window.current_view());
        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            let delta = event.delta.pixel_delta(window.line_height());
            let by = if event.modifiers.shift && delta.x == px(0.) { delta.y } else { delta.x };
            let is_sideways = event.modifiers.shift || by.abs() > delta.y.abs();
            if phase.capture() && is_sideways && shift.most() > px(0.) && room.should_handle_scroll(window) {
                shift.go_to(shift.at() - by);
                cx.stop_propagation();
                cx.notify(view);
            }
        });
    }
}

impl ScrollArea {
    /// To the side only.
    pub fn sideways(mut self) -> Self {
        self.axes = [false, true];
        self
    }

    pub fn both_ways(mut self) -> Self {
        self.axes = [true, true];
        self
    }

    /// Holds what is as wide as its longest line, and at least as wide as the part. In a column it would be as wide as the part, which
    /// then had nothing to scroll.
    pub fn wide(self, content: impl Styled + IntoElement) -> Self {
        self.flex().items_start().child(content.flex_none().min_w_full())
    }

    /// What is in the part goes to the side with `shift`.
    pub fn shifts(mut self, shift: &Shift) -> Self {
        (self.axes[1], self.shift) = (true, Some(shift.clone()));
        self
    }

    pub fn without_bars(mut self) -> Self {
        self.width = 0.;
        self
    }

    pub fn with_thin_bars(mut self) -> Self {
        self.width = THIN;
        self
    }

    /// The bar for the side is at the end of what shows, where only a part of a high content does.
    pub fn stays_in_view(mut self) -> Self {
        self.stays_in_view = true;
        self
    }
}

impl Styled for ScrollArea {
    fn style(&mut self) -> &mut StyleRefinement {
        self.part.style()
    }
}

impl InteractiveElement for ScrollArea {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.part.interactivity()
    }
}

impl StatefulInteractiveElement for ScrollArea {}

impl ParentElement for ScrollArea {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.part.extend(elements);
    }
}

impl RenderOnce for ScrollArea {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { mut part, place, axes, shift, colors, width, stays_in_view } = self;
        let id = part.interactivity().element_id.clone().unwrap_or_else(|| "scroll".into());
        let own = window.use_keyed_state(id, cx, |_, _| Scroll::default()).read(cx).clone();
        let mut asked = None;
        let (is_kept, position, grabbed) = match place {
            Place::Own => (true, Position::Handle(own.handle), own.grabbed),
            Place::Kept(scroll) => (true, Position::Handle(scroll.handle), scroll.grabbed),
            Place::Handle(handle) => (false, Position::Handle(handle), own.grabbed),
            Place::List(list, asked_of) => {
                asked = Some(asked_of);
                (false, Position::List(list), own.grabbed)
            }
        };
        if let (true, Position::Handle(handle)) = (is_kept, &position) {
            let [down, sideways] = axes;
            // What scrolls the other way is in this one, or around it.
            part = part.track_scroll(handle).restrict_scroll_to_axis();
            part = part.when(down, |part| part.overflow_y_scroll()).when(sideways, |part| part.overflow_x_scroll());
        }
        let sideways = shift.map_or_else(|| position.clone(), Position::Shift);
        let ways = [(Axis::Vertical, axes[0].then_some(position)), (Axis::Horizontal, axes[1].then_some(sideways))];
        Scrolled { part: part.into_any_element(), ways, asked, colors, width, stays_in_view, grabbed }
    }
}

#[derive(Clone)]
enum Position {
    Handle(ScrollHandle),
    List(ListState),
    Shift(Shift),
}

impl Position {
    /// Below zero where the part is scrolled.
    fn offset(&self) -> Point<Pixels> {
        match self {
            Self::Handle(handle) => handle.offset(),
            Self::List(list) => list.scroll_px_offset_for_scrollbar(),
            Self::Shift(shift) => point(-shift.at(), px(0.)),
        }
    }

    fn most(&self) -> Point<Pixels> {
        match self {
            Self::Handle(handle) => handle.max_offset(),
            Self::List(list) => list.max_offset_for_scrollbar(),
            Self::Shift(shift) => point(shift.most(), px(0.)),
        }
    }

    fn go_to(&self, axis: Axis, along: Pixels) {
        match self {
            Self::Handle(handle) => handle.set_offset(handle.offset().apply_along(axis, |_| along)),
            Self::List(list) => list.set_offset_from_scrollbar(point(px(0.), along)),
            Self::Shift(shift) => shift.go_to(-along),
        }
    }

    /// A list learns the heights of its rows while it scrolls. The thumb does not move away from the mouse for that.
    fn hold(&self, is_held: bool) {
        match self {
            Self::List(list) if is_held => list.scrollbar_drag_started(),
            Self::List(list) => list.scrollbar_drag_ended(),
            Self::Handle(_) | Self::Shift(_) => {}
        }
    }
}

struct Scrolled {
    part: AnyElement,
    ways: [(Axis, Option<Position>); 2],
    asked: Option<Asked>,
    colors: [Rgba; 3],
    width: f32,
    stays_in_view: bool,
    grabbed: Grabbed,
}

struct Bar {
    axis: Axis,
    position: Position,
    bounds: Bounds<Pixels>,
    hitbox: Hitbox,
}

impl Scrolled {
    /// Scrolls to `wanted`, and returns where that is then.
    fn show(&self, wanted: Bounds<Pixels>, window: &mut Window, cx: &mut App) -> Bounds<Pixels> {
        let margin = px(MARGIN);
        let mut moved = Point::default();
        for (axis, position) in &self.ways {
            // A list has done it already.
            let Some(Position::Handle(handle)) = position else { continue };
            let (axis, view) = (*axis, handle.bounds());
            let (start, end) = (wanted.origin.along(axis), wanted.bottom_right().along(axis));
            let (from, to) = (view.origin.along(axis), view.bottom_right().along(axis));
            let by = if start < from + margin {
                from + margin - start
            } else if end > to - margin {
                // The start of what is too large.
                -(end - to + margin).min(start - from - margin)
            } else {
                px(0.)
            };
            let now = handle.offset().along(axis);
            let next = (now + by).clamp(-handle.max_offset().along(axis), px(0.));
            handle.set_offset(handle.offset().apply_along(axis, |_| next));
            moved = moved.apply_along(axis, |_| next - now);
        }
        if moved != Point::default() {
            let view = window.current_view();
            window.defer(cx, move |_, cx| cx.notify(view));
        }
        Bounds::new(wanted.origin + moved, wanted.size)
    }

    fn offsets(&self) -> impl Fn() -> [Option<Point<Pixels>>; 2] + use<> {
        let positions = self.ways.clone().map(|(_, position)| position);
        move || positions.each_ref().map(|position| position.as_ref().map(Position::offset))
    }

    fn paint_bar(&self, bar: &Bar, window: &mut Window) {
        let Bar { axis, position, bounds, hitbox } = bar;
        let (axis, bounds) = (*axis, *bounds);
        let (room, most) = (bounds.size.along(axis), position.most().along(axis));
        let length = (room * (room / (room + most))).max(px(SHORTEST_THUMB)).min(room);
        // How far the part goes for each pixel of the thumb.
        let ratio = most / (room - length).max(px(1.));
        let at = (-position.offset().along(axis)).clamp(px(0.), most) / ratio;
        let start = bounds.origin.along(axis);
        let thumb = Bounds::new(bounds.origin.apply_along(axis, |start| start + at), bounds.size.apply_along(axis, |_| length));
        let is_grabbed = self.grabbed.get().is_some_and(|(held, _)| held == axis);
        let color = self.colors[if is_grabbed { 2 } else { usize::from(hitbox.is_hovered(window)) }];
        window.paint_quad(fill(thumb, color).corner_radii(px(self.width / 2.)));
        window.set_cursor_style(CursorStyle::Arrow, hitbox);
        let view = window.current_view();
        let go_to = {
            let position = position.clone();
            move |place: Pixels| position.go_to(axis, (-(place - start) * ratio).clamp(-most, px(0.)))
        };
        window.on_mouse_event({
            let (position, grabbed, go_to, hitbox) = (position.clone(), self.grabbed.clone(), go_to.clone(), hitbox.clone());
            move |event: &MouseDownEvent, phase, window, cx| {
                if !phase.bubble() || event.button != MouseButton::Left || !hitbox.is_hovered(window) {
                    return;
                }
                cx.stop_propagation();
                window.prevent_default();
                position.hold(true);
                let place = event.position.along(axis);
                let is_on_thumb = thumb.contains(&event.position);
                // A press beside the thumb brings its middle there.
                let held = if is_on_thumb { place - thumb.origin.along(axis) } else { length / 2. };
                grabbed.set(Some((axis, held)));
                if !is_on_thumb {
                    go_to(place - held);
                }
                cx.notify(view);
            }
        });
        let held_here = {
            let grabbed = self.grabbed.clone();
            move || grabbed.get().filter(|(held, _)| *held == axis).map(|(_, held)| held)
        };
        window.on_mouse_event({
            let (position, grabbed, held_here) = (position.clone(), self.grabbed.clone(), held_here.clone());
            move |event: &MouseMoveEvent, phase, _, cx| {
                let Some(held) = held_here().filter(|_| phase.capture()) else { return };
                if event.dragging() {
                    go_to(event.position.along(axis) - held);
                } else {
                    grabbed.set(None);
                    position.hold(false);
                }
                cx.stop_propagation();
                cx.notify(view);
            }
        });
        let (position, grabbed) = (position.clone(), self.grabbed.clone());
        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
            if phase.capture() && held_here().is_some() {
                grabbed.set(None);
                position.hold(false);
                cx.notify(view);
            }
        });
    }
}

impl Element for Scrolled {
    type RequestLayoutState = ();
    /// The room of the part, and its bars.
    type PrepaintState = (Hitbox, [Option<Bar>; 2]);

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, ()) {
        (self.part.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> (Hitbox, [Option<Bar>; 2]) {
        let room = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        // What a control beside this part asked for is not for this one.
        let beside = window.take_autoscroll();
        self.part.prepaint(window, cx);
        let asked = window.take_autoscroll().or_else(|| self.asked.as_ref()?.take());
        let wanted = asked.map(|control| self.show(control, window, cx));
        // What scrolls around this one goes there, too.
        if let Some(wanted) = wanted.or(beside) {
            window.request_autoscroll(wanted);
        }
        let shows = |(axis, position): &(Axis, Option<Position>)| {
            let position = position.as_ref().filter(|_| self.width > 0. && bounds.size.along(*axis) > px(0.))?;
            (position.most().along(*axis) >= px(1.)).then(|| (*axis, position.clone()))
        };
        let shown = self.ways.each_ref().map(shows);
        let width = px(self.width);
        let corner = if shown.iter().all(Option::is_some) { width } else { px(0.) };
        let view = window.content_mask().bounds.bottom_right();
        // It stays in view where only a part of a wide content is.
        let right = bounds.right().min(view.x);
        let bottom = if self.stays_in_view { bounds.bottom().min(view.y) } else { bounds.bottom() };
        let bars = shown.map(|shown| {
            let (axis, position) = shown?;
            let bounds = match axis {
                Axis::Vertical => Bounds::new(point(right - width, bounds.top()), size(width, bounds.size.height - corner)),
                Axis::Horizontal => Bounds::new(point(bounds.left(), bottom - width), size(bounds.size.width - corner, width)),
            };
            Some(Bar { axis, position, bounds, hitbox: window.insert_hitbox(bounds, HitboxBehavior::BlockMouseExceptScroll) })
        });
        (room, bars)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        (room, bars): &mut (Hitbox, [Option<Bar>; 2]),
        window: &mut Window,
        cx: &mut App,
    ) {
        // The wheel moves only the innermost part that is not at its end. This hears of it before the part, and after it.
        let (offsets, before) = (self.offsets(), Cell::default());
        window.on_mouse_event(move |_: &ScrollEvent, phase, _, cx| {
            if phase.capture() {
                before.set(offsets());
            } else if offsets() != before.get() {
                cx.stop_propagation();
            }
        });
        if let (_, Some(Position::Shift(shift))) = &self.ways[1] {
            shift.follow_wheel(room.clone(), window);
        }
        self.part.paint(window, cx);
        bars.iter().flatten().for_each(|bar| self.paint_bar(bar, window));
    }
}

/// A control that comes into view when the keyboard goes there. It takes styles, listeners and children like the element that it is.
pub fn reveals<E>(control: E) -> Reveals<E> {
    Reveals(control)
}

pub struct Reveals<E>(E);

/// A control of the kind that most are.
pub type Control = Reveals<Stateful<Div>>;

impl<E: Styled> Styled for Reveals<E> {
    fn style(&mut self) -> &mut StyleRefinement {
        self.0.style()
    }
}

impl<E: InteractiveElement> InteractiveElement for Reveals<E> {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.0.interactivity()
    }
}

impl<E: StatefulInteractiveElement> StatefulInteractiveElement for Reveals<E> {}

impl<E: ParentElement> ParentElement for Reveals<E> {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.0.extend(elements);
    }
}

impl<E: IntoElement> IntoElement for Reveals<E> {
    type Element = Revealed;

    fn into_element(self) -> Revealed {
        Revealed(self.0.into_any_element())
    }
}

pub struct Revealed(AnyElement);

impl Element for Revealed {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(&mut self, _: Option<&GlobalElementId>, _: Option<&InspectorElementId>, window: &mut Window, cx: &mut App) -> (LayoutId, ()) {
        (self.0.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(focus) = self.0.prepaint(window, cx).map(|focus| focus.downgrade()) else { return };
        // Once: the user can scroll away from it. What is kept here is gone when the keyboard is elsewhere.
        let is_new = window.with_global_id("revealed".into(), |id, window| {
            window.with_element_state(id, |last: Option<WeakFocusHandle>, _| (last.as_ref() != Some(&focus), focus))
        });
        if is_new && window.last_input_was_keyboard() {
            // The keyboard can be on a control in this one, which has asked already.
            let inner = window.take_autoscroll();
            window.request_autoscroll(inner.unwrap_or(bounds));
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.0.paint(window, cx);
    }
}
