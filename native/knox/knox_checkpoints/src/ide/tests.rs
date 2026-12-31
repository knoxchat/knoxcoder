// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The checkpoint tools of the agent, from the call to the files, and the bisect with a command (`bisect.vitest.ts`).

#[cfg(unix)]
use crate::manager::CheckpointManager;
use crate::testing::Window;
use knox_types::checkpoint::*;
use knox_types::ide::WorkspaceCheckpoints;
use std::fs;
use std::path::Path;
use std::sync::Arc;
#[cfg(unix)]
use std::time::{Duration, Instant};

fn tools(window: &Window) -> Arc<dyn WorkspaceCheckpoints> {
    window.manager.clone()
}

async fn window() -> Window {
    Window::open(&["a", "b"], &[("a/x.ts", "1\n"), ("b/y.ts", "1\n")]).await
}

#[tokio::test]
async fn the_agent_works_with_branches() {
    let window = window().await;
    let tools = tools(&window);
    let branch = |name: &str, checkpoint_id: Option<&str>| CreateBranchRequest {
        name: name.into(),
        checkpoint_id: checkpoint_id.map(String::from),
        ..CreateBranchRequest::default()
    };
    let refused = tools.create_branch(branch(" ", None)).await.unwrap();
    assert_eq!(refused.message.as_deref(), Some("Branch name is required"));
    let refused = tools.create_branch(branch("topic", None)).await.unwrap();
    assert_eq!(refused.message.as_deref(), Some("No checkpoint to branch from. Create a checkpoint first."));

    let first = window.checkpoint("one").await;
    let made = tools.create_branch(branch(" topic ", None)).await.unwrap();
    assert_eq!((made.success, made.name.as_deref(), made.head_checkpoint_id.as_deref()), (true, Some("topic"), Some(first.as_str())));
    assert!(!tools.create_branch(branch("topic", Some(&first))).await.unwrap().success);
    window.write("a/x.ts", "topic\n");
    let topic = window.checkpoint("topic").await;
    assert_eq!(tools.list(Some(1)).await.unwrap()[0].branch.as_deref(), Some("topic"));

    window.write("a/x.ts", "unsaved\n");
    let gone = tools.switch_branch(None, Some("main")).await.unwrap();
    assert_eq!((gone.success, gone.name.as_deref(), gone.stashed, window.read("a/x.ts").as_str()), (true, Some("main"), Some(true), "1\n"));
    assert_eq!(tools.switch_branch(Some("br_x"), None).await.unwrap().message.as_deref(), Some("Checkpoint branch not found"));
    let stashes = tools.stashes().await.unwrap();
    assert_eq!((stashes.len(), Some(&stashes[0].id), stashes[0].file_count), (1, gone.stash_id.as_ref(), 1));

    let away = tools.checkout(&topic).await.unwrap();
    assert_eq!((away.success, away.checkpoint_id, window.read("a/x.ts").as_str()), (true, Some(topic), "topic\n"));
    let popped = tools.pop_stash(None).await.unwrap();
    assert_eq!((popped.success, popped.restored_files.as_slice(), window.read("a/x.ts").as_str()), (true, &["x.ts".to_owned()][..], "unsaved\n"));
    let stash = tools.stash(Some("later")).await.unwrap();
    assert_eq!((stash.success, tools.stashes().await.unwrap()[0].message.as_deref(), window.read("a/x.ts").as_str()), (true, Some("later"), "topic\n"));
    assert!(tools.checkout("cp_none").await.map_or(true, |gone| !gone.success));
}

#[tokio::test]
async fn the_agent_finishes_or_aborts_what_has_conflicts() {
    let window = window().await;
    let tools = tools(&window);
    let first = window.checkpoint("one").await;
    window.write("a/x.ts", "2\n");
    let second = window.checkpoint("two").await;
    window.write("a/x.ts", "3\n");
    window.checkpoint("three").await;

    let stopped = tools.revert(&second).await.unwrap();
    assert_eq!((stopped.success, stopped.merge_in_progress, stopped.conflicts.len()), (false, Some(true), 1));
    assert!(tools.abort_merge().await.unwrap().success);
    assert_eq!(window.read("a/x.ts"), "3\n");
    assert!(tools.abort_merge().await.unwrap().success, "there is nothing left to abort");

    tools.revert(&second).await.unwrap();
    window.write("a/x.ts", "by hand\n");
    let finished = tools.continue_merge().await.unwrap();
    assert!(finished.success && finished.checkpoint_id.is_some(), "{finished:?}");
    assert_eq!(window.read("a/x.ts"), "by hand\n");

    tools.checkout(&first).await.unwrap();
    let picked = tools.cherry_pick(&second).await.unwrap();
    assert_eq!((picked.success, window.read("a/x.ts").as_str()), (true, "2\n"));
}

#[tokio::test]
async fn the_agent_asks_for_the_past_of_a_file() {
    let window = window().await;
    let tools = tools(&window);
    window.checkpoint("one").await;
    window.write("a/x.ts", "1\n2\n");
    let second = window.checkpoint("two").await;
    window.write("b/y.ts", "1\n2\n3\n");
    window.checkpoint("three").await;

    for path in ["x.ts".to_owned(), window.path("a/x.ts")] {
        let history = tools.file_history(&path, true).await.unwrap();
        assert_eq!(history.iter().map(|entry| entry.description.as_str()).collect::<Vec<_>>(), ["one", "two"], "{path}");
        assert!(history.iter().all(|entry| entry.relative_path == "x.ts" && !entry.deleted && entry.hash.is_some()));
    }
    assert!(tools.file_history("../outside.ts", true).await.unwrap().is_empty());
    let blame = tools.blame("x.ts", None).await.unwrap();
    assert_eq!((blame.ranges.len(), blame.ranges[1].checkpoint_id.as_ref()), (2, Some(&second)));
    // A file of the other folder has its history there.
    assert_eq!(tools.file_history(&window.path("b/y.ts"), false).await.unwrap().len(), 2);
    assert_eq!(tools.blame("none.ts", None).await.unwrap().unsupported.as_deref(), Some("missing"));
}

#[tokio::test]
async fn the_agent_takes_checkpoints_out_and_in() {
    let window = window().await;
    let tools = tools(&window);
    window.checkpoint("one").await;
    window.write("a/x.ts", "2\n");
    let second = window.checkpoint("two").await;
    let patch = tools.export_patch(&second).await.unwrap();
    assert_eq!((patch.success, patch.file_count), (true, Some(1)));
    window.write("a/x.ts", "1\n");
    window.checkpoint("one again").await;
    let applied = tools.apply_patch(&patch.patch.unwrap()).await.unwrap();
    assert_eq!((applied.success, window.read("a/x.ts").as_str()), (true, "2\n"));

    let tree = tools.materialize_worktree(&second).await.unwrap();
    assert_eq!(fs::read_to_string(Path::new(&tree.path.unwrap()).join("x.ts")).unwrap(), "2\n");
    let trees = tools.worktrees().await.unwrap();
    assert_eq!((trees.len(), &trees[0].checkpoint_id, trees[0].file_count), (1, &second, 1));
    assert!(tools.remove_worktree(&trees[0].id).await.unwrap().success && tools.worktrees().await.unwrap().is_empty());
}

/// Eight checkpoints in the first folder, of which those from `first_bad` on are bad.
async fn history(window: &Window, first_bad: usize) -> Vec<String> {
    let mut ids = Vec::new();
    for number in 0..8 {
        window.write("a/x.ts", format!("{} {number}\n", if number >= first_bad { "BAD" } else { "ok" }));
        ids.push(window.checkpoint(&format!("n{number}")).await);
    }
    ids
}

#[cfg(unix)]
#[tokio::test]
async fn a_command_finds_the_first_bad_checkpoint() {
    let window = window().await;
    let tools = tools(&window);
    let ids = history(&window, 4).await;
    let started = tools.start_bisect(&ids[7], Some(&ids[0])).await.unwrap();
    assert!(started.success && started.current_id.is_some());
    // What a command prints does not matter, only its exit code.
    let found = tools.run_bisect("echo noise >&2; ! grep -q BAD x.ts").await.unwrap();
    assert_eq!((found.success, found.done, found.first_bad_id.as_ref()), (true, true, Some(&ids[4])));
    assert!(found.steps.is_some_and(|steps| (1..=3).contains(&steps)), "{found:?}");
    assert_eq!(window.read("a/x.ts"), "BAD 7\n");
    assert!(tools.reset_bisect().await.unwrap().success);
    assert!(window.manager.active().unwrap().engine.bisect().is_none());

    // Exit code 125 skips a checkpoint, and then the next one can be the first bad one too.
    tools.start_bisect(&ids[7], Some(&ids[0])).await.unwrap();
    let found = tools.run_bisect("grep -q 4 x.ts && exit 125; ! grep -q BAD x.ts").await.unwrap();
    assert!(found.success && found.done);
    assert!([&ids[4], &ids[5]].contains(&found.first_bad_id.as_ref().unwrap()));
}

#[tokio::test]
async fn the_user_can_mark_checkpoints_too() {
    let window = window().await;
    let tools = tools(&window);
    let ids = history(&window, 2).await;
    let mut state = tools.start_bisect(&ids[7], Some(&ids[0])).await.unwrap();
    while !state.done {
        let at = ids.iter().position(|id| Some(id) == state.current_id.as_ref()).unwrap();
        state = tools.mark_bisect(if at >= 2 { BisectVerdict::Bad } else { BisectVerdict::Good }).await.unwrap();
    }
    assert_eq!(state.first_bad_id.as_ref(), Some(&ids[2]));
}

#[cfg(unix)]
#[tokio::test]
async fn commands_that_cannot_answer_do_not_run() {
    let window = window().await;
    let tools = tools(&window);
    let ids = history(&window, 4).await;
    let message = async |command: &str| tools.run_bisect(command).await.unwrap().message.unwrap();
    assert_eq!(message("true").await, "No bisect in progress");
    tools.start_bisect(&ids[7], Some(&ids[0])).await.unwrap();
    assert_eq!(message("  ").await, "command is required");
    assert_eq!(message("echo refused").await, "Command refused: the policy says no");
    assert!(window.manager.active().unwrap().engine.bisect().unwrap().first_bad_id.is_none());

    // A command that hangs is bad, so the oldest candidate is the first bad one.
    let start = Instant::now();
    let slow = CheckpointManager::run_bisect_within(&window.manager, "sleep 5", Duration::from_millis(100)).await.unwrap();
    assert_eq!((slow.done, slow.first_bad_id.as_ref()), (true, Some(&ids[1])));
    assert!(start.elapsed() < Duration::from_secs(5));
}
