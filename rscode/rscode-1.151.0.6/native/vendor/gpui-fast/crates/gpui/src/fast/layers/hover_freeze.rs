//! Hover held still while a wheel scrolls content under a still pointer.
//!
//! A wheel moves what is under the pointer without the pointer moving: every
//! frame of the scroll finds another row hovered, renders the row it leaves
//! and the row it enters again, and each may start an animation (a hover
//! card fading in, a toolbar showing) that keeps the list off its layer. A
//! frame of a long transcript scrolled by the wheel then costs about what it
//! costs without layers.
//!
//! So for [`HOVER_FREEZE`] after a wheel event, while the pointer stays where
//! the event was, hover is held still: while a frame is drawn,
//! [`crate::HitboxId::is_hovered`] is false and the hit test a list foretells
//! for its rows is empty, and hover listeners of either [`HoverListenerMode`]
//! hear nothing, as a frame is drawn or as the pointer moves. Nothing else is
//! held. The frame's hit test stays the geometry under the pointer, so the
//! cursor follows it, and events dispatched between frames read it: a click at
//! the spot the wheel scrolled under reaches its handler. When the wheel stops
//! the window is drawn again, and hover follows the pointer as before. A
//! pointer moved away, or moved with a button held as a drag is, ends the
//! freeze at once.
//!
//! A pointer on a trackpad drifts while fingers swipe and while momentum
//! scrolls on: moves of a point or less, often fractional, that add up to
//! about a dozen points between two wheel events and to far more over a
//! gesture. So the pointer counts as still while it stays within
//! [`HOVER_FREEZE_SLOP`] of where it was at the last wheel event, measured
//! afresh at each event rather than over the whole scroll.
//!
//! A pointer moved farther than that between two wheel events is moved on
//! purpose, and the freeze ends for the rest of the scroll: the wheel events
//! that keep coming do not bring it back while the pointer keeps moving, or
//! hover would flash on and off with each move. Once the pointer stays within
//! the slop for a whole interval between wheel events, the next one holds
//! hover still again, as does the first of a scroll that starts after the
//! hold lapsed.
//!
//! A trackpad swipe holds the freeze until its fingers lift, however long they
//! pause: a finger that stops sends nothing, and content that keeps moving on
//! its own (an edge stretched past the end and springing back) would draw the
//! frames after [`HOVER_FREEZE`] with the row under the pointer hovered, then
//! hide it again at the next packet, so the row flickers.
//!
//! A listener that was hovered may not be painted again: a wheel can scroll its
//! row out of a list while it hears nothing, and only painting asks it. So the
//! listeners that last heard `true` are tracked, and the first frame drawn
//! without the freeze tells those no longer under the pointer. See
//! [`HoveredListener`].

use gpui_scheduler::Instant;
use std::{cell::RefCell, rc::Rc, time::Duration};

use crate::{
    App, Hitbox, HoverListenerMode, MouseDownEvent, Pixels, PlatformInput, Point, ScrollDelta,
    ScrollEvent, TouchPhase, Window,
};

/// How long after the last wheel event hover stays held still.
pub(crate) const HOVER_FREEZE: Duration = Duration::from_millis(100);

/// How far, in logical pixels, the pointer may drift between two wheel events
/// and still count as still.
pub(crate) const HOVER_FREEZE_SLOP: f32 = 16.;

/// When the window last got a wheel event, where the pointer was, and whether
/// it has moved since.
pub(crate) struct HoverFreeze {
    last_wheel: Option<Instant>,
    /// Where the pointer was at the last wheel event.
    anchor: Option<Point<Pixels>>,
    /// Whether the pointer has moved farther than [`HOVER_FREEZE_SLOP`] from
    /// the anchor since the last wheel event.
    moved: bool,
    /// Whether a moved pointer ended the freeze for this scroll.
    released: bool,
    fingers: Fingers,
    /// Off in the crate's own tests, which scroll under a still pointer to
    /// test what hover does as rows move; see `Window::set_hover_freeze`.
    enabled: bool,
    /// The hover listeners that last heard `true`.
    hovered: Vec<HoveredListener>,
}

/// Where the fingers of a trackpad swipe are, as its wheel events tell.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Fingers {
    /// No swipe is under way: a wheel, momentum after a swipe, or nothing.
    #[default]
    Lifted,
    /// Down on the trackpad, not yet moved.
    Resting,
    /// Down, and they have scrolled: the freeze holds until they lift.
    Scrolling,
}

impl Fingers {
    /// Where the fingers are after a wheel event in `phase` that moved by `delta`.
    ///
    /// The platform reports a touch as `Started` before it knows a swipe
    /// follows, and a touch that lifts without moving as a `Moved` of
    /// nothing, never `Ended`; momentum after a lift is `Moved` too. So only a
    /// touch that moved holds the freeze, and nothing else does.
    fn after(self, phase: TouchPhase, delta: ScrollDelta) -> Self {
        let moved = match delta {
            ScrollDelta::Pixels(delta) => delta.x != Pixels::ZERO || delta.y != Pixels::ZERO,
            ScrollDelta::Lines(delta) => delta.x != 0. || delta.y != 0.,
            // Page ticks never belong to a continuous trackpad gesture.
            ScrollDelta::Pages(_) => return Self::Lifted,
        };
        match phase {
            TouchPhase::Started if moved => Self::Scrolling,
            TouchPhase::Started => Self::Resting,
            TouchPhase::Moved if self == Self::Lifted || !moved => Self::Lifted,
            TouchPhase::Moved => Self::Scrolling,
            TouchPhase::Ended | TouchPhase::Cancelled => Self::Lifted,
        }
    }
}

/// A hover listener, with what it takes to tell it hover has ended without
/// painting it.
#[derive(Clone)]
struct HoveredListener {
    was_hovered: Rc<RefCell<bool>>,
    has_mouse_down: Rc<RefCell<Option<MouseDownEvent>>>,
    listener: Rc<dyn Fn(&bool, &mut Window, &mut App)>,
    /// The hitbox it was last painted with.
    hitbox: Hitbox,
    mode: HoverListenerMode,
}

impl HoveredListener {
    /// Tells the listener a change of hover, tracking it while it is hovered.
    fn update(&self, is_hovered: bool, window: &mut Window, cx: &mut App) {
        if is_hovered == *self.was_hovered.borrow() {
            return;
        }
        *self.was_hovered.borrow_mut() = is_hovered;
        self.heard(is_hovered, window);
        (self.listener)(&is_hovered, window, cx);
    }

    /// Tracks the listener while it is hovered, as it is told `is_hovered`.
    fn heard(&self, is_hovered: bool, window: &mut Window) {
        if is_hovered {
            note_hovered(window, self);
        } else {
            let hovered = &mut window.fast_layers.hover_freeze.hovered;
            hovered.retain(|listener| !Rc::ptr_eq(&listener.was_hovered, &self.was_hovered));
        }
    }

    /// Whether a frame drawn now would leave the listener hovered. A press
    /// keeps it hovered only while its element is still drawn: one removed
    /// before the press is released no longer sees the release, so the press
    /// is never cleared.
    fn still_hovered(&self, window: &Window, cx: &App) -> bool {
        (self.has_mouse_down.borrow().is_some()
            && window
                .rendered_frame
                .hitboxes
                .iter()
                .any(|hitbox| hitbox.id == self.hitbox.id))
            || (!cx.has_active_drag() && self.mode.is_hovered(&self.hitbox, window))
    }
}

/// Wraps the hover listener an element paints with `hitbox`, which is told
/// of each change of hover, so that it is tracked while it is hovered.
pub(crate) fn track_listener(
    window: &mut Window,
    was_hovered: &Rc<RefCell<bool>>,
    has_mouse_down: &Rc<RefCell<Option<MouseDownEvent>>>,
    listener: impl Fn(&bool, &mut Window, &mut App) + 'static,
    hitbox: &Hitbox,
    mode: HoverListenerMode,
) -> Rc<dyn Fn(&bool, &mut Window, &mut App)> {
    let tracked = HoveredListener {
        was_hovered: was_hovered.clone(),
        has_mouse_down: has_mouse_down.clone(),
        listener: Rc::new(listener),
        hitbox: hitbox.clone(),
        mode,
    };
    // A listener hearing it is hovered is painted with this hitbox now.
    if *was_hovered.borrow() {
        note_hovered(window, &tracked);
    }
    Rc::new(
        move |is_hovered: &bool, window: &mut Window, cx: &mut App| {
            tracked.heard(*is_hovered, window);
            (tracked.listener)(is_hovered, window, cx);
        },
    )
}

/// Keeps `listener` as a hovered one, with the hitbox it was just painted with.
fn note_hovered(window: &mut Window, listener: &HoveredListener) {
    let hovered = &mut window.fast_layers.hover_freeze.hovered;
    match hovered
        .iter_mut()
        .find(|held| Rc::ptr_eq(&held.was_hovered, &listener.was_hovered))
    {
        Some(held) => *held = listener.clone(),
        None => hovered.push(listener.clone()),
    }
}

/// Tells a hovered listener that a frame just drawn without the freeze left off
/// the pointer, painted or not, that it no longer is. A listener painted in that
/// frame has been told already, or will be by what it deferred, and the telling
/// is idempotent. Runs after the frame is in place, with hit testing on it.
pub(crate) fn release_unhovered(window: &mut Window, cx: &mut App) {
    if window.fast_layers.hover_freeze.hovered.is_empty() || frozen(window) {
        return;
    }
    for index in 0..window.fast_layers.hover_freeze.hovered.len() {
        let held = &window.fast_layers.hover_freeze.hovered[index];
        if !held.still_hovered(window, cx) {
            let held = held.clone();
            window.defer(cx, move |window, cx| held.update(false, window, cx));
        }
    }
}

impl Default for HoverFreeze {
    fn default() -> Self {
        Self {
            last_wheel: None,
            anchor: None,
            moved: false,
            released: false,
            fingers: Fingers::default(),
            enabled: !cfg!(test),
            hovered: Vec::new(),
        }
    }
}

/// Notes a wheel event at the pointer's position, and draws the window again
/// once hover is no longer held still for it. A freeze a moved pointer ended
/// stays ended if the pointer moved again since the last wheel event and the
/// hold has not lapsed.
pub(crate) fn note_wheel(window: &mut Window, cx: &mut App, event: &ScrollEvent) {
    let mouse_position = window.mouse_position;
    let freeze = &mut window.fast_layers.hover_freeze;
    if !freeze.enabled {
        return;
    }
    freeze.released = freeze.released && freeze.held() && freeze.moved;
    freeze.moved = false;
    freeze.anchor = Some(mouse_position);
    freeze.last_wheel = Some(Instant::now());
    freeze.fingers = freeze.fingers.after(event.touch_phase, event.delta);
    window
        .spawn(cx, async move |cx| {
            cx.background_executor()
                .timer(HOVER_FREEZE + Duration::from_millis(10))
                .await;
            cx.update(|window, _| {
                if !frozen(window) {
                    window.refresh();
                }
            })
            .ok();
        })
        .detach();
}

/// Ends the freeze for the rest of the scroll once an event other than a
/// wheel's puts the pointer farther than [`HOVER_FREEZE_SLOP`] from where it
/// was at the last wheel event, or moves it with a button held: a drag, or
/// files dragged over the window, whose drop target shows by its hover.
pub(crate) fn note_pointer(window: &mut Window, event: &PlatformInput) {
    let dragged = match event {
        PlatformInput::Scroll(_) => return,
        PlatformInput::MouseMove(event) => event.pressed_button.is_some(),
        _ => false,
    };
    let mouse_position = window.mouse_position;
    let freeze = &mut window.fast_layers.hover_freeze;
    if freeze
        .anchor
        .is_some_and(|anchor| dragged || !within_slop(anchor, mouse_position))
    {
        let ended = freeze.held() && !freeze.released && !freeze.hovered.is_empty();
        freeze.moved = true;
        freeze.released = true;
        // A pointer that stays over the same hitboxes dirties nothing, and only
        // a frame drawn now tells the listeners scrolled away that hover ended.
        if ended {
            window.refresh();
        }
    }
}

/// Whether hover is held still: a wheel event came less than
/// [`HOVER_FREEZE`] ago, or a swipe's fingers are still down, no moved
/// pointer ended the freeze, and the pointer is within [`HOVER_FREEZE_SLOP`]
/// of where it was at the last wheel event.
pub(crate) fn frozen(window: &Window) -> bool {
    let freeze = &window.fast_layers.hover_freeze;
    freeze.held()
        && !freeze.released
        && freeze
            .anchor
            .is_some_and(|anchor| within_slop(anchor, window.mouse_position))
}

impl HoverFreeze {
    /// Whether the wheel holds hover still, wherever the pointer is: a wheel
    /// event came less than [`HOVER_FREEZE`] ago, or a swipe's fingers are
    /// still down.
    fn held(&self) -> bool {
        self.last_wheel
            .is_some_and(|at| self.fingers == Fingers::Scrolling || at.elapsed() < HOVER_FREEZE)
    }
}

/// Whether `position` lies within [`HOVER_FREEZE_SLOP`] of `anchor`.
fn within_slop(anchor: Point<Pixels>, position: Point<Pixels>) -> bool {
    f32::from(anchor.x - position.x).hypot(f32::from(anchor.y - position.y)) <= HOVER_FREEZE_SLOP
}

/// Whether hover reads as nothing for a hitbox the pointer has not captured,
/// for [`crate::HitboxId::is_hovered`] and what a retained subtree records of
/// it: while a frame is drawn with hover held still. Keyboard input does not
/// hide it (RSCode: CSS `:hover` follows only the pointer).
///
/// Event dispatch is not drawing. A mouse listener asks `is_hovered` before it
/// runs, so holding hover there too would drop a click made under a still
/// pointer right after the wheel.
pub(crate) fn hides_hover(window: &Window) -> bool {
    !window.invalidator.not_drawing() && frozen(window)
}

/// Whether a frame being drawn leaves hover listeners as they were, for any
/// input modality.
pub(crate) fn holds_listeners(window: &Window) -> bool {
    !window.invalidator.not_drawing() && frozen(window)
}

impl Window {
    /// Turns holding hover still while a wheel scrolls on or off for this
    /// window, for the crate's tests.
    #[cfg(test)]
    pub(crate) fn set_hover_freeze(&mut self, enabled: bool) {
        self.fast_layers.hover_freeze.enabled = enabled;
        self.fast_layers.hover_freeze.last_wheel = None;
        self.fast_layers.hover_freeze.anchor = None;
        self.fast_layers.hover_freeze.moved = false;
        self.fast_layers.hover_freeze.released = false;
        self.fast_layers.hover_freeze.fingers = Fingers::default();
    }
}

#[cfg(test)]
impl HoverFreeze {
    pub(crate) fn end_for_test(&mut self) {
        self.last_wheel = None;
        self.anchor = None;
        self.moved = false;
        self.released = false;
        self.fingers = Fingers::default();
    }

    /// How many hover listeners are kept as hovered.
    pub(crate) fn hovered_listeners(&self) -> usize {
        self.hovered.len()
    }
}

#[cfg(test)]
mod tests {
    use super::{HOVER_FREEZE, frozen};
    use crate::{
        Context, FileDropEvent, IntoElement, MouseButton, MouseMoveEvent, PlatformInput, Render,
        ScrollDelta, ScrollEvent, Styled as _, TestAppContext, TouchPhase, Window, WindowHandle,
        div, point, px,
    };

    struct Page;

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full()
        }
    }

    fn open(cx: &mut TestAppContext) -> WindowHandle<Page> {
        let window = cx.add_window(|_, _| Page);
        window
            .update(cx, |_, window, _| window.set_hover_freeze(true))
            .unwrap();
        window
    }

    fn wheel(cx: &mut TestAppContext, window: WindowHandle<Page>, phase: TouchPhase, dy: f32) {
        wheel_at(cx, window, phase, dy, (10., 10.));
    }

    fn wheel_at(
        cx: &mut TestAppContext,
        window: WindowHandle<Page>,
        phase: TouchPhase,
        dy: f32,
        (x, y): (f32, f32),
    ) {
        window
            .update(cx, |_, window, cx| {
                window.dispatch_event(
                    PlatformInput::Scroll(ScrollEvent {
                        position: point(px(x), px(y)),
                        delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
                        touch_phase: phase,
                        ..Default::default()
                    }),
                    cx,
                );
            })
            .unwrap();
    }

    /// Whether hover is held still once longer than [`HOVER_FREEZE`] has
    /// passed since the last wheel event, on a clock the test does not advance.
    fn held_after_a_pause(cx: &mut TestAppContext, window: WindowHandle<Page>) -> bool {
        window
            .update(cx, |_, window, _| {
                if let Some(at) = &mut window.fast_layers.hover_freeze.last_wheel {
                    *at = at.checked_sub(HOVER_FREEZE * 2).unwrap();
                }
                frozen(window)
            })
            .unwrap()
    }

    #[crate::test]
    fn a_swipe_holds_hover_still_until_its_fingers_lift(cx: &mut TestAppContext) {
        let window = open(cx);
        wheel(cx, window, TouchPhase::Started, 0.);
        wheel(cx, window, TouchPhase::Moved, -12.);
        assert!(held_after_a_pause(cx, window), "fingers paused mid-swipe");
        wheel(cx, window, TouchPhase::Moved, -8.);
        assert!(held_after_a_pause(cx, window), "and again");

        wheel(cx, window, TouchPhase::Ended, 0.);
        assert!(window.update(cx, |_, window, _| frozen(window)).unwrap());
        assert!(!held_after_a_pause(cx, window), "lifted");

        // Momentum after the lift holds it no longer than a wheel does.
        wheel(cx, window, TouchPhase::Moved, -20.);
        assert!(!held_after_a_pause(cx, window), "momentum");
    }

    #[crate::test]
    fn only_a_swipe_that_moved_holds_hover_still(cx: &mut TestAppContext) {
        let window = open(cx);
        // A touch that lifts without moving: `Started`, then a `Moved` of nothing.
        wheel(cx, window, TouchPhase::Started, 0.);
        assert!(!held_after_a_pause(cx, window), "resting");
        wheel(cx, window, TouchPhase::Moved, 0.);
        assert!(!held_after_a_pause(cx, window), "touched and lifted");

        // A wheel sends no phase.
        wheel(cx, window, TouchPhase::Moved, -40.);
        assert!(!held_after_a_pause(cx, window), "wheel");
    }

    fn move_to(cx: &mut TestAppContext, window: WindowHandle<Page>, (x, y): (f32, f32)) {
        dispatch(
            cx,
            window,
            PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(x), px(y)),
                pressed_button: None,
                modifiers: Default::default(),
            }),
        );
    }

    fn dispatch(cx: &mut TestAppContext, window: WindowHandle<Page>, event: PlatformInput) {
        window
            .update(cx, |_, window, cx| window.dispatch_event(event, cx))
            .unwrap();
    }

    fn is_frozen(cx: &mut TestAppContext, window: WindowHandle<Page>) -> bool {
        window.update(cx, |_, window, _| frozen(window)).unwrap()
    }

    #[crate::test]
    fn a_pointer_that_moves_ends_a_held_swipe(cx: &mut TestAppContext) {
        let window = open(cx);
        wheel(cx, window, TouchPhase::Started, 0.);
        wheel(cx, window, TouchPhase::Moved, -12.);
        move_to(cx, window, (30., 30.));
        assert!(!is_frozen(cx, window));
    }

    #[crate::test]
    fn drift_adding_up_past_the_slop_across_wheel_events_keeps_a_swipe_held(
        cx: &mut TestAppContext,
    ) {
        let window = open(cx);
        wheel(cx, window, TouchPhase::Started, 0.);
        wheel(cx, window, TouchPhase::Moved, -12.);
        // Sub-point moves and a jump of about ten points between packets,
        // each packet sent where the pointer is: about 100 px in all, never
        // the slop between two.
        let mut position = (10., 10.);
        for step in 0..10 {
            position = (position.0 + 0.4, position.1 + 0.3);
            move_to(cx, window, position);
            position = (position.0 + 8., position.1 + 6.);
            move_to(cx, window, position);
            assert!(is_frozen(cx, window), "step {step}: moved to {position:?}");
            wheel_at(cx, window, TouchPhase::Moved, -6., position);
            assert!(held_after_a_pause(cx, window), "step {step}: wheel");
        }
    }

    #[crate::test]
    fn a_pointer_moved_past_the_slop_ends_a_swipe_held_until_it_rests(cx: &mut TestAppContext) {
        let window = open(cx);
        wheel(cx, window, TouchPhase::Started, 0.);
        wheel(cx, window, TouchPhase::Moved, -12.);
        move_to(cx, window, (40., 10.));
        assert!(!is_frozen(cx, window), "moved 30 px");
        move_to(cx, window, (12., 10.));
        assert!(!is_frozen(cx, window), "came back");

        // Packets that come while the pointer keeps moving leave hover live.
        let mut x = 12.;
        for step in 0..3 {
            wheel_at(cx, window, TouchPhase::Moved, -6., (x, 10.));
            assert!(!is_frozen(cx, window), "step {step}: wheel while moving");
            x += 20.;
            move_to(cx, window, (x, 10.));
            assert!(!is_frozen(cx, window), "step {step}: moved");
        }

        // An interval in which the pointer drifts 10 px, within the slop: the packet
        // after it holds hover still again, as do those after.
        wheel_at(cx, window, TouchPhase::Moved, -6., (x, 10.));
        assert!(
            !is_frozen(cx, window),
            "the pointer moved before this packet"
        );
        move_to(cx, window, (x + 8., 16.));
        wheel_at(cx, window, TouchPhase::Moved, -6., (x + 8., 16.));
        assert!(held_after_a_pause(cx, window), "rested through an interval");
        wheel_at(cx, window, TouchPhase::Moved, -6., (x + 8., 16.));
        assert!(held_after_a_pause(cx, window), "and still resting");
    }

    #[crate::test]
    fn a_drag_within_the_slop_ends_a_held_swipe(cx: &mut TestAppContext) {
        let window = open(cx);
        wheel(cx, window, TouchPhase::Started, 0.);
        wheel(cx, window, TouchPhase::Moved, -12.);
        dispatch(
            cx,
            window,
            PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(11.), px(10.)),
                pressed_button: Some(MouseButton::Left),
                modifiers: Default::default(),
            }),
        );
        assert!(!is_frozen(cx, window), "a drag");

        let window = open(cx);
        wheel(cx, window, TouchPhase::Started, 0.);
        wheel(cx, window, TouchPhase::Moved, -12.);
        dispatch(
            cx,
            window,
            PlatformInput::FileDrop(FileDropEvent::Pending {
                position: point(px(11.), px(10.)),
            }),
        );
        assert!(!is_frozen(cx, window), "files dragged over the window");
    }

    #[crate::test]
    fn a_scroll_after_the_hold_lapsed_holds_hover_still_again(cx: &mut TestAppContext) {
        let window = open(cx);
        // A wheel, and a pointer moved while it held.
        wheel(cx, window, TouchPhase::Moved, -40.);
        move_to(cx, window, (30., 10.));
        assert!(!is_frozen(cx, window), "moved");
        assert!(!held_after_a_pause(cx, window), "lapsed");

        // The pointer moved since the last wheel event, but that scroll is over.
        wheel_at(cx, window, TouchPhase::Moved, -40., (30., 10.));
        assert!(is_frozen(cx, window), "a new scroll");
    }
}
