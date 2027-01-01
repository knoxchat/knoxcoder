// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The field in a window. A character of the test font is 6 pixels wide at this size, so a row of 60 pixels has 10.

use std::cell::RefCell;

use gpui::{AppContext, Entity, Modifiers, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, rgb, size};

use super::*;

struct Form {
    field: Entity<TextField>,
    events: Rc<RefCell<Vec<FieldEvent>>>,
}

impl Render for Form {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().pt(px(100.)).pl(px(50.)).child(div().w(px(60.)).child(self.field.clone()))
    }
}

fn style() -> FieldStyle {
    let color = rgb(0xcccccc);
    FieldStyle { font: gpui::font("test"), size: 10., line_height: 20., color, placeholder: color, caret: color, selection: color, chip: (color, color) }
}

fn open(cx: &mut TestAppContext, options: FieldOptions, text: &str) -> (Entity<TextField>, Rc<RefCell<Vec<FieldEvent>>>, &'static mut VisualTestContext) {
    let text = text.to_owned();
    let (form, cx) = cx.add_window_view(|window, cx| {
        let field = cx.new(|cx| TextField::new(options, style(), window, cx));
        let events = Rc::new(RefCell::new(Vec::new()));
        let seen = events.clone();
        cx.subscribe(&field, move |_, _, event, _| seen.borrow_mut().push(*event)).detach();
        field.update(cx, |field, cx| field.set_text(&text, cx));
        window.focus(&field.focus_handle(cx), cx);
        Form { field, events }
    });
    cx.run_until_parked();
    let (field, events) = cx.update(|_, cx| (form.read(cx).field.clone(), form.read(cx).events.clone()));
    // The window lives as long as the test, and its context with it.
    (field, events, Box::leak(Box::new(cx.clone())))
}

fn selection(field: &Entity<TextField>, cx: &mut VisualTestContext) -> Range<usize> {
    cx.update(|_, cx| field.read(cx).buffer.selection())
}

fn text(field: &Entity<TextField>, cx: &mut VisualTestContext) -> String {
    cx.update(|_, cx| field.read(cx).text().to_owned())
}

/// The primary modifier of this system.
fn main(keys: &str) -> String {
    keys.replace("main", if cfg!(target_os = "macos") { "cmd" } else { "ctrl" })
}

#[gpui::test]
fn typing_and_keys(cx: &mut TestAppContext) {
    let (field, events, cx) = open(cx, FieldOptions::lines("Message", (1, 4)), "");
    cx.simulate_input("hello");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("you");
    assert_eq!(text(&field, cx), "hello\nyou");
    cx.simulate_keystrokes("up home shift-end");
    assert_eq!(selection(&field, cx), 0..5);
    cx.simulate_keystrokes(&main("main-c right main-v main-a"));
    assert_eq!((text(&field, cx).as_str(), selection(&field, cx)), ("hellohello\nyou", 0..14));
    cx.simulate_keystrokes("backspace");
    assert_eq!(text(&field, cx), "");
    cx.simulate_keystrokes(&main("main-z main-z"));
    assert_eq!(text(&field, cx), "hello\nyou");
    assert!(events.borrow().contains(&FieldEvent::Changed) && !events.borrow().contains(&FieldEvent::Enter));
}

#[gpui::test]
fn one_line_has_no_line_break_and_scrolls_to_the_caret(cx: &mut TestAppContext) {
    let (field, events, cx) = open(cx, FieldOptions::line("Name"), "");
    cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("one\r\ntwo and three".into())));
    cx.simulate_keystrokes(&main("main-v enter escape"));
    assert_eq!(text(&field, cx), "one two and three");
    assert!(events.borrow().ends_with(&[FieldEvent::Enter, FieldEvent::Escape]));
    let caret = cx.update(|_, cx| field.read(cx).caret_bounds().unwrap());
    assert_eq!(caret.right(), px(110.), "at the right edge");
    // The 17 characters are 102 pixels wide and the caret 1: 43 of them are left of the field.
    cx.simulate_click(point(px(51.), px(110.)), Modifiers::none());
    assert_eq!(selection(&field, cx), 7..7);
}

#[gpui::test]
fn rows_of_a_wrapped_line(cx: &mut TestAppContext) {
    let (field, _, cx) = open(cx, FieldOptions::lines("Message", (1, 4)), "aaaa bbbb cccc\n\ndd");
    let rows = cx.update(|_, cx| field.read(cx).layout.borrow().text.rows);
    assert_eq!(rows, 4);
    cx.simulate_keystrokes("up up up");
    assert_eq!(selection(&field, cx), 2..2, "the empty line and the short row do not change the column");
    cx.simulate_keystrokes("down home");
    assert_eq!(selection(&field, cx), 10..10);
    cx.simulate_keystrokes("end shift-up");
    assert_eq!(selection(&field, cx), 4..14);
    cx.simulate_keystrokes("up up");
    assert_eq!(selection(&field, cx), 0..0, "above the first row is the start");
    let caret = |cx: &mut VisualTestContext| cx.update(|_, cx| field.read(cx).caret_bounds().unwrap().origin);
    cx.simulate_keystrokes("end");
    assert_eq!((selection(&field, cx), caret(cx)), (10..10, point(px(110.), px(100.))), "the end of the first row");
    cx.simulate_keystrokes("left right");
    assert_eq!((selection(&field, cx), caret(cx)), (10..10, point(px(50.), px(120.))), "the start of the second");
}

#[gpui::test]
fn the_mouse_selects(cx: &mut TestAppContext) {
    let (field, _, cx) = open(cx, FieldOptions::lines("Message", (1, 4)), "one two\nthree");
    let at = |column: f32, row: f32| point(px(50. + 6. * column), px(110. + 20. * row));
    cx.simulate_mouse_down(at(1., 0.), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(at(2., 1.), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(at(2., 1.), MouseButton::Left, Modifiers::none());
    assert_eq!(selection(&field, cx), 1..10);
    cx.simulate_mouse_move(at(0., 0.), None, Modifiers::none());
    assert_eq!(selection(&field, cx), 1..10);
    let click = |count| MouseDownEvent { position: at(5., 0.), button: MouseButton::Left, click_count: count, ..Default::default() };
    cx.simulate_event(click(2));
    assert_eq!(selection(&field, cx), 4..7);
    cx.simulate_event(click(3));
    assert_eq!(selection(&field, cx), 0..7);
}

#[gpui::test]
fn it_grows_to_its_rows_and_then_scrolls(cx: &mut TestAppContext) {
    let (field, _, cx) = open(cx, FieldOptions::lines("Message", (1, 3)), "1\n2\n3\n4\n5");
    let top = |cx: &mut VisualTestContext| cx.update(|_, cx| field.read(cx).layout.borrow().origin.y);
    assert_eq!(top(cx), px(60.), "the last three rows show");
    let scroll = |y: f32| ScrollEvent { position: point(px(60.), px(110.)), delta: ScrollDelta::Pixels(point(px(0.), px(y))), ..Default::default() };
    cx.simulate_event(scroll(1000.));
    assert_eq!(top(cx), px(100.));
    cx.simulate_event(scroll(-5.));
    cx.simulate_keystrokes("left");
    assert_eq!(top(cx), px(60.), "a key scrolls back to the caret");
}

#[gpui::test]
fn a_password_shows_dots_and_is_not_copied(cx: &mut TestAppContext) {
    let (field, _, cx) = open(cx, FieldOptions { is_password: true, ..FieldOptions::line("Key") }, "sk-ä");
    let shown = cx.update(|_, cx| field.read(cx).layout.borrow().text.row_at(Place::default())[1].offset);
    assert_eq!(shown, 4 * draw::DOT.len_utf8());
    cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("before".into())));
    cx.simulate_keystrokes(&main("main-a main-c main-x"));
    assert_eq!(cx.update(|_, cx| cx.read_from_clipboard().unwrap().text()), Some("before".into()));
    cx.simulate_click(point(px(50. + 6. * 4.), px(110.)), Modifiers::none());
    assert_eq!(selection(&field, cx), 5..5);
}

#[gpui::test]
fn the_owner_takes_keys_and_pastes_first(cx: &mut TestAppContext) {
    let (field, _, cx) = open(cx, FieldOptions::lines("Message", (1, 4)), "");
    let taken = Rc::new(RefCell::new(Vec::new()));
    cx.update(|_, cx| {
        let (keys, pasted, own) = (taken.clone(), taken.clone(), field.downgrade());
        field.update(cx, |field, _| {
            field.on_key = Some(Rc::new(move |event, _, cx| {
                let takes = event.keystroke.key == "enter" && !event.keystroke.modifiers.shift;
                if takes {
                    // It may change the field.
                    let _ = own.update(cx, |field, cx| field.set_text("", cx));
                    keys.borrow_mut().push("enter".to_owned());
                }
                takes
            }));
            field.on_paste = Some(Rc::new(move |item, _, _| {
                let text = item.text().unwrap_or_default();
                let takes = text.len() > 5;
                if takes {
                    pasted.borrow_mut().push(text);
                }
                takes
            }));
        });
    });
    cx.simulate_input("a b");
    cx.simulate_keystrokes("shift-enter left backspace");
    assert_eq!(text(&field, cx), "a \n");
    cx.simulate_keystrokes("enter");
    for clip in ["short", "longer text"] {
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string(clip.into())));
        cx.simulate_keystrokes(&main("main-v"));
    }
    assert_eq!((text(&field, cx).as_str(), taken.borrow().join(",").as_str()), ("short", "enter,longer text"));
}

#[gpui::test]
fn an_input_method_composes_at_the_caret(cx: &mut TestAppContext) {
    let (field, _, cx) = open(cx, FieldOptions::lines("Message", (1, 4)), "a😀");
    cx.update(|window, cx| {
        field.update(cx, |field, cx| {
            field.replace_and_mark_text_in_range(None, "ni", Some(2..2), window, cx);
            assert_eq!(field.marked_text_range(window, cx), Some(3..5));
            assert_eq!(field.selected_text_range(false, window, cx).unwrap().range, 5..5);
            field.replace_text_in_range(None, "你", window, cx);
            assert_eq!((field.text(), field.is_composing(), field.composed_at.is_some()), ("a😀你", false, true));
            assert_eq!(field.text_for_range(1..4, &mut None, window, cx).as_deref(), Some("😀你"));
        });
    });
    cx.run_until_parked();
    let bounds = cx.update(|window, cx| field.update(cx, |field, cx| field.bounds_for_range(0..1, Bounds::default(), window, cx)));
    assert_eq!(bounds, Some(Bounds::new(point(px(50.), px(100.)), size(px(6.), px(20.)))));
}

#[gpui::test]
fn what_the_owner_puts_in_is_one_step(cx: &mut TestAppContext) {
    let (field, events, cx) = open(cx, FieldOptions::lines("Message", (1, 4)), "");
    cx.simulate_input("typed");
    let card = CodeBlock { code: "let a = 1;".into(), ..CodeBlock::default() };
    let chip = Chip { range: 4..8, value: Inline::text("a.rs") };
    let content = Content { text: "see a.rs".into(), chips: vec![chip.clone()], cards: Rc::new(vec![card.clone()]), caret: 3 };
    events.borrow_mut().clear();
    cx.update(|_, cx| field.update(cx, |field, cx| field.replace(content, cx)));
    cx.run_until_parked();
    assert!(!events.borrow().contains(&FieldEvent::Changed), "the owner knows it already");
    let state = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            let buffer = &field.read(cx).buffer;
            (buffer.text().to_owned(), buffer.chips().len(), buffer.cards().len(), buffer.selection())
        })
    };
    assert_eq!(state(cx), ("see a.rs".into(), 1, 1, 3..3));
    cx.simulate_keystrokes(&main("main-z"));
    assert_eq!(state(cx).0, "typed");
    assert_eq!((state(cx).1, state(cx).2), (0, 0));
    cx.simulate_keystrokes(&main("main-shift-z"));
    let after = state(cx);
    assert_eq!((after.0.as_str(), after.1, after.2), ("see a.rs", 1, 1));
    cx.update(|_, cx| field.update(cx, |field, _| field.buffer.forget_history()));
    cx.simulate_keystrokes(&main("main-z"));
    assert_eq!(state(cx).0, "see a.rs");
}

#[gpui::test]
fn a_composition_that_is_cut_short_stays_in_the_text(cx: &mut TestAppContext) {
    let (field, events, cx) = open(cx, FieldOptions::lines("Message", (1, 4)), "");
    let compose = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| field.update(cx, |field, cx| field.replace_and_mark_text_in_range(None, "ni", None, window, cx)));
        cx.run_until_parked();
        events.borrow_mut().clear();
    };
    compose(cx);
    cx.update(|window, cx| field.update(cx, |field, cx| field.unmark_text(window, cx)));
    cx.run_until_parked();
    assert!(events.borrow().contains(&FieldEvent::Changed), "now it is a part of the text");
    compose(cx);
    cx.simulate_click(point(px(52.), px(110.)), Modifiers::default());
    assert!(events.borrow().contains(&FieldEvent::Changed));
    compose(cx);
    // Only the active window is told about it.
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    cx.update(|window, cx| window.blur(cx));
    cx.run_until_parked();
    let is_composing = cx.update(|_, cx| field.read(cx).is_composing());
    assert_eq!((text(&field, cx).as_str(), is_composing), ("ninini", false));
}

#[gpui::test]
fn the_caret_blinks_only_with_the_focus(cx: &mut TestAppContext) {
    let (field, _, cx) = open(cx, FieldOptions::line("Name"), "one");
    // Only an active window tells of the focus.
    cx.update(|window, _| window.activate_window());
    let drawn = Rc::new(RefCell::new(0));
    let seen = drawn.clone();
    cx.update(|_, cx| cx.observe(&field, move |_, _| *seen.borrow_mut() += 1).detach());
    let blinks = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        drawn.replace(0);
        for _ in 0..4 {
            cx.executor().advance_clock(BLINK);
            cx.run_until_parked();
        }
        drawn.replace(0)
    };
    assert_eq!(blinks(cx), 4);
    cx.update(|window, cx| window.blur(cx));
    assert_eq!(blinks(cx), 0);
    // Changed by something else than the keyboard, such as a click on a suggestion.
    field.update(cx, |field, cx| field.select_all(cx));
    assert_eq!(blinks(cx), 0, "a field without the focus draws the window again and again");
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    assert_eq!(blinks(cx), 4);
}
