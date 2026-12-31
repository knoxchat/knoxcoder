// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the page of the Department shows and does (`knoxGuiOrg.test.ts`). The host's replies are made up.

mod detail;
mod inbox;
mod kit;
mod page;
mod settings;

use gpui::{TestAppContext, px, size};
use knox_view::state::Route;
use serde_json::{Value, json};

use crate::testing::{Node, Stage};

fn board() -> Value {
    json!({
        "enabled": true, "ok": true, "preset": "standard",
        "teams": [{ "id": "core", "name": "Core", "lead": "tech-lead" }],
        "cards": [
            { "id": "KX-1", "title": "Add --verbose flag", "state": "in_review", "column": "in_review", "priority": "P1", "risk": "L1", "estimate": 2, "assignee": "engineer-1",
              "team": "core", "epicId": "EP-1", "budget": { "usedTokens": 8_000, "allowanceTokens": 10_000 }, "oracle": "pass", "acMet": 1, "acTotal": 2 },
            { "id": "KX-2", "title": "Docs", "state": "blocked", "column": "triaged", "priority": "P3", "risk": "L0", "acTotal": 1, "flag": "blocked" },
        ],
        "seats": [
            { "id": "head-of-engineering", "role": "head-of-engineering", "tier": "top" },
            { "id": "engineer-1", "role": "engineer", "team": "core", "tier": "mid", "status": "working", "ticketId": "KX-1", "model": "fake-model" },
        ],
        "epics": [{ "id": "EP-1", "title": "Flag", "state": "open", "tickets": 2 }],
        "inbox": [{ "id": "DR-1", "kind": "decision", "title": "Which flag name?", "from": "engineering-manager",
                    "options": [{ "id": "a", "label": "--verbose" }, { "id": "b", "label": "-v" }], "recommendation": "a", "blocking": ["KX-2"] }],
        "seq": 7,
    })
}

fn ticket(id: &str) -> Value {
    json!({
        "kind": "ticket",
        "ticket": { "id": id, "title": "Add --verbose flag", "type": "feature", "state": "landed", "priority": "P1", "risk": "L1", "assignee": "engineer-1", "epicId": "EP-1",
            "description": "First line\nsecond line", "scope": ["src/cli/**"], "blockedBy": ["KX-2"],
            "acceptance": [{ "id": "AC-1", "text": "prints more", "met": true, "evidence": "test cli.test.ts: pass" }, { "id": "AC-2", "text": "is in the help" }] },
        "ceoTransitions": ["cancelled"],
        "timeline": [{ "seq": 1, "actor": "product-manager", "kind": "ticket", "id": id, "op": "put", "reason": "created" }],
        "changeRequest": { "id": "CR-1", "author": "engineer-1", "branch": "knox/kx-1-flag", "state": "landed", "headDiffHash": "a".repeat(64), "oracles": [{ "kind": "build", "passed": true, "command": "npm test" }],
            "patch": "diff --git a/src/cli/main.ts b/src/cli/main.ts\n--- a/src/cli/main.ts\n+++ b/src/cli/main.ts\n@@ -1 +1,2 @@\n const a = 1;\n+const verbose = true;\n" },
        "reviews": [{ "id": "RV-1", "reviewer": "tech-lead", "verdict": "request_changes", "current": false, "findings": [{ "file": "src/cli/main.ts", "line": 2, "severity": "major", "message": "name it verbose" }] }],
        "testReports": [{ "id": "TR-1", "seat": "qa", "current": true, "runs": [{ "command": "npm test", "passed": true }], "newTests": ["src/cli/main.test.ts"] }],
        "ledger": [{ "id": "LG-1", "seat": "engineer-1", "ticketId": id, "model": "m", "tokensIn": 100, "tokensOut": 50, "wallMs": 1000, "steps": 3, "oracle": "pass" }],
    })
}

/// The page with this board, in a wide window.
fn open_with(cx: &mut TestAppContext, board: Value) -> Stage {
    let mut stage = Stage::open(cx, Some(Route::Department));
    stage.host.reply("org/board", board);
    stage.host.reply_with("org/artifact", |_, request| Ok(ticket(request["id"].as_str().unwrap_or_default())));
    stage.host.reply("org/action", json!({ "ok": true }));
    stage.cx.simulate_resize(size(px(1800.), px(900.)));
    load(&mut stage);
    stage
}

fn open(cx: &mut TestAppContext) -> Stage {
    open_with(cx, board())
}

fn load(stage: &mut Stage) {
    stage.controller.run(|this| async move { this.load_org_board().await });
    stage.draw();
}

/// The board as the core has it now.
fn change(stage: &mut Stage, board: Value) {
    stage.host.reply("org/board", board);
    load(stage);
}

fn actions(stage: &Stage) -> Vec<Value> {
    stage.host.sent("org/action").into_iter().map(|mut request| request["action"].take()).collect()
}

fn of_role(stage: &mut Stage, role: &str) -> Vec<Node> {
    stage.nodes().into_iter().filter(|node| node.role == role).collect()
}

/// Clicks a control whose name starts with this. Its name can also stand beside it.
fn press(stage: &mut Stage, role: &str, name: &str) {
    let control = of_role(stage, role).into_iter().find(|node| node.label.starts_with(name)).unwrap_or_else(|| panic!("no {role} {name}"));
    stage.click_at(control.bounds.center());
}

/// The roles that a user can act on. Each of them has a name (K-102).
fn assert_named(stage: &mut Stage, of: &str) {
    const CONTROLS: [&str; 10] =
        ["Button", "Tab", "Link", "TextInput", "MultilineTextInput", "ComboBox", "Switch", "CheckBox", "EditableComboBox", "SearchInput"];
    let nodes = stage.nodes();
    let controls: Vec<_> = nodes.iter().filter(|node| CONTROLS.contains(&node.role.as_str())).collect();
    assert!(!controls.is_empty(), "{of}: no controls in {:?}", nodes.iter().map(|node| &node.role).collect::<Vec<_>>());
    controls.into_iter().for_each(|node| assert!(!node.label.trim().is_empty(), "{of}: {node:?} has no name"));
}
