// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::TestAppContext;
use knox_view::state::Route;

use super::*;
use crate::testing::Stage;

type Seen<T> = Rc<RefCell<Vec<T>>>;

#[gpui::test]
fn a_menu_opens_and_chooses(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, Some(Route::Stats));
    let chosen = Seen::default();
    let seen = chosen.clone();
    stage.show(move |ui, _, _| {
        let choices = vec![(1, "One".into()), (2, "Two".into()), (3, "Three".into())];
        let seen = seen.clone();
        let menu = select(ui, "number", "Number", choices, &2, move |value, _, _| seen.borrow_mut().push(value));
        div().p(px(20.)).child(menu).into_any_element()
    });
    assert!(!stage.shows("Three"));
    stage.click("Number");
    let current: Vec<_> = stage.nodes().into_iter().filter(|node| node.role == "MenuItemRadio").map(|node| (node.label, node.is_on)).collect();
    assert_eq!(current, [("One".into(), Some(false)), ("Two".into(), Some(true)), ("Three".into(), Some(false))]);
    stage.click("Three");
    assert!(!stage.shows("Three"), "a choice closes the menu");
    // The button closes it too, and a press elsewhere.
    stage.click("Number");
    stage.click("Number");
    assert!(!stage.shows("Three"));
    stage.click("Number");
    stage.click_at(gpui::point(px(300.), px(700.)));
    assert!(!stage.shows("Three"));
    // By the keyboard.
    stage.click("Number");
    stage.press("down up up enter");
    stage.click("Number");
    stage.press("escape");
    assert!(!stage.shows("Three"));
    assert_eq!(*chosen.borrow(), [3, 2]);
}

#[gpui::test]
fn a_dialog_closes(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, Some(Route::Stats));
    let closed = Seen::default();
    let seen = closed.clone();
    stage.show(move |ui, _, _| {
        let (closed, saved) = (seen.clone(), seen.clone());
        let save = Button::new(ui, "save").kind(ButtonKind::Filled).label("Save").on_click(move |_, _, _| saved.borrow_mut().push("save"));
        dialog(ui, "sample", move |_, _| closed.borrow_mut().push("close")).title("Sample").child("Text").button(save).into_any_element()
    });
    assert_eq!(stage.find("Sample").role, "Dialog");
    stage.press("escape");
    stage.click("Close");
    stage.click("Save");
    let card = stage.find("Sample").bounds;
    stage.click_at(card.origin + gpui::point(px(5.), px(5.)));
    stage.click_at(gpui::point(px(5.), px(5.)));
    assert_eq!(*closed.borrow(), ["close", "close", "save", "close"], "a click on the card does nothing");
}

#[gpui::test]
fn a_number_stays_in_its_range(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, Some(Route::Stats));
    let value = Rc::new(RefCell::new(0.2));
    let shown = value.clone();
    stage.show(move |ui, _, _| {
        let (value, view) = (shown.clone(), ui.view.clone());
        let set = move |next, _: &mut gpui::Window, cx: &mut gpui::App| {
            *value.borrow_mut() = next;
            _ = view.update(cx, |_, cx| cx.notify());
        };
        div().child(number_field(ui, "part", "Part", *shown.borrow(), (0., 0.4), set).step(0.1)).into_any_element()
    });
    stage.click("Increase value");
    assert_eq!(*value.borrow(), 0.3, "without the noise of 0.2 + 0.1");
    stage.click("Increase value");
    assert!(stage.find("Increase value").is_disabled && !stage.find("Decrease value").is_disabled);
    stage.click("Part");
    stage.press("down");
    assert_eq!((*value.borrow(), stage.find("Part").value.as_str()), (0.3, "0.3"));
    let all = if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" };
    for (typed, expected) in [("9", 0.4), ("x", 0.4), ("0.25", 0.25)] {
        stage.press(all);
        stage.cx.simulate_input(typed);
        stage.press("enter");
        assert_eq!((*value.borrow(), stage.find("Part").value.as_str()), (expected, expected.to_string().as_str()), "{typed}");
    }
}

#[gpui::test]
fn a_switch_says_what_it_is(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, Some(Route::Stats));
    let pressed = Seen::default();
    let seen = pressed.clone();
    stage.show(move |ui, _, _| {
        let seen = seen.clone();
        let button = Button::new(ui, "off").label("Off").disabled(true).on_click(|_, _, _| panic!("it is disabled"));
        let on = switch(ui, "on", "Follow", true, 12.).on_click(move |_, _, _| seen.borrow_mut().push(()));
        row(8.).child(on).child(button).into_any_element()
    });
    let node = stage.find("Follow");
    assert_eq!((node.role.as_str(), node.is_on), ("Switch", Some(true)));
    stage.click("Follow");
    stage.click("Off");
    assert_eq!(pressed.borrow().len(), 1);
}

#[gpui::test]
fn a_chevron_says_what_a_click_does(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, Some(Route::Stats));
    let is_open = Rc::new(std::cell::Cell::new(false));
    let shown = is_open.clone();
    stage.show(move |ui, _, _| chevron(ui, "more", shown.get()).into_any_element());
    assert!(stage.shows("Expand"));
    is_open.set(true);
    stage.draw();
    assert!(stage.shows("Collapse"));
}
