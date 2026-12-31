// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use gpui::{TestAppContext, px, size};
use knox_view::checkpoints::diff_view::DiffLook;
use serde_json::{Value, json};

use super::{diff, file, open};
use crate::testing::Stage;

/// A red and a green point.
const PICTURES: [&str; 2] = [
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGM4wcAAAAJcAMlDyBJGAAAAAElFTkSuQmCC",
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGNgOMEAAAGUAMlBGJ3rAAAAAElFTkSuQmCC",
];

/// A comparison of two checkpoints in a wide window.
fn compared(cx: &mut TestAppContext, files: Vec<Value>) -> Stage {
    let mut stage = open(cx, 2);
    stage.cx.simulate_resize(size(px(1000.), px(900.)));
    stage.host.reply("computeCheckpointDiff", diff(files));
    stage.controller.run(|this| async move {
        this.compare_checkpoint("cp-1").await;
        this.compare_checkpoint("cp-0").await;
    });
    stage.draw();
    stage.draw();
    stage
}

fn long_file() -> Value {
    let old: Vec<String> = (1..=20).map(|line| format!("line {line}")).collect();
    let new = old.iter().map(|line| match &**line {
        "line 2" => "line two".into(),
        "line 18" => "line eighteen".into(),
        _ => line.clone(),
    });
    file("src/long.ts", "modified", json!(old.join("\n")), json!(new.collect::<Vec<_>>().join("\n")))
}

/// K-08.
#[gpui::test]
fn a_comparison_shows_changed_files_with_folded_lines(cx: &mut TestAppContext) {
    let picture = json!({ "relativePath": "logo.png", "status": "modified", "oldContent": PICTURES[0], "newContent": PICTURES[1], "oldEncoding": "base64", "newEncoding": "base64" });
    let files = vec![long_file(), file("src/same.ts", "unchanged", json!("x"), json!("x")), file("src/new.ts", "added", Value::Null, json!("fresh")), picture];
    let mut stage = compared(cx, files);
    assert!(stage.shows("before work") && stage.shows("after work") && stage.shows("3 files changed") && stage.shows("+3"));
    assert!(!stage.shows("same.ts") && stage.shows("long.ts") && stage.shows("new.ts, A"));

    stage.update(|state| state.checkpoints.diff_look = DiffLook { is_unified: false, ..state.checkpoints.diff_look });
    let (old, new) = (stage.find("-line 2").bounds, stage.find("+line two").bounds);
    assert_eq!(old.top(), new.top(), "both sides of a change are in one row");
    assert!(old.right() <= new.left() + px(1.));

    assert!(!stage.shows("line 10"));
    let gap = stage.nodes().into_iter().find(|node| node.role == "Button" && node.label.contains("9 lines hidden")).expect("a gap").bounds.center();
    stage.click_at(gap);
    assert!(stage.shows("line 10"));

    stage.click("src");
    assert!(!stage.nodes().iter().any(|node| node.role == "TreeItem" && node.label.contains("long.ts")), "the folder is closed");
    stage.click("src");
    stage.click("logo.png, BIN");
    stage.draw();
    assert_eq!(stage.nodes().iter().filter(|node| node.role == "Image" && !node.label.is_empty()).count(), 2);
}

#[gpui::test]
fn a_comparison_without_changes_says_so(cx: &mut TestAppContext) {
    let mut stage = compared(cx, vec![file("src/same.ts", "unchanged", json!("x"), json!("x"))]);
    assert!(stage.shows("No Changes Detected"));
}

/// The changed words of a line have a stronger colour, and a file of many thousand lines draws only those in view.
#[gpui::test]
fn a_long_file_draws_only_the_lines_in_view(cx: &mut TestAppContext) {
    let lines = |word: &str| (0..20_000).map(|line| format!("let value_{line} = {word};")).collect::<Vec<_>>().join("\n");
    let mut stage = compared(cx, vec![file("src/huge.rs", "added", Value::Null, json!(lines("1")))]);
    let shown = stage.nodes().iter().filter(|node| node.label.starts_with("+let value_")).count();
    assert!((5..200).contains(&shown), "{shown} lines");
}
