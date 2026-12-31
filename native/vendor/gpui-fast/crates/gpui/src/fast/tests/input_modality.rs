//! Tests of which key presses a window takes as keyboard modality. See
//! [`crate::fast::input_modality`].

use crate::{
    AnyWindowHandle, App, AppContext as _, Context, IntoElement, Keystroke, Modifiers,
    MouseMoveEvent, PlatformInput, Render, TestAppContext, Window, div, point, px,
};

struct Empty;

impl Render for Empty {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

fn with_window<R>(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    f: impl FnOnce(&mut Window, &mut App) -> R,
) -> R {
    cx.update_window(window, |_, window, cx| f(window, cx))
        .unwrap()
}

fn press(cx: &mut TestAppContext, window: AnyWindowHandle, keystroke: &'static str) -> bool {
    with_window(cx, window, |window, cx| {
        window.dispatch_keystroke(Keystroke::parse(keystroke).unwrap(), cx);
        window.last_input_was_keyboard()
    })
}

fn move_mouse(cx: &mut TestAppContext, window: AnyWindowHandle) {
    with_window(cx, window, |window, cx| {
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(10.), px(10.)),
                pressed_button: None,
                modifiers: Modifiers::default(),
            }),
            cx,
        );
    });
}

/// A shortcut after a mouse click leaves the window in mouse modality, so
/// whatever the click focused shows no focus ring.
#[test]
fn a_shortcut_keeps_mouse_modality() {
    let mut cx = TestAppContext::single();
    let window = cx.add_window(|_, _| Empty).into();
    move_mouse(&mut cx, window);
    for keystroke in ["cmd-w", "ctrl-c"] {
        assert!(
            !press(&mut cx, window, keystroke),
            "{keystroke} keeps mouse modality"
        );
    }
    assert!(press(&mut cx, window, "tab"), "tab switches to keyboard");
}

/// A shortcut during keyboard navigation does not end it.
#[test]
fn a_shortcut_keeps_keyboard_modality() {
    let mut cx = TestAppContext::single();
    let window = cx.add_window(|_, _| Empty).into();
    assert!(press(&mut cx, window, "tab"));
    assert!(
        press(&mut cx, window, "cmd-c"),
        "cmd-c keeps keyboard modality"
    );
}
