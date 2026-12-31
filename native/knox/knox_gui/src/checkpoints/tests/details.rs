// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use gpui::TestAppContext;
use knox_view::checkpoints::Tab;
use knox_view::checkpoints::details::DetailsTab;
use serde_json::{Value, json};

use super::{labels, open, preview, show};
use crate::testing::Stage;

fn details(id: &str, description: &str, content: &str) -> Value {
    let snapshot =
        json!({ "relativePath": "src/a.ts", "content": content, "encoding": "utf8", "size": content.len(), "lastModified": "2026-09-26T00:00:00.000Z" });
    let context = json!({ "role": "user", "messageContent": "refactor a", "index": 0, "timestamp": "2026-09-26T01:00:00.000Z" });
    json!({ "success": true, "details": { "id": id, "description": description, "created": "2026-09-26T01:00:00.000Z", "workspacePath": "/ws", "conversationContext": context, "fileSnapshots": [snapshot] } })
}

fn opened(cx: &mut TestAppContext) -> Stage {
    let mut stage = open(cx, 2);
    stage.host.reply("getCheckpointDetails", details("cp-0", "{\"step\":2}", "const a = 2;"));
    stage.host.reply("computeCheckpointDiff", json!({ "success": false, "diff": null }));
    stage.host.reply("getPreviousCheckpoint", details("cp-1", "first", "const a = 1;"));
    show(&mut stage, Tab::Checkpoints);
    stage.click("Details");
    stage.draw();
    stage
}

/// K-07 and K-12.
#[gpui::test]
fn the_details_have_the_facts_the_files_and_the_changes(cx: &mut TestAppContext) {
    let mut stage = opened(cx);
    assert_eq!(stage.host.sent("getPreviousCheckpoint").len(), 1);
    assert!(stage.shows("a.ts") && stage.shows("const a = 2;"));
    let tabs: Vec<_> = stage.nodes().into_iter().filter(|node| node.role == "Tab").map(|node| node.label).collect();
    let [basic, files, changes] = &tabs[tabs.len() - 3..] else { panic!("{tabs:?}") };

    stage.click(basic);
    assert!(stage.shows("/ws") && stage.shows("refactor a") && stage.shows("\"step\": 2"));
    stage.click(changes);
    stage.draw();
    assert!(stage.shows("const a = 1;") && stage.shows("const a = 2;"));
    // The arrows go from tab to tab.
    stage.press("left");
    assert_eq!(stage.state(|state| state.checkpoints.details.as_ref().map(|details| details.tab)), Some(DetailsTab::Files));
    stage.click(files);
    stage.press("escape");
    assert!(stage.state(|state| state.checkpoints.details.is_none()));
    assert!(!stage.shows("const a = 2;"));
}

#[gpui::test]
fn the_edge_of_the_file_list_moves_with_mouse_and_keys(cx: &mut TestAppContext) {
    let mut stage = opened(cx);
    stage.cx.simulate_resize(gpui::size(gpui::px(900.), gpui::px(700.)));
    stage.draw();
    let edge = stage.nodes().into_iter().find(|node| node.role == "Splitter").expect("an edge").bounds.center();
    let width = |stage: &Stage| stage.state(|state| state.checkpoints.file_tree.width);
    let before = width(&stage);
    stage.cx.simulate_mouse_down(edge, gpui::MouseButton::Left, gpui::Modifiers::default());
    stage.cx.simulate_mouse_move(edge + gpui::point(gpui::px(40.), gpui::px(0.)), gpui::MouseButton::Left, gpui::Modifiers::default());
    stage.cx.simulate_mouse_up(edge + gpui::point(gpui::px(40.), gpui::px(0.)), gpui::MouseButton::Left, gpui::Modifiers::default());
    stage.settle();
    assert!((width(&stage) - before - 40.).abs() < 6., "{before} {}", width(&stage));
}

/// "Restore preview lists extras unchecked and keeps a failed restore banner", and K-05.
#[gpui::test]
fn the_restore_preview_ticks_no_extra_file_and_says_what_failed(cx: &mut TestAppContext) {
    let mut stage = open(cx, 2);
    stage.host.reply("previewRestore", preview(&["extra.ts"]));
    stage.host.reply("restoreCheckpoint", json!({ "success": false }));
    stage.controller.run(|this| async move { this.open_restore_preview("cp-0", false).await });
    stage.draw();
    let boxes: Vec<_> = stage.nodes().into_iter().filter(|node| node.role == "CheckBox").collect();
    let named = |part: &str| boxes.iter().find(|node| node.label.contains(part)).unwrap_or_else(|| panic!("{part} in {boxes:#?}"));
    assert_eq!(named("a.ts").is_on, Some(true));
    assert_eq!(named("extra.ts").is_on, Some(false));
    assert!(stage.host.sent("restoreCheckpoint").is_empty());
    let all = labels(&mut stage, "Button").into_iter().find(|label| label == "Restore all").expect("a button");
    assert!(!stage.find(&all).is_disabled);
    stage.click(&all);
    stage.draw();
    assert_eq!(stage.host.sent("restoreCheckpoint").len(), 1);
    assert!(!labels(&mut stage, "Alert").is_empty(), "the dialog stays and says that it failed");

    // For a moment the buttons say what became of it.
    stage.wait(2000);
    stage.press("escape");
    stage.host.reply("previewRestore", json!({ "success": false, "message": "Workspace is missing" }));
    stage.controller.run(|this| async move { this.open_restore_preview("cp-1", false).await });
    stage.draw();
    assert_eq!(labels(&mut stage, "Alert"), ["Workspace is missing"]);
}

/// Restoring from the details goes through the preview too.
#[gpui::test]
fn the_details_restore_only_after_the_preview(cx: &mut TestAppContext) {
    let mut stage = opened(cx);
    stage.host.reply("previewRestore", preview(&[]));
    stage.click("Restore This Checkpoint");
    stage.draw();
    assert_eq!(stage.host.sent("previewRestore").len(), 1);
    assert!(stage.host.sent("restoreCheckpoint").is_empty());
    assert!(stage.state(|state| state.checkpoints.restore.is_some()));
    assert!(stage.shows("a.ts"));
    // The preview closes first, then the details.
    stage.press("escape");
    assert!(stage.state(|state| state.checkpoints.restore.is_none() && state.checkpoints.details.is_some()));
    stage.press("escape");
    assert!(stage.state(|state| state.checkpoints.details.is_none()));
}
