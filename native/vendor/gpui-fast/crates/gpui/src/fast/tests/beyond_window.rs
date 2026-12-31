//! Deferred layers shown beyond their window
//! ([`crate::Deferred::beyond_window`]) on the test platform's popup host.

use std::{
    cell::{Cell, RefCell},
    panic::Location,
    rc::Rc,
};

use crate::prelude::FluentBuilder as _;
use crate::{
    AnyElement, AnyWindowHandle, App, AppContext as _, Bounds, Context, DispatchPhase, Element,
    ElementId, Entity, FocusHandle, GlobalElementId, Hsla, InspectorElementId, InteractiveElement,
    IntoElement, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement, Pixels,
    PlatformInput, Render, StatefulInteractiveElement, Styled, TestAppContext, Window, anchored,
    canvas, deferred, div,
    fast::beyond_window::{
        bands::BAND_SHIFT,
        test_host::{place_popups, set_screens, simulate_placement, with_host},
    },
    point, px, rgb, size,
};

const MENU: u32 = 0x00ff00;
const SUBMENU: u32 = 0x0000ff;
/// The menu's colour once it changes.
const MENU_AGAIN: u32 = 0x00fe00;

/// How the menu's layer is deferred.
#[derive(Clone, Copy, PartialEq)]
enum Placement {
    /// Opted in to leave the window.
    Beyond,
    /// Opted in, from inside a `div` that clips.
    Clipped,
    /// Not opted in.
    InWindow,
}

/// What the menu opens inside it.
#[derive(Clone, Copy, PartialEq)]
enum Nested {
    No,
    /// A layer of its own, not opted in.
    Plain,
    /// A layer of its own, opted in.
    Beyond,
}

struct Menus {
    open: bool,
    placement: Placement,
    menu: Entity<Menu>,
    field_downs_out: Rc<Cell<usize>>,
    field_clicks: Rc<Cell<usize>>,
    /// Presses a window-level listener saw.
    window_downs: Rc<Cell<usize>>,
    field: FocusHandle,
    clock: Entity<Clock>,
}

/// A view next to the menu that renders again on its own.
struct Clock(usize);

impl Render for Clock {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size(px(20.)).child(format!("{}", self.0))
    }
}

/// The menu, a view of its own.
struct Menu {
    height: f32,
    color: u32,
    nested: Nested,
    downs_out: Rc<Cell<usize>>,
}

impl Render for Menu {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let bottom = window.viewport_size().height;
        let downs_out = self.downs_out.clone();
        let nested = self.nested;
        let submenu = || {
            let submenu = anchored()
                .position(point(px(130.), bottom - px(40.)))
                .child(div().id("submenu").size(px(60.)).bg(rgb(SUBMENU)).occlude());
            deferred(submenu).with_priority(2)
        };
        let menu = div()
            .id("menu")
            .w(px(100.))
            .h(px(self.height))
            .bg(rgb(self.color))
            .on_mouse_down_out(move |_, _, _| downs_out.set(downs_out.get() + 1))
            .when(nested == Nested::Plain, |menu| menu.child(submenu()))
            .when(nested == Nested::Beyond, |menu| {
                menu.child(submenu().beyond_window())
            });
        menu
    }
}

impl Render for Menus {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let bottom = window.viewport_size().height;
        let field_downs_out = self.field_downs_out.clone();
        let field_clicks = self.field_clicks.clone();
        let window_downs = self.window_downs.clone();
        let popup = deferred(
            anchored()
                .position(point(px(20.), bottom - px(60.)))
                .child(self.menu.clone()),
        )
        .with_priority(1);
        let root = div()
            .size_full()
            .child(
                div()
                    .id("field")
                    .track_focus(&self.field)
                    .size(px(50.))
                    .on_mouse_down_out(move |_, _, _| {
                        field_downs_out.set(field_downs_out.get() + 1)
                    })
                    .on_click(move |_, _, _| field_clicks.set(field_clicks.get() + 1)),
            )
            .child(self.clock.clone())
            .child(
                canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        window.on_mouse_event(move |_: &MouseDownEvent, phase, _, _| {
                            if phase == DispatchPhase::Bubble {
                                window_downs.set(window_downs.get() + 1);
                            }
                        })
                    },
                )
                .size_0(),
            );
        match (self.open, self.placement) {
            (false, _) => root,
            (true, Placement::Beyond) => root.child(popup.beyond_window()),
            (true, Placement::InWindow) => root.child(popup),
            (true, Placement::Clipped) => root.child(
                div()
                    .w(px(200.))
                    .h_full()
                    .overflow_hidden()
                    .child(popup.beyond_window()),
            ),
        }
    }
}

/// The window's root view, around the view the test changes, so that
/// drawing it again copies from last frame around the views that changed.
struct Shell(Entity<Menus>);

impl Render for Shell {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

struct Fixture {
    window: AnyWindowHandle,
    menus: Entity<Menus>,
    menu_downs_out: Rc<Cell<usize>>,
    field_downs_out: Rc<Cell<usize>>,
    field_clicks: Rc<Cell<usize>>,
    window_downs: Rc<Cell<usize>>,
}

fn fixture(cx: &mut TestAppContext, room: bool, placement: Placement, nested: Nested) -> Fixture {
    let menu_downs_out = Rc::new(Cell::new(0));
    let field_downs_out = Rc::new(Cell::new(0));
    let field_clicks = Rc::new(Cell::new(0));
    let window_downs = Rc::new(Cell::new(0));
    let mut menus = None;
    let window = cx.add_window({
        let menu_downs_out = menu_downs_out.clone();
        let field_downs_out = field_downs_out.clone();
        let field_clicks = field_clicks.clone();
        let window_downs = window_downs.clone();
        let menus = &mut menus;
        move |window, cx| {
            if room {
                window.simulate_popup_room(Some(Bounds::new(
                    point(px(-500.), px(-500.)),
                    size(px(4000.), px(4000.)),
                )));
            }
            let clock = cx.new(|_| Clock(0));
            let menu = cx.new(|_| Menu {
                height: 200.,
                color: MENU,
                nested,
                downs_out: menu_downs_out,
            });
            let view = cx.new(|cx| Menus {
                open: false,
                placement,
                menu,
                field_downs_out,
                field_clicks,
                window_downs,
                field: cx.focus_handle(),
                clock,
            });
            *menus = Some(view.clone());
            Shell(view)
        }
    });
    Fixture {
        window: window.into(),
        menus: menus.unwrap(),
        menu_downs_out,
        field_downs_out,
        field_clicks,
        window_downs,
    }
}

impl Fixture {
    /// Presents the frame the test platform drew, drawing one first if
    /// something changed since.
    fn frame(&self, cx: &mut TestAppContext) {
        cx.update_window(self.window, |_, window, cx| {
            if window.invalidator.is_dirty() {
                window.draw(cx).clear(cx);
            }
            crate::fast::composition::present(window);
        })
        .unwrap();
    }

    fn set_open(&self, cx: &mut TestAppContext, open: bool) {
        self.menus.update(cx, |menus, cx| {
            menus.open = open;
            cx.notify();
        });
        self.frame(cx);
    }

    fn tick_clock(&self, cx: &mut TestAppContext) {
        let clock = self.menus.read_with(cx, |menus, _| menus.clock.clone());
        clock.update(cx, |clock, cx| {
            clock.0 += 1;
            cx.notify();
        });
        self.frame(cx);
    }

    fn read<R>(&self, cx: &mut TestAppContext, f: impl FnOnce(&mut Window) -> R) -> R {
        cx.update_window(self.window, |_, window, _| f(window))
            .unwrap()
    }

    /// The popups the host shows: `(id, parent, bounds, operations)`.
    fn shown(&self, cx: &mut TestAppContext) -> Vec<(u64, Option<u64>, Bounds<Pixels>, usize)> {
        self.read(cx, |window| {
            with_host(window, |host| {
                let mut shown: Vec<_> = host
                    .shown
                    .values()
                    .map(|(frame, operations)| {
                        (frame.id(), frame.parent(), frame.bounds(), *operations)
                    })
                    .collect();
                shown.sort_by_key(|(id, ..)| *id);
                shown
            })
        })
    }

    fn presents_and_hides(&self, cx: &mut TestAppContext) -> (usize, usize) {
        self.read(cx, |window| {
            with_host(window, |host| (host.presents, host.hides))
        })
    }

    /// The draw orders of the rendered frame's quads of colour `color`.
    fn quad_orders(&self, cx: &mut TestAppContext, color: u32) -> Vec<u32> {
        let color: Hsla = rgb(color).into();
        self.read(cx, |window| {
            window
                .rendered_frame
                .scene
                .quads
                .iter()
                .filter(|quad| quad.background.solid == color)
                .map(|quad| quad.order)
                .collect()
        })
    }
}

#[crate::test]
fn a_popup_draws_in_its_band_and_is_shown_beyond_the_window(cx: &mut TestAppContext) {
    let fixture = fixture(cx, true, Placement::Beyond, Nested::No);
    fixture.frame(cx);
    assert!(fixture.shown(cx).is_empty());
    fixture.set_open(cx, true);

    let orders = fixture.quad_orders(cx, MENU);
    assert_eq!(orders.len(), 1);
    assert!(orders[0] >= 1 << BAND_SHIFT, "the menu is drawn in a band");
    let viewport = fixture.read(cx, |window| window.viewport_size());
    let shown = fixture.shown(cx);
    assert_eq!(shown.len(), 1);
    let (_, parent, bounds, operations) = shown[0];
    assert_eq!(parent, None);
    assert!(operations > 0);
    // Not cut at the window's bottom edge: the whole 200px menu, with room
    // for motion around it.
    assert!(bounds.bottom() > viewport.height + px(100.));
    assert!(bounds.top() < viewport.height - px(60.));
    // It takes input where the menu is, not where the window's own field is.
    let regions = fixture.read(cx, |window| {
        with_host(window, |host| {
            host.shown
                .values()
                .next()
                .unwrap()
                .0
                .input_regions()
                .to_vec()
        })
    });
    assert_eq!(regions.len(), 1);
    assert_eq!(regions[0].size, size(px(100.), px(200.)));
    // The window's part of the scene, as presented, holds none of it.
    let base = fixture.read(cx, |window| {
        let scene = &mut window.rendered_frame.scene;
        let tails = crate::fast::beyond_window::bands::split_tails(scene);
        let menu: Hsla = rgb(MENU).into();
        let base = scene
            .quads
            .iter()
            .filter(|quad| quad.background.solid == menu)
            .count();
        crate::fast::beyond_window::bands::restore_tails(scene, tails);
        base
    });
    assert_eq!(base, 0);
}

#[crate::test]
fn without_a_host_the_layer_stays_in_the_window(cx: &mut TestAppContext) {
    let fixture = fixture(cx, false, Placement::Beyond, Nested::No);
    fixture.set_open(cx, true);
    let orders = fixture.quad_orders(cx, MENU);
    assert_eq!(orders.len(), 1);
    assert!(orders[0] < 1 << BAND_SHIFT);
    let empty = fixture.read(cx, |window| {
        window
            .rendered_frame
            .scene
            .fast_popups
            .operations
            .is_empty()
    });
    assert!(empty);
}

#[crate::test]
fn a_layer_not_opted_in_stays_in_the_window(cx: &mut TestAppContext) {
    let fixture = fixture(cx, true, Placement::InWindow, Nested::No);
    fixture.set_open(cx, true);
    let orders = fixture.quad_orders(cx, MENU);
    assert_eq!(orders.len(), 1);
    assert!(orders[0] < 1 << BAND_SHIFT);
    assert!(fixture.shown(cx).is_empty());
}

#[crate::test]
fn a_layer_deferred_from_inside_a_clip_still_leaves_the_window(cx: &mut TestAppContext) {
    let fixture = fixture(cx, true, Placement::Clipped, Nested::No);
    fixture.set_open(cx, true);
    let orders = fixture.quad_orders(cx, MENU);
    assert_eq!(orders.len(), 1);
    assert!(orders[0] >= 1 << BAND_SHIFT);
    let viewport = fixture.read(cx, |window| window.viewport_size());
    let shown = fixture.shown(cx);
    assert_eq!(shown.len(), 1);
    assert!(shown[0].2.bottom() > viewport.height + px(100.));
}

#[crate::test]
fn a_plain_layer_deferred_inside_a_popup_stays_in_it(cx: &mut TestAppContext) {
    let fixture = fixture(cx, true, Placement::Beyond, Nested::Plain);
    fixture.set_open(cx, true);
    let menu = fixture.quad_orders(cx, MENU);
    let submenu = fixture.quad_orders(cx, SUBMENU);
    assert_eq!((menu.len(), submenu.len()), (1, 1));
    assert!(menu[0] >> BAND_SHIFT != 0);
    assert_eq!(submenu[0] >> BAND_SHIFT, menu[0] >> BAND_SHIFT);
    // Fitted to the popup's room, not the window: it reaches past the
    // window's bottom edge, inside the one popup shown.
    let viewport = fixture.read(cx, |window| window.viewport_size());
    let shown = fixture.shown(cx);
    assert_eq!(shown.len(), 1);
    assert!(shown[0].2.bottom() >= viewport.height + px(20.));
    let regions = fixture.read(cx, |window| {
        with_host(window, |host| {
            host.shown.values().next().unwrap().0.input_regions().len()
        })
    });
    assert_eq!(regions, 2);
}

#[crate::test]
fn a_popup_opened_inside_a_popup_is_shown_above_it(cx: &mut TestAppContext) {
    for placement in [Placement::Beyond, Placement::Clipped] {
        {
            let fixture = fixture(cx, true, placement, Nested::Beyond);
            fixture.set_open(cx, true);
            let (menu_id, submenu_id) = assert_nested(cx, &fixture, MENU);
            // The menu built again on its own, where it was: the submenu in
            // it is still opened from it.
            let menu = fixture.menus.read_with(cx, |menus, _| menus.menu.clone());
            menu.update(cx, |menu, cx| {
                menu.color = MENU_AGAIN;
                cx.notify();
            });
            fixture.frame(cx);
            assert_eq!(
                assert_nested(cx, &fixture, MENU_AGAIN),
                (menu_id, submenu_id)
            );
        }
    }
}

/// Checks that the submenu is shown above the menu, of colour `menu_color`,
/// and returns their ids.
fn assert_nested(cx: &mut TestAppContext, fixture: &Fixture, menu_color: u32) -> (u64, u64) {
    let menu = fixture.quad_orders(cx, menu_color);
    let submenu = fixture.quad_orders(cx, SUBMENU);
    assert_eq!((menu.len(), submenu.len()), (1, 1));
    assert!(menu[0] >> BAND_SHIFT != 0);
    assert!(submenu[0] >> BAND_SHIFT != 0);
    assert!(submenu[0] >> BAND_SHIFT != menu[0] >> BAND_SHIFT);
    let shown = fixture.shown(cx);
    assert_eq!(shown.len(), 2);
    let (menu_id, menu_parent, ..) = shown[0];
    let (submenu_id, submenu_parent, ..) = shown[1];
    assert_eq!(menu_parent, None);
    assert_eq!(submenu_parent, Some(menu_id));
    (menu_id, submenu_id)
}

#[crate::test]
fn a_popup_keeps_its_identity_and_is_not_drawn_again_unchanged(cx: &mut TestAppContext) {
    for placement in [Placement::Beyond, Placement::Clipped] {
        a_popup_keeps_its_identity(cx, placement);
    }
}

fn a_popup_keeps_its_identity(cx: &mut TestAppContext, placement: Placement) {
    let fixture = fixture(cx, true, placement, Nested::No);
    fixture.set_open(cx, true);
    let first = fixture.shown(cx);
    assert_eq!(fixture.presents_and_hides(cx), (1, 0));

    // The clock renders again; the menu's view does not: it is drawn from
    // last frame, in the same band, and the host is not asked again.
    for _ in 0..3 {
        fixture.tick_clock(cx);
    }
    assert_eq!(fixture.shown(cx), first);
    assert_eq!(fixture.presents_and_hides(cx), (1, 0));
    // Drawn again from last frame, its hitboxes are still its own.
    fixture.menus.update(cx, |_, cx| cx.notify());
    fixture.frame(cx);
    let regions = fixture.read(cx, |window| {
        with_host(window, |host| {
            host.shown.values().next().unwrap().0.input_regions().len()
        })
    });
    assert_eq!(regions, 1);

    // The menu changes: the same popup is presented again.
    let menu = fixture.menus.read_with(cx, |menus, _| menus.menu.clone());
    menu.update(cx, |menu, cx| {
        menu.height = 220.;
        cx.notify();
    });
    fixture.frame(cx);
    let again = fixture.shown(cx);
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].0, first[0].0);
    assert_eq!(fixture.presents_and_hides(cx), (2, 0));

    // A frame drawn and never presented changed the menu; the next frame,
    // drawn from it, still has to be presented.
    menu.update(cx, |menu, cx| {
        menu.height = 240.;
        cx.notify();
    });
    cx.update_window(fixture.window, |_, window, cx| {
        window.draw(cx).clear(cx);
        crate::fast::composition::present(window);
    })
    .unwrap();
    assert_eq!(fixture.presents_and_hides(cx), (3, 0));
    let (_, _, bounds, _) = fixture.shown(cx)[0];
    assert!(bounds.size.height >= px(240.));
    let orders = fixture.quad_orders(cx, MENU);
    assert_eq!(orders.len(), 1);
    assert!(
        orders[0] >= 1 << BAND_SHIFT,
        "the menu drawn again is in its band"
    );

    // Changed in a way that keeps its layout, the menu is built again on
    // its own, in the gap the views around it are copied around: it is
    // still drawn in its band and takes input there.
    menu.update(cx, |menu, cx| {
        menu.color = MENU_AGAIN;
        cx.notify();
    });
    fixture.frame(cx);
    let orders = fixture.quad_orders(cx, MENU_AGAIN);
    assert_eq!(orders.len(), 1);
    assert!(
        orders[0] >= 1 << BAND_SHIFT,
        "the menu built again is in its band"
    );
    assert_eq!(fixture.presents_and_hides(cx), (4, 0));
    let regions = fixture.read(cx, |window| {
        with_host(window, |host| {
            host.shown.values().next().unwrap().0.input_regions().len()
        })
    });
    assert_eq!(regions, 1);
}

/// The view the layer is deferred from is built again, then drawn from last
/// frame, in turns: the deferred draw is grafted along with the records its
/// views left, and the popup keeps its band and surface throughout. The
/// menu then changes on its own and is built again inside the grafted
/// records: still in its band, on the same surface.
#[crate::test]
fn a_popup_drawn_from_last_frame_with_its_deferred_draw_keeps_its_band(cx: &mut TestAppContext) {
    let fixture = fixture(cx, true, Placement::Beyond, Nested::No);
    fixture.set_open(cx, true);
    let first = fixture.shown(cx);
    assert_eq!(first.len(), 1);
    let check = |cx: &mut TestAppContext, color: u32| {
        let orders = fixture.quad_orders(cx, color);
        assert_eq!(orders.len(), 1);
        assert!(orders[0] >= 1 << BAND_SHIFT, "the menu is in its band");
        let shown = fixture.shown(cx);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].0, first[0].0, "on the same surface");
        let regions = fixture.read(cx, |window| {
            with_host(window, |host| {
                host.shown.values().next().unwrap().0.input_regions().len()
            })
        });
        assert_eq!(regions, 1, "its hitboxes are its own");
    };
    for _ in 0..3 {
        // Built again: the deferred draw is prepainted anew.
        fixture.menus.update(cx, |_, cx| cx.notify());
        fixture.frame(cx);
        check(cx, MENU);
        // Drawn from last frame: the deferred draw and its records grafted.
        fixture.tick_clock(cx);
        check(cx, MENU);
    }
    assert_eq!(fixture.presents_and_hides(cx).1, 0);
    let menu = fixture.menus.read_with(cx, |menus, _| menus.menu.clone());
    menu.update(cx, |menu, cx| {
        menu.color = MENU_AGAIN;
        cx.notify();
    });
    fixture.frame(cx);
    check(cx, MENU_AGAIN);
}

#[crate::test]
fn frames_without_popups_leave_nothing_behind(cx: &mut TestAppContext) {
    let fixture = fixture(cx, true, Placement::Beyond, Nested::No);
    fixture.set_open(cx, true);
    fixture.set_open(cx, false);
    assert!(fixture.shown(cx).is_empty());
    assert_eq!(fixture.presents_and_hides(cx), (1, 1));
    fixture.tick_clock(cx);
    let (empty, popups) = fixture.read(cx, |window| {
        (
            window
                .rendered_frame
                .scene
                .fast_popups
                .operations
                .is_empty()
                && window.rendered_frame.scene.fast_popups.listeners.is_empty()
                && window.rendered_frame.scene.fast_popups.reused.is_empty(),
            window.fast_popups.by_key.len(),
        )
    });
    assert!(empty);
    assert_eq!(popups, 0);
    let presented = fixture.read(cx, |window| {
        crate::fast::beyond_window::present::present_popups(window).is_some()
    });
    assert!(!presented);
}

#[crate::test]
fn a_press_the_window_cannot_see_reaches_only_the_popups(cx: &mut TestAppContext) {
    let fixture = fixture(cx, true, Placement::Beyond, Nested::No);
    fixture.set_open(cx, true);
    let field = fixture.menus.read_with(cx, |menus, _| menus.field.clone());
    cx.update_window(fixture.window, |_, window, cx| {
        window.focus(&field, cx);
        window.draw(cx).clear(cx);
        crate::fast::composition::present(window);
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(30.), px(30.)),
                ..Default::default()
            }),
            cx,
        );
    })
    .unwrap();
    let state = |window: &mut Window| {
        let hovered = window
            .rendered_frame
            .hitboxes
            .iter()
            .filter(|hitbox| hitbox.id.is_hovered(window))
            .count();
        (window.mouse_position(), window.focus, hovered)
    };
    let before = fixture.read(cx, state);
    assert!(before.2 > 0, "the pointer is over the field");

    cx.update_window(fixture.window, |_, window, cx| {
        let press = crate::PopupFrame::outside_press();
        window.dispatch_event(press, cx);
    })
    .unwrap();

    assert_eq!(fixture.menu_downs_out.get(), 1);
    assert_eq!(fixture.field_downs_out.get(), 0);
    assert_eq!(fixture.window_downs.get(), 0);
    assert_eq!(fixture.read(cx, state), before);

    // A real press elsewhere reaches both, as before.
    cx.update_window(fixture.window, |_, window, cx| {
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: point(px(300.), px(10.)),
                modifiers: Default::default(),
                click_count: 1,
                first_mouse: false,
            }),
            cx,
        );
    })
    .unwrap();
    assert_eq!(fixture.menu_downs_out.get(), 2);
    assert_eq!(fixture.field_downs_out.get(), 1);
    assert_eq!(fixture.window_downs.get(), 1);

    // The pointer left the menu for somewhere the window cannot see, so
    // the window still has it on the menu: the press still reaches the
    // menu, and the window still has the pointer where it was.
    let on_menu = fixture.read(cx, |window| {
        point(px(30.), window.viewport_size().height - px(30.))
    });
    cx.update_window(fixture.window, |_, window, cx| {
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: on_menu,
                ..Default::default()
            }),
            cx,
        );
        window.dispatch_event(crate::PopupFrame::outside_press(), cx);
    })
    .unwrap();
    assert_eq!(fixture.menu_downs_out.get(), 3);
    assert_eq!(fixture.read(cx, |window| window.mouse_position()), on_menu);

    // With no popup shown, the press reaches no one.
    fixture.set_open(cx, false);
    cx.update_window(fixture.window, |_, window, cx| {
        window.dispatch_event(crate::PopupFrame::outside_press(), cx);
    })
    .unwrap();
    assert_eq!(fixture.menu_downs_out.get(), 3);
    assert_eq!(fixture.field_downs_out.get(), 1);
}

#[crate::test]
fn a_press_the_window_cannot_see_leaves_a_click_in_progress(cx: &mut TestAppContext) {
    let fixture = fixture(cx, true, Placement::Beyond, Nested::No);
    fixture.set_open(cx, true);
    let at = point(px(10.), px(10.));
    let button = |up: bool| {
        if up {
            PlatformInput::MouseUp(crate::MouseUpEvent {
                button: MouseButton::Left,
                position: at,
                modifiers: Default::default(),
                click_count: 1,
            })
        } else {
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: at,
                modifiers: Default::default(),
                click_count: 1,
                first_mouse: false,
            })
        }
    };
    cx.update_window(fixture.window, |_, window, cx| {
        window.dispatch_event(button(false), cx);
        window.dispatch_event(crate::PopupFrame::outside_press(), cx);
        window.dispatch_event(button(true), cx);
    })
    .unwrap();
    // The field saw its press and release as one click; the menu heard of
    // the real press and of the one the window could not see.
    assert_eq!(fixture.field_clicks.get(), 1);
    assert_eq!(fixture.menu_downs_out.get(), 2);
}

struct HoverHint {
    shown: bool,
}

impl Render for HoverHint {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bottom = window.viewport_size().height;
        div()
            .size_full()
            .child(div().id("badge").size(px(40.)).on_hover(cx.listener(
                |this, hovered: &bool, _, cx| {
                    this.shown = *hovered;
                    cx.notify();
                },
            )))
            .when(self.shown, |root| {
                root.child(
                    deferred(
                        anchored()
                            .position(point(px(10.), bottom - px(10.)))
                            .child(div().w(px(80.)).h(px(30.)).bg(rgb(MENU))),
                    )
                    .beyond_window(),
                )
            })
    }
}

#[crate::test]
fn a_hint_shown_while_hovered_stays_shown(cx: &mut TestAppContext) {
    let window = cx.add_window(|window, _| {
        window.simulate_popup_room(Some(Bounds::new(
            point(px(-500.), px(-500.)),
            size(px(4000.), px(4000.)),
        )));
        HoverHint { shown: false }
    });
    let any: AnyWindowHandle = window.into();
    let frame = |cx: &mut TestAppContext| {
        cx.update_window(any, |_, window, cx| {
            if window.invalidator.is_dirty() {
                window.draw(cx).clear(cx);
            }
            crate::fast::composition::present(window);
        })
        .unwrap();
    };
    frame(cx);
    cx.update_window(any, |_, window, cx| {
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(20.), px(20.)),
                ..Default::default()
            }),
            cx,
        );
    })
    .unwrap();
    for _ in 0..4 {
        cx.run_until_parked();
        frame(cx);
    }
    let shown = window.read_with(cx, |hint, _| hint.shown).unwrap();
    let popups = cx
        .update_window(any, |_, window, _| {
            with_host(window, |host| host.shown.len())
        })
        .unwrap();
    assert!(shown, "still hovered");
    assert_eq!(popups, 1);
}

const BACKDROP: u32 = 0x202020;
const CUSTOM: u32 = 0xff0000;

/// The area [`Window::beyond_window_area`] gave, each time it was read.
type Seen = Rc<RefCell<Vec<Option<Bounds<Pixels>>>>>;

/// A positioning element of an application's own, not `anchored`: it puts
/// its child 10px below the window's bottom edge, kept inside the area the
/// layer may be placed in, or the window when there is none.
struct BelowWindow {
    child: AnyElement,
    seen: Seen,
}

impl Element for BelowWindow {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let area = window.beyond_window_area();
        self.seen.borrow_mut().push(area);
        let viewport = Bounds::new(point(px(0.), px(0.)), window.viewport_size());
        let area = area.unwrap_or(viewport);
        let top = (viewport.bottom() + px(10.)).min(area.bottom() - bounds.size.height);
        let offset = point(px(20.), top) - bounds.origin;
        window.with_element_offset(offset, |window| {
            self.child.prepaint(window, cx);
        });
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.seen.borrow_mut().push(window.beyond_window_area());
        self.child.paint(window, cx);
    }
}

/// A window with a layer placed by [`BelowWindow`], opted in or not, and a
/// canvas outside it noting the area it is given.
struct Custom {
    beyond: bool,
    inside: Seen,
    outside: Seen,
}

impl Render for Custom {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let outside = self.outside.clone();
        let outside_paint = self.outside.clone();
        let layer = deferred(BelowWindow {
            child: div()
                .w(px(80.))
                .h(px(30.))
                .bg(rgb(CUSTOM))
                .into_any_element(),
            seen: self.inside.clone(),
        });
        div()
            .size_full()
            .child(
                canvas(
                    move |_, window, _| outside.borrow_mut().push(window.beyond_window_area()),
                    move |_, _, window, _| {
                        outside_paint.borrow_mut().push(window.beyond_window_area())
                    },
                )
                .size(px(10.)),
            )
            .child(if self.beyond {
                layer.beyond_window()
            } else {
                layer
            })
    }
}

struct CustomRun {
    inside: Vec<Option<Bounds<Pixels>>>,
    outside: Vec<Option<Bounds<Pixels>>>,
    /// The custom-placed quad's draw order and bounds, in window pixels.
    quad: (u32, Bounds<Pixels>),
    viewport: crate::Size<Pixels>,
    shown: usize,
    /// What the area is between frames.
    between: Option<Bounds<Pixels>>,
}

fn custom_run(cx: &mut TestAppContext, room: Option<Bounds<Pixels>>, beyond: bool) -> CustomRun {
    let inside = Seen::default();
    let outside = Seen::default();
    let window = cx.add_window({
        let inside = inside.clone();
        let outside = outside.clone();
        move |window, _| {
            window.simulate_popup_room(room);
            Custom {
                beyond,
                inside,
                outside,
            }
        }
    });
    let any: AnyWindowHandle = window.into();
    cx.update_window(any, |_, window, cx| {
        if window.invalidator.is_dirty() {
            window.draw(cx).clear(cx);
        }
        crate::fast::composition::present(window);
        let color: Hsla = rgb(CUSTOM).into();
        let scale = window.scale_factor();
        let quad = window
            .rendered_frame
            .scene
            .quads
            .iter()
            .find(|quad| quad.background.solid == color)
            .map(|quad| {
                let bounds = quad.bounds;
                let bounds = Bounds::new(
                    point(px(bounds.origin.x.0 / scale), px(bounds.origin.y.0 / scale)),
                    size(
                        px(bounds.size.width.0 / scale),
                        px(bounds.size.height.0 / scale),
                    ),
                );
                (quad.order, bounds)
            })
            .unwrap();
        CustomRun {
            inside: inside.borrow().clone(),
            outside: outside.borrow().clone(),
            quad,
            viewport: window.viewport_size(),
            shown: with_host(window, |host| host.shown.len()),
            between: window.beyond_window_area(),
        }
    })
    .unwrap()
}

fn room() -> Bounds<Pixels> {
    Bounds::new(point(px(-500.), px(-500.)), size(px(4000.), px(4000.)))
}

#[crate::test]
fn a_layer_placed_by_a_custom_element_is_placed_past_the_window(cx: &mut TestAppContext) {
    let run = custom_run(cx, Some(room()), true);
    // It read the area while it prepainted and painted.
    assert!(!run.inside.is_empty());
    assert!(run.inside.iter().all(|area| *area == Some(room())));
    let (order, bounds) = run.quad;
    assert!(order >= 1 << BAND_SHIFT, "drawn in a popup's band");
    assert_eq!(bounds.top(), run.viewport.height + px(10.));
    assert_eq!(run.shown, 1);
}

#[crate::test]
fn the_area_is_none_outside_a_layer_beyond_the_window_and_without_a_host(cx: &mut TestAppContext) {
    // Outside the layer, and between frames.
    let run = custom_run(cx, Some(room()), true);
    assert!(!run.outside.is_empty());
    assert!(run.outside.iter().all(Option::is_none));
    assert_eq!(run.between, None);

    // In a layer not opted in: it stays in the window.
    let run = custom_run(cx, Some(room()), false);
    assert!(run.inside.iter().all(Option::is_none));
    let (order, bounds) = run.quad;
    assert!(order < 1 << BAND_SHIFT);
    assert_eq!(bounds.bottom(), run.viewport.height);
    assert_eq!(run.shown, 0);

    // Opted in, on a platform with no host: the same.
    let run = custom_run(cx, None, true);
    assert!(!run.inside.is_empty());
    assert!(run.inside.iter().all(Option::is_none));
    let (order, bounds) = run.quad;
    assert!(order < 1 << BAND_SHIFT);
    assert_eq!(bounds.bottom(), run.viewport.height);
    assert_eq!(run.shown, 0);
}

/// A modal's backdrop over the whole window, `deferred(anchored().position(0, 0))`
/// not opted in, under a menu that is.
struct Backdrop;

impl Render for Backdrop {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let bottom = viewport.height;
        div()
            .size_full()
            .child(deferred(anchored().position(point(px(0.), px(0.))).child(
                div().w(viewport.width).h(viewport.height).bg(rgb(BACKDROP)),
            )))
            .child(
                deferred(
                    anchored()
                        .position(point(px(20.), bottom - px(60.)))
                        .child(div().w(px(100.)).h(px(200.)).bg(rgb(MENU))),
                )
                .with_priority(1)
                .beyond_window(),
            )
    }
}

#[crate::test]
fn a_full_window_layer_not_opted_in_is_left_as_it_was(cx: &mut TestAppContext) {
    let window = cx.add_window(|window, _| {
        window.simulate_popup_room(Some(room()));
        Backdrop
    });
    let any: AnyWindowHandle = window.into();
    cx.update_window(any, |_, window, cx| {
        window.draw(cx).clear(cx);
        crate::fast::composition::present(window);
        let scale = window.scale_factor();
        let viewport = window.viewport_size();
        let orders = |color: u32| {
            let color: Hsla = rgb(color).into();
            window
                .rendered_frame
                .scene
                .quads
                .iter()
                .filter(|quad| quad.background.solid == color)
                .map(|quad| (quad.order, quad.bounds))
                .collect::<Vec<_>>()
        };
        let backdrop = orders(BACKDROP);
        assert_eq!(backdrop.len(), 1);
        let (order, bounds) = backdrop[0];
        assert!(order < 1 << BAND_SHIFT, "the backdrop stays in the window");
        assert_eq!(
            bounds,
            Bounds::new(point(px(0.), px(0.)), viewport).scale(scale)
        );
        let menu = orders(MENU);
        assert_eq!(menu.len(), 1);
        assert!(menu[0].0 >= 1 << BAND_SHIFT);
        assert_eq!(with_host(window, |host| host.shown.len()), 1);
    })
    .unwrap();
}

/// A window whose host places popups itself (Wayland), with the menu of
/// [`Menus`] opened by `anchored` and a layer placed by [`BelowWindow`].
#[crate::test]
fn where_the_platform_places_popups_anchored_ones_are_described_to_it(cx: &mut TestAppContext) {
    let fixture = fixture(cx, false, Placement::Beyond, Nested::No);
    fixture.read(cx, place_popups);
    fixture.set_open(cx, true);
    let shown = fixture.shown(cx);
    assert_eq!(shown.len(), 1, "the menu is shown on a popup");
    let (id, _, bounds, _) = shown[0];
    let viewport = fixture.read(cx, |window| window.viewport_size());
    // Laid out as if nothing constrained it: not snapped back into the
    // window, the platform moves it into view.
    assert!(bounds.bottom() > viewport.height + px(100.));
    let anchored = fixture.read(cx, |window| {
        with_host(window, |host| host.shown[&id].0.anchored().copied())
    });
    let anchored = anchored.expect("described to the platform");
    assert_eq!(anchored.anchor, crate::Anchor::TopLeft);
    assert_eq!(
        anchored.target.origin,
        point(px(20.), viewport.height - px(60.))
    );
    // The box the platform places: where the menu laid itself out.
    assert_eq!(
        anchored.bounds,
        Bounds::new(
            point(px(20.), viewport.height - px(60.)),
            size(px(100.), px(200.))
        )
    );

    // The platform put it 300px higher: the menu moves there next frame.
    let before = fixture.quad_orders(cx, MENU);
    assert_eq!(before.len(), 1);
    let top = |cx: &mut TestAppContext| {
        let color: Hsla = rgb(MENU).into();
        fixture.read(cx, |window| {
            let scale = window.scale_factor();
            window
                .rendered_frame
                .scene
                .quads
                .iter()
                .find(|quad| quad.background.solid == color)
                .map(|quad| quad.bounds.origin.y.0 / scale)
                .unwrap()
        })
    };
    let top_before = top(cx);
    fixture.read(cx, |window| {
        simulate_placement(
            window,
            id,
            Bounds::new(bounds.origin - point(px(0.), px(300.)), bounds.size),
        )
    });
    cx.update_window(fixture.window, |_, window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
        crate::fast::composition::present(window);
    })
    .unwrap();
    assert_eq!(top(cx), top_before - 300.);
}

#[crate::test]
fn where_the_platform_places_popups_the_area_is_unknown(cx: &mut TestAppContext) {
    let inside = Seen::default();
    let window = cx.add_window({
        let inside = inside.clone();
        move |window, _| {
            place_popups(window);
            Custom {
                beyond: true,
                inside,
                outside: Seen::default(),
            }
        }
    });
    let any: AnyWindowHandle = window.into();
    cx.update_window(any, |_, window, cx| {
        window.draw(cx).clear(cx);
        crate::fast::composition::present(window);
        let viewport = window.viewport_size();
        with_host(window, |host| {
            assert_eq!(host.shown.len(), 1, "still shown on a popup");
            let frame = &host.shown.values().next().unwrap().0;
            assert!(frame.anchored().is_none(), "shown exactly where it is");
            assert!(frame.bounds().bottom() <= viewport.height + px(16.));
        });
    })
    .unwrap();
    // It fitted itself to the window, not knowing the screen.
    assert!(!inside.borrow().is_empty());
    assert!(inside.borrow().iter().all(Option::is_none));
}

/// The platform flips a menu above where it was laid out; the menu then
/// grows. Each placement is asked from the layout, and the content follows
/// the latest one: it does not drift by the ones before.
#[crate::test]
fn where_the_platform_places_popups_each_placement_starts_from_the_layout(cx: &mut TestAppContext) {
    let fixture = fixture(cx, false, Placement::Beyond, Nested::No);
    fixture.read(cx, place_popups);
    fixture.set_open(cx, true);
    let viewport = fixture.read(cx, |window| window.viewport_size());
    let laid_out_top = viewport.height.as_f32() - 60.;
    let menu_top = |cx: &mut TestAppContext| {
        let color: Hsla = rgb(MENU).into();
        fixture.read(cx, |window| {
            let scale = window.scale_factor();
            window
                .rendered_frame
                .scene
                .quads
                .iter()
                .find(|quad| quad.background.solid == color)
                .map(|quad| quad.bounds.origin.y.0 / scale)
                .unwrap()
        })
    };
    // What the host was last handed: the frame, and where GPUI laid it out.
    let presented = |cx: &mut TestAppContext| {
        fixture.read(cx, |window| {
            with_host(window, |host| {
                let frame = &host.shown.values().next().unwrap().0;
                let shift = frame.anchored().unwrap().shift;
                (frame.id(), frame.bounds(), shift)
            })
        })
    };
    let place = |cx: &mut TestAppContext, up: f32| {
        let (id, bounds, shift) = presented(cx);
        let laid_out = Bounds::new(bounds.origin - shift, bounds.size);
        cx.update_window(fixture.window, |_, window, cx| {
            simulate_placement(
                window,
                id,
                Bounds::new(laid_out.origin - point(px(0.), px(up)), bounds.size),
            );
            window.refresh();
            window.draw(cx).clear(cx);
            crate::fast::composition::present(window);
        })
        .unwrap();
    };
    let grow = |cx: &mut TestAppContext, height: f32| {
        let menu = fixture.menus.read_with(cx, |menus, _| menus.menu.clone());
        menu.update(cx, |menu, cx| {
            menu.height = height;
            cx.notify();
        });
        fixture.frame(cx);
    };

    place(cx, 300.);
    assert_eq!(menu_top(cx), laid_out_top - 300.);
    for (height, up) in [(240., 340.), (280., 380.), (320., 420.)] {
        grow(cx, height);
        // Asked from where it is laid out, below the button, not from the
        // flipped spot.
        let (_, bounds, shift) = presented(cx);
        assert!((bounds.origin.y - shift.y).as_f32() <= laid_out_top);
        assert!((bounds.origin.y - shift.y).as_f32() > laid_out_top - 20.);
        place(cx, up);
        assert_eq!(menu_top(cx), laid_out_top - up);
        let (_, bounds, shift) = presented(cx);
        assert_eq!(shift, point(px(0.), px(-up)));
        // Its frame moved with it rather than growing over both places.
        assert!(bounds.size.height.as_f32() < height + 100.);
    }
}

const LEFT: u32 = 0xaa0000;
const RIGHT: u32 = 0x00aa00;
const UNANCHORED: u32 = 0x0000aa;
const BORDER: u32 = 0xaaaa00;

/// The window's screen, where the window's centre is, ending at x 300, and
/// a screen right of it.
fn left_screen() -> Bounds<Pixels> {
    Bounds::new(point(px(-500.), px(-500.)), size(px(800.), px(4000.)))
}

fn right_screen() -> Bounds<Pixels> {
    Bounds::new(point(px(300.), px(-500.)), size(px(3000.), px(4000.)))
}

/// Four layers: two placed by `anchored` at a point on either side of x
/// 300, one at x 300 opening to its left, all snapping into the area they
/// may take, and one without `anchored` that sits at x 320 in the window,
/// with a canvas each noting the area.
struct Screens {
    seen: Rc<RefCell<Vec<(u32, Option<Bounds<Pixels>>)>>>,
}

impl Render for Screens {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let content = |color: u32| {
            let seen = self.seen.clone();
            div().w(px(100.)).h(px(30.)).bg(rgb(color)).child(
                canvas(
                    move |_, window, _| {
                        seen.borrow_mut().push((color, window.beyond_window_area()))
                    },
                    |_, _, _, _| {},
                )
                .size(px(1.)),
            )
        };
        let attached = |x: f32, color: u32| {
            deferred(
                anchored()
                    .position(point(px(x), px(10.)))
                    .snap_to_window()
                    .child(content(color)),
            )
            .beyond_window()
        };
        div()
            .size_full()
            .child(attached(250., LEFT))
            .child(attached(320., RIGHT))
            .child(
                deferred(
                    anchored()
                        .position(point(px(300.), px(60.)))
                        .anchor(crate::Anchor::TopRight)
                        .snap_to_window()
                        .child(content(BORDER)),
                )
                .beyond_window(),
            )
            .child(
                div()
                    .absolute()
                    .left(px(320.))
                    .top(px(100.))
                    .child(deferred(content(UNANCHORED)).beyond_window()),
            )
    }
}

/// A window across two screens: a layer gets the screen it is attached on,
/// not the window's.
#[crate::test]
fn a_layer_is_placed_in_the_screen_it_is_attached_on(cx: &mut TestAppContext) {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let window = cx.add_window({
        let seen = seen.clone();
        move |window, _| {
            window.simulate_popup_room(Some(left_screen()));
            set_screens(window, vec![right_screen()]);
            Screens { seen }
        }
    });
    let any: AnyWindowHandle = window.into();
    cx.update_window(any, |_, window, cx| {
        window.draw(cx).clear(cx);
        crate::fast::composition::present(window);
        // The rooms are the ones presenting asks for: nothing to draw again.
        assert!(!window.invalidator.is_dirty());
        let scale = window.scale_factor();
        let left_of = |color: u32| {
            let color: Hsla = rgb(color).into();
            window
                .rendered_frame
                .scene
                .quads
                .iter()
                .find(|quad| quad.background.solid == color)
                .map(|quad| quad.bounds.origin.x.0 / scale)
                .unwrap()
        };
        // Snapped to the right edge of the window's screen.
        assert_eq!(left_of(LEFT), 200.);
        // Where it is attached: the right screen has room for it.
        assert_eq!(left_of(RIGHT), 320.);
        assert_eq!(left_of(UNANCHORED), 320.);
        // On the border, opening onto the left screen: placed there.
        assert_eq!(left_of(BORDER), 200.);
        assert_eq!(with_host(window, |host| host.shown.len()), 4);
    })
    .unwrap();
    let seen = seen.borrow();
    for (color, screen) in [
        (LEFT, left_screen()),
        (RIGHT, right_screen()),
        (UNANCHORED, right_screen()),
        (BORDER, left_screen()),
    ] {
        let areas: Vec<_> = seen
            .iter()
            .filter(|(seen, _)| *seen == color)
            .map(|(_, area)| *area)
            .collect();
        assert!(!areas.is_empty());
        assert!(areas.iter().all(|area| *area == Some(screen)));
    }
}

/// Where the platform places popups, an `anchored` element whose child sits
/// away from its origin (by insets of its own, as a submenu beside its row)
/// is described by where that child is: the platform places what is drawn.
#[crate::test]
fn where_the_platform_places_popups_a_childs_own_offset_is_described(cx: &mut TestAppContext) {
    struct Offset;
    impl Render for Offset {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(
                deferred(
                    anchored().anchor(crate::Anchor::BottomLeft).child(
                        div()
                            .left(px(150.))
                            .top(px(-4.))
                            .w(px(60.))
                            .h(px(40.))
                            .bg(rgb(SUBMENU)),
                    ),
                )
                .beyond_window(),
            )
        }
    }
    let window = cx.add_window(|window, _| {
        place_popups(window);
        Offset
    });
    let any: AnyWindowHandle = window.into();
    cx.update_window(any, |_, window, cx| {
        window.draw(cx).clear(cx);
        crate::fast::composition::present(window);
        let scale = window.scale_factor();
        let color: Hsla = rgb(SUBMENU).into();
        let drawn = window
            .rendered_frame
            .scene
            .quads
            .iter()
            .find(|quad| quad.background.solid == color)
            .map(|quad| {
                let bounds = quad.bounds;
                Bounds::new(
                    point(px(bounds.origin.x.0 / scale), px(bounds.origin.y.0 / scale)),
                    size(
                        px(bounds.size.width.0 / scale),
                        px(bounds.size.height.0 / scale),
                    ),
                )
            })
            .unwrap();
        // Bottom left at its origin, (0, 0), then 150 right and 4 up.
        assert_eq!(
            drawn,
            Bounds::new(point(px(150.), px(-44.)), size(px(60.), px(40.)))
        );
        let anchored = with_host(window, |host| {
            host.shown.values().next().unwrap().0.anchored().copied()
        })
        .expect("described to the platform");
        assert_eq!(anchored.bounds, drawn);
        // Attached where `anchored` is, its child's insets an offset from
        // there: placed unconstrained, the box lands where it is drawn, and
        // a flip mirrors the offset, never attaching it past what it is
        // attached to.
        assert_eq!(anchored.target.origin, point(px(0.), px(0.)));
        assert_eq!(anchored.offset, point(px(150.), px(-4.)));
        assert_eq!(anchored.target_anchor, crate::Anchor::TopLeft);
        assert_eq!(anchored.anchor, crate::Anchor::BottomLeft);
    })
    .unwrap();
}

/// Where the platform places popups, one not placed by `anchored` is placed
/// where it is laid out, which the platform may round (at a fractional scale,
/// a layout off whole logical pixels): its content does not follow, and
/// neither does its frame, so what the platform is asked stays the same.
#[crate::test]
fn where_the_platform_places_popups_one_placed_by_the_app_keeps_its_frame(cx: &mut TestAppContext) {
    struct Placed;
    impl Render for Placed {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(
                deferred(
                    div()
                        .absolute()
                        .left(px(100.))
                        .top(px(30.))
                        .w(px(80.))
                        .h(px(40.))
                        .bg(rgb(SUBMENU)),
                )
                .beyond_window(),
            )
        }
    }
    let window = cx.add_window(|window, _| {
        place_popups(window);
        Placed
    });
    let any: AnyWindowHandle = window.into();
    let presented = |cx: &mut TestAppContext| {
        cx.update_window(any, |_, window, _| {
            let scale = window.scale_factor();
            let color: Hsla = rgb(SUBMENU).into();
            let left = window
                .rendered_frame
                .scene
                .quads
                .iter()
                .find(|quad| quad.background.solid == color)
                .map(|quad| quad.bounds.origin.x.0 / scale)
                .unwrap();
            with_host(window, |host| {
                let (frame, _) = host.shown.values().next().unwrap();
                assert!(frame.anchored().is_none());
                (frame.id(), frame.bounds(), left)
            })
        })
        .unwrap()
    };
    cx.update_window(any, |_, window, cx| {
        window.draw(cx).clear(cx);
        crate::fast::composition::present(window);
    })
    .unwrap();
    let (id, bounds, left) = presented(cx);
    assert_eq!(left, 100.);
    for _ in 0..3 {
        cx.update_window(any, |_, window, cx| {
            simulate_placement(
                window,
                id,
                Bounds::new(bounds.origin - point(px(0.4), px(0.4)), bounds.size),
            );
            window.refresh();
            window.draw(cx).clear(cx);
            crate::fast::composition::present(window);
        })
        .unwrap();
        assert_eq!(presented(cx), (id, bounds, left));
    }
}

/// Where the platform places popups, at a fractional scale, an `anchored`
/// popup the platform moves by a distance off whole device pixels (3 logical
/// pixels at 1.25) keeps its frame on whole device pixels, so that its
/// content is not copied into it at a sub-pixel offset.
#[crate::test]
fn where_the_platform_places_popups_a_moved_frame_stays_on_device_pixels(cx: &mut TestAppContext) {
    struct Menu;
    impl Render for Menu {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(
                deferred(
                    anchored()
                        .position(point(px(100.), px(40.)))
                        .child(div().w(px(80.)).h(px(40.)).bg(rgb(SUBMENU))),
                )
                .beyond_window(),
            )
        }
    }
    let window = cx.add_window(|window, _| {
        place_popups(window);
        Menu
    });
    let any: AnyWindowHandle = window.into();
    cx.test_window(any).simulate_scale_factor_change(1.25);
    let frame = |cx: &mut TestAppContext| {
        cx.update_window(any, |_, window, _| {
            with_host(window, |host| {
                let (frame, _) = host.shown.values().next().unwrap();
                (frame.id(), frame.bounds(), frame.anchored().unwrap().shift)
            })
        })
        .unwrap()
    };
    let on_device_pixels = |bounds: Bounds<Pixels>| {
        let x = bounds.origin.x.as_f32() * 1.25;
        let y = bounds.origin.y.as_f32() * 1.25;
        (x - x.round()).abs() < 1e-3 && (y - y.round()).abs() < 1e-3
    };
    cx.update_window(any, |_, window, cx| {
        assert_eq!(window.scale_factor(), 1.25);
        window.draw(cx).clear(cx);
        crate::fast::composition::present(window);
    })
    .unwrap();
    let (id, bounds, _) = frame(cx);
    assert!(on_device_pixels(bounds), "{bounds:?}");
    for moved in [3., 6., 1.] {
        // Placed `moved` from where it is laid out, as the frame presented
        // says.
        let (_, bounds, shift) = frame(cx);
        let laid_out = bounds.origin - shift;
        cx.update_window(any, |_, window, cx| {
            simulate_placement(
                window,
                id,
                Bounds::new(laid_out + point(px(moved), px(moved)), bounds.size),
            );
            window.refresh();
            window.draw(cx).clear(cx);
            crate::fast::composition::present(window);
        })
        .unwrap();
        let (_, bounds, _) = frame(cx);
        assert!(on_device_pixels(bounds), "moved {moved}: {bounds:?}");
    }
}
