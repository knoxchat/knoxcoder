// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the pages of the checkpoints show and do. The host's replies are made up.

mod details;
mod diff;
mod graph;
mod list;
mod pages;
mod timeline;

use gpui::TestAppContext;
use knox_view::checkpoints::Tab;
use knox_view::state::Route;
use serde_json::{Value, json};

use crate::testing::Stage;

/// The graph with so many checkpoints in one line, `cp-0` the newest.
fn open(cx: &mut TestAppContext, count: usize) -> Stage {
    let mut stage = Stage::open(cx, Some(Route::CheckpointGraph));
    reply(&stage, count);
    load(&mut stage);
    stage
}

fn reply(stage: &Stage, count: usize) {
    stage.host.reply("getCheckpointGraphShell", json!({ "state": "ready", "checkpointCount": count, "activeWorkspacePath": "/ws/proj" }));
    stage.host.reply("checkpointGraph", graph(count));
    stage.host.reply("checkpointWorkingTree", json!([]));
    stage.host.reply("listCheckpoints", list(count));
    stage.host.reply("getCheckpointTimeline", json!({ "success": true, "checkpoints": [], "branches": [] }));
}

fn load(stage: &mut Stage) {
    stage.controller.run(|this| async move { this.load_checkpoints().await });
    stage.draw();
}

fn show(stage: &mut Stage, tab: Tab) {
    stage.controller.set_checkpoint_tab(tab);
    stage.draw();
}

/// One minute later for each newer checkpoint.
fn time(index: usize) -> String {
    let minute = 1000 - index;
    format!("2026-09-26T{:02}:{:02}:00.000Z", minute / 60, minute % 60)
}

fn description(index: usize) -> String {
    if index == 35 { "needle checkpoint".into() } else { format!("step {index}") }
}

fn graph(count: usize) -> Value {
    let node = |index: usize| {
        let parents = if index + 1 < count { vec![format!("cp-{}", index + 1)] } else { vec![] };
        json!({ "id": format!("cp-{index}"), "shortId": format!("c{index}"), "description": description(index), "created": time(index), "kind": "manual", "parents": parents })
    };
    json!({
        "nodes": (0..count).map(node).collect::<Vec<_>>(), "headCheckpointId": "cp-0",
        "branches": [
            { "id": "main", "name": "main", "headCheckpointId": "cp-0", "isActive": true, "color": "#61afef" },
            { "id": "other", "name": "other", "headCheckpointId": "cp-1", "isActive": false, "color": "#c678dd" },
        ],
    })
}

fn list(count: usize) -> Value {
    let row = |index: usize| json!({ "id": format!("cp-{index}"), "description": description(index), "dateCreated": time(index), "fileStats": { "total": 3, "created": 2, "modified": 1 } });
    let choice = |index: usize| json!({ "id": format!("cp-{index}"), "description": description(index), "dateCreated": time(index) });
    json!({ "checkpoints": (0..count).map(row).collect::<Vec<_>>(), "total": count, "compareCatalog": (0..count).map(choice).collect::<Vec<_>>() })
}

fn file(path: &str, status: &str, old: Value, new: Value) -> Value {
    json!({ "relativePath": path, "status": status, "oldContent": old, "newContent": new })
}

fn diff(files: Vec<Value>) -> Value {
    let side = |id: &str, description: &str| json!({ "id": id, "description": description, "created": time(0) });
    json!({ "success": true, "diff": { "oldCheckpoint": side("cp-1", "before work"), "newCheckpoint": side("cp-0", "after work"), "files": files } })
}

fn preview(extras: &[&str]) -> Value {
    let write = json!({ "relativePath": "a.ts", "action": "overwrite", "additions": 1, "deletions": 1, "hunkCount": 1 });
    let extra = |path: &&str| json!({ "relativePath": path, "action": "delete", "additions": 0, "deletions": 1, "hunkCount": 1 });
    let files: Vec<Value> = std::iter::once(write).chain(extras.iter().map(extra)).collect();
    json!({ "success": true, "preview": { "checkpointId": "cp-0", "description": "head", "modified": 1, "added": 0, "deleted": extras.len(), "writePaths": ["a.ts"], "extraPaths": extras, "skippedFiles": [], "files": files } })
}

/// The labels of everything with this role.
fn labels(stage: &mut Stage, role: &str) -> Vec<String> {
    stage.nodes().into_iter().filter(|node| node.role == role).map(|node| node.label).collect()
}

/// The labels under what has this label, from the top to the bottom: everything whose place is inside.
fn inside(stage: &mut Stage, label: &str) -> Vec<String> {
    let area = stage.find(label).bounds;
    stage.nodes().into_iter().filter(|node| area.contains(&node.bounds.center()) && !node.label.is_empty()).map(|node| node.label).collect()
}
