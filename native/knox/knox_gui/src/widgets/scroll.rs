// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A part of a page that scrolls and is no long list: its bars, and the control that the keyboard goes to comes into view.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{
    Along, AnyElement, App, Axis, Bounds, Div, Element, ElementId, FocusHandle, GlobalElementId, Hitbox, HitboxBehavior, InspectorElementId,
    InteractiveElement, IntoElement, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, ScrollHandle, Stateful,
    StatefulInteractiveElement, Styled, WeakFocusHandle, Window, canvas, div, fill, point, px, size,
};

use crate::look::{Look, fade};

/// Of a bar.
const WIDTH: f32 = 6.;
const SHORTEST_THUMB: f32 = 24.;
/// Between the edge and what came into view.
const MARGIN: f32 = 6.;

/// Where a part is scrolled to. Its owner keeps it from frame to frame.
#[derive(Clone, Default)]
pub struct Scroll {
    handle: ScrollHandle,
    /// How far from its start the thumb is held.
    grabbed: Rc<Cell<Option<Pixels>>>,
    /// What had the keyboard in the last frame.
    followed: Rc<RefCell<Option<WeakFocusHandle>>>,
    /// How much higher what is above the view became in this frame.
    grown: Rc<Cell<Pixels>>,
}

impl Scroll {
    /// The bars of something else that scrolls, such as a list.
    pub fn of(handle: ScrollHandle) -> Self {
        Self { handle, ..Self::default() }
    }

    pub fn handle(&self) -> &ScrollHandle {
        &self.handle
    }

    /// The part that scrolls along `axis`. Its last child is [`Self::follow`], and [`Self::bar`] goes on the box around it.
    pub fn area(&self, id: impl Into<ElementId>, axis: Axis) -> Stateful<Div> {
        // What scrolls the other way is in this one, or around it.
        let area = div().id(id).restrict_scroll_to_axis().track_scroll(&self.handle);
        match axis {
            Axis::Vertical => area.overflow_y_scroll(),
            Axis::Horizontal => area.overflow_x_scroll(),
        }
    }

    /// Scrolls `content` down in a box of its own, which the caller gives a size.
    pub fn draw(&self, look: &Look, id: impl Into<ElementId>, content: impl IntoElement) -> Div {
        let area = self.area(id, Axis::Vertical).size_full().child(content).child(self.follow());
        div().relative().min_w_0().min_h_0().child(area).child(self.bar(look, Axis::Vertical))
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

    /// Scrolls to the control that the keyboard went to, when that asks for it with [`reveals`].
    pub fn follow(&self) -> impl IntoElement + use<> {
        let (handle, followed) = (self.handle.clone(), self.followed.clone());
        let follow = move |_: Bounds<Pixels>, window: &mut Window, cx: &mut App| {
            let wanted = window.take_autoscroll();
            let focused = window.focused(cx).map(|focused: FocusHandle| focused.downgrade());
            // Once: the user can scroll away from it.
            if followed.replace(focused.clone()) == focused {
                return;
            }
            let Some(mut wanted) = wanted else { return };
            let (view, now, most) = (handle.bounds(), handle.offset(), handle.max_offset());
            let by = |start: Pixels, end: Pixels, from: Pixels, to: Pixels, now: Pixels, most: Pixels| {
                let margin = px(MARGIN);
                let next = if start < from + margin {
                    now + from + margin - start
                } else if end > to - margin {
                    // The start of what is too large.
                    now - (end - to + margin).min(start - from - margin)
                } else {
                    now
                };
                next.clamp(-most, px(0.)) - now
            };
            let moved = point(
                by(wanted.left(), wanted.right(), view.left(), view.right(), now.x, most.x),
                by(wanted.top(), wanted.bottom(), view.top(), view.bottom(), now.y, most.y),
            );
            if moved != point(px(0.), px(0.)) {
                handle.set_offset(now + moved);
                let view = window.current_view();
                window.defer(cx, move |_, cx| cx.notify(view));
            }
            // For what scrolls around this one.
            wanted.origin += moved;
            window.request_autoscroll(wanted);
        };
        canvas(follow, |_, (), _, _| ()).absolute().size(px(0.))
    }

    /// Nothing shows when all of it fits.
    pub fn bar(&self, look: &Look, axis: Axis) -> impl IntoElement + use<> {
        let color = (look.theme)("scrollbarSlider.background").unwrap_or_else(|| fade(look.muted(), 0.4));
        let active = (look.theme)("scrollbarSlider.activeBackground").unwrap_or_else(|| fade(look.muted(), 0.7));
        let Self { handle, grabbed, .. } = self.clone();
        let paint = move |bounds: Bounds<Pixels>, hitbox: Hitbox, window: &mut Window, _: &mut App| {
            let (room, most) = (bounds.size.along(axis), handle.max_offset().along(axis));
            if most < px(1.) || room <= px(0.) {
                return;
            }
            let length = (room * (room / (room + most))).max(px(SHORTEST_THUMB)).min(room);
            // How far the part goes for each pixel of the thumb.
            let ratio = most / (room - length).max(px(1.));
            let at = -handle.offset().along(axis) / ratio;
            let along = |start: Pixels, length: Pixels| match axis {
                Axis::Vertical => Bounds::new(bounds.origin + point(px(0.), start), size(bounds.size.width, length)),
                Axis::Horizontal => Bounds::new(bounds.origin + point(start, px(0.)), size(length, bounds.size.height)),
            };
            let thumb = along(at, length);
            let is_active = grabbed.get().is_some() || hitbox.is_hovered(window);
            window.paint_quad(fill(thumb, if is_active { active } else { color }).corner_radii(px(WIDTH / 2.)));
            let view = window.current_view();
            let go_to = {
                let handle = handle.clone();
                move |start: Pixels| {
                    let mut offset = handle.offset();
                    let along = (-(start - bounds.origin.along(axis)) * ratio).clamp(-most, px(0.));
                    match axis {
                        Axis::Vertical => offset.y = along,
                        Axis::Horizontal => offset.x = along,
                    }
                    handle.set_offset(offset);
                }
            };
            window.on_mouse_event({
                let (grabbed, go_to) = (grabbed.clone(), go_to.clone());
                move |event: &MouseDownEvent, phase, window, cx| {
                    if !phase.bubble() || event.button != MouseButton::Left || !hitbox.is_hovered(window) {
                        return;
                    }
                    cx.stop_propagation();
                    // A press beside the thumb brings its middle there.
                    let place = event.position.along(axis);
                    let held = if thumb.contains(&event.position) { place - thumb.origin.along(axis) } else { length / 2. };
                    grabbed.set(Some(held));
                    go_to(place - held);
                    cx.notify(view);
                }
            });
            window.on_mouse_event({
                let grabbed = grabbed.clone();
                move |event: &MouseMoveEvent, phase, _, cx| {
                    let Some(held) = grabbed.get().filter(|_| phase.capture()) else { return };
                    if event.dragging() {
                        go_to(event.position.along(axis) - held);
                    } else {
                        grabbed.set(None);
                    }
                    cx.stop_propagation();
                    cx.notify(view);
                }
            });
            window.on_mouse_event({
                let grabbed = grabbed.clone();
                move |_: &MouseUpEvent, phase, _, cx| {
                    if phase.capture() && grabbed.take().is_some() {
                        cx.notify(view);
                    }
                }
            });
        };
        let bar = canvas(|bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal), paint).absolute().bottom_0().right_0();
        match axis {
            Axis::Vertical => bar.top_0().w(px(WIDTH)),
            Axis::Horizontal => bar.left_0().h(px(WIDTH)),
        }
    }
}

/// A control that the part around it scrolls to when the keyboard goes there, as a browser does. See [`Scroll::follow`].
pub fn reveals(control: impl IntoElement) -> Reveals {
    Reveals(control.into_any_element())
}

pub struct Reveals(AnyElement);

impl Element for Reveals {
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
        if self.0.prepaint(window, cx).is_some() && window.last_input_was_keyboard() {
            window.request_autoscroll(bounds);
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
