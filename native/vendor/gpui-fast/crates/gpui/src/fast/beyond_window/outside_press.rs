//! A press the window cannot see, while it shows popups.
//!
//! A popup closes on a press outside it through `on_mouse_down_out`, which
//! sees presses the window dispatches: on the window's content and, as the
//! platform forwards them, on its popups. A press on the window's title bar
//! or frame, on another window or application, or the application losing
//! focus, reaches no listener, and the popup would stay up beyond the
//! window. For those the platform hands the window [`input`], a mouse down
//! at a position nothing is at, which goes to the mouse listeners the
//! popups registered and to no other: the window's hover, focus, pointer
//! position and its other listeners — a text field's selection, a
//! window-level listener — see nothing of it.

use std::mem;

use crate::{
    App, DispatchEventResult, DispatchPhase, Modifiers, MouseButton, MouseDownEvent, PlatformInput,
    Window, point, px, window::HitTest,
};

/// Where the press [`input`] gives is: nowhere anything is drawn.
const POSITION: f32 = -1_000_000.;

/// The press a platform hands the window for a press it cannot see.
pub(crate) fn input() -> PlatformInput {
    PlatformInput::MouseDown(MouseDownEvent {
        button: MouseButton::Left,
        position: point(px(POSITION), px(POSITION)),
        modifiers: Modifiers::default(),
        click_count: 1,
        first_mouse: false,
    })
}

/// Dispatches `event` to the popups' mouse listeners if it is the press
/// [`input`] gives, and returns what came of it; any other event is left to
/// the window's dispatch (`None`).
pub(crate) fn dispatch(
    window: &mut Window,
    event: &PlatformInput,
    cx: &mut App,
) -> Option<DispatchEventResult> {
    let PlatformInput::MouseDown(press) = event else {
        return None;
    };
    if press.position != point(px(POSITION), px(POSITION)) {
        return None;
    }
    let listeners = &window.rendered_frame.mouse_listeners;
    let ranges: Vec<_> = window
        .rendered_frame
        .scene
        .fast_popups
        .listeners
        .popup_ranges(listeners.len())
        .map(|(_, range)| range)
        .collect();
    let mut result = DispatchEventResult::default();
    if ranges.is_empty() {
        return Some(result);
    }
    cx.propagate_event = true;
    window.default_prevented = false;
    // Nothing is under a press nowhere: every hitbox reads as not hovered
    // and as not holding the pointer — which may still be where the window
    // last saw it, on a popup, as the pointer left the popup for somewhere
    // the window cannot see — and the window's own hit test and pointer
    // position come back unchanged afterwards.
    let hit_test = mem::replace(&mut window.mouse_hit_test, HitTest::default());
    let position = mem::replace(&mut window.mouse_position, press.position);
    let mut listeners = mem::take(&mut window.rendered_frame.mouse_listeners);
    let event: &dyn std::any::Any = press;
    'capture: for range in &ranges {
        for listener in &mut listeners[range.clone()] {
            if let Some(listener) = listener.as_mut() {
                listener(event, DispatchPhase::Capture, window, cx);
                if !cx.propagate_event {
                    break 'capture;
                }
            }
        }
    }
    if cx.propagate_event {
        'bubble: for range in ranges.iter().rev() {
            for listener in listeners[range.clone()].iter_mut().rev() {
                if let Some(listener) = listener.as_mut() {
                    listener(event, DispatchPhase::Bubble, window, cx);
                    if !cx.propagate_event {
                        break 'bubble;
                    }
                }
            }
        }
    }
    window.rendered_frame.mouse_listeners = listeners;
    window.mouse_hit_test = hit_test;
    window.mouse_position = position;
    result.propagate = cx.propagate_event;
    result.default_prevented = window.default_prevented;
    Some(result)
}
