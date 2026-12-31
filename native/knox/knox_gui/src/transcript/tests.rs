// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

mod ask;
mod find;
mod list;
mod messages;
mod tools;

use gpui::{Bounds, Modifiers, MouseButton, Pixels, Point, ScrollDelta, ScrollEvent, TestAppContext, point, px};
use std::rc::Rc;

use knox_types::ToolStatus;
use knox_view::state::{HistoryItem, ToolCall, ToolOutputItem};
use serde_json::Value;

use crate::testing::{Node, Stage, reply, user};

/// The chat with these messages.
fn chat(cx: &mut TestAppContext, history: Vec<HistoryItem>) -> Stage {
    let mut stage = Stage::open(cx, None);
    show(&mut stage, history);
    stage
}

fn show(stage: &mut Stage, history: Vec<HistoryItem>) {
    stage.update(|state| state.chat.history = history.into());
    // The space above a short chat is known after the first frame.
    stage.draw();
}

/// The last message says this now.
fn stream(stage: &mut Stage, text: &str) {
    stage.update(|state| {
        let last = state.chat.history.len() - 1;
        state.chat.history.get_mut(last).unwrap().content = text.into();
    });
}

fn call(id: &str, name: &str, args: Value, status: ToolStatus, output: &str) -> ToolCall {
    let mut call = ToolCall::new(id, name, args.to_string(), status);
    call.parsed_args = args.as_object().cloned().unwrap_or_default();
    if !output.is_empty() {
        call.output_items = vec![ToolOutputItem { content: output.into(), ..ToolOutputItem::default() }];
    }
    call
}

fn with(id: &str, text: &str, calls: Vec<ToolCall>) -> HistoryItem {
    HistoryItem { tool_calls: calls, ..reply(id, text) }
}

/// A question and a reply with these calls.
fn using(calls: Vec<ToolCall>) -> Vec<HistoryItem> {
    vec![user("u", "go"), with("a", "", calls)]
}

fn lines(name: &str, count: usize) -> String {
    (0..count).map(|index| format!("{name} {index}")).collect::<Vec<_>>().join("\n")
}

/// The same as paragraphs of a reply.
fn paragraphs(name: &str, count: usize) -> String {
    lines(name, count).replace('\n', "\n\n")
}

/// Questions and replies, each of which has a card with a long output.
fn long(count: usize) -> Vec<HistoryItem> {
    let turn = |index: usize| {
        let read = call(&format!("c{index}"), "builtin_run_terminal_command", serde_json::json!({ "command": "cat" }), ToolStatus::Done, &lines("line", 200));
        [user(&format!("u{index}"), &format!("question {index}")), with(&format!("a{index}"), &format!("answer {index}\n\nwith two lines"), vec![read])]
    };
    (0..count).flat_map(turn).collect()
}

/// Where the text that has this in it is drawn.
/// Without the panels above the composer, which list the steps of the turn again.
fn nodes(stage: &mut Stage) -> Vec<Node> {
    stage.nodes().into_iter().take_while(|node| node.label != "Message composer").collect()
}

fn place(stage: &mut Stage, text: &str) -> Bounds<Pixels> {
    let nodes = nodes(stage);
    // A group is named after what is in it.
    let found = nodes.iter().rev().find(|node| node.value.contains(text) || node.label.contains(text));
    found
        .unwrap_or_else(|| panic!("nothing says {text:?}, but {:#?}", nodes.iter().map(|node| (&node.role, &node.label, &node.value)).collect::<Vec<_>>()))
        .bounds
}

fn wheel(stage: &mut Stage, up: f32) {
    let position = point(px(200.), px(400.));
    stage.cx.simulate_event(ScrollEvent { position, delta: ScrollDelta::Pixels(point(px(0.), px(up))), ..ScrollEvent::default() });
    stage.draw();
}

fn log(stage: &mut Stage) -> Bounds<Pixels> {
    stage.nodes().into_iter().find(|node| node.role == "Log").expect("the chat").bounds
}

fn follows(stage: &Stage) -> bool {
    stage.view.read_with(stage.cx, |view, _| view.transcript.list.is_following_tail())
}

fn drag(stage: &mut Stage, from: Point<Pixels>, to: Point<Pixels>) {
    stage.cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    stage.cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
}

fn release(stage: &mut Stage, at: Point<Pixels>) {
    stage.cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    stage.settle();
}

fn copied(stage: &mut Stage) -> String {
    stage.view.update(stage.cx, |view, cx| view.copy_selection(cx));
    stage.cx.read_from_clipboard().and_then(|item| item.text()).unwrap_or_default()
}

/// The labels of the elements with this role.
fn named(stage: &mut Stage, role: &str) -> Vec<String> {
    stage.nodes().into_iter().filter(|node| node.role == role).map(|node| node.label).collect()
}

/// Clicks the first of the elements with this role and name.
fn press(stage: &mut Stage, role: &str, label: &str) {
    stage.draw();
    let nodes = stage.nodes();
    let node = nodes.iter().find(|node| node.role == role && node.label == label);
    let node = node.unwrap_or_else(|| panic!("no {role} {label:?}, but {:?}", nodes.iter().map(|node| (&node.role, &node.label)).collect::<Vec<_>>()));
    let at = node.bounds.center();
    stage.click_at(at);
    stage.draw();
}
