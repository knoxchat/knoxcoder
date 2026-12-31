// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The panels above the composer.

use knox_types::protocol::core::AgentJobs;
use knox_types::protocol::jobs::JobAction;

use super::*;
use crate::controller::panels::BatchAction;
use crate::panels::PlanPanel;
use crate::persist::keys;
use crate::state::panels::{HooksAction, ReviewAction, WorktreeAction};

#[tokio::test(start_paused = true)]
async fn injected_memories() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    let memory = |id: i64| json!({ "id": id, "kind": "semantic", "title": id.to_string(), "reason": "" });
    view.store.update(|state| state.chat.injected_memories = serde_json::from_value(json!([memory(1), memory(2), memory(3)])).unwrap());
    let shown = || view.chat(|chat| chat.injected_memories.iter().map(|item| (item.id.unwrap(), item.pinned == Some(true))).collect::<Vec<_>>());
    view.pin_injected_memory(1, true).await;
    view.forget_injected_memory(2).await;
    assert_eq!(shown(), [(1, false), (2, false), (3, false)], "without an answer nothing changed");
    for name in ["brain/pinMemory", "brain/unpinMemory", "brain/deleteMemory", "brain/mismatchMemory"] {
        window.reply(name, json!({ "success": true }));
    }
    view.pin_injected_memory(1, true).await;
    view.forget_injected_memory(2).await;
    view.mismatch_injected_memory(3).await;
    assert_eq!(shown(), [(1, true)]);
    view.pin_injected_memory(1, false).await;
    assert_eq!((shown(), view.store.read(|state| state.panels.session.busy_memory)), (vec![(1, false)], None));
}

/// What the user opened belongs to the session, except the list of files that wait for a review.
#[tokio::test(start_paused = true)]
async fn another_session_begins_with_fresh_panels() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    let mut planned = calling(&[("p", "builtin_plan", "{}")]);
    planned.tool_calls[0].output = Some("Task Execution Plan\n1. [ ] Build it (build)".into());
    view.show("s1", "", vec![user("u", "plan it"), planned]);
    let panel = || view.store.read(PlanPanel::new);
    assert_eq!(panel(), None);
    while panel().is_none() {
        wait(100).await;
    }
    view.set_plan_open(false);
    assert!(panel().is_some_and(|panel| !panel.is_open));
    view.set_plan_open(true);
    assert!(panel().is_some_and(|panel| panel.is_open));
    view.dismiss_plan();
    assert_eq!(panel(), None);
    view.set_compaction_open(true);
    view.set_memories_open(true);
    view.toggle_low_scores();
    view.set_review_open(false);
    view.toggle_job_log("a");
    view.toggle_job_log("b");
    let open_job = || view.store.read(|state| state.panels.session.open_job.clone());
    assert_eq!(open_job().as_deref(), Some("b"));
    view.toggle_job_log("b");
    assert_eq!(open_job(), None);
    view.new_session(false, false).await;
    assert_eq!(view.store.read(|state| (state.panels.session.clone(), state.panels.review_open)), (Default::default(), false));
    while view.store.read(|state| state.panels.plan.is_some()) {
        wait(100).await;
    }
}

/// KP
#[tokio::test(start_paused = true)]
async fn a_changed_file_opens_or_shows_its_diff() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    view.open_git_file("file:///w/a.ts", false).await;
    settle().await;
    assert!(window.sent("openGitChange").is_empty(), "the editor opened it");
    view.open_git_file("file:///w/gone.ts", true).await;
    settle().await;
    assert_eq!(window.sent("openGitChange"), [json!({ "uri": "file:///w/gone.ts", "staged": false })]);
}

#[tokio::test(start_paused = true)]
async fn jobs_go_also_when_the_host_does_not_answer() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    let job = |id: &str, status: &str| json!({ "id": id, "kind": "shell", "title": id, "status": status });
    let jobs = json!([job("a", "running"), job("b", "exited"), job("c", "exited")]);
    view.store.update(|state| state.panels.jobs = serde_json::from_value(jobs).unwrap());
    let shown = || view.store.read(|state| state.panels.jobs.iter().map(|job| job.id.clone()).collect::<Vec<_>>());
    view.run_job(JobAction::Dismiss, Some("b")).await;
    assert_eq!(shown(), ["a", "c"]);
    view.run_job(JobAction::Clear, None).await;
    assert_eq!(shown(), ["a"]);
    window.reply("agent/jobs", json!({ "ok": true, "jobs": [] }));
    view.run_job(JobAction::Kill, Some("a")).await;
    assert_eq!(shown(), Vec::<String>::new());
}

/// The user reads it in a notice. 2.x said nothing.
#[tokio::test(start_paused = true)]
async fn a_refused_merge_has_a_reason() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    let ask = || view.ask_jobs(AgentJobs { action: JobAction::Merge, job_id: Some("bg:a".into()), task: None, permission_mode: None });
    let row = json!([{ "id": "bg:a", "kind": "bg", "title": "fix", "status": "exited" }]);
    window.reply("agent/jobs", json!({ "ok": false, "error": "Could not merge", "jobs": row }));
    assert_eq!(ask().await.unwrap().as_deref(), Some("Could not merge"));
    assert_eq!(view.store.read(|state| state.panels.jobs.len()), 1);
    window.reply("agent/jobs", json!({ "ok": true, "jobs": [] }));
    assert_eq!(ask().await.unwrap(), None);
}

#[tokio::test(start_paused = true)]
async fn the_worktree_and_the_review_of_a_session() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    view.show("s1", "", vec![user("u", "go")]);
    window.reply("agent/worktree", json!({ "ok": true, "state": { "enabled": true, "path": "/tmp/tree", "sessionId": "s1" } }));
    view.run_worktree(WorktreeAction::Enter).await;
    assert!(view.store.read(|state| state.panels.worktree.state.enabled && !state.panels.worktree.busy));
    window.reply_with("agent/worktree", |_, _| anyhow::bail!("not a git repository"));
    view.run_worktree(WorktreeAction::Apply).await;
    assert_eq!(view.store.read(|state| state.panels.worktree.error.clone()).as_deref(), Some("not a git repository"));

    let answer =
        json!({ "ok": true, "enabled": true, "files": [{ "fileUri": "file:///w/a.ts", "displayPath": "a.ts" }], "diff": "+x", "before": "", "after": "x" });
    window.reply("agent/review", answer);
    view.run_review(ReviewAction::Enable, None).await;
    let review = || view.store.read(|state| (state.panels.review.enabled, state.panels.review.files.len(), state.panels.review.open.clone()));
    assert_eq!(review(), (true, 1, None));
    let file = "file:///w/a.ts".to_string();
    view.run_review(ReviewAction::Diff, Some(vec![file.clone()])).await;
    view.run_review(ReviewAction::Status, None).await;
    assert_eq!(review(), (true, 1, Some((file.clone(), "+x".into()))), "the open diff stays while its file is there");
    view.close_review_diff();
    assert_eq!(review(), (true, 1, None));
    view.open_review(&file).await;
    settle().await;
    assert_eq!(window.sent("showStagedDiff"), [json!({ "fileUri": file, "before": "", "after": "x" })]);
}

#[tokio::test(start_paused = true)]
async fn edits_that_wait_are_listed_again_after_each_answer() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    let waits = |view: &Controller| view.store.read(|state| (state.panels.pending_files.len(), state.panels.batch_busy));
    window.reply("batch/getPendingFiles", json!([{ "filepath": "file:///w/a.ts", "numDiffs": 2, "selected": true }]));
    view.settle_pending_files(BatchAction::Accept(vec!["file:///w/a.ts".into()])).await;
    assert_eq!(waits(&view), (0, false), "the buttons work again after a failure");
    window.reply("batch/acceptSelected", json!({ "totalFiles": 1, "successFiles": 1, "failedFiles": [] }));
    view.settle_pending_files(BatchAction::Accept(vec!["file:///w/a.ts".into()])).await;
    assert_eq!(waits(&view), (1, false));
}

#[tokio::test(start_paused = true)]
async fn open_panels_are_the_users_choice() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    view.set_jobs_open(false);
    let job = json!({ "id": "j1", "kind": "shell", "title": "a", "status": "running" });
    window.send(&UiEvent::JobUpdate(serde_json::from_value(json!({ "event": "started", "job": job, "jobs": [job] })).unwrap()));
    settle().await;
    assert_eq!(view.store.read(|state| (state.panels.jobs.len(), state.panels.jobs_open)), (1, false), "a new job does not open them");
    view.set_jobs_open(true);
    view.set_activity_open(false);
    assert_eq!(window.stored(Scope::Profile, keys::JOBS_EXPANDED).as_deref(), Some("true"));
    let again = window.chat().await;
    assert_eq!(again.store.read(|state| (state.panels.jobs_open, state.panels.activity_open)), (true, false));
}

/// The log is read when the panel opens, and with every new session.
#[tokio::test(start_paused = true)]
async fn hooks() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    window.forget_sent();
    view.set_hooks_open(true);
    settle().await;
    view.run_hooks(HooksAction::Clear).await;
    let asked: Vec<_> = window.sent("agent/hooks").iter().map(|sent| (sent["action"].clone(), sent["limit"].clone())).collect();
    assert_eq!(asked, [(json!("status"), json!(50)), (json!("clear"), json!(50))]);
}
