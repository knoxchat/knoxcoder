// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the pages get (`graphShell.test.ts`, the page half of `checkpointIntegration.test.ts`).

use crate::manager::SessionKind;
use crate::testing::Window;
use knox_types::protocol::host::*;
use knox_util::testing::Patience;
use serde_json::json;
use std::fs;
use std::sync::atomic::Ordering;
use std::time::Duration;

async fn window() -> Window {
    Window::open(&["a"], &[("a/x.ts", "1\n"), ("a/y.ts", "1\n")]).await
}

#[tokio::test]
async fn the_shell_says_what_is_missing() {
    let empty = Window::open(&[], &[]).await;
    assert_eq!(empty.manager.pages().graph_shell().state, "no-workspace");
    let page = empty.manager.pages().list(ListCheckpoints::default()).await;
    assert_eq!((page.total, page.workspace_folders, page.active_workspace_path), (0, Some(Vec::new()), None));
    assert_eq!(empty.manager.pages().timeline(None).await, CheckpointTimeline::default());
    assert_eq!(empty.manager.pages().dashboard(None).await, None);
    assert!(!empty.manager.pages().diff(ComputeCheckpointDiff::default()).await.success);
    let refused = empty.manager.pages().checkout("cp").await;
    assert_eq!((refused.success, refused.message.as_deref()), (false, Some("No workspace folder found")));
    drop(empty);

    let window = Window::closed(&["a", "b"], &[("a/x.ts", "1")]);
    assert_eq!(window.manager.pages().graph_shell().state, "not-initialized");
    window.manager.open().await;
    let shell = window.manager.pages().graph_shell();
    assert_eq!((shell.state.as_str(), shell.checkpoint_count), ("empty", 0));
    let folders = shell.workspace_folders.unwrap();
    assert_eq!(folders.iter().map(|folder| folder.name.as_str()).collect::<Vec<_>>(), ["a", "b"]);
    assert_eq!(shell.active_workspace_path, Some(window.path("a")));
    window.checkpoint("1").await;
    let shell = window.manager.pages().graph_shell();
    assert_eq!((shell.state.as_str(), shell.checkpoint_count), ("ready", 1));
    assert!(window.manager.pages().activate(&window.path("b")).success && !window.manager.pages().activate("/nowhere").success);
}

#[tokio::test]
async fn pages_show_checkpoints_and_what_they_changed() {
    let window = window().await;
    let pages = window.manager.pages();
    let first = pages.create_manual("one").await.unwrap().unwrap();
    window.write("a/x.ts", "2\n");
    let second = window.checkpoint("two").await;

    let page = pages.list(ListCheckpoints { query: Some("x.ts".into()), ..ListCheckpoints::default() }).await;
    assert_eq!(page.checkpoints[0].id, second);
    let details = pages.details(&first).await.details.unwrap();
    assert_eq!((&details.id, details.description.as_str()), (&first, "Manual: one"));
    let texts = |details: &CheckpointContent| details.file_snapshots.iter().map(|file| (file.relative_path.clone(), file.content.clone())).collect::<Vec<_>>();
    let text = |path: &str, text: &str| (path.to_owned(), Some(text.to_owned()));
    assert_eq!(texts(&details), [text("x.ts", "1\n"), text("y.ts", "1\n")]);
    assert_eq!(texts(&pages.details(&second).await.details.unwrap()), [text("x.ts", "2\n")]);
    assert_eq!(details.workspace_path, Some(window.path("a")));
    assert_eq!(pages.previous(&second).await.details.unwrap().id, first);
    assert!(!pages.previous(&first).await.success && !pages.details("cp_none").await.success);
    let sessions = window.manager.workspace_sessions();
    assert_eq!((sessions.len(), sessions[0].kind.as_str()), (1, SessionKind::Manual.as_str()));

    let diff = pages.diff(ComputeCheckpointDiff { checkpoint_id: second.clone(), ..ComputeCheckpointDiff::default() }).await.diff.unwrap();
    assert_eq!((diff.files[0].status.as_str(), diff.files[0].old_content.as_deref()), ("modified", Some("1\n")));
    assert_eq!(pages.working_tree().await, Vec::<String>::new());
    window.write("a/y.ts", "unsaved\n");
    assert_eq!(pages.working_tree().await, ["y.ts"]);
    let against = ComputeCheckpointDiff { checkpoint_id: first.clone(), compare_to_workspace: Some(true), ..ComputeCheckpointDiff::default() };
    assert_eq!(pages.diff(against).await.diff.unwrap().files.len(), 2);

    assert_eq!(pages.graph(CheckpointGraphGet::default()).await.nodes.len(), 2);
    assert_eq!(pages.timeline(Some(1)).await.checkpoints.len(), 1);
    let dashboard = pages.dashboard(None).await.unwrap();
    let recipes = dashboard.recipe_metrics.unwrap();
    assert_eq!((dashboard.summary.total_checkpoints_created, recipes.project_count, recipes.global_count), (2, Some(2), Some(1)));
    assert_eq!(pages.analyze(&second).await.analysis.unwrap().counts.changed, 1);
    assert!(!pages.analyze("cp_none").await.success && pages.suggest_groups(None).await.success);
}

#[tokio::test]
async fn pages_restore_tag_and_delete() {
    let window = window().await;
    let pages = window.manager.pages();
    let first = window.checkpoint("one").await;
    window.write("a/x.ts", "2\n");
    window.write("a/y.ts", "2\n");
    window.write("a/new.ts", "new\n");
    let second = window.checkpoint("two").await;

    assert_eq!(pages.preview_restore(&first).await.preview.unwrap().modified, 2);
    let files = RestoreCheckpointFiles { checkpoint_id: first.clone(), relative_paths: vec!["y.ts".into()] };
    assert_eq!(pages.restore_files(files).await.restored_files, ["y.ts"]);
    let missing = RestoreCheckpointFiles { checkpoint_id: first.clone(), relative_paths: vec!["../none.ts".into()] };
    assert!(!pages.restore_files(missing).await.success);
    let shown = window.host.take_shown();
    assert_eq!(shown, ["✅ 1 file(s) restored from checkpoint.", "⚠️ Selective restore completed with errors. 1 file(s) failed."]);
    assert_eq!((window.read("a/x.ts"), window.read("a/y.ts")), ("2\n".into(), "1\n".into()));

    let keep = RestoreCheckpoint { checkpoint_id: first.clone(), rewind_memory: Some(true), cleanup_extra_files: Some(false) };
    let restored = pages.restore(keep).await;
    assert_eq!((restored.success, restored.memory_rewound), (true, Some(true)));
    assert_eq!((window.read("a/x.ts"), window.read("a/new.ts")), ("1\n".into(), "new\n".into()));
    pages.restore(RestoreCheckpoint { checkpoint_id: first.clone(), ..RestoreCheckpoint::default() }).await;
    assert_eq!(window.read("a/new.ts"), "-");

    let tag = |tag: &str, present| SetCheckpointTag { checkpoint_id: first.clone(), tag: tag.into(), present };
    for (request, message) in [
        (tag(" ", true), Some("Enter a tag name.")),
        (tag(&"é".repeat(81), true), Some("Tag names stay under 80 characters.")),
        (tag(" good ", true), None),
        (tag("bad", false), Some("That tag is not on this checkpoint.")),
    ] {
        let answer = pages.set_tag(request).await;
        assert_eq!((answer.success, answer.message.as_deref()), (message.is_none(), message));
    }
    assert!(pages.pin(PinCheckpoint { checkpoint_id: first.clone(), pinned: true }).await.success);
    let engine = &window.manager.active().unwrap().engine;
    let checkpoint = engine.find(&first).unwrap();
    assert!(checkpoint.is_pinned() && checkpoint.tags.unwrap().contains(&"good".into()));

    let deleted = pages.delete(&[second.clone(), "cp_none".into()]).await;
    let results = deleted.results.unwrap();
    assert_eq!((deleted.success, results[0].success, results[1].success), (false, true, false));
    assert!(engine.find(&second).is_none());
}

#[tokio::test]
async fn pages_work_with_branches() {
    let window = window().await;
    let pages = window.manager.pages();
    let first = window.checkpoint("one").await;
    let main = window.manager.current_branch().unwrap();
    let create = |name: &str| CreateCheckpointBranch { name: name.into(), base_checkpoint_id: first.clone(), description: None };
    let side = pages.create_branch(create("side")).await.branch.unwrap();
    assert!(pages.create_branch(create("side")).await.message.is_some());
    assert!(pages.rename_branch(RenameCheckpointBranch { branch_id: side.id.clone(), name: "topic".into() }).await.success);
    window.write("a/x.ts", "topic\n");
    let topic = window.checkpoint("topic").await;
    let refused = pages.delete_branch(&side.id).await;
    assert_eq!(refused.message.as_deref(), Some("Cannot delete the current branch. The working tree is unchanged."));

    let gone = pages.switch_branch(&main.id).await;
    assert_eq!((gone.success, gone.stashed, window.read("a/x.ts").as_str()), (true, Some(false), "1\n"));
    window.write("a/x.ts", "main\n");
    window.checkpoint("main").await;
    let merge = MergeCheckpointBranches { source_branch_id: side.id.clone(), target_branch_id: main.id.clone() };
    let merged = pages.merge_branches(merge).await;
    assert_eq!((merged.success, merged.merge_in_progress, merged.conflicts.len()), (false, Some(true), 1));
    assert_eq!(merged.message.as_deref(), Some("Merge stopped because the branches disagree."));
    assert!(window.manager.change_active("merge", crate::engine::Engine::abort_merge).await.unwrap().success);

    assert!(!pages.cherry_pick(&topic).await.success);
    assert!(window.manager.change_active("merge", crate::engine::Engine::abort_merge).await.unwrap().success);
    let away = pages.checkout(&first).await;
    assert_eq!((away.success, away.detached, window.read("a/x.ts").as_str()), (true, Some(true), "1\n"));
    let picked = pages.cherry_pick(&topic).await;
    assert_eq!((picked.success, window.read("a/x.ts").as_str()), (true, "topic\n"));
    assert!(pages.revert(&picked.checkpoint_id.unwrap()).await.success);
    assert_eq!(window.read("a/x.ts"), "1\n");
}

#[tokio::test]
async fn answers_of_the_agent_get_checkpoints() {
    let window = window().await;
    let pages = window.manager.pages();
    window.checkpoint("start").await;
    let request = |id: &str| CreateCheckpointForMessage { message_id: id.into(), stable_id: Some(format!("{id}-stable")), ..Default::default() };
    assert_eq!(pages.create_for_message(request("m0")).await, None, "nothing changed");
    window.write("a/x.ts", "2\n");
    let id = pages.create_for_message(request("m1")).await.unwrap();
    let checkpoint = window.manager.active().unwrap().engine.find(&id).unwrap();
    assert!(checkpoint.description.starts_with("Agent response - ") && checkpoint.session_id.unwrap().starts_with("chat_"));
    assert_eq!(pages.checkpoint_for_message("m1"), CreatedCheckpoint { success: true, checkpoint_id: Some(id.clone()) });
    assert_eq!((pages.checkpoint_for_stable_id("m1-stable"), pages.checkpoint_for_stable_id("m2-stable")), (Some(id), None));
    window.write("a/x.ts", "3\n");
    window.host.set("knox.checkpoints.enableAutoCheckpoints", json!(false));
    assert_eq!(pages.create_for_message(request("m2")).await, None);
}

#[tokio::test]
async fn the_settings_page_saves_what_counts_at_once() {
    let window = window().await;
    let pages = window.manager.pages();
    let mut config = pages.config().config.unwrap();
    assert_eq!(config.max_checkpoints, 1000);
    config.max_checkpoints = 12;
    assert_eq!(pages.save_config(&config).await.status, "success");
    assert_eq!((window.manager.shared.settings().max_checkpoints, pages.config().config.unwrap().max_checkpoints), (12, 12));
    window.host.set("knox.checkpoints.auto.minIntervalMs", json!(15_000));
    assert_eq!(window.manager.auto_settings().min_interval_ms, 15_000);
}

#[tokio::test]
async fn patches_and_worktrees_are_written_where_the_user_wants() {
    let window = window().await;
    let pages = window.manager.pages();
    window.checkpoint("one").await;
    window.write("a/x.ts", "2\n");
    let id = window.checkpoint("two").await;
    assert_eq!(pages.export_patch(&id).await, Exported { cancelled: Some(true), ..Exported::default() });
    let file = std::path::PathBuf::from(window.path("two.patch"));
    *window.host.file.lock().unwrap() = Some(file.clone());
    assert_eq!(pages.export_patch(&id).await.path.as_deref(), file.to_str());
    assert!(fs::read_to_string(&file).unwrap().contains("-1\n+2\n"));
    let save = format!("save knox-checkpoint-{}.patch as Unified patch [\"patch\", \"diff\"]", &id[..12]);
    assert_eq!(window.host.take_shown(), [save.clone(), save, format!("Exported patch for {}.", &id[..11])]);
    assert!(!pages.export_patch("cp_none").await.success);
    assert_eq!(window.host.take_shown(), ["Patch failed: Checkpoint cp_none not found"]);

    let tree = pages.materialize_worktree(&id).await;
    assert_eq!(fs::read_to_string(std::path::Path::new(&tree.path.clone().unwrap()).join("x.ts")).unwrap(), "2\n");
    assert_eq!(window.host.take_shown(), [format!("reveal {}", tree.path.unwrap())]);
}

#[tokio::test]
async fn bundles_go_from_one_workspace_to_another() {
    let window = window().await;
    let pages = window.manager.pages();
    assert_eq!(pages.share(ShareCheckpoints::default()).await.cancelled, Some(true), "there is nothing to share");
    let first = window.checkpoint("one").await;
    window.write("a/x.ts", "2\n");
    window.checkpoint("two").await;
    window.host.take_shown();

    let file = std::path::PathBuf::from(window.path("share.knoxcp.json"));
    *window.host.file.lock().unwrap() = Some(file.clone());
    window.host.recipes.lock().unwrap().push(json!({ "id": "r1" }));
    // No recipes, then "Show in Explorer".
    window.host.answers.lock().unwrap().extend([1, 1]);
    let bundle = pages.share(ShareCheckpoints::default()).await.bundle.unwrap();
    assert_eq!((bundle.checkpoint_count, bundle.description.as_str()), (2, "Shared 2 checkpoint(s)!"));
    let patience = Patience::default();
    while !window.host.shown.lock().unwrap().iter().any(|text| text.starts_with("reveal ")) {
        patience.check();
        tokio::task::yield_now().await;
    }
    let shown = window.host.take_shown();
    assert!(shown[0].starts_with("$(export) two: ") && shown[2] == "Describe this share bundle" && shown[3].starts_with("save knox-share-20"), "{shown:?}");
    assert!(shown[4].starts_with("Also share 1 verified recipe(s)?"));
    assert_eq!(shown[6], format!("reveal {}", file.display()));
    // The page lists the bundle also while nobody has answered.
    window.host.leaves_notices.store(true, Ordering::Relaxed);
    window.host.answers.lock().unwrap().push_back(1);
    let again = tokio::time::timeout(Duration::from_secs(5), pages.share(ShareCheckpoints::default())).await;
    assert!(again.expect("an answer").success);
    assert!(!fs::read_to_string(&file).unwrap().contains("\"r1\""));
    let panel = pages.shared_bundles(None).await;
    assert_eq!((panel.success, panel.bundles.len(), panel.audit_records[0].action.as_str()), (true, 2, "share"));
    assert!(pages.reveal_bundle(&bundle.file_path).success && !pages.reveal_bundle("/nowhere.json").success);
    assert_eq!(pages.export(&first).await.path.as_deref(), file.to_str());

    window.write("b/z.ts", "b\n");
    window.set_folders(&["b"]);
    window.manager.folders_changed().await;
    window.host.take_shown();
    let import = || ImportSharedBundle { file_path: file.to_string_lossy().into_owned(), ..ImportSharedBundle::default() };
    let refused = pages.import(import()).await;
    assert_eq!((refused.success, refused.cancelled), (false, Some(true)));
    assert!(window.host.take_shown()[0].starts_with(&format!("This bundle was exported from a different workspace ({}).", window.path("a"))));
    window.host.answers.lock().unwrap().push_back(0);
    assert_eq!(pages.import(import()).await.imported_count, Some(1));
    assert!(window.manager.active().unwrap().engine.find(&first).is_some());
    let missing = ImportSharedBundle { file_path: window.path("none.json"), ..ImportSharedBundle::default() };
    assert_eq!(pages.import(missing).await.cancelled, None);
}
