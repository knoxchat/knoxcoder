// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What scrolls: with the keyboard, the wheel and the bars.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{Bounds, ListAlignment, ListState, Modifiers, MouseButton, Pixels, Point, ScrollDelta, ScrollEvent, TestAppContext, point, px};
use knox_view::state::{ChatMode, Route};

use super::super::*;
use crate::testing::Stage;
use crate::ui::Ui;

fn button(ui: &Ui, name: String) -> Button {
    Button::new(ui, SharedString::from(name.clone())).label(name)
}

/// The label of what has the keyboard, which is in this part of the window.
#[track_caller]
fn focused_in(stage: &mut Stage, part: Bounds<Pixels>) -> String {
    let node = stage.focused().expect("something has the keyboard");
    assert!(part.contains(&node.bounds.origin) && part.contains(&(node.bounds.bottom_right() - point(px(0.5), px(0.5)))), "{node:?} is not in view");
    node.label
}

fn wheel(stage: &mut Stage, position: Point<Pixels>, by: Point<Pixels>) {
    stage.cx.simulate_event(ScrollEvent { position, delta: ScrollDelta::Pixels(by), ..ScrollEvent::default() });
    stage.settle();
}

fn drag(stage: &mut Stage, from: Point<Pixels>, to: Point<Pixels>) {
    stage.cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    stage.cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
    stage.cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    stage.settle();
}

fn part(left: f32, top: f32, width: f32, height: f32) -> Bounds<Pixels> {
    Bounds::new(point(px(left), px(top)), gpui::size(px(width), px(height)))
}

/// Eight buttons, a part that scrolls by itself with ten, and eight more.
fn nested(stage: &mut Stage) {
    stage.show(|ui, _, _| {
        let buttons = |name: &str, count: usize| (0..count).map(|index| div().h(px(40.)).child(button(ui, format!("{name} {index}")))).collect::<Vec<_>>();
        let inner = scrolls(ui, "inner").h(px(100.)).w_full().children(buttons("inner", 10));
        let outer = scrolls(ui, "outer").w(px(200.)).h(px(300.));
        outer.children(buttons("before", 8)).child(inner).children(buttons("after", 8)).into_any_element()
    });
}

#[gpui::test]
fn tab_brings_each_control_into_view_once(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    nested(&mut stage);
    let view = part(0., 0., 200., 300.);
    let names: Vec<String> =
        [("before", 8), ("inner", 10), ("after", 8)].iter().flat_map(|(name, count)| (0..*count).map(move |index| format!("{name} {index}"))).collect();
    for name in &names {
        stage.press("tab");
        assert_eq!(&focused_in(&mut stage, view), name);
    }
    for name in names.iter().rev().skip(1) {
        stage.press("shift-tab");
        assert_eq!(&focused_in(&mut stage, view), name);
    }
    // The user can scroll away from it, and it stays there.
    wheel(&mut stage, point(px(20.), px(290.)), point(px(0.), px(-1000.)));
    assert!(stage.find("after 7").bounds.bottom() <= px(300.));
    stage.draw();
    assert!(stage.find("after 7").bounds.bottom() <= px(300.));
}

#[gpui::test]
fn the_wheel_goes_on_to_the_part_around(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    nested(&mut stage);
    wheel(&mut stage, point(px(20.), px(20.)), point(px(0.), px(-200.)));
    let place = stage.find("inner 0").bounds.origin;
    assert_eq!(place.y, px(120.));
    let over = point(px(20.), px(150.));
    wheel(&mut stage, over, point(px(0.), px(-280.)));
    assert_eq!(stage.find("inner 0").bounds.origin.y, px(120. - 280.), "only the inner one moves");
    assert_eq!(stage.find("before 7").bounds.origin.y, px(80.));
    wheel(&mut stage, over, point(px(0.), px(-280.)));
    assert_eq!(stage.find("before 7").bounds.origin.y, px(80.), "it goes to its end first");
    wheel(&mut stage, over, point(px(0.), px(-50.)));
    assert_eq!(stage.find("before 7").bounds.origin.y, px(30.), "then the outer one moves");
}

#[gpui::test]
fn the_bars_can_be_dragged(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, Some(Route::Stats));
    stage.show(|ui, _, _| {
        let content = div().relative().w(px(800.)).h(px(1200.)).child(div().absolute().left(px(400.)).top(px(600.)).child(button(ui, "middle".into())));
        scrolls(ui, "both").both_ways().w(px(200.)).h(px(300.)).child(content).into_any_element()
    });
    let start = stage.find("middle").bounds.origin;
    drag(&mut stage, point(px(197.), px(10.)), point(px(197.), px(83.5)));
    let down = stage.find("middle").bounds.origin;
    assert!((start.y - down.y - px(300.)).abs() < px(2.), "a quarter of the bar is a quarter of the content: {down:?}");
    assert_eq!(start.x, down.x);
    drag(&mut stage, point(px(10.), px(297.)), point(px(58.5), px(297.)));
    let aside = stage.find("middle").bounds.origin;
    assert!((start.x - aside.x - px(200.)).abs() < px(2.), "{aside:?}");
    assert_eq!(down.y, aside.y);
    // A press beside the thumb goes there.
    stage.click_at(point(px(197.), px(290.)));
    assert_eq!(stage.find("middle").bounds.origin.y, start.y - px(900.));
}

#[gpui::test]
fn what_is_wider_and_higher_than_its_part_scrolls_both_ways(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, Some(Route::Stats));
    let scroll = Scroll::default();
    let (kept, wide) = (scroll.clone(), Rc::new(Cell::new(true)));
    let shown = wide.clone();
    stage.show(move |ui, _, _| {
        let lines = (0..60).map(|_| div().whitespace_nowrap().child(if shown.get() { "a long line of an output ".repeat(20) } else { "short".into() }));
        kept.area(ui, "output").both_ways().w(px(200.)).h(px(300.)).wide(div().children(lines)).into_any_element()
    });
    let most = scroll.max_offset();
    assert!(most.x > px(1000.) && most.y > px(300.), "{most:?}");
    wide.set(false);
    stage.draw();
    assert!(scroll.max_offset().x == px(0.) && scroll.max_offset().y > px(300.), "{:?}", scroll.max_offset());
}

const ROWS: usize = 200;

/// Shift+Tab chooses what the agent may do, except in this mode.
fn open(cx: &mut TestAppContext) -> Stage {
    let mut stage = Stage::open(cx, Some(Route::Stats));
    stage.update(|state| state.chat.mode = ChatMode::Edit);
    stage
}

/// A list of rows with two buttons each, between two buttons, in a page that scrolls.
fn list(stage: &mut Stage, height: f32) -> LongList {
    let list = LongList::new(ListState::new(ROWS, ListAlignment::Top, px(100.)));
    let shown = list.clone();
    stage.show(move |ui, _, _| {
        let own = ui.clone();
        let rows = shown.draw(ui, "rows", move |index, _, _| {
            let button = |name: &str| button(&own, format!("{name} {index}"));
            div().h(px(50.)).flex().child(button("open")).child(button("close")).into_any_element()
        });
        let page = scrolls(ui, "page").w(px(300.)).h(px(400.)).child(button(ui, "first".into())).child(div().h(px(200.)));
        page.child(rows.h(px(height)).w_full()).child(button(ui, "last".into())).into_any_element()
    });
    list
}

#[gpui::test]
fn tab_goes_through_rows_that_are_not_drawn(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    let _list = list(&mut stage, 300.);
    let view = part(0., 0., 300., 400.);
    let rows = (0..ROWS).flat_map(|index| [format!("open {index}"), format!("close {index}")]);
    let names: Vec<String> = std::iter::once("first".to_owned()).chain(rows).chain(["last".to_owned()]).collect();
    for name in &names {
        stage.press("tab");
        assert_eq!(&focused_in(&mut stage, view), name);
    }
    for name in names.iter().rev().skip(1) {
        stage.press("shift-tab");
        assert_eq!(&focused_in(&mut stage, view), name);
    }
}

#[gpui::test]
fn a_row_keeps_the_keyboard_out_of_view(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    let rows = list(&mut stage, 300.);
    stage.tab_to(|node| node.label == "open 3");
    rows.scroll_to_reveal_item(150);
    stage.draw();
    assert!(!stage.shows("open 10"));
    assert_eq!(stage.focused().map(|node| node.label).as_deref(), Some("open 3"));
    stage.draw();
    assert_eq!(stage.focused().map(|node| node.label).as_deref(), Some("open 3"));
    stage.press("tab");
    assert_eq!(focused_in(&mut stage, part(0., 0., 300., 400.)), "close 3", "Tab goes on from there");
    rows.scroll_to_reveal_item(150);
    stage.draw();
    stage.press("shift-tab");
    assert_eq!(focused_in(&mut stage, part(0., 0., 300., 400.)), "open 3");
    // Rows above it are gone, and so is its own.
    rows.scroll_to_reveal_item(150);
    stage.draw();
    rows.splice(0..2, 0);
    stage.draw();
    assert!(stage.focused().is_some(), "the row is known by its new place");
}
