//! A press and its release redraw only what shows the pressed state. See
//! [`crate::fast::press`].

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use crate::{
    AnyView, AppContext as _, Context, InteractiveElement as _, IntoElement, Modifiers,
    MouseButton, ParentElement as _, Pixels, Point, Render, ScrollDelta, ScrollEvent,
    StatefulInteractiveElement as _, Styled as _, TestAppContext, TouchPhase, VisualTestContext,
    Window, black, div, point, px, white,
};

/// The root view: an element that listens for clicks around the child view.
struct Outer {
    child: AnyView,
    builds: Rc<Cell<usize>>,
}

impl Render for Outer {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.builds.set(self.builds.get() + 1);
        div()
            .id("outer")
            .size(px(400.))
            .on_click(|_, _, _| {})
            .child(self.child.clone())
    }
}

/// An element that listens for clicks and hover, with an active style or not.
struct Pressable {
    active_style: bool,
    clicks: Rc<Cell<usize>>,
    hovered: Rc<RefCell<Vec<bool>>>,
    builds: Rc<Cell<usize>>,
}

impl Render for Pressable {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.builds.set(self.builds.get() + 1);
        let clicks = self.clicks.clone();
        let hovered = self.hovered.clone();
        let pressable = div()
            .id("pressable")
            .debug_selector(|| "pressable".into())
            .w(px(50.))
            .h(px(20.))
            .bg(black())
            .on_click(move |_, _, _| clicks.set(clicks.get() + 1))
            .on_hover(move |is_hovered, _, _| hovered.borrow_mut().push(*is_hovered));
        if self.active_style {
            div().child(pressable.active(|style| style.bg(white())))
        } else {
            div().child(pressable)
        }
    }
}

struct Fixture {
    cx: VisualTestContext,
    outer: Rc<Cell<usize>>,
    pressable: Rc<Cell<usize>>,
    clicks: Rc<Cell<usize>>,
    hovered: Rc<RefCell<Vec<bool>>>,
    at: Point<Pixels>,
}

impl Fixture {
    fn open(active_style: bool, cx: &mut TestAppContext) -> Self {
        let outer = Rc::new(Cell::new(0));
        let pressable = Rc::new(Cell::new(0));
        let clicks = Rc::new(Cell::new(0));
        let hovered = Rc::new(RefCell::new(Vec::new()));
        let window = cx.add_window({
            let (outer, pressable, clicks, hovered) = (
                outer.clone(),
                pressable.clone(),
                clicks.clone(),
                hovered.clone(),
            );
            move |_, cx| {
                let child = cx
                    .new(|_| Pressable {
                        active_style,
                        clicks,
                        hovered,
                        builds: pressable,
                    })
                    .into();
                Outer {
                    child,
                    builds: outer,
                }
            }
        });
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let at = cx
            .debug_bounds("pressable")
            .expect("the pressable element is drawn")
            .center();
        cx.simulate_mouse_move(at, None, Modifiers::default());
        Self {
            cx,
            outer,
            pressable,
            clicks,
            hovered,
            at,
        }
    }

    fn builds(&self) -> (usize, usize) {
        (self.outer.get(), self.pressable.get())
    }

    fn press(&mut self, at: Point<Pixels>) {
        self.cx
            .simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
    }

    fn release(&mut self, at: Point<Pixels>) {
        self.cx
            .simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
    }
}

#[crate::test]
fn a_click_without_an_active_style_builds_no_view(cx: &mut TestAppContext) {
    let mut fixture = Fixture::open(false, cx);
    let builds = fixture.builds();

    fixture.press(fixture.at);
    fixture.release(fixture.at);

    assert_eq!(fixture.clicks.get(), 1, "the click reached its listener");
    assert_eq!(fixture.builds(), builds, "no view was built again");
}

#[crate::test]
fn a_press_with_an_active_style_builds_only_its_own_view(cx: &mut TestAppContext) {
    let mut fixture = Fixture::open(true, cx);
    let (outer, pressable) = fixture.builds();

    fixture.press(fixture.at);
    assert_eq!(
        fixture.builds(),
        (outer, pressable + 1),
        "the press shows the active style"
    );
    fixture.release(fixture.at);
    assert_eq!(
        fixture.builds(),
        (outer, pressable + 2),
        "the release takes it off"
    );
    assert_eq!(fixture.clicks.get(), 1);
}

/// A hover listener hears the pointer leave as it moves while a press is
/// held, even over its element. The release draws no frame, so it tells the
/// listener the pointer is over it again.
#[crate::test]
fn a_release_tells_a_hover_listener_the_pointer_is_over_it_again(cx: &mut TestAppContext) {
    let mut fixture = Fixture::open(false, cx);
    assert_eq!(*fixture.hovered.borrow(), [true]);

    fixture.press(fixture.at);
    let nudged = point(fixture.at.x + px(1.), fixture.at.y);
    fixture
        .cx
        .simulate_mouse_move(nudged, Some(MouseButton::Left), Modifiers::default());
    assert_eq!(
        *fixture.hovered.borrow(),
        [true, false],
        "held by the press"
    );

    fixture.release(nudged);
    assert_eq!(*fixture.hovered.borrow(), [true, false, true]);
    assert_eq!(fixture.clicks.get(), 1);
}

/// While a wheel holds hover still, the release says nothing either; the
/// freeze tells the listener when it ends.
#[crate::test]
fn a_release_while_a_wheel_holds_hover_still_waits_for_the_freeze(cx: &mut TestAppContext) {
    let mut fixture = Fixture::open(false, cx);
    fixture.cx.update(|window, _| window.set_hover_freeze(true));

    fixture.press(fixture.at);
    let nudged = point(fixture.at.x + px(1.), fixture.at.y);
    fixture
        .cx
        .simulate_mouse_move(nudged, Some(MouseButton::Left), Modifiers::default());
    fixture.cx.simulate_event(ScrollEvent {
        position: nudged,
        delta: ScrollDelta::Pixels(point(px(0.), px(-10.))),
        touch_phase: TouchPhase::Moved,
        ..Default::default()
    });
    fixture.release(nudged);
    assert_eq!(
        *fixture.hovered.borrow(),
        [true, false],
        "held still by the wheel"
    );

    fixture.cx.update(|window, _| {
        window.fast_layers.hover_freeze.end_for_test();
        window.refresh();
    });
    fixture.cx.run_until_parked();
    assert_eq!(*fixture.hovered.borrow(), [true, false, true]);
}
