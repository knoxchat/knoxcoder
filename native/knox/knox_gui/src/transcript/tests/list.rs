// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Scrolling, following the reply, selecting and copying.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use gpui::ClipboardItem;
use knox_view::state::Overlay;

use super::super::LINE;
use super::super::rows::Made;

use super::*;

#[gpui::test]
fn a_short_chat_stands_at_the_end(cx: &mut TestAppContext) {
    let mut stage = chat(cx, vec![user("u", "one question"), reply("a", "one answer")]);
    let log = log(&mut stage);
    let answer = place(&mut stage, "one answer");
    assert!(answer.top() > log.center().y, "{answer:?} in {log:?}");
    assert!(answer.bottom() <= log.bottom());
    assert!(place(&mut stage, "one question").bottom() <= answer.top());
    assert!(!stage.view.read_with(stage.cx, |view, _| view.transcript.can_scroll()));
}

/// The time of the quickest of some frames in which a word is added.
fn frame(stage: &mut Stage) -> Duration {
    let mut text = String::from("answer");
    let frames = (0..12).map(|_| {
        text.push_str(" word");
        let start = Instant::now();
        stream(stage, &text);
        start.elapsed()
    });
    frames.min().unwrap()
}

#[gpui::test]
fn a_long_chat_draws_as_much_as_a_short_one(cx: &mut TestAppContext) {
    let history = |turns| [long(turns), vec![user("last", "go"), reply("answer", "answer")]].concat();
    let mut stage = chat(cx, history(10));
    stage.update(|state| state.chat.is_streaming = true);
    let (short, short_time) = (stage.nodes().len(), frame(&mut stage));
    show(&mut stage, history(1500));
    let (long, long_time) = (stage.nodes().len(), frame(&mut stage));
    assert_eq!(long, short);
    assert!(short < 200, "{short}");
    assert!(place(&mut stage, "answer word word").bottom() > px(200.));
    // Three thousand messages with 200 lines each. The machine may do something else meanwhile.
    assert!(long_time < short_time * 3 + Duration::from_millis(3), "{long_time:?} after {short_time:?}");
}

#[gpui::test]
fn a_reply_changes_no_other_message(cx: &mut TestAppContext) {
    let mut stage = chat(cx, long(5));
    stage.update(|state| state.chat.is_streaming = true);
    let made = |stage: &Stage| -> Vec<Rc<Made>> {
        stage.view.read_with(stage.cx, |view, _| (0..10).map(|index| view.transcript.rows.message(index).unwrap().made.clone()).collect())
    };
    let before = made(&stage);
    stream(&mut stage, "more");
    let after = made(&stage);
    let same: Vec<bool> = before.iter().zip(&after).map(|(before, after)| Rc::ptr_eq(before, after)).collect();
    assert_eq!(same, [true, true, true, true, true, true, true, true, true, false]);
}

#[gpui::test]
fn the_chat_follows_until_the_user_scrolls_up(cx: &mut TestAppContext) {
    let mut stage = chat(cx, long(8));
    stage.update(|state| state.chat.is_streaming = true);
    assert!(follows(&stage));
    stream(&mut stage, &paragraphs("grows", 40));
    assert!(follows(&stage) && stage.shows("grows"));
    let end = place(&mut stage, "grows 39").bottom();
    assert!(end < px(800.));

    wheel(&mut stage, 300.);
    assert!(!follows(&stage));
    let seen = place(&mut stage, "grows 20");
    stream(&mut stage, &paragraphs("grows", 80));
    assert_eq!(place(&mut stage, "grows 20"), seen, "what the user reads stays");
    assert!(!follows(&stage));
    assert!(!stage.state(|state| state.chat.auto_scroll));
    // A little further down is not the end yet.
    wheel(&mut stage, -20.);
    assert!(!follows(&stage));
    // Down to the end.
    (0..6).for_each(|_| wheel(&mut stage, -600.));
    assert!(follows(&stage));
    assert!(stage.state(|state| state.chat.auto_scroll));
    stream(&mut stage, &paragraphs("grows", 100));
    assert!(place(&mut stage, "grows 99").bottom() < px(800.));
}

#[gpui::test]
fn the_keys_scroll(cx: &mut TestAppContext) {
    let mut stage = chat(cx, long(30));
    let state = |stage: &Stage| stage.view.read_with(stage.cx, |view, _| (view.transcript.is_at_top(), view.transcript.is_at_end()));
    let log = log(&mut stage);
    stage.view.update_in(stage.cx, |view, window, cx| window.focus(view.transcript.focus.as_ref().unwrap(), cx));
    assert_eq!(state(&stage), (false, true));
    let end = place(&mut stage, "answer 29");
    stage.press("up");
    assert_eq!((state(&stage), place(&mut stage, "answer 29").top()), ((false, false), end.top() + px(LINE)));
    stage.press("down");
    assert_eq!(state(&stage), (false, true));
    stage.press("pageup");
    assert!(!follows(&stage));
    stage.press("home");
    assert_eq!(state(&stage), (true, false));
    assert!(place(&mut stage, "question 0").top() >= log.top());
    stage.press("space");
    stage.press("shift-space");
    assert_eq!(state(&stage), (true, false));
    stage.press("end");
    assert_eq!(state(&stage), (false, true));
    // The view of the state follows too, so that a new turn does what it did.
    stage.press("pageup");
    stage.update(|state| state.chat.auto_scroll = true);
    assert!(follows(&stage), "the controller asked to follow");
}

#[gpui::test]
fn the_scrollbar_and_a_selection_stop_the_chat(cx: &mut TestAppContext) {
    let mut stage = chat(cx, long(30));
    stage.update(|state| state.settings.show_chat_scrollbar = true);
    let log = log(&mut stage);
    let end = point(log.right() - px(4.), log.bottom() - px(4.));
    drag(&mut stage, end, point(end.x, log.center().y));
    release(&mut stage, point(end.x, log.center().y));
    assert!(!follows(&stage));
    stage.view.update(stage.cx, |view, _| view.transcript.scroll_to_end());
    stage.draw();
    assert!(follows(&stage));

    stage.update(|state| state.chat.is_streaming = true);
    let text = place(&mut stage, "answer 29");
    let from = text.origin + point(px(1.), px(5.));
    drag(&mut stage, from, from + point(px(60.), px(0.)));
    stage.draw();
    let seen = place(&mut stage, "answer 29");
    stream(&mut stage, &format!("answer 29\n\n{}", paragraphs("more", 60)));
    assert_eq!(place(&mut stage, "answer 29"), seen, "the text does not run away from the mouse");
    release(&mut stage, from + point(px(60.), px(0.)));
    assert!(!copied(&mut stage).is_empty());
}

#[gpui::test]
fn what_opens_above_moves_nothing(cx: &mut TestAppContext) {
    let mut stage = chat(cx, long(12));
    wheel(&mut stage, 900.);
    let nodes = stage.nodes();
    let seen = nodes.iter().find(|node| node.value.starts_with("answer")).expect("an answer").clone();
    // A card far above, and the last one above the view.
    let last = stage.view.read_with(stage.cx, |view, _| {
        let top = view.transcript.list.logical_scroll_top().item_ix;
        view.transcript.rows.calls().take_while(|(row, _)| *row < top).count() - 1
    });
    for index in [0, last] {
        stage.controller.set_call_collapsed(&format!("c{index}"), true);
        stage.draw();
        assert_eq!(place(&mut stage, &seen.value).top(), seen.bounds.top(), "closing {index}");
        stage.controller.set_call_collapsed(&format!("c{index}"), false);
        stage.draw();
        assert_eq!(place(&mut stage, &seen.value).top(), seen.bounds.top(), "opening {index}");
    }
    // The card that the user clicks stays under the mouse, also when the chat was following.
    stage.view.update(stage.cx, |view, _| view.transcript.scroll_to_end());
    stage.draw();
    let head = |stage: &mut Stage| stage.nodes().into_iter().rfind(|node| node.role == "Button" && node.label.starts_with("Used Run")).unwrap();
    let before = head(&mut stage);
    stage.click_at(before.bounds.origin + point(px(30.), px(12.)));
    stage.draw();
    let after = head(&mut stage);
    assert!(after.bounds.top() >= before.bounds.top(), "{after:?} was {before:?}");
    assert_eq!(stage.state(|state| state.chat.history.tool("c11").and_then(|call| call.collapsed)), Some(true));
}

#[gpui::test]
fn a_selection_spans_messages(cx: &mut TestAppContext) {
    let history =
        vec![user("u", "alpha question"), with("a", "beta answer\n\n```ts\nconst x = 1;\n```", Vec::new()), user("u2", "gamma"), reply("b", "delta end")];
    let mut stage = chat(cx, history);
    stage.update(|state| state.chat.is_streaming = true);
    assert_eq!(copied(&mut stage), "");
    let (first, last) = (place(&mut stage, "beta answer"), place(&mut stage, "delta end"));
    let to = last.origin + point(px(300.), px(5.));
    drag(&mut stage, first.origin + point(px(0.), px(5.)), to);
    release(&mut stage, to);
    // The last question stands above the list while it is answered.
    let selected = "beta answer\nconst x = 1;\n\ndelta end";
    assert_eq!(copied(&mut stage), selected);
    // The reply goes on, the selection stays.
    stream(&mut stage, "delta end and more");
    assert_eq!(copied(&mut stage), selected);
    stage.update(|state| state.chat.is_streaming = false);
    stage.view.update(stage.cx, |view, cx| view.select_all(cx));
    assert_eq!(copied(&mut stage), "alpha question\n\nbeta answer\nconst x = 1;\n\ngamma\n\ndelta end and more");
    stage.click_at(first.center());
    stage.cx.write_to_clipboard(ClipboardItem::new_string("old".into()));
    assert_eq!(copied(&mut stage), "old", "nothing is selected any more");
}

#[gpui::test]
fn all_of_a_long_chat_can_be_copied(cx: &mut TestAppContext) {
    let mut stage = chat(cx, long(40));
    stage.view.update(stage.cx, |view, cx| view.select_all(cx));
    stage.draw();
    let text = copied(&mut stage);
    assert_eq!(text.matches("question").count(), 40);
    assert_eq!(text.matches("answer").count(), 40);
    assert!(text.starts_with("question 0\n\nanswer 0"), "{}", &text[..60]);
}

#[gpui::test]
fn the_menu_copies_and_selects(cx: &mut TestAppContext) {
    let mut stage = chat(cx, vec![user("u", "hi"), reply("a", "alpha beta")]);
    let at = place(&mut stage, "alpha beta").origin + point(px(10.), px(8.));
    let open = |stage: &mut Stage| {
        stage.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        stage.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        stage.draw();
    };
    open(&mut stage);
    assert_eq!(named(&mut stage, "MenuItem"), ["Copy", "Select All"]);
    assert!(stage.nodes().iter().any(|node| node.role == "MenuItem" && node.label == "Copy" && node.is_disabled));
    stage.click("Select All");
    assert!(named(&mut stage, "MenuItem").is_empty());
    open(&mut stage);
    let copy = stage.nodes().into_iter().find(|node| node.role == "MenuItem").unwrap();
    stage.click_at(copy.bounds.center());
    assert_eq!(stage.cx.read_from_clipboard().and_then(|item| item.text()).unwrap(), "hi\n\nalpha beta");
}

#[gpui::test]
fn a_chat_that_fits_has_no_buttons_to_scroll(cx: &mut TestAppContext) {
    let mut stage = chat(cx, long(1));
    let has_buttons = |stage: &mut Stage| {
        stage.view.update(stage.cx, |view, cx| {
            let ui = view.ui(cx);
            view.transcript.draw_scroll_buttons(&ui).is_some()
        })
    };
    show(&mut stage, vec![user("u", "hi")]);
    assert!(!has_buttons(&mut stage));
    show(&mut stage, long(20));
    assert!(has_buttons(&mut stage));
    show(&mut stage, Vec::new());
    assert!(!has_buttons(&mut stage));
}

/// Panels, places and selections are as before when something else has changed.
#[gpui::test]
fn what_the_user_did_stays(cx: &mut TestAppContext) {
    let code = format!("```ts src/a.ts\n{}\n```\n\nafter", lines("const", 40));
    let mut stage = chat(cx, vec![user("u", "go"), reply("a", &code), user("u2", "more"), reply("b", "alpha beta")]);
    assert!(stage.shows("const 0"));
    stage.click("Collapse");
    stage.draw();
    assert!(!stage.shows("const 0"), "closed");
    let text = place(&mut stage, "alpha beta");
    let from = text.origin + point(px(0.), px(5.));
    drag(&mut stage, from, from + point(px(300.), px(0.)));
    release(&mut stage, from + point(px(300.), px(0.)));
    assert_eq!(copied(&mut stage), "alpha beta");
    // Something else changes, a panel opens and closes, the chat goes on.
    stage.update(|state| state.chat.is_streaming = true);
    stream(&mut stage, "alpha beta gamma");
    stage.controller.toggle_overlay(Some(Overlay::Rules));
    stage.draw();
    stage.controller.toggle_overlay(None);
    stage.draw();
    assert!(!stage.shows("const 0"), "still closed");
    assert_eq!(copied(&mut stage), "alpha beta");
    // Another session has none of it.
    stage.update(|state| state.chat.session_id = "other".into());
    stage.cx.write_to_clipboard(ClipboardItem::new_string("old".into()));
    assert_eq!(copied(&mut stage), "old");
}

#[gpui::test]
fn escape_goes_back_one_thing_at_a_time(cx: &mut TestAppContext) {
    let mut stage = chat(cx, long(20));
    let escape = |stage: &mut Stage| {
        let is_used = stage.view.update(stage.cx, |view, cx| {
            let ui = view.ui(cx);
            view.transcript.escape(&ui)
        });
        stage.draw();
        is_used
    };
    assert!(!escape(&mut stage));
    stage.press("home");
    stage.view.update(stage.cx, |view, _| view.transcript.scroll_to_top());
    stage.controller.update_find(|find| find.open = true);
    stage.draw();
    assert!(escape(&mut stage));
    assert!(!stage.state(|state| state.chat.find.open) && !follows(&stage));
    assert!(escape(&mut stage));
    assert!(follows(&stage));
}

/// Also through the messages that are not drawn, while the chat follows its end.
#[gpui::test]
fn tab_goes_through_the_whole_chat(cx: &mut TestAppContext) {
    let mut stage = chat(cx, long(12));
    // The question of the answer at the top of the view comes a second time above the chat.
    let questions = |stops: Vec<String>| stops.into_iter().filter(|stop| stop.starts_with("Button question ")).collect::<BTreeSet<_>>();
    let all: BTreeSet<_> = (0..12).map(|index| format!("Button question {index}")).collect();
    assert_eq!(questions(stage.walk_there()), all);
    assert_eq!(questions(stage.walk_back()), all);
}
