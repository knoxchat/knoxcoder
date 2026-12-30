//! A press, a release and a switch between keys and pointer draw again the
//! views that show them, not the whole window: an element's active style is
//! drawn by the view it is in ([`crate::fast::press`]), and the input modality
//! is a read recorded like the pointer's
//! ([`crate::Window::last_input_was_keyboard`]).

use crate::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, Modifiers,
    MouseButton, ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _,
    TestAppContext, VisualTestContext, Window, div, point, px,
};
use std::{cell::Cell, rc::Rc};

/// A view that reads nothing a press or the modality changes.
struct Plain {
    builds: Rc<Cell<usize>>,
}

impl Render for Plain {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.builds.set(self.builds.get() + 1);
        div().w(px(100.)).h(px(20.)).bg(crate::black()).child("plain")
    }
}

/// A button with an active style and a click listener.
struct Button {
    builds: Rc<Cell<usize>>,
    clicks: Rc<Cell<usize>>,
}

impl Render for Button {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.builds.set(self.builds.get() + 1);
        let clicks = self.clicks.clone();
        div()
            .id("button")
            .debug_selector(|| "button".into())
            .w(px(100.))
            .h(px(20.))
            .bg(crate::black())
            .active(|style| style.bg(crate::white()))
            .on_click(move |_, _, _| clicks.set(clicks.get() + 1))
    }
}

/// A view whose color tells whether the last input was a key.
struct Modality {
    builds: Rc<Cell<usize>>,
}

impl Render for Modality {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.builds.set(self.builds.get() + 1);
        let keyboard = window.last_input_was_keyboard();
        div()
            .w(px(100.))
            .h(px(20.))
            .bg(if keyboard { crate::green() } else { crate::yellow() })
    }
}

struct Root {
    plain: Entity<Plain>,
    button: Entity<Button>,
    modality: Entity<Modality>,
}

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size(px(400.))
            .child(self.plain.clone())
            .child(self.button.clone())
            .child(self.modality.clone())
    }
}

#[derive(Default)]
struct Counts {
    plain: Rc<Cell<usize>>,
    button: Rc<Cell<usize>>,
    modality: Rc<Cell<usize>>,
    clicks: Rc<Cell<usize>>,
}

impl Counts {
    fn now(&self) -> [usize; 3] {
        [self.plain.get(), self.button.get(), self.modality.get()]
    }
}

fn window(cx: &mut TestAppContext) -> (Counts, &mut VisualTestContext) {
    let counts = Counts::default();
    let (plain, button, modality, clicks) = (
        counts.plain.clone(),
        counts.button.clone(),
        counts.modality.clone(),
        counts.clicks.clone(),
    );
    let (_, cx) = cx.add_window_view(move |_, cx| Root {
        plain: cx.new(|_| Plain { builds: plain }),
        button: cx.new(|_| Button {
            builds: button,
            clicks,
        }),
        modality: cx.new(|_| Modality { builds: modality }),
    });
    cx.run_until_parked();
    (counts, cx)
}

/// What the retained frame drew differently from drawing it all again.
fn difference(cx: &mut VisualTestContext) -> Option<String> {
    cx.update(|window, cx| window.retained_frame_difference(cx))
}

#[test]
fn pressing_and_releasing_an_element_builds_again_only_the_view_it_is_in() {
    let mut cx = TestAppContext::single();
    let (counts, cx) = window(&mut cx);
    let button = cx.debug_bounds("button").expect("the button is drawn").center();
    cx.simulate_mouse_move(button, None, Modifiers::none());
    cx.run_until_parked();

    let before = counts.now();
    cx.simulate_mouse_down(button, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    let pressed = counts.now();
    assert_eq!(pressed[0], before[0], "the plain view is reused on the press");
    assert!(pressed[1] > before[1], "the button, now active, is built again");

    cx.simulate_mouse_up(button, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    let released = counts.now();
    assert_eq!(released[0], pressed[0], "the plain view is reused on the release");
    assert!(released[1] > pressed[1], "the button, no longer active, is built again");
    assert_eq!(counts.clicks.get(), 1, "the press and release are one click");
}

#[test]
fn switching_between_keys_and_pointer_builds_again_only_the_views_that_read_it() {
    let mut cx = TestAppContext::single();
    let (counts, cx) = window(&mut cx);
    let away = point(px(300.), px(300.));

    let before = counts.now();
    cx.simulate_keystrokes("a");
    cx.run_until_parked();
    let keyed = counts.now();
    assert_eq!(keyed[0], before[0], "the plain view is reused when a key follows the pointer");
    assert!(keyed[2] > before[2], "the view showing the modality is built again");

    cx.simulate_mouse_move(away, None, Modifiers::none());
    cx.run_until_parked();
    let moved = counts.now();
    assert_eq!(moved[0], keyed[0], "the plain view is reused when the pointer follows a key");
    assert!(moved[2] > keyed[2], "the view showing the modality is built again");
}

/// A frame drawn after each press, release and switch of modality is what
/// drawing the whole window again draws. (The check draws everything again,
/// so the frame after it builds every view: the counts are the tests above.)
#[test]
fn frames_drawn_after_presses_and_modality_switches_are_what_drawing_it_all_again_draws() {
    let mut cx = TestAppContext::single();
    let (_, cx) = window(&mut cx);
    let button = cx.debug_bounds("button").expect("the button is drawn").center();
    let away = point(px(300.), px(300.));
    cx.simulate_mouse_move(button, None, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_mouse_down(button, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(difference(cx), None, "pressed");
    cx.simulate_mouse_up(button, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(difference(cx), None, "released");
    cx.simulate_keystrokes("a");
    cx.run_until_parked();
    assert_eq!(difference(cx), None, "after a key");
    cx.simulate_mouse_move(away, None, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(difference(cx), None, "after the pointer");
}
