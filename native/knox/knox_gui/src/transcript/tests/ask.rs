// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The questions of the model.

use indexmap::IndexMap;
use serde_json::json;

use super::*;

fn asking(args: Value) -> Vec<HistoryItem> {
    using(vec![call("ask", "builtin_ask_user", args, ToolStatus::Generated, "")])
}

/// What the call has after the answer.
fn answers(stage: &Stage) -> Option<IndexMap<String, String>> {
    stage.state(|state| state.chat.history.tool("ask")?.answers.clone())
}

fn chosen(stage: &mut Stage) -> Vec<String> {
    let is_answer = |node: &crate::testing::Node| node.is_on == Some(true) && matches!(node.role.as_str(), "RadioButton" | "CheckBox");
    stage.nodes().into_iter().filter(is_answer).map(|node| node.label).collect()
}

/// The questions that show.
fn forms(stage: &mut Stage) -> Vec<String> {
    named(stage, "Form").into_iter().filter(|name| name != "Message composer").collect()
}

const GAME: &str = "How should the game run?";

fn game() -> Value {
    json!({ "questions": [{ "prompt": GAME, "options": ["Terminal game — runs in your terminal", "Desktop window (bevy) — a native app"] }] })
}

#[gpui::test]
fn a_question_is_answered_with_the_mouse(cx: &mut TestAppContext) {
    let mut stage = chat(cx, asking(game()));
    assert_eq!(forms(&mut stage), [GAME]);
    assert!(stage.shows(GAME));
    assert!(stage.find("Submit answers").is_disabled);
    press(&mut stage, "RadioButton", "Desktop window (bevy) — a native app");
    assert_eq!(chosen(&mut stage), ["Desktop window (bevy) — a native app"]);
    press(&mut stage, "RadioButton", "Terminal game — runs in your terminal");
    assert_eq!(chosen(&mut stage), ["Terminal game — runs in your terminal"], "one answer");
    press(&mut stage, "Button", "Submit answers");
    let given = answers(&stage).unwrap();
    assert!(given.values().next().unwrap().starts_with("Terminal game"));
    assert!(forms(&mut stage).is_empty() && stage.shows("Terminal game"));
}

#[gpui::test]
fn a_form_is_answered_with_the_keyboard(cx: &mut TestAppContext) {
    let questions = json!({ "questions": [
        { "id": "store", "prompt": "Where?", "options": ["SQLite", "PostgreSQL"], "allow_freeform": true },
        { "id": "tests", "prompt": "Which tests?", "options": ["Unit", "Integration"], "allow_multiple": true },
        { "id": "name", "prompt": "What name?", "options": [] },
    ] });
    let mut stage = chat(cx, asking(questions));
    assert!(stage.find("Next").is_disabled);
    press(&mut stage, "RadioButton", "SQLite");
    // The numbers choose, Enter goes on.
    stage.press("2");
    assert_eq!(chosen(&mut stage), ["PostgreSQL"]);
    stage.press("enter");
    assert_eq!(forms(&mut stage), ["Which tests?"]);
    stage.press("enter");
    assert_eq!(forms(&mut stage), ["Which tests?"], "there is no answer yet");
    stage.press("1 2");
    assert_eq!(chosen(&mut stage), ["Unit", "Integration"]);
    stage.press("1");
    assert_eq!(chosen(&mut stage), ["Integration"], "a second press takes it back");
    // Back, and the first answer is still there.
    press(&mut stage, "Button", "Previous");
    assert_eq!(chosen(&mut stage), ["PostgreSQL"]);
    stage.press("enter");
    stage.press("enter");
    // The last question has only a field, which has the keyboard.
    assert_eq!(forms(&mut stage), ["What name?"]);
    stage.cx.simulate_input("knox 1");
    stage.press("enter");
    stage.draw();
    let given: Vec<_> = answers(&stage).unwrap().into_iter().collect();
    assert_eq!(given, [("store".into(), "PostgreSQL".into()), ("tests".into(), "Integration".into()), ("name".into(), "knox 1".into())]);
}

#[gpui::test]
fn an_answer_that_is_half_done_stays(cx: &mut TestAppContext) {
    let mut history = asking(game());
    let mut stage = chat(cx, history.clone());
    press(&mut stage, "RadioButton", "Terminal game — runs in your terminal");
    history.extend(long(30));
    show(&mut stage, history.clone());
    assert!(!stage.shows(GAME), "it has scrolled away");
    history.truncate(2);
    show(&mut stage, history);
    assert_eq!(chosen(&mut stage), ["Terminal game — runs in your terminal"]);
}

#[gpui::test]
fn a_question_in_another_form_is_understood(cx: &mut TestAppContext) {
    let options = json!([{ "id": "stub", "label": "Implement a stub" }, { "id": "custom", "label": "Add a syscall" }]);
    let mut stage = chat(cx, asking(json!({ "title": "Which syscall?", "questions": [{ "id": "syscall", "options": options }] })));
    assert!(named(&mut stage, "RadioButton").contains(&"Implement a stub".into()));
    let buttons = named(&mut stage, "Button");
    assert!(buttons.contains(&"Deny".into()) && buttons.contains(&"Submit answers".into()));
    press(&mut stage, "Button", "Deny");
    assert_eq!(stage.state(|state| state.chat.history.tool("ask").map(|call| call.status)), Some(ToolStatus::Canceled));
}

/// The model reads the reply, although it is the answer to no question that the call had.
#[gpui::test]
fn a_question_that_cannot_be_read_takes_a_reply(cx: &mut TestAppContext) {
    let mut stage = chat(cx, asking(json!({})));
    assert!(stage.shows("without a usable form"));
    press(&mut stage, "TextInput", "Another answer");
    stage.cx.simulate_input("use tabs");
    stage.press("enter");
    stage.draw();
    let output = stage.state(|state| state.chat.history.tool("ask").unwrap().output_items.iter().map(|item| item.content.clone()).collect::<String>());
    assert!(output.contains("use tabs"), "{output:?}");
}

#[gpui::test]
fn answers_are_shown(cx: &mut TestAppContext) {
    let mut done = call("ask", "builtin_ask_user", game(), ToolStatus::Done, "");
    let id = knox_view::tools::ask_user::of_call(&done)[0].id.clone();
    done.answers = Some(IndexMap::from([(id, "Red, Blue, Other".into())]));
    let mut stage = chat(cx, using(vec![done.clone()]));
    assert!(stage.shows(GAME) && stage.shows("Red, Blue, Other"));
    (done.answers, done.status) = (None, ToolStatus::Canceled);
    show(&mut stage, using(vec![done]));
    assert!(stage.shows("Declined"));
}
