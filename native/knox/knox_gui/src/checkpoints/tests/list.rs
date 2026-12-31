// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use gpui::{Modifiers, TestAppContext};
use knox_view::checkpoints::Tab;
use serde_json::json;

use super::{inside, labels, open, preview, show};
use crate::testing::Stage;

fn cards(cx: &mut TestAppContext, count: usize) -> Stage {
    let mut stage = open(cx, count);
    show(&mut stage, Tab::Checkpoints);
    stage
}

/// K-01.
#[gpui::test]
fn an_empty_list_names_the_folder_and_the_command(cx: &mut TestAppContext) {
    let mut stage = cards(cx, 0);
    assert!(stage.shows("proj") && stage.shows("No checkpoints"));
    assert!(labels(&mut stage, "ListItem").is_empty());
}

/// K-04 and K-09.
#[gpui::test]
fn two_cards_are_selected_and_compared_from_old_to_new(cx: &mut TestAppContext) {
    let mut stage = cards(cx, 3);
    assert_eq!(labels(&mut stage, "ListItem"), ["step 0", "step 1", "step 2"]);
    stage.host.reply("computeCheckpointDiff", super::diff(vec![]));
    let place = stage.find("step 0").bounds.origin + gpui::point(gpui::px(200.), gpui::px(14.));
    stage.cx.simulate_click(place, Modifiers::shift());
    stage.settle();
    assert!(stage.state(|state| state.checkpoints.list.is_selecting && state.checkpoints.list.is_selected("cp-0")));
    assert!(stage.find("Compare").is_disabled);
    let ticks: Vec<_> = stage.nodes().into_iter().filter(|node| node.role == "CheckBox").collect();
    assert_eq!(ticks.iter().map(|tick| tick.is_on).collect::<Vec<_>>(), [Some(true), Some(false), Some(false)]);
    stage.click_at(ticks[1].bounds.center());
    stage.click("Compare");
    let sent = stage.host.sent("computeCheckpointDiff").pop().expect("a comparison");
    assert_eq!((&sent["checkpointId"], &sent["compareToCheckpointId"]), (&json!("cp-0"), &json!("cp-1")));
    assert!(stage.state(|state| state.checkpoints.compare.is_some()));
    stage.press("escape");
    assert!(stage.state(|state| state.checkpoints.compare.is_none()));
}

/// K-05: a delete waits for the answer, a click beside the question says no.
#[gpui::test]
fn deleting_asks_first(cx: &mut TestAppContext) {
    let mut stage = cards(cx, 3);
    stage.host.reply("deleteCheckpoints", json!({ "success": true, "results": [{ "checkpointId": "cp-0", "success": true }] }));
    let delete = stage.nodes().into_iter().find(|node| node.role == "Button" && node.label == "Delete").expect("a button").bounds.center();
    stage.click_at(delete);
    assert!(stage.shows("delete 1 checkpoint?"));
    stage.click_at(gpui::point(gpui::px(4.), gpui::px(700.)));
    assert!(!stage.state(|state| state.checkpoints.list.asks_delete));
    stage.click_at(delete);
    stage.press("escape");
    assert!(!stage.state(|state| state.checkpoints.list.asks_delete));
    assert!(stage.host.sent("deleteCheckpoints").is_empty());
    stage.click_at(delete);
    let confirm = stage.nodes().into_iter().rfind(|node| node.role == "Button" && node.label == "Delete").expect("a button").bounds.center();
    stage.click_at(confirm);
    assert_eq!(stage.host.sent("deleteCheckpoints"), [json!({ "checkpointIds": ["cp-0"] })]);
}

/// Restoring shows first what it changes, from the button and from the keyboard.
#[gpui::test]
fn restoring_opens_the_preview(cx: &mut TestAppContext) {
    let mut stage = cards(cx, 3);
    stage.host.reply("previewRestore", preview(&[]));
    stage.click("Restore");
    assert!(stage.shows("a.ts"));
    stage.press("escape");
    assert!(!stage.shows("a.ts"));
    stage.press("down down enter");
    assert_eq!(stage.host.sent("previewRestore").last().map(|sent| sent["checkpointId"].clone()), Some(json!("cp-1")));
    assert!(stage.host.sent("restoreCheckpoint").is_empty() && stage.host.sent("restoreCheckpointFiles").is_empty());
}

#[gpui::test]
fn a_card_shows_its_facts_and_its_id_can_be_copied(cx: &mut TestAppContext) {
    let mut stage = cards(cx, 2);
    let facts = inside(&mut stage, "step 0");
    assert!(facts.iter().any(|fact| fact.contains("2 added, 1 modified, 0 deleted")), "{facts:?}");
    let id = facts.iter().find(|fact| fact.starts_with("cp-0")).expect("the id").clone();
    stage.click(&id);
    assert_eq!(stage.state(|state| state.checkpoints.list.copied.clone()).as_deref(), Some("cp-0"));
    assert!(stage.shows("Copied"));
}

/// `/` goes to the search, which asks the host again.
#[gpui::test]
fn the_search_takes_the_keyboard_and_can_be_emptied(cx: &mut TestAppContext) {
    let mut stage = cards(cx, 3);
    stage.press("/");
    assert!(stage.focused().is_some_and(|node| node.role == "TextInput"));
    stage.cx.simulate_input("needle");
    stage.wait(1000);
    stage.draw();
    assert_eq!(stage.host.sent("listCheckpoints").last().map(|sent| sent["query"].clone()), Some(json!("needle")));
    stage.click("Clear");
    stage.wait(1000);
    assert!(stage.state(|state| state.checkpoints.list.query.is_empty()));
    assert!(stage.focused().is_some_and(|node| node.role == "TextInput" && node.value.is_empty()));
}
