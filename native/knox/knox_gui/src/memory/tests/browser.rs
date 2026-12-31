// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use gpui::{Modifiers, TestAppContext};
use knox_types::protocol::brain::MemoryTier;
use knox_types::protocol::events::UiEvent;
use knox_view::state::memory::{MemoryTab, Selected};
use serde_json::{Value, json};

use super::{choose, click_last, labels, open, show, type_into};
use crate::testing::{Node, SELECT_ALL, Stage};

/// `m1` is the newest.
fn memories(count: i64) -> Value {
    let memory = |id: i64| json!({ "id": id, "title": format!("m{id}"), "content": format!("content {id}"), "category": "fact", "created_at": format!("2026-09-{:02}T{:02}:00:00Z", 28 - id / 24, 23 - id % 24) });
    (1..=count).map(memory).collect()
}

fn list(cx: &mut TestAppContext, memories: Value) -> Stage {
    open(cx, MemoryTab::Memories, [("brain/searchMemories", memories)])
}

fn header(stage: &mut Stage) -> Node {
    stage.nodes().into_iter().find(|node| node.role == "CheckBox" && !node.label.contains('m')).expect("the box above the list")
}

/// M-02: a range with Shift, the box above the list, and Escape.
#[gpui::test]
fn memories_are_selected(cx: &mut TestAppContext) {
    let mut stage = list(cx, memories(3));
    assert_eq!(labels(&mut stage, "ListItem"), ["m1", "m2", "m3"]);
    stage.click("Select");
    stage.host.forget_sent();
    stage.host.send(&UiEvent::MemoryChanged);
    stage.wait(5000);
    assert!(stage.host.sent("brain/searchMemories").is_empty(), "a new list would lose the selection");
    stage.click("m1");
    assert_eq!(stage.state(|state| state.memory.browser.selected()), Selected::Some);
    let third = stage.find("m3").bounds.center();
    stage.cx.simulate_click(third, Modifiers::shift());
    stage.settle();
    assert_eq!(stage.state(|state| state.memory.browser.selection.as_ref().map(|selection| selection.len())), Some(3));
    assert_eq!(header(&mut stage).is_on, Some(true));
    stage.press("escape");
    assert!(stage.state(|state| state.memory.browser.selection.is_none()));
    stage.click("Select");
    stage.press(SELECT_ALL);
    assert_eq!(stage.state(|state| state.memory.browser.selected()), Selected::All);
}

/// M-03: what could not be deleted stays, and the page says so.
#[gpui::test]
fn deleting_asks_and_tells_what_failed(cx: &mut TestAppContext) {
    let mut stage = list(cx, memories(3));
    stage.host.reply("brain/deleteMemories", json!({ "deleted": 1, "failed": 1 }));
    stage.host.reply("brain/pinMemory", json!({ "success": false }));
    stage.click("Select");
    stage.click("m1");
    stage.click("m2");
    click_last(&mut stage, "Delete (2)");
    assert!(stage.shows("2 selected memories"));
    stage.press("escape");
    assert!(stage.state(|state| state.memory.browser.deleting.is_none() && state.memory.browser.selection.is_some()), "Escape closes one thing");
    assert!(stage.host.sent("brain/deleteMemories").is_empty());
    click_last(&mut stage, "Delete (2)");
    stage.host.reply("brain/searchMemories", json!([memories(3)[2]]));
    click_last(&mut stage, "Delete");
    assert_eq!(labels(&mut stage, "ListItem"), ["m3"]);
    assert!(stage.state(|state| state.memory.browser.selection.is_none()));
    assert!(stage.nodes().iter().any(|node| node.role == "Alert" && node.label.contains("1 memories could not be forgotten")));
    stage.controller.run(|this| async move { this.pin_memory(3, true).await });
    stage.settle();
    assert!(stage.state(|state| !state.memory.browser.memories[0].pinned));
    assert!(stage.nodes().iter().any(|node| node.role == "Alert"));
}

/// The buttons of a row are there for the keyboard, and an opened row says all of it.
#[gpui::test]
fn a_row_opens_and_has_actions(cx: &mut TestAppContext) {
    let mut stage = list(cx, memories(2));
    stage.host.reply("brain/pinMemory", json!({ "success": true }));
    stage.tab_to(|node| node.label == "m1");
    stage.press("enter");
    assert!(stage.state(|state| state.memory.browser.expanded == Some(1)));
    assert!(stage.shows("content 1") && !stage.shows("content 2"));
    stage.tab_to(|node| node.role == "Button" && node.label == "Pin");
    stage.press("enter");
    assert_eq!(stage.host.sent("brain/pinMemory"), [json!({ "id": 1 })]);
    assert!(stage.state(|state| state.memory.browser.expanded == Some(1)), "the row does not take the key of its button");
}

#[gpui::test]
fn filters_and_search(cx: &mut TestAppContext) {
    let mut stage = list(cx, memories(3));
    choose(&mut stage, "All Tiers", "Hot");
    assert!(stage.state(|state| state.memory.browser.filter.tier == Some(MemoryTier::Hot)));
    assert!(stage.shows("All Tiers: Hot"));
    assert!(labels(&mut stage, "ListItem").is_empty());
    choose(&mut stage, "All Tiers: Hot", "All Tiers");
    type_into(&mut stage, "Search memories...", "m2");
    // Rows from before are filtered until the core answers.
    assert_eq!(labels(&mut stage, "ListItem"), ["m2"]);
    assert_eq!(stage.focused().expect("the field keeps the keyboard").label, "Search memories...");
    stage.click("Clear search");
    assert_eq!(stage.focused().expect("the field").label, "Search memories...");
    assert_eq!(labels(&mut stage, "ListItem").len(), 3);
}

/// Only the rows in view are drawn, and the list goes on to its end.
#[gpui::test]
fn a_long_list_draws_what_is_in_view(cx: &mut TestAppContext) {
    let mut stage = list(cx, memories(50));
    stage.update(|state| state.memory.browser.memories = serde_json::from_value::<Vec<_>>(memories(600)).expect("memories").into());
    let rows = labels(&mut stage, "ListItem");
    assert!((3..40).contains(&rows.len()), "{}", rows.len());
    assert!(stage.shows("600 memories found"), "{:?}", labels(&mut stage, "Label"));
}

/// T2.
#[gpui::test]
fn a_memory_is_written_and_changed(cx: &mut TestAppContext) {
    let mut stage =
        list(cx, json!([{ "id": 7, "title": "auth cookie", "content": "httpOnly cookie", "category": "fact", "created_at": "2026-09-01T00:00:00Z" }]));
    stage.host.reply("brain/store", json!({ "id": 42 }));
    stage.host.reply("brain/updateMemory", json!({ "success": true }));
    stage.host.reply("brain/mismatchMemory", json!({ "success": true }));
    stage.click("Create");
    assert_eq!(stage.focused().expect("the title").label, "Title");
    assert!(stage.find("Save").is_disabled);
    stage.cx.simulate_input("always use bun");
    type_into(&mut stage, "Content", "always use bun for package installs");
    choose(&mut stage, "Category: Fact", "Preference");
    stage.click("Save");
    assert!(stage.state(|state| state.memory.form.is_none()));
    let stored = stage.host.sent("brain/store").pop().expect("a memory");
    assert_eq!((&stored["title"], &stored["category"]), (&json!("always use bun"), &json!("preference")));

    stage.controller.edit_memory(7);
    stage.draw();
    assert_eq!(stage.focused().expect("the title").value, "auth cookie");
    type_into(&mut stage, "Title", "auth cookie httpOnly");
    stage.click("Save");
    let changed = stage.host.sent("brain/updateMemory").pop().expect("a change");
    assert_eq!((&changed["id"], &changed["title"]), (&json!(7), &json!("auth cookie httpOnly")));
    stage.controller.run(|this| async move { this.mismatch_memory(7).await });
    stage.settle();
    assert_eq!(stage.host.sent("brain/mismatchMemory").len(), 1);

    stage.controller.edit_memory(7);
    stage.draw();
    stage.press("escape");
    assert!(stage.state(|state| state.memory.form.is_none()));
}

/// Remember of the composer opens the same form over the chat.
#[gpui::test]
fn the_chat_remembers_its_draft(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, None);
    stage.controller.store.update(|state| state.setup_complete = true);
    stage.controller.remember("never commit secrets");
    stage.draw();
    let nodes = stage.nodes();
    assert!(nodes.iter().any(|node| node.role.contains("TextInput") && node.label == "Content" && node.value == "never commit secrets"));
    stage.press("escape");
    assert!(stage.state(|state| state.memory.form.is_none()));
}

/// Without a selection Ctrl+A is not for the page.
#[gpui::test]
fn all_is_selected_only_in_the_list(cx: &mut TestAppContext) {
    let mut stage = list(cx, memories(2));
    stage.press(SELECT_ALL);
    assert!(stage.state(|state| state.memory.browser.selection.is_none()));
    stage.click("Select");
    show(&mut stage, MemoryTab::Graph);
    stage.press(SELECT_ALL);
    assert_ne!(stage.state(|state| state.memory.browser.selected()), Selected::All);
}

#[gpui::test]
fn tab_goes_through_memories_that_are_not_drawn(cx: &mut TestAppContext) {
    let mut stage = list(cx, memories(50));
    assert!(!stage.shows("m50"));
    let stops = stage.walk();
    let found: Vec<_> = stops.iter().filter_map(|stop| stop.strip_prefix("ListItem ")).map(str::to_owned).collect();
    assert_eq!(found, (1..=50).map(|id| format!("m{id}")).collect::<Vec<_>>());
}
