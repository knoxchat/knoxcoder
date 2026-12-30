//! A press into a webview and GPUI's focus (`on_press`), and a pinch over several (`on_pinch`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{Bounds, FocusHandle, HitboxBehavior, InteractiveElement, IntoElement, Modifiers, MouseButton, ParentElement, Render, Styled, canvas, div, point, px, size};

use super::{on_pinch, on_press};

/// An editor that has the focus, beside a view's hitbox listening as `Offscreen::listen` does.
struct Editor {
    focus: FocusHandle,
    presses: Rc<Cell<usize>>,
}

impl Render for Editor {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        let presses = self.presses.clone();
        div().size_full().track_focus(&self.focus).child(
            canvas(
                |_, window, _| Rc::new(vec![window.insert_hitbox(Bounds::new(point(px(100.), px(100.)), size(px(200.), px(100.))), HitboxBehavior::BlockMouse)]),
                move |_, hitboxes, window, _| {
                    let presses = presses.clone();
                    on_press(window, hitboxes, move |_, _, _| presses.set(presses.get() + 1));
                },
            )
            .size_full(),
        )
    }
}

/// A press into a view leaves no GPUI element focused: with the editor's focus kept, the workbench's next render
/// gave the keyboard back to GPUI (`update_webview_panels`), and the view had it again only from the host page's
/// polled `did-focus` (the Claude Code chat's caret showed after 155 ms median, after none at all on 5 clicks of
/// 20, and keys typed right after the click reached the editor). A press outside the view keeps the editor's focus.
#[gpui::test]
fn a_press_into_a_view_takes_the_keyboard_from_the_focused_element(cx: &mut gpui::TestAppContext) {
    let presses = Rc::new(Cell::new(0));
    let (editor, cx) = cx.add_window_view(|_, cx| Editor { focus: cx.focus_handle(), presses: presses.clone() });
    cx.update(|window, cx| {
        let focus = editor.read(cx).focus.clone();
        window.focus(&focus, cx);
        drop(window.draw(cx));
    });

    cx.simulate_mouse_down(point(px(20.), px(20.)), MouseButton::Left, Modifiers::none());
    assert_eq!(presses.get(), 0, "a press outside the view is not the view's");
    assert!(cx.update(|window, cx| window.focused(cx)).is_some(), "the editor keeps the focus");

    cx.simulate_mouse_down(point(px(150.), px(150.)), MouseButton::Left, Modifiers::none());
    assert_eq!(presses.get(), 1, "the press goes to the view");
    assert!(cx.update(|window, cx| window.focused(cx)).is_none(), "no GPUI element keeps the focus");
}

/// Two views side by side, listening for a pinch as `Offscreen::listen` does.
struct Views(Rc<RefCell<Vec<String>>>);

impl Render for Views {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        let seen = self.0.clone();
        canvas(
            |_, window, _| [0., 100.].map(|x| Rc::new(vec![window.insert_hitbox(Bounds::new(point(px(x), px(0.)), size(px(100.), px(100.))), HitboxBehavior::BlockMouse)])),
            move |_, views, window, _| {
                for (name, hitboxes) in ["a", "b"].into_iter().zip(views) {
                    let (tracked, pinched) = (seen.clone(), seen.clone());
                    on_pinch(window, hitboxes, move |_| tracked.borrow_mut().push(format!("track {name}")), move |_| pinched.borrow_mut().push(format!("pinch {name}")));
                }
            },
        )
        .size_full()
    }
}

/// A pinch over one view goes to it alone, and each view follows it once, for when it crosses into another.
#[gpui::test]
fn every_view_follows_a_pinch_and_the_one_under_it_takes_it(cx: &mut gpui::TestAppContext) {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let (_, cx) = cx.add_window_view(|_, _| Views(seen.clone()));
    cx.update(|window, cx| drop(window.draw(cx)));
    for (x, pinched) in [(50., Some("pinch a")), (150., Some("pinch b")), (250., None)] {
        cx.simulate_mouse_move(point(px(x), px(50.)), None, Modifiers::none());
        cx.simulate_event(gpui::PinchEvent { position: point(px(x), px(50.)), delta: 0.1, ..Default::default() });
        let mut events = seen.take();
        let own = events.iter().position(|event| event.starts_with("pinch")).map(|index| events.remove(index));
        events.sort();
        assert_eq!((events, own.as_deref()), (vec!["track a".to_owned(), "track b".into()], pinched));
    }
}
