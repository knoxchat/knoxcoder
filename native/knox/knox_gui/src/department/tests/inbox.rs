// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use gpui::TestAppContext;
use serde_json::{Value, json};

use super::{actions, board, change, of_role, open, open_with, press};
use crate::testing::Stage;

fn show(stage: &mut Stage) {
    press(stage, "Tab", "Inbox");
}

/// Types into the field with this name.
fn write(stage: &mut Stage, field: &str, text: &str) {
    stage.click(field);
    stage.cx.simulate_input(text);
    stage.settle();
}

fn typed(stage: &mut Stage, field: &str) -> String {
    stage.nodes().into_iter().find(|node| node.role.contains("Input") && node.label == field).expect("the field").value
}

/// ORG-043.
#[gpui::test]
fn an_answer_is_sent_once(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    show(&mut stage);
    assert!(stage.shows("Which flag name?") && stage.shows("--verbose (recommended)"));
    stage.host.forget_sent();
    stage.click("-v");
    assert_eq!(actions(&stage), [json!({ "action": "answerDecision", "id": "DR-1", "optionId": "b", "text": null })]);
    assert!(!stage.host.sent("org/board").is_empty(), "the board loads again");
    assert!(of_role(&mut stage, "Alert").is_empty());
}

/// ORG-043: the page never acts by itself, it says what the core refused (contract I-2).
#[gpui::test]
fn a_refused_answer_stays_in_its_field(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    stage.host.reply("org/action", json!({ "ok": false, "error": "ceo cannot answer DR-1" }));
    show(&mut stage);
    write(&mut stage, "Or write an answer…", "neither");
    stage.press("enter");
    assert_eq!(actions(&stage), [json!({ "action": "answerDecision", "id": "DR-1", "optionId": null, "text": "neither" })]);
    assert!(of_role(&mut stage, "Alert")[0].label.contains("ceo cannot answer DR-1"));
    assert_eq!(typed(&mut stage, "Or write an answer…"), "neither");
    stage.host.reply("org/action", json!({ "ok": true }));
    stage.click("Answer");
    assert_eq!((actions(&stage).len(), typed(&mut stage, "Or write an answer…").as_str()), (2, ""));
    assert!(of_role(&mut stage, "Alert").is_empty());
}

fn review(hash: &str) -> Value {
    let mut board = board();
    board["inbox"] = json!([{ "id": "CR-1", "kind": "review", "title": "Review KX-1", "from": "engineer-1", "blocking": ["KX-1"], "seat": "tech-lead", "changeRequestId": "CR-1", "diffHash": hash }]);
    board
}

/// ORG-145.
#[gpui::test]
fn a_person_in_a_seat_reviews_the_head_that_shows(cx: &mut TestAppContext) {
    let first = "b".repeat(64);
    let mut stage = open_with(cx, review(&first));
    show(&mut stage);
    stage.click("Request changes");
    assert!(actions(&stage).is_empty(), "a reason is needed");
    stage.click("Approve as tech-lead");
    write(&mut stage, "What needs to change", "  null check missing  ");
    stage.click("Request changes");
    let of = |action: &Value| {
        [&action["action"], &action["seat"], &action["changeRequestId"], &action["diffHash"]].map(|value| value.as_str().unwrap_or_default().to_owned())
    };
    let sent = actions(&stage);
    assert_eq!(sent.iter().map(of).collect::<Vec<_>>(), vec![["submitReview", "tech-lead", "CR-1", &first].map(String::from); 2]);
    assert_eq!((&sent[0]["verdict"], &sent[0]["summary"]), (&json!("approve"), &json!(null)));
    assert_eq!((&sent[1]["verdict"], &sent[1]["summary"]), (&json!("request_changes"), &json!("null check missing")));
}

/// Contract I-5: a review is of one head.
#[gpui::test]
fn what_was_typed_about_a_head_is_not_sent_for_the_next_one(cx: &mut TestAppContext) {
    let mut stage = open_with(cx, review(&"b".repeat(64)));
    show(&mut stage);
    write(&mut stage, "What needs to change", "wrong name");
    change(&mut stage, review(&"b".repeat(64)));
    assert_eq!(typed(&mut stage, "What needs to change"), "wrong name", "the same head: the text stays");
    change(&mut stage, review(&"c".repeat(64)));
    assert_eq!(typed(&mut stage, "What needs to change"), "");
}

#[gpui::test]
fn an_empty_inbox_says_so(cx: &mut TestAppContext) {
    let mut none = board();
    none["inbox"] = json!([]);
    let mut stage = open_with(cx, none);
    stage.click("Inbox");
    assert!(stage.shows("Nothing needs you"), "{:?}", stage.nodes().iter().map(|node| node.label.clone()).collect::<Vec<_>>());
}
