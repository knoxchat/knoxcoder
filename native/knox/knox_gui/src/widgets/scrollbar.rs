// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    App, Bounds, HitboxBehavior, IntoElement, ListState, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Styled, Window, canvas, fill,
    point, px, rgb, size,
};

use crate::look::{Look, fade};

const WIDTH: f32 = 6.;
const SHORTEST_THUMB: f32 = 24.;

/// Where the thumb of a long list is: its top, its height, and how far the list goes for each pixel of it.
fn thumb(list: &ListState, height: f32) -> Option<(f32, f32, f32)> {
    let range = f32::from(list.max_offset_for_scrollbar().y);
    if range < 1. || height <= 0. {
        return None;
    }
    let length = (height * height / (height + range)).max(SHORTEST_THUMB).min(height);
    let ratio = range / (height - length).max(1.);
    let at = (-f32::from(list.scroll_px_offset_for_scrollbar().y)).clamp(0., range) / ratio;
    Some((at, length, ratio))
}

/// The scrollbar at the right edge of the box that `list` fills. The box is `relative`.
pub fn scrollbar(look: &Look, list: &ListState, grabbed: &Rc<Cell<Option<Pixels>>>) -> impl IntoElement + use<> {
    let color = (look.theme)("scrollbarSlider.background").unwrap_or_else(|| fade(rgb(0x797979), 0.4));
    let active = (look.theme)("scrollbarSlider.activeBackground").unwrap_or_else(|| fade(rgb(0x797979), 0.7));
    let (list, grabbed) = (list.clone(), grabbed.clone());
    let paint = move |bounds: Bounds<Pixels>, hitbox: gpui::Hitbox, window: &mut Window, _: &mut App| {
        let Some((at, length, ratio)) = thumb(&list, bounds.size.height.into()) else { return };
        let shape = Bounds::new(bounds.origin + point(px(0.), px(at)), size(bounds.size.width, px(length)));
        let is_active = grabbed.get().is_some() || hitbox.is_hovered(window);
        window.paint_quad(fill(shape, if is_active { active } else { color }).corner_radii(px(WIDTH / 2.)));
        let view = window.current_view();
        window.on_mouse_event({
            let (list, grabbed) = (list.clone(), grabbed.clone());
            move |event: &MouseDownEvent, phase, window, cx| {
                if !phase.bubble() || event.button != MouseButton::Left || !hitbox.is_hovered(window) {
                    return;
                }
                cx.stop_propagation();
                list.scrollbar_drag_started();
                // A press beside the thumb brings its middle there.
                let is_on_thumb = shape.contains(&event.position);
                grabbed.set(Some(if is_on_thumb { event.position.y - shape.origin.y } else { px(length / 2.) }));
                if !is_on_thumb {
                    list.set_offset_from_scrollbar(point(px(0.), -(event.position.y - px(length / 2.) - bounds.origin.y).max(px(0.)) * ratio));
                }
                cx.notify(view);
            }
        });
        window.on_mouse_event({
            let (list, grabbed) = (list.clone(), grabbed.clone());
            move |event: &MouseMoveEvent, phase, _, cx| {
                let Some(held) = grabbed.get().filter(|_| phase.capture()) else { return };
                if event.dragging() {
                    list.set_offset_from_scrollbar(point(px(0.), -(event.position.y - held - bounds.origin.y).max(px(0.)) * ratio));
                } else {
                    grabbed.set(None);
                    list.scrollbar_drag_ended();
                }
                cx.stop_propagation();
                cx.notify(view);
            }
        });
        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
            if phase.capture() && grabbed.take().is_some() {
                list.scrollbar_drag_ended();
                cx.notify(view);
            }
        });
    };
    canvas(|bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal), paint).absolute().top_0().right_0().bottom_0().w(px(WIDTH))
}
