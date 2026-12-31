// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use gpui::{TestAppContext, px, size};
use knox_types::ToolStatus;
use knox_util::clock::now_ms;
use knox_view::state::ToolCall;
use knox_view::state::panels::Review;
use knox_view::task_plan::{LivePlan, Step, StepStatus, TaskPlan};
use knox_view::testing::{calling, item, reply, user};
use serde_json::{Value, json};

use crate::testing::Stage;

macro_rules! parse {
    ($($json:tt)*) => { serde_json::from_value(json!($($json)*)).expect("a fixture") };
}

fn file(name: &str, additions: u32, deletions: u32) -> Value {
    json!({ "uri": format!("file:///tmp/knox-fixture/{name}"), "filepath": name, "status": "modified", "additions": additions, "deletions": deletions })
}

fn count(stage: &mut Stage, label: &str) -> usize {
    stage.nodes().iter().filter(|node| node.label == label).count()
}

#[gpui::test]
fn changed_files_show_their_lines_and_open(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, None);
    stage.update(|state| state.panels.git_files = parse!([file("src/a.rs", 4, 2), file("src/b.rs", 0, 3), file("src/c.rs", 1, 0)]));
    stage.update(|state| state.panels.git_files[0].status = parse!("deleted"));
    let head = stage.find("3 files changed +5 -5");
    assert_eq!(head.role, "Button");
    if !stage.shows("src/a.rs +4 -2") {
        stage.click("3 files changed +5 -5");
    }
    assert!(stage.shows("src/b.rs -3") && stage.shows("src/c.rs +1"), "a count of zero is left out");
    // One of them is on the way of Tab, and the arrows go to the others.
    stage.tab_to(|node| node.label == "src/a.rs +4 -2");
    stage.press("down down");
    assert_eq!(stage.focused().map(|node| node.label), Some("src/c.rs +1".into()));
    stage.press("home enter");
    assert_eq!(stage.host.sent("openGitChange")[0]["uri"], "file:///tmp/knox-fixture/src/a.rs", "it is gone, so its change opens");
    stage.click("3 files changed +5 -5");
    assert!(!stage.shows("src/b.rs -3"));
    stage.update(|state| _ = state.panels.git_files.pop());
    assert!(stage.shows("2 files changed") && !stage.shows("src/b.rs -3"), "new files leave the list closed");
}

fn job(id: &str, title: &str, status: &str) -> Value {
    json!({ "id": id, "kind": "shell", "title": title, "status": status, "startedAt": now_ms() - 5000 })
}

#[gpui::test]
fn jobs_stay_open_or_closed_as_the_user_left_them(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, None);
    stage.update(|state| state.panels.jobs = parse!([job("j1", "npm test", "running")]));
    let toggle =
        |stage: &mut Stage| stage.nodes().into_iter().find(|node| node.role == "Button" && node.label.contains("background job")).expect("the jobs").label;
    let head = toggle(&mut stage);
    let was_open = stage.shows("npm test");
    stage.click(&head);
    assert_eq!(stage.shows("npm test"), !was_open);
    stage.update(|state| state.panels.jobs = parse!([job("j1", "npm test", "running"), job("j2", "cargo test", "running")]));
    assert_eq!(stage.shows("cargo test"), !was_open, "another job changes nothing");
    let head = toggle(&mut stage);
    stage.click(&head);
    assert_eq!(stage.shows("cargo test"), was_open);
}

#[gpui::test]
fn a_job_has_its_command_its_output_and_a_button_to_stop_it(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, None);
    stage.update(|state| {
        let mut running = job("j1", "cargo fmt --check", "running");
        (running["detail"], running["output"]) = ("mod game;".into(), "Checking\nmod game;".into());
        // What the Department's seats do is in the same list.
        let seat = json!({ "id": "s1", "kind": "seat", "title": "Reviewer: DEP-12", "status": "running", "startedAt": now_ms() });
        state.panels.jobs = parse!([running, seat]);
        state.panels.jobs_open = true;
    });
    let row = stage.nodes().into_iter().find(|node| node.role == "ListItem" && node.label == "cargo fmt --check");
    assert!(row.is_some(), "the last line of the output is not in the name");
    assert!(stage.shows("Reviewer: DEP-12") && stage.shows("mod game;"));
    let line = stage.nodes().into_iter().find(|node| node.role == "Button" && node.label.starts_with("cargo fmt --check")).expect("a line");
    stage.click(&line.label);
    assert!(stage.shows("Checking"), "a click shows the output");
    let kill = stage.nodes().into_iter().find(|node| node.role == "Button" && node.label.contains("Kill") && node.label.contains("cargo fmt")).expect("Kill");
    stage.click(&kill.label);
    let sent = stage.host.sent("agent/jobs").into_iter().find(|sent| sent["action"] == "kill").expect("it is stopped");
    assert_eq!(sent["jobId"], "j1");
}

#[gpui::test]
fn a_review_shows_a_diff_and_waits_for_the_answer(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, None);
    let files = json!([{ "fileUri": "file:///tmp/knox-fixture/src/list.rs", "kind": "modify", "added": 2, "removed": 1 }]);
    stage.host.reply("agent/review", json!({ "enabled": true, "files": files, "diff": "@@ -1 +1 @@\n-old\n+new" }));
    stage.update(|state| state.panels.review = Review { enabled: true, files: parse!(files), ..Review::default() });
    let name = |stage: &mut Stage, text: &str| stage.nodes().into_iter().find(|node| node.role == "Button" && node.label.starts_with(text)).expect(text);
    let diff = name(&mut stage, "Diff ").label;
    stage.click(&diff);
    assert!(stage.state(|state| state.panels.review.open.is_some()));
    assert!(stage.shows("+new"));
    stage.update(|state| state.panels.review.busy = true);
    assert!(name(&mut stage, "Apply all").is_disabled && name(&mut stage, "Discard all").is_disabled);
    stage.update(|state| state.panels.review.busy = false);
    stage.host.forget_sent();
    stage.click("Discard all");
    assert_eq!(stage.host.sent("agent/review")[0]["action"], "discard");
}

#[gpui::test]
fn the_worktree_offers_what_can_be_done(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, None);
    stage.update(|state| state.panels.worktree.state = parse!({ "enabled": true, "branch": "knox/agent-1", "path": "/tmp/knox-fixture/wt", "files": [] }));
    assert!(stage.find("Apply").is_disabled, "nothing to bring back");
    stage.host.reply("agent/worktree", json!({ "enabled": false }));
    stage.update(|state| state.panels.worktree.state.files = vec!["a.rs".into()]);
    stage.click("Apply");
    assert_eq!(stage.host.sent("agent/worktree").last().map(|sent| sent["action"].clone()), Some("apply".into()));
    stage.update(|state| state.panels.worktree.error = Some("The branch is gone.".into()));
    assert_eq!(stage.find("The branch is gone.").role, "Alert");
}

#[gpui::test]
fn memories_that_were_used_can_be_judged(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, None);
    stage.update(|state| {
        state.chat.history.set(vec![user("u", "hi"), reply("a", "hello")]);
        state.panels.session.memories_open = true;
        state.memory.mode = "selective".into();
        state.chat.injected_memories = parse!([
            { "kind": "semantic", "id": 1, "title": "Rows have one height", "category": "decision", "score": 0.91, "reason": "Matches", "evidence": ["row"] },
            { "kind": "semantic", "id": 2, "title": "Old layout", "category": "fact", "score": 0.4, "reason": "Weak match" },
        ]);
    });
    assert!(stage.shows("Rows have one height") && !stage.shows("Old layout"), "what matters less is behind a button");
    let more = stage.nodes().into_iter().find(|node| node.role == "Button" && node.label.contains("lower-scoring")).expect("more").label;
    stage.click(&more);
    assert!(stage.shows("Old layout"));
    let of_row = stage.nodes().into_iter().filter(|node| node.role == "Button" && node.label.contains("Rows have one height")).count();
    assert_eq!(of_row, 3, "every button says which memory it is for");
}

#[gpui::test]
fn the_meter_lists_the_steps_of_a_turn(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, None);
    let mut work = calling(&[("t1", "read_file", r#"{"filepath":"src/list.rs"}"#), ("t2", "run_terminal_command", r#"{"command":"cargo test"}"#)]);
    work.tool_calls[0].status = ToolStatus::Done;
    work.tool_calls[1].status = ToolStatus::Calling;
    stage.update(|state| {
        state.chat.history.set(vec![user("u", "go"), work]);
        state.chat.is_streaming = true;
        state.settings.agent_max_steps = 50;
        state.chat.tool_loop_steps = 41;
        state.panels.activity_open = false;
    });
    let head = stage.nodes().into_iter().find(|node| node.role == "Button" && node.label.contains("41/50")).expect("the limit").label;
    let steps = |stage: &mut Stage| stage.nodes().iter().any(|node| node.role == "List" && node.label == "Agent activity");
    assert!(!steps(&mut stage));
    stage.click(&head);
    assert!(steps(&mut stage) && stage.state(|state| state.panels.activity_open));
    let height =
        |stage: &mut Stage| stage.nodes().into_iter().find(|node| node.role == "List" && node.label == "Agent activity").map(|node| node.bounds.size.height);
    let before = height(&mut stage);
    let call = ToolCall::new("t3", "grep_search", r#"{"query":"x"}"#, ToolStatus::Calling);
    stage.update(|state| {
        let mut last = (**state.chat.history.get(1).expect("a message")).clone();
        last.tool_calls.push(call);
        state.chat.history.set(vec![user("u", "go"), last]);
    });
    assert!(height(&mut stage) > before, "a new step is drawn");
}

#[gpui::test]
fn the_editor_stays_in_a_low_view(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, None);
    stage.cx.simulate_resize(size(px(320.), px(420.)));
    stage.update(|state| {
        state.chat.history.set(vec![user("u", "hi"), item("a", knox_types::ChatRole::Assistant, "hello")]);
        state.panels.git_files = parse!((0..40).map(|index| file(&format!("src/{index}.rs"), 1, 1)).collect::<Vec<_>>());
        state.panels.git_open = Some(true);
        state.panels.jobs = parse!((0..20).map(|index| job(&format!("j{index}"), "npm test", "running")).collect::<Vec<_>>());
        state.panels.jobs_open = true;
    });
    let send = stage.nodes().into_iter().find(|node| node.role == "Button" && node.label.starts_with("Send message")).expect("Send");
    assert!(send.bounds.bottom() <= px(420.), "{send:?}");
    assert!(count(&mut stage, "npm test") > 0);
}

#[gpui::test]
fn the_plan_says_how_far_it_is(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, None);
    let step = |id: &str, title: &str, status| Step { id: id.into(), title: title.into(), status, activity: None };
    let steps = vec![step("1", "Measure", StepStatus::Done), step("2", "Draw", StepStatus::InProgress), step("3", "Test", StepStatus::Pending)];
    let plan = TaskPlan { title: "Faster list".into(), steps };
    stage.update(|state| {
        state.panels.plan = Some(LivePlan { plan, is_updating: false, version: "1".into() });
        state.chat.plan_mode = true;
    });
    if !stage.shows("Faster list") {
        let head = stage.nodes().into_iter().find(|node| node.role == "Button" && node.label.starts_with("Task plan")).expect("the plan").label;
        stage.click(&head);
    }
    let shown: Vec<_> = stage.nodes().into_iter().filter(|node| node.role == "ListItem").map(|node| node.label).collect();
    assert_eq!(shown.len(), 3);
    assert!(shown[0].starts_with("1. Measure (") && shown[1].starts_with("2. Draw ("), "each says its state, too: {shown:?}");
    assert!(stage.nodes().iter().any(|node| node.role == "ProgressIndicator"));
    stage.click("Execute plan");
    assert!(!stage.state(|state| state.chat.plan_mode));
}

#[gpui::test]
fn hooks_and_a_shorter_conversation(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, None);
    stage.update(|state| {
        state.panels.hooks.events = vec!["Stop".into()];
        state.panels.hooks.open = true;
        state.chat.compaction = parse!({ "originalMessageCount": 42, "compactedMessageCount": 9, "deduplicated": true, "summarized": true, "summaryText": "The rows are measured once." });
        state.panels.session.compaction_open = true;
    });
    assert!(stage.shows("The rows are measured once."));
    let buttons = |stage: &mut Stage| stage.nodes().into_iter().filter(|node| node.role == "Button").map(|node| node.label).collect::<Vec<_>>();
    let clear = buttons(&mut stage).into_iter().find(|label| label.starts_with("Clear")).expect("a button with a text");
    stage.click(&clear);
    assert_eq!(stage.host.sent("agent/hooks").last().map(|sent| sent["action"].clone()), Some("clear".into()));
    stage.click("Dismiss");
    assert!(stage.state(|state| state.chat.compaction.is_none()) && !stage.shows("The rows are measured once."));
}
