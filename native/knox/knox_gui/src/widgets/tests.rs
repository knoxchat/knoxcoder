// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{AppContext, ClipboardItem, Entity, Focusable, Modifiers, MouseButton, Subscription, TestAppContext};
use knox_view::state::Route;
use knox_view::stream_error::StreamError;

use super::*;
use crate::field::{FieldEvent, FieldOptions, FieldStyle, TextField};
use crate::testing::{SELECT_ALL, Stage};

mod scroll;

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

/// `textInputActions.ts`. What a field does when the user leaves it, such as the end of a rename, waits for the menu.
#[gpui::test]
fn the_menu_of_a_field_edits_its_text(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, Some(Route::Stats));
    let (kept, left): (Rc<RefCell<Option<(Entity<TextField>, Subscription)>>>, _) = (Rc::default(), Seen::default());
    let (keep, leave) = (kept.clone(), left.clone());
    stage.show(move |ui, window, cx| {
        let mut kept = keep.borrow_mut();
        let (field, _) = kept.get_or_insert_with(|| {
            let field = cx.new(|cx| TextField::new(FieldOptions::line("Name"), FieldStyle::of(ui, 12.), window, cx));
            field.update(cx, |field, cx| field.set_text("alpha beta", cx));
            let leave = leave.clone();
            let events = cx.subscribe(&field, move |_, _, event, _| {
                if matches!(event, FieldEvent::Blurred) {
                    leave.borrow_mut().push(());
                }
            });
            (field, events)
        });
        div().p(px(20.)).child(input_box(ui, field, window, cx)).into_any_element()
    });
    let text = |stage: &Stage| kept.borrow().as_ref().unwrap().0.read_with(stage.cx, |field, _| field.text().to_owned());
    let open = |stage: &mut Stage| {
        let at = stage.nodes().into_iter().find(|node| node.role == "TextInput").unwrap().bounds.center();
        stage.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        stage.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        stage.draw();
        let items = stage.nodes().into_iter().filter(|node| node.role == "MenuItem");
        items.filter(|node| !node.is_disabled).map(|node| node.label).collect::<Vec<_>>()
    };
    assert_eq!(open(&mut stage), ["Paste", "Select All"]);
    stage.click("Select All");
    assert_eq!(open(&mut stage), ["Cut", "Copy", "Paste", "Select All"]);
    stage.click("Cut");
    assert_eq!((text(&stage).as_str(), stage.cx.read_from_clipboard().and_then(|item| item.text())), ("", Some("alpha beta".into())));
    assert_eq!(open(&mut stage), ["Undo", "Paste"]);
    stage.click("Undo");
    assert_eq!(open(&mut stage), ["Redo", "Cut", "Copy", "Paste", "Select All"], "{}", text(&stage));
    stage.cx.write_to_clipboard(ClipboardItem::new_string("gamma".into()));
    stage.click("Paste");
    assert_eq!(text(&stage), "gamma");
    assert!(left.borrow().is_empty(), "the field is the same one all the time");
    open(&mut stage);
    stage.click_at(gpui::point(px(300.), px(700.)));
    stage.view.update_in(stage.cx, |_, window, cx| window.blur(cx));
    stage.draw();
    assert_eq!(left.borrow().len(), 1);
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
fn a_dialog_takes_the_keyboard_only_from_its_own_view(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, None);
    let show = |stage: &mut Stage, message: Option<&str>| {
        let message = message.map(str::to_owned);
        stage.update(move |state| state.chat.stream_error = message.map(|message| StreamError::in_chat(&message, state)));
    };
    let is_in_view = |stage: &mut Stage| stage.view.update_in(stage.cx, |view, window, cx| view.focus_handle(cx).contains_focused(window, cx));
    // The user types elsewhere in the window when a turn fails.
    let elsewhere = stage.cx.update(|window, cx| {
        let elsewhere = cx.focus_handle();
        window.focus(&elsewhere, cx);
        elsewhere
    });
    stage.settle();
    show(&mut stage, Some("429 Too many requests"));
    assert!(stage.shows("Too many requests"));
    assert!(stage.cx.update(|window, _| elsewhere.is_focused(window)));
    show(&mut stage, None);
    assert!(stage.cx.update(|window, _| elsewhere.is_focused(window)));

    stage.view.update_in(stage.cx, |view, window, cx| view.focus_input(window, cx));
    stage.settle();
    show(&mut stage, Some("429 Too many requests"));
    assert!(is_in_view(&mut stage));
    stage.press("escape");
    assert!(!stage.shows("Too many requests") && is_in_view(&mut stage), "Escape closes it, and the chat has the keyboard");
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
    for (typed, expected) in [("9", 0.4), ("x", 0.4), ("0.25", 0.25)] {
        stage.press(SELECT_ALL);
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

#[gpui::test]
fn a_menu_with_toggles_and_actions(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, Some(Route::Stats));
    let done = Seen::default();
    let seen = done.clone();
    stage.show(move |ui, _, _| {
        let says = |text: &'static str| {
            let seen = seen.clone();
            move |_: &mut gpui::Window, _: &mut gpui::App| seen.borrow_mut().push(text)
        };
        let choices = {
            let (first, plan, current) = (says("first"), says("plan"), says("current"));
            let (delete, color) = (says("delete"), ui.error());
            move || {
                vec![
                    Choice::new("First", first.clone()).checked(false).into(),
                    Choice::new("Current", current.clone()).checked(true).action(Icon::Trash, "Delete it", color, delete.clone()).into(),
                    Choice::new("Plan", plan.clone()).toggle(true).into(),
                ]
            }
        };
        let trigger = Button::new(ui, "trigger").label("Mode").name("Choose a mode");
        let list = menu(ui, "modes", trigger, choices).at_end().min_width(200.).starts_on_choice().on_open(says("open"));
        div().p(px(20.)).pl(px(300.)).child(list).into_any_element()
    });
    stage.click("Choose a mode");
    assert_eq!(*done.borrow(), ["open"]);
    let plan = stage.find("Plan");
    assert_eq!((plan.role.as_str(), plan.is_on), ("MenuItemCheckBox", Some(true)));
    assert!(plan.bounds.size.width >= px(190.) && plan.bounds.right() <= px(400.));
    stage.press("enter");
    assert_eq!(done.borrow().last(), Some(&"current"), "the arrows start on the choice that counts");
    // Up and Down open it too, from its button.
    stage.press("tab");
    stage.press("down");
    assert!(stage.shows("Plan"));
    stage.click("Delete it");
    assert_eq!(done.borrow().last(), Some(&"delete"));
    assert!(!stage.shows("Plan"), "an action closes the menu and does not choose the row");
}
