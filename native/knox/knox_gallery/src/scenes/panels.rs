// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The panels above the composer.

use knox_types::ToolStatus;
use knox_util::clock::now_ms;
use knox_view::State;
use knox_view::state::ToolCall;
use knox_view::state::chat::{Autonomous, AutonomousStatus};
use knox_view::state::panels::Review;
use knox_view::task_plan::{LivePlan, Step, StepStatus, TaskPlan};
use knox_view::testing::{item, reply, user};
use serde_json::{Value, json};

use super::{Scene, parse};

pub const SCENES: &[Scene] = &[
    Scene { name: "panels", route: None, set: panels, draw: None },
    Scene { name: "panels-work", route: None, set: work, draw: None },
    Scene { name: "panels-memories", route: None, set: memories, draw: None },
    Scene { name: "panels-meter", route: None, set: meter, draw: None },
];

fn chat(state: &mut State) {
    state.models.models = vec![parse!({ "title": "Fixture: Large Model 5", "provider": "knoxchat", "model": "large" })];
    state.chat.history.set(vec![user("u1", "Make the list faster."), reply("a1", "I look at the code first.")]);
}

/// Changed files, a worktree, the review, hooks, compaction.
fn panels(state: &mut State) {
    chat(state);
    let file = |path: &str, additions: u32, deletions: u32| json!({ "uri": format!("file:///tmp/knox-fixture/{path}"), "filepath": path, "status": "modified", "additions": additions, "deletions": deletions });
    state.panels.git_files = parse!([
        file("src/list.rs", 48, 12),
        file("src/view/a_module_with_a_rather_long_name/mod.ts", 3, 0),
        file("settings.json", 1, 1),
        json!({ "uri": "file:///tmp/knox-fixture/logo.wasm", "filepath": "logo.wasm", "status": "added", "isBinary": true }),
    ]);
    state.panels.worktree.state =
        parse!({ "enabled": true, "branch": "knox/agent-1", "path": "/tmp/knox-fixture/.knox/worktrees/agent-1", "files": ["a.rs", "b.rs"] });
    state.panels.review = Review {
        enabled: true,
        files: parse!([
            { "fileUri": "file:///tmp/knox-fixture/src/list.rs", "kind": "modify", "added": 2, "removed": 1 },
            { "fileUri": "file:///tmp/knox-fixture/src/new.rs", "kind": "create", "added": 40, "removed": 0 },
        ]),
        open: Some((
            "file:///tmp/knox-fixture/src/list.rs".into(),
            "@@ -1,3 +1,4 @@\n fn rows() {\n-    all()\n+    let shown = visible();\n+    shown\n }".into(),
        )),
        ..Review::default()
    };
    state.panels.hooks.open = true;
    state.panels.hooks.events = vec!["PreToolUse".into(), "Stop".into()];
    state.panels.hooks.entries = parse!([
        { "at": 1_767_000_000_000_i64, "event": "PreToolUse", "toolName": "run_terminal_command", "command": "check.sh", "outcome": "allow", "durationMs": 12 },
        { "at": 1_767_000_004_000_i64, "event": "Stop", "command": "lint.sh", "outcome": "deny", "durationMs": 340, "detail": "two warnings" },
    ]);
    state.chat.compaction = parse!({
        "originalMessageCount": 42, "compactedMessageCount": 9, "deduplicated": true, "summarized": true, "summarizationMethod": "llm",
        "summaryText": "The user wants a faster list. The rows are measured once now.",
    });
    state.panels.session.compaction_open = true;
}

/// The plan and the jobs.
fn work(state: &mut State) {
    chat(state);
    let step = |id: &str, title: &str, status, activity: Option<&str>| Step { id: id.into(), title: title.into(), status, activity: activity.map(Into::into) };
    let plan = TaskPlan {
        title: "Faster list".into(),
        steps: vec![
            step("1", "Measure how long a frame takes", StepStatus::Done, None),
            step("2", "Ask about the old browsers", StepStatus::Skipped, None),
            step("3", "Draw only the rows that show, and keep what was measured for the others", StepStatus::InProgress, Some("list.rs")),
            step("4", "Test with ten thousand rows", StepStatus::Pending, None),
        ],
    };
    state.panels.plan = Some(LivePlan { plan, is_updating: true, version: "1".into() });
    state.chat.plan_mode = true;
    let now = now_ms();
    state.panels.jobs = parse!([
        { "id": "j1", "kind": "shell", "title": "cargo test --workspace", "detail": "Compiling knox_view", "status": "running", "startedAt": now - 73_000,
          "output": "   Compiling knox_util\n   Compiling knox_types\n   Compiling knox_view" },
        { "id": "s1", "kind": "seat", "title": "Reviewer: DEP-12 Faster list", "detail": "round 2", "status": "running", "startedAt": now - 12_000 },
        { "id": "j2", "kind": "shell", "title": "npm run a-command-with-a-long-name -- --and=many --options=too", "status": "exited", "exitCode": 1, "startedAt": now - 200_000, "endedAt": now - 100_000 },
        { "id": "b1", "kind": "bg", "title": "Update the docs", "status": "exited", "exitCode": 0, "startedAt": now - 300_000, "endedAt": now - 150_000 },
    ]);
    state.panels.session.open_job = Some("j1".into());
}

fn memories(state: &mut State) {
    chat(state);
    state.memory.mode = "selective".into();
    state.panels.session.memories_open = true;
    state.chat.injected_memories = parse!([
        { "kind": "goal", "title": "Make the editor faster than before", "reason": "The goal of this project" },
        { "kind": "semantic", "id": 1, "title": "Rows have one height", "category": "decision", "score": 0.91, "reason": "Matches the words of the question", "evidence": ["list", "row", "height"], "pinned": true },
        { "kind": "semantic", "id": 2, "title": "The user prefers small commits with a sentence that says why", "category": "preference", "score": 0.78, "reason": "Used in the last three sessions" },
        { "kind": "semantic", "id": 3, "title": "Old layout", "category": "fact", "score": 0.4, "reason": "Weak match" },
    ]);
}

/// A turn that runs, in the loop of `/autonomous`.
fn meter(state: &mut State) {
    chat(state);
    let mut work = item("a1", knox_types::ChatRole::Assistant, "");
    let call = |id: &str, name: &str, args: Value, status| ToolCall { parsed_args: parse!(args), ..ToolCall::new(id, name, args.to_string(), status) };
    work.tool_calls = vec![
        call("t1", "read_file", json!({ "filepath": "src/list.rs" }), ToolStatus::Done),
        call("t2", "grep_search", json!({ "query": "fn measure" }), ToolStatus::Done),
        call("t3", "edit_existing_file", json!({ "filepath": "src/list.rs" }), ToolStatus::Canceled),
        call("t4", "run_terminal_command", json!({ "command": "cargo test --package knox_gui list" }), ToolStatus::Calling),
    ];
    state.chat.history.set(vec![user("u1", "Make the list faster."), work]);
    state.chat.is_streaming = true;
    state.chat.tool_loop_steps = 41;
    state.settings.agent_max_steps = 50;
    state.settings.agent_profile = knox_types::AgentProfile::Rust;
    state.panels.activity_open = true;
    state.chat.autonomous =
        Some(Autonomous { iteration: 3, max: Some(10), status: AutonomousStatus::Running, goal: Some("Every list draws in less than a millisecond".into()) });
}
