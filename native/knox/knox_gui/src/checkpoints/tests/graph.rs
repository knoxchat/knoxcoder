// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use gpui::{Modifiers, MouseButton, TestAppContext, point, px};
use knox_view::checkpoints::Tab;
use knox_view::checkpoints::graph_menu::{MenuAction, Prompt};
use serde_json::json;

use super::{graph, labels, load, open, preview, reply, show};
use crate::testing::Stage;

fn scroll_top(stage: &Stage) -> f32 {
    -f32::from(stage.view.read_with(stage.cx, |view, _| view.checkpoints.graph.scroll.offset().y))
}

/// "checkpoint graph SVG stays mounted across tab switches" and the head of KN-375.
#[gpui::test]
fn the_graph_keeps_its_place_while_another_tab_shows(cx: &mut TestAppContext) {
    let mut stage = open(cx, 40);
    assert_eq!(labels(&mut stage, "Tab").len(), 7);
    assert!(stage.shows("step 0") && stage.shows("main"));
    let row = stage.find("step 3").bounds.center();
    stage.cx.simulate_event(gpui::ScrollEvent { position: row, delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-280.))), ..Default::default() });
    stage.settle();
    let top = scroll_top(&stage);
    assert!(top > 200., "{top}");
    show(&mut stage, Tab::Analysis);
    assert!(!stage.shows("step 12"));
    show(&mut stage, Tab::Graph);
    assert!(stage.shows("step 12") && !stage.shows("step 1,"));
    assert_eq!(scroll_top(&stage), top);
}

/// K-01: without checkpoints the page says why, and what to do.
#[gpui::test]
fn a_graph_that_cannot_show_offers_a_way_out(cx: &mut TestAppContext) {
    let mut stage = open(cx, 1);
    stage.host.reply("getCheckpointGraphShell", json!({ "state": "failed", "checkpointCount": 0 }));
    load(&mut stage);
    assert!(!stage.shows("step 0"));
    let actions = stage.host.sent("runCheckpointGraphAction").len();
    let button = labels(&mut stage, "Button").pop().expect("a button");
    stage.click(&button);
    assert_eq!(stage.host.sent("runCheckpointGraphAction").len(), actions + 1);
}

/// K-17.
#[gpui::test]
fn keys_go_to_the_head_and_a_hit_comes_into_view(cx: &mut TestAppContext) {
    let mut stage = open(cx, 40);
    stage.press("ctrl-f");
    assert!(stage.state(|state| state.checkpoints.graph.find.is_open));
    assert!(!stage.state(|state| state.chat.find.open), "the key is not for the chat's search");
    stage.cx.simulate_input("needle");
    stage.settle();
    stage.draw();
    assert!(stage.shows("needle checkpoint") && scroll_top(&stage) > 0.);
    stage.press("escape");
    assert!(!stage.state(|state| state.checkpoints.graph.find.is_open));
    stage.press("ctrl-h");
    stage.draw();
    assert_eq!((scroll_top(&stage), stage.state(|state| state.checkpoints.graph.open.clone())), (0., None));
}

#[gpui::test]
fn a_row_opens_with_the_mouse_and_the_keyboard(cx: &mut TestAppContext) {
    let mut stage = open(cx, 5);
    let is_open = |stage: &Stage, id: &str| stage.state(|state| state.checkpoints.graph.open.as_deref() == Some(id));
    let place = stage.nodes().into_iter().find(|node| node.role == "Row" && node.label.contains("step 2")).expect("a row").bounds.center();
    stage.click_at(place);
    assert!(is_open(&stage, "cp-2"));
    assert!(labels(&mut stage, "Region").iter().any(|label| label.contains("step 2")));
    stage.press("escape");
    assert!(!is_open(&stage, "cp-2"));
}

/// Every change that 2.x asks about has its question here.
#[gpui::test]
fn the_menu_of_a_row_asks_before_it_changes(cx: &mut TestAppContext) {
    let mut stage = open(cx, 5);
    stage.host.reply("createCheckpointBranch", json!({ "success": true }));
    let row = stage.nodes().into_iter().find(|node| node.role == "Row" && node.label.contains("step 3")).expect("a row").bounds.center();
    let menu = |stage: &mut Stage| {
        stage.cx.simulate_mouse_down(row, MouseButton::Right, Modifiers::default());
        stage.cx.simulate_mouse_up(row, MouseButton::Right, Modifiers::default());
        stage.settle();
        stage.draw();
    };
    menu(&mut stage);
    let items = labels(&mut stage, "MenuItem");
    let window = stage.cx.update(|window, _| window.viewport_size());
    for node in stage.nodes().iter().filter(|node| node.role == "MenuItem") {
        assert!(node.bounds.right() <= window.width && node.bounds.bottom() <= window.height, "{node:?}");
    }
    let named = |part: &str| items.iter().find(|item| item.contains(part)).unwrap_or_else(|| panic!("{part} in {items:?}")).clone();

    stage.click(&named("Create branch"));
    assert!(stage.focused().is_some_and(|node| node.role == "TextInput"));
    stage.cx.simulate_input("feature");
    stage.press("enter");
    assert_eq!(stage.host.sent("createCheckpointBranch")[0]["name"], "feature");
    assert!(stage.state(|state| state.checkpoints.graph.prompt.is_none()));

    menu(&mut stage);
    stage.click(&named("Delete"));
    assert!(stage.host.sent("deleteCheckpoints").is_empty());
    assert!(stage.state(|state| matches!(state.checkpoints.graph.prompt, Some(Prompt::Delete { .. }))));
    stage.press("escape");
    assert!(stage.state(|state| state.checkpoints.graph.prompt.is_none()));
    assert!(stage.host.sent("deleteCheckpoints").is_empty());

    stage.host.reply("previewRestore", preview(&[]));
    menu(&mut stage);
    let restore = items.iter().find(|item| item.starts_with("Restore")).expect("a restore").clone();
    stage.click(&restore);
    assert!(stage.shows("a.ts"));
    assert!(stage.host.sent("restoreCheckpoint").is_empty() && stage.host.sent("restoreCheckpointFiles").is_empty());
}

/// The menu key, or Shift and F10, opens the menu of the open row, and the arrows bring its last choice into view.
#[gpui::test]
fn the_menu_works_without_a_mouse(cx: &mut TestAppContext) {
    let mut stage = open(cx, 5);
    stage.cx.simulate_resize(gpui::size(px(400.), px(320.)));
    let row = stage.nodes().into_iter().find(|node| node.role == "Row" && node.label.contains("step 1")).expect("a row").bounds.center();
    stage.click_at(row);
    stage.press("shift-f10");
    stage.draw();
    let last = |stage: &mut Stage| stage.nodes().into_iter().rfind(|node| node.role == "MenuItem").expect("a menu");
    assert!(last(&mut stage).bounds.bottom() > px(320.), "it is longer than the window");
    stage.press("up");
    stage.draw();
    let delete = last(&mut stage);
    assert!(delete.bounds.bottom() <= px(320.), "{delete:?}");
    stage.press("enter");
    assert!(stage.state(|state| matches!(&state.checkpoints.graph.prompt, Some(Prompt::Delete { id }) if id == "cp-1")));
}

/// "graph merge conflict reloads so Continue/Abort is reachable".
#[gpui::test]
fn a_merge_with_conflicts_can_go_on_or_stop(cx: &mut TestAppContext) {
    let mut stage = open(cx, 2);
    stage.host.reply("mergeCheckpointBranches", json!({ "success": false, "conflicts": [{ "path": "a.ts" }], "mergeInProgress": true }));
    let mut merging = graph(2);
    merging["mergeInProgress"] = json!({ "operation": "merge", "sourceName": "other", "targetName": "feature", "conflictPaths": ["a.ts"] });
    let ask = Prompt::Merge { source: "other".into(), target: "main".into() };
    stage.controller.run(|this| async move { this.run_graph_menu(MenuAction::Ask(ask)).await });
    stage.draw();
    assert!(stage.host.sent("mergeCheckpointBranches").is_empty());
    stage.host.reply("checkpointGraph", merging);
    stage.press("tab");
    let confirm = labels(&mut stage, "Button").pop().expect("a button");
    stage.click(&confirm);
    stage.draw();
    assert_eq!(stage.host.sent("mergeCheckpointBranches").len(), 1);
    stage.controller.close_graph_prompt();
    stage.draw();
    assert!(stage.shows("a.ts"));
    let buttons = labels(&mut stage, "Button");
    assert!(buttons.iter().any(|label| label.contains("Continue")) && buttons.iter().any(|label| label.contains("Abort")), "{buttons:?}");
}

/// KN-377: more checkpoints than fit are drawn only where one looks.
#[gpui::test]
fn only_the_rows_in_view_are_drawn(cx: &mut TestAppContext) {
    let mut stage = open(cx, 1);
    reply(&stage, 900);
    load(&mut stage);
    let rows = labels(&mut stage, "Row").len();
    assert!((20..80).contains(&rows), "{rows} rows");
}
