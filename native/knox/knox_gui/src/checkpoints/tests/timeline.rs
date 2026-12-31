// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use gpui::TestAppContext;
use knox_view::checkpoints::Tab;
use serde_json::json;

use super::{labels, open, show};
use crate::testing::Stage;

fn timeline(cx: &mut TestAppContext) -> Stage {
    let mut stage = open(cx, 3);
    let item = |id: &str, created: &str, kind: &str, branch: Option<&str>| json!({ "id": id, "description": format!("desc {id}"), "created": created, "type": kind, "branchId": branch, "tags": [], "fileChanges": { "added": 1 } });
    let mut newest = item("cp-new-0003", "2026-09-26T10:00:00.000Z", "auto", Some("main"));
    newest["tags"] = json!(["release"]);
    newest["metadata"] = json!({ "messageContent": "fix the bug", "role": "user" });
    let items =
        [item("cp-old-0001", "2026-09-24T10:00:00.000Z", "manual", Some("main")), newest, item("cp-mid-0002", "2026-09-26T08:00:00.000Z", "merge", None)];
    let branch =
        |id: &str, name: &str, is_active: bool| json!({ "id": id, "name": name, "color": "#61afef", "checkpoints": ["cp-old-0001"], "isActive": is_active });
    let branches = [branch("main", "main", true), branch("exp", "experiment", false)];
    stage.host.reply("getCheckpointTimeline", json!({ "success": true, "checkpoints": items, "branches": branches, "activeBranchId": "main" }));
    for name in ["createCheckpointBranch", "switchCheckpointBranch", "deleteCheckpoints"] {
        stage.host.reply(name, json!({ "success": true }));
    }
    show(&mut stage, Tab::Timeline);
    stage.draw();
    stage
}

fn has_button(stage: &mut Stage, part: &str) -> bool {
    labels(stage, "Button").iter().any(|label| label.contains(part))
}

/// K-11.
#[gpui::test]
fn the_timeline_groups_by_day_and_switches_branches(cx: &mut TestAppContext) {
    let mut stage = timeline(cx);
    let cards = labels(&mut stage, "ListItem");
    assert_eq!(cards.iter().map(|card| card.contains("desc cp-new-0003")).collect::<Vec<_>>(), [true, false, false], "{cards:?}");
    assert!(stage.shows("release"));

    if !has_button(&mut stage, "experiment") {
        stage.controller.toggle_timeline_branches();
        stage.draw();
    }
    let experiment = labels(&mut stage, "Button").into_iter().find(|label| label.contains("experiment")).expect("a branch");
    stage.click(&experiment);
    assert_eq!(stage.host.sent("switchCheckpointBranch")[0]["branchId"], "exp");
}

#[gpui::test]
fn an_open_card_compares_branches_and_deletes_after_a_question(cx: &mut TestAppContext) {
    let mut stage = timeline(cx);
    stage.controller.toggle_timeline_item("cp-new-0003");
    stage.draw();
    assert!(stage.shows("fix the bug"));
    stage.click("Compare");
    assert!(stage.state(|state| state.checkpoints.pick.is_some()));

    stage.click("Branch");
    assert!(stage.focused().is_some_and(|node| node.role == "TextInput"));
    stage.cx.simulate_input("hotfix");
    stage.press("enter");
    assert_eq!(stage.host.sent("createCheckpointBranch")[0]["name"], "hotfix");

    stage.click("Delete");
    assert!(stage.host.sent("deleteCheckpoints").is_empty(), "a delete waits for the answer");
    let confirm = stage.nodes().into_iter().rfind(|node| node.role == "Button" && node.label == "Delete").expect("a button").bounds.center();
    stage.click_at(confirm);
    assert_eq!(stage.host.sent("deleteCheckpoints").len(), 1);
}

#[gpui::test]
fn escape_empties_the_search_and_a_slash_opens_it(cx: &mut TestAppContext) {
    let mut stage = timeline(cx);
    stage.press("/");
    stage.cx.simulate_input("nothing-matches");
    stage.settle();
    stage.draw();
    assert!(labels(&mut stage, "ListItem").is_empty());
    stage.press("escape");
    stage.draw();
    assert!(stage.state(|state| state.checkpoints.timeline.query.is_empty()));
    assert_eq!(labels(&mut stage, "ListItem").len(), 3);
}

#[gpui::test]
fn a_recipe_is_saved_from_a_card(cx: &mut TestAppContext) {
    let mut stage = timeline(cx);
    stage.update(|state| state.recipes.settings.enabled = true);
    stage.controller.toggle_timeline_item("cp-new-0003");
    stage.draw();
    if let Some(save) = labels(&mut stage, "Button").into_iter().find(|label| label.contains("ecipe")) {
        stage.click(&save);
        assert_eq!(stage.host.sent("knox/recipeSave")[0]["checkpointId"], "cp-new-0003");
    } else {
        panic!("no button for a recipe");
    }
}
