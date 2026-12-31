//! Control's own key events into a webview (`Offscreen::sync_control`), as the view's GTK widget receives them.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{Bounds, HitboxBehavior, IntoElement, Modifiers, PinchEvent, Render, ScrollDelta, ScrollEvent, Styled, canvas, point, px, size};
use gtk::glib::Propagation;
use gtk::prelude::*;
use webkit2gtk::WebView;

use super::Offscreen;

/// A view's hitbox over the window, listening as `Offscreen::show` has it.
struct Host(Rc<Offscreen>);

impl Render for Host {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        let view = self.0.clone();
        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(300.), px(300.)));
        canvas(move |_, window, _| Rc::new(vec![window.insert_hitbox(bounds, HitboxBehavior::BlockMouse)]), move |_, hitboxes, window, _| view.listen(window, bounds.origin, hitboxes)).size_full()
    }
}

/// PDF.js tells a Ctrl+wheel from a pinch by Control's own `keydown` (rscode#1218): the press comes before the wheel,
/// once for the wheels that follow it, and its release before the view loses the focus.
#[gpui::test]
fn control_is_pressed_before_the_wheel_and_released_before_the_focus(cx: &mut gpui::TestAppContext) {
    const CHILD: &str = "RSCODE_TEST_WEBVIEW_CONTROL";
    if std::env::var_os("DISPLAY").is_none() {
        return;
    }
    // GTK stays on the first thread that starts it, which another test may be: this one runs in a process of its own.
    if std::env::var_os(CHILD).is_none() {
        let name = std::thread::current().name().expect("libtest names a test's thread").to_owned();
        let output = std::process::Command::new(std::env::current_exe().unwrap()).args(["--exact", &name, "--nocapture", "--test-threads=1"]).env(CHILD, "1").env("GDK_BACKEND", "x11").output().unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && text.contains("1 passed"), "{text}{}", String::from_utf8_lossy(&output.stderr));
        return;
    }
    gtk::init().unwrap();
    let web = WebView::new();
    let view = Offscreen::new(web.clone());
    let seen = Rc::new(RefCell::new(Vec::new()));
    let log = |name: &'static str| {
        let seen = seen.clone();
        move || seen.borrow_mut().push(name)
    };
    let (press, release, wheel, blur) = (log("press"), log("release"), log("wheel"), log("blur"));
    web.connect_key_press_event(move |_, _| {
        press();
        Propagation::Stop
    });
    web.connect_key_release_event(move |_, _| {
        release();
        Propagation::Stop
    });
    web.connect_scroll_event(move |_, _| {
        wheel();
        Propagation::Stop
    });
    web.connect_focus_out_event(move |_, _| {
        blur();
        Propagation::Stop
    });

    let host = view.clone();
    let (_, cx) = cx.add_window_view(|_, _| Host(host));
    cx.update(|window, cx| drop(window.draw(cx)));
    let position = point(px(50.), px(50.));
    let mut scroll = |modifiers| cx.simulate_event(ScrollEvent { position, delta: ScrollDelta::Lines(point(0., 1.)), modifiers, ..Default::default() });
    scroll(Modifiers::control());
    assert_eq!(seen.take(), ["wheel"], "a view without the keyboard gets no key");

    view.take_keyboard();
    scroll(Modifiers::control());
    scroll(Modifiers::control());
    assert_eq!(seen.take(), ["press", "wheel", "wheel"]);
    scroll(Modifiers::none());
    assert_eq!(seen.take(), ["release", "wheel"]);
    scroll(Modifiers::control());
    view.release_keyboard();
    assert_eq!(seen.take(), ["press", "wheel", "release", "blur"]);

    view.take_keyboard();
    view.state.borrow_mut().size = Some((300, 300));
    cx.simulate_event(PinchEvent { position, delta: 0.1, modifiers: Modifiers::control(), ..Default::default() });
    assert_eq!(seen.take(), ["press", "wheel"], "a pinch brings Control's state too");
}
