//! Moving the focus draws again what reads it, not the whole window. See
//! [`crate::fast::focus_reads`].

use crate::{
    AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, Styled as _, TestAppContext, Window, WindowHandle, div, px,
};
use std::{cell::Cell, rc::Rc};

/// A view that reads no focus.
struct Plain {
    builds: Rc<Cell<usize>>,
}

impl Render for Plain {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.builds.set(self.builds.get() + 1);
        div().w(px(100.)).h(px(20.)).bg(crate::black()).child("plain")
    }
}

/// A field with a focus style, which hands the platform its input handler
/// while focused.
struct Field {
    focus: FocusHandle,
    builds: Rc<Cell<usize>>,
}

impl Render for Field {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.builds.set(self.builds.get() + 1);
        div()
            .track_focus(&self.focus)
            .w(px(100.))
            .h(px(20.))
            .bg(crate::black())
            .focus(|style| style.bg(crate::white()))
            .child(super::retained::text_input(self.focus.clone(), "field"))
    }
}

/// A group whose background tells whether the focus is inside it, read as
/// it renders, around a field.
struct Group {
    focus: FocusHandle,
    field: Entity<Field>,
    builds: Rc<Cell<usize>>,
}

impl Render for Group {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.builds.set(self.builds.get() + 1);
        let inside = self.focus.contains_focused(window, cx);
        div()
            .track_focus(&self.focus)
            .p(px(2.))
            .bg(if inside { crate::blue() } else { crate::red() })
            .child(self.field.clone())
    }
}

/// A view that shows which handle is focused, whatever it is.
struct Status {
    builds: Rc<Cell<usize>>,
}

impl Render for Status {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.builds.set(self.builds.get() + 1);
        let focused = window.focused(cx).is_some();
        div()
            .w(px(100.))
            .h(px(10.))
            .bg(if focused { crate::green() } else { crate::yellow() })
    }
}

struct Root {
    plain: Entity<Plain>,
    group: Entity<Group>,
    status: Entity<Status>,
    elsewhere: FocusHandle,
}

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size(px(400.))
            .child(self.plain.clone())
            .child(self.group.clone())
            .child(self.status.clone())
            .child(
                div()
                    .track_focus(&self.elsewhere)
                    .w(px(100.))
                    .h(px(20.))
                    .bg(crate::black())
                    .focus(|style| style.bg(crate::white())),
            )
    }
}

struct Counts {
    plain: Rc<Cell<usize>>,
    field: Rc<Cell<usize>>,
    group: Rc<Cell<usize>>,
    status: Rc<Cell<usize>>,
}

impl Counts {
    fn now(&self) -> [usize; 4] {
        [
            self.plain.get(),
            self.field.get(),
            self.group.get(),
            self.status.get(),
        ]
    }
}

struct Handles {
    field: FocusHandle,
    group: FocusHandle,
    elsewhere: FocusHandle,
}

fn window(cx: &mut TestAppContext) -> (WindowHandle<Root>, Counts, Handles) {
    let counts = Counts {
        plain: Rc::default(),
        field: Rc::default(),
        group: Rc::default(),
        status: Rc::default(),
    };
    let window = cx.add_window({
        let (plain, field, group, status) = (
            counts.plain.clone(),
            counts.field.clone(),
            counts.group.clone(),
            counts.status.clone(),
        );
        move |_, cx| {
            let field = cx.new(|cx| Field {
                focus: cx.focus_handle(),
                builds: field,
            });
            Root {
                plain: cx.new(|_| Plain { builds: plain }),
                group: cx.new(|cx| Group {
                    focus: cx.focus_handle(),
                    field,
                    builds: group,
                }),
                status: cx.new(|_| Status { builds: status }),
                elsewhere: cx.focus_handle(),
            }
        }
    });
    let handles = window
        .update(cx, |root, _, cx| {
            let group = root.group.read(cx);
            Handles {
                field: group.field.read(cx).focus.clone(),
                group: group.focus.clone(),
                elsewhere: root.elsewhere.clone(),
            }
        })
        .unwrap();
    (window, counts, handles)
}

fn focus(cx: &mut TestAppContext, window: WindowHandle<Root>, handle: &FocusHandle) {
    cx.update_window(window.into(), |_, window, cx| window.focus(handle, cx))
        .unwrap();
}

/// Draws a frame if one is wanted, and returns its quads.
fn draw(cx: &mut TestAppContext, window: WindowHandle<Root>) -> Vec<String> {
    cx.update_window(window.into(), |_, window, cx| {
        if window.invalidator.is_dirty() {
            window.draw(cx).clear(cx);
        }
        window
            .painted_quads()
            .iter()
            .map(|quad| format!("{:?} {:?}", quad.bounds, quad.background))
            .collect()
    })
    .unwrap()
}

/// What the retained frame drew differently from drawing it all again.
fn difference(cx: &mut TestAppContext, window: WindowHandle<Root>) -> Option<String> {
    cx.update_window(window.into(), |_, window, cx| {
        window.retained_frame_difference(cx)
    })
    .unwrap()
}

#[test]
fn moving_the_focus_builds_again_only_the_views_that_read_it() {
    let mut cx = TestAppContext::single();
    let (window, counts, handles) = window(&mut cx);
    draw(&mut cx, window);

    let before = counts.now();
    focus(&mut cx, window, &handles.field);
    draw(&mut cx, window);
    let after = counts.now();
    assert_eq!(after[0], before[0], "the plain view, which reads no focus, is reused");
    assert!(after[1] > before[1], "the field, now focused, is built again");
    assert!(after[2] > before[2], "the group, which now contains the focus, is built again");
    assert!(after[3] > before[3], "the status, which reads which handle is focused, is built again");

    let before = counts.now();
    focus(&mut cx, window, &handles.elsewhere);
    draw(&mut cx, window);
    assert_eq!(counts.now()[0], before[0], "the plain view is reused when the focus leaves");

    // Between two handles outside the group, the group and its field read
    // nothing that changed.
    let other = cx.update(|cx| cx.focus_handle());
    let before = counts.now();
    focus(&mut cx, window, &other);
    draw(&mut cx, window);
    let after = counts.now();
    assert_eq!(after[0], before[0], "the plain view is reused");
    assert_eq!(after[1], before[1], "the field, focused neither before nor now, is reused");
    assert_eq!(after[2], before[2], "the group, holding the focus neither before nor now, is reused");
}

#[test]
fn a_frame_drawn_after_the_focus_moves_is_what_drawing_it_all_again_draws() {
    let mut cx = TestAppContext::single();
    let (window, _, handles) = window(&mut cx);
    let unfocused = draw(&mut cx, window);
    let other = cx.update(|cx| cx.focus_handle());
    for handle in [
        &handles.field,
        &handles.elsewhere,
        &handles.group,
        &handles.field,
        &other,
        &handles.field,
    ] {
        focus(&mut cx, window, handle);
        let drawn = draw(&mut cx, window);
        assert_ne!(drawn, Vec::<String>::new());
        assert_eq!(difference(&mut cx, window), None, "focused {:?}", handle.id);
    }
    cx.update_window(window.into(), |_, window, cx| window.blur(cx))
        .unwrap();
    draw(&mut cx, window);
    assert_eq!(difference(&mut cx, window), None, "blurred");
    assert_eq!(draw(&mut cx, window), unfocused, "blurred, the window looks as it did unfocused");
}
