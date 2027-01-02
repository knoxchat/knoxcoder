// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The find bar, and the question that stands at the top.

use super::*;

#[gpui::test]
fn the_find_bar_searches_and_steps(cx: &mut TestAppContext) {
    let mut stage = chat(cx, long(30));
    assert!(named(&mut stage, "Search").is_empty());
    stage.controller.update_find(|find| find.open = true);
    stage.draw();
    stage.cx.simulate_input("answer");
    stage.draw();
    assert_eq!(stage.state(|state| state.chat.find.query.clone()), "", "it waits for the user to stop");
    stage.cx.executor().advance_clock(std::time::Duration::from_millis(400));
    stage.draw();
    assert_eq!(stage.state(|state| (state.chat.find.query.clone(), state.chat.find.total)), ("answer".into(), 30));
    assert!(stage.shows("30 of 30") && stage.shows("answer 29"), "the newest one shows");
    stage.press("enter");
    stage.draw();
    assert!(stage.shows("1 of 30") && stage.shows("answer 0"));
    stage.click("Previous match");
    stage.click("Previous match");
    stage.draw();
    assert!(stage.shows("29 of 30") && stage.shows("answer 28"));

    stage.click("Use regular expression");
    stage.controller.update_find(|find| find.query = "(".into());
    stage.draw();
    assert!(stage.shows("No results"));
    assert_eq!(stage.nodes().iter().filter(|node| node.label.to_lowercase().contains("invalid")).count(), 1);
    let field = stage.nodes().into_iter().find(|node| node.role == "TextInput").unwrap();
    stage.click_at(field.bounds.center());
    stage.press("escape");
    assert!(named(&mut stage, "Search").is_empty());
    // The keys scroll the chat again.
    stage.press("home");
    assert!(stage.view.read_with(stage.cx, |view, _| view.transcript.is_at_top()));
}

#[gpui::test]
fn the_keys_of_find_go_back_to_its_field(cx: &mut TestAppContext) {
    let mut stage = chat(cx, long(3));
    let type_query = |stage: &mut Stage, text: &str| {
        stage.cx.simulate_input(text);
        stage.cx.executor().advance_clock(std::time::Duration::from_millis(400));
        stage.draw();
        stage.state(|state| state.chat.find.query.clone())
    };
    stage.controller.open_find();
    stage.draw();
    assert_eq!(type_query(&mut stage, "answer"), "answer");
    stage.click("Use regular expression");
    stage.press("secondary-f");
    stage.draw();
    assert_eq!(type_query(&mut stage, "question"), "question", "what was there is selected");
    stage.press("escape");
    stage.controller.open_find();
    stage.draw();
    assert_eq!(type_query(&mut stage, "answer 1"), "answer 1", "also after it was closed");
}

#[gpui::test]
fn the_question_of_what_shows_stands_at_the_top(cx: &mut TestAppContext) {
    let answer = paragraphs("one", 60);
    let mut stage = chat(cx, vec![user("u1", "first question"), reply("a1", &answer), user("u2", "second question"), reply("a2", &answer)]);
    let pinned = |stage: &mut Stage| stage.nodes().into_iter().find(|node| node.role == "Button" && node.label.contains("question")).map(|node| node.label);
    assert_eq!(pinned(&mut stage).as_deref(), Some("second question"));
    wheel(&mut stage, 2230.);
    assert_eq!(pinned(&mut stage).as_deref(), Some("first question"));
    stage.click("first question");
    assert_eq!(stage.state(|state| state.chat.editing_user), Some(0));
    stage.update(|state| state.chat.editing_user = None);
    stage.view.update(stage.cx, |view, _| view.transcript.scroll_to_top());
    stage.draw();
    stage.draw();
    assert_eq!(stage.view.read_with(stage.cx, |view, _| view.transcript.pinned), None, "its own row shows");
}

#[gpui::test]
fn the_question_that_is_answered_floats(cx: &mut TestAppContext) {
    let mut stage = chat(cx, vec![user("u1", "old"), reply("a1", &paragraphs("old", 60)), user("u2", &lines("warning", 12)), reply("a2", "")]);
    stage.update(|state| state.chat.is_streaming = true);
    let log = log(&mut stage);
    let question = lines("warning", 12);
    // The row in the list is the same message, further down.
    let floating = |stage: &mut Stage| stage.nodes().into_iter().find(|node| node.label == question).expect("the question").bounds;
    let closed = log.top();
    assert!(closed < px(90.) && floating(&mut stage).top() < closed, "above the chat");
    // Most of it is hidden, and its two lines are whole.
    let shown = floating(&mut stage);
    assert!(shown.size.height < px(70.) && shown.bottom() <= closed, "{shown:?} above {closed:?}");
    let first_line = floating(&mut stage).origin + point(px(20.), px(14.));
    stage.click_at(first_line);
    stage.draw();
    let open = super::log(&mut stage).top();
    assert!(open > closed && open < px(400.));
    assert_eq!(stage.state(|state| state.chat.editing_user), Some(2));
    // It stays open while the reply goes on, and closes when the keyboard goes elsewhere.
    stream(&mut stage, "working on it");
    assert_eq!(super::log(&mut stage).top(), open);
    stage.view.update_in(stage.cx, |view, window, cx| view.focus_editor_of(knox_view::state::Target::Composer, window, cx));
    stage.draw();
    stage.draw();
    assert_eq!(super::log(&mut stage).top(), closed);

    // The user reads something older while the turn ends: it stays where it is.
    wheel(&mut stage, 700.);
    let nodes = stage.nodes();
    let seen = nodes.iter().find(|node| node.value.starts_with("old ") && node.bounds.top() > px(300.)).unwrap_or_else(|| panic!("{nodes:#?}")).clone();
    stage.update(|state| state.chat.is_streaming = false);
    assert_eq!(place(&mut stage, &seen.value).top(), seen.bounds.top());
}
