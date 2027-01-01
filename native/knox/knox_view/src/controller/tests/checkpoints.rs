// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The checkpoint panel against a host that answers (KN-375, suite K).

use anyhow::bail;
use knox_util::js;

use super::*;
use crate::checkpoints::config::{ConfigStatus, Field, Switch};
use crate::checkpoints::details::{CompareTarget, Description, DetailsTab};
use crate::checkpoints::diff::DiffRow;
use crate::checkpoints::diff_view::{DiffLook, DiffPlace};
use crate::checkpoints::graph::BranchFilter;
use crate::checkpoints::graph_menu::{MenuAction, MenuTarget, Prompt};
use crate::checkpoints::graph_view::{Compare, Compared, GraphAction};
use crate::checkpoints::list::{ListRow, ListView, Shell};
use crate::checkpoints::timeline::TimelineRow;
use crate::checkpoints::{Kind, Tab, WORKING_TREE};
use crate::input::keys::{Key, KeyPress};
use crate::state::CheckpointsState;
use crate::text::Text;

/// `cp-0` is the newest and the head. The checkpoints are a minute apart.
fn nodes(count: usize) -> Value {
    let time = |index: usize| js::iso_string(js::parse_date("2026-09-26T10:00:00.000Z").unwrap() - 60_000 * index as i64);
    let parents = |index: usize| if index + 1 < count { vec![format!("cp-{}", index + 1)] } else { Vec::new() };
    let node = |index| json!({ "id": format!("cp-{index}"), "description": format!("step {index}"), "created": time(index), "kind": "manual", "parents": parents(index), "changedPaths": ["src/a.ts"] });
    (0..count).map(node).collect()
}

fn graph(count: usize) -> Value {
    json!({
        "nodes": nodes(count),
        "branches": [
            { "id": "main", "name": "main", "headCheckpointId": "cp-0", "isActive": true },
            { "id": "other", "name": "other", "headCheckpointId": "cp-1" },
        ],
        "headCheckpointId": "cp-0",
    })
}

fn file(path: &str, old: Value, new: Value) -> Value {
    json!({ "relativePath": path, "status": "modified", "oldContent": old, "newContent": new, "isBinary": false, "additions": 1, "deletions": 1 })
}

fn diff(files: Value) -> Value {
    let side = |id: &str, description: &str| json!({ "id": id, "description": description, "created": "2026-09-26T00:00:00.000Z" });
    json!({ "success": true, "diff": { "oldCheckpoint": side("cp-1", "before work"), "newCheckpoint": side("cp-0", "after work"), "files": files } })
}

fn preview(extras: &[&str]) -> Value {
    let write = json!({ "relativePath": "a.ts", "action": "overwrite", "additions": 1, "deletions": 1, "hunkCount": 1 });
    let extra = |path: &&str| json!({ "relativePath": path, "action": "delete", "additions": 0, "deletions": 1, "hunkCount": 1 });
    let files: Vec<Value> = std::iter::once(write).chain(extras.iter().map(extra)).collect();
    let preview = json!({ "checkpointId": "cp-0", "description": "head", "modified": 1, "added": 0, "deleted": extras.len(), "writePaths": ["a.ts"], "extraPaths": extras, "skippedFiles": [], "files": files });
    json!({ "success": true, "preview": preview })
}

fn press(key: Key, meta: bool) -> KeyPress {
    KeyPress { key, shift: false, alt: false, meta }
}

/// A host with `count` checkpoints, and the panel in an editor of its own.
async fn panel(count: usize) -> (Arc<Window>, Arc<Controller>) {
    let window = Window::new("file:///w");
    window.reply("getCheckpointGraphShell", json!({ "state": "ready", "checkpointCount": count, "activeWorkspacePath": "/ws/proj" }));
    window.reply("checkpointGraph", graph(count));
    window.reply("checkpointWorkingTree", json!([]));
    let view = window.open(Some(Route::CheckpointGraph)).await;
    (window, view)
}

impl Controller {
    fn checkpoints<T>(&self, read: impl FnOnce(&CheckpointsState) -> T) -> T {
        self.store.read(|state| read(&state.checkpoints))
    }

    fn rows(&self) -> Vec<String> {
        self.checkpoints(|it| it.graph.graph.nodes().iter().map(|node| node.id.clone()).collect())
    }
}

#[tokio::test(start_paused = true)]
async fn the_graph_loads_with_the_changed_files() {
    let window = Window::new("file:///w");
    let view = window.open(Some(Route::CheckpointGraph)).await;
    assert_eq!(view.checkpoints(|it| it.shell), Shell::Failed);

    window.reply("getCheckpointGraphShell", json!({ "state": "no-workspace", "checkpointCount": 0 }));
    view.load_checkpoints().await;
    assert_eq!(view.checkpoints(|it| it.shell), Shell::NoWorkspace);
    assert!(window.sent("checkpointGraph").is_empty());

    let folders = json!([{ "path": "/ws/proj" }, { "path": "/ws/lib", "name": "lib" }, { "path": "", "name": "none" }]);
    window.reply("getCheckpointGraphShell", json!({ "state": "ready", "checkpointCount": 2, "workspaceFolders": folders, "activeWorkspacePath": "/ws/proj" }));
    window.reply("checkpointGraph", graph(2));
    window.reply("checkpointWorkingTree", json!(["src/a.ts"]));
    view.load_checkpoints().await;
    assert_eq!(view.rows(), [WORKING_TREE, "cp-0", "cp-1"]);
    assert_eq!(window.sent("checkpointGraph"), [json!({ "limit": 100 })]);
    let folders = view.checkpoints(|it| it.folders.iter().map(|folder| folder.name.clone()).collect::<Vec<_>>());
    assert_eq!(folders, ["/ws/proj", "lib"]);

    // The workspace is chosen once.
    window.reply("setActiveCheckpointWorkspace", json!({ "success": true }));
    view.set_checkpoint_folder("/ws/proj").await;
    assert!(window.sent("setActiveCheckpointWorkspace").is_empty());
    view.set_checkpoint_folder("/ws/lib").await;
    assert_eq!(window.sent("setActiveCheckpointWorkspace"), [json!({ "workspacePath": "/ws/lib" })]);

    // The host went away.
    window.reply_with("getCheckpointGraphShell", |_, _| bail!("gone"));
    view.load_checkpoints().await;
    assert!(view.checkpoints(|it| it.shell == Shell::Failed && it.graph.graph.nodes().is_empty()));
}

#[tokio::test(start_paused = true)]
async fn older_checkpoints_load_in_pages() {
    let (window, view) = panel(3).await;
    window.reply_with("checkpointGraph", |_, request| {
        let mut answer = graph(request["limit"].as_u64().unwrap() as usize);
        answer["hasMore"] = json!(true);
        Ok(answer)
    });
    view.load_checkpoints().await;
    assert_eq!(view.rows().len(), 100);
    view.graph_scrolled(0.0, 400.0);
    settle().await;
    assert_eq!(view.rows().len(), 100, "its end is far away");
    view.graph_scrolled(2700.0, 400.0);
    settle().await;
    assert_eq!(view.rows().len(), 200);
    window.reply_with("checkpointGraph", |_, _| bail!("offline"));
    view.load_more_checkpoints().await;
    assert!(view.checkpoints(|it| it.graph.has_load_error && it.graph.graph.nodes().len() == 200));

    // A filter starts with the first page.
    window.forget_sent();
    window.reply("checkpointGraph", graph(1));
    view.filter_graph_branches(BranchFilter::Active).await;
    assert_eq!(window.sent("checkpointGraph"), [json!({ "limit": 100, "activeBranchOnly": true })]);
    assert_eq!(window.sent("saveCheckpointGraphUiState").len(), 1);
    view.filter_graph_branches(BranchFilter::Only(vec!["main".into()])).await;
    assert_eq!(window.sent("checkpointGraph")[1], json!({ "limit": 100, "branchIds": ["main"] }));
}

#[tokio::test(start_paused = true)]
async fn the_editor_lists_the_checkpoints_of_the_chat_next_to_it() {
    let window = Window::new("file:///w");
    *locked(&window.chat_session) = Some("chat-1".into());
    window.reply("getCheckpointGraphShell", json!({ "state": "ready", "checkpointCount": 0 }));
    window.reply("listCheckpoints", json!({ "checkpoints": [], "total": 0 }));
    let view = window.open(Some(Route::CheckpointGraph)).await;
    assert_eq!(view.checkpoints(|it| it.chat_session_id.clone()), "chat-1");
    view.set_checkpoint_tab(Tab::Checkpoints);
    settle().await;
    let last = || window.sent("listCheckpoints").pop().unwrap();
    assert_eq!((&last()["sessionId"], &last()["thisSessionOnly"]), (&json!("chat-1"), &json!(true)));

    let session = view.chat(|chat| chat.session_id.clone());
    window.send(&UiEvent::ActiveSessionChanged { session_id: Some("chat-2".into()) });
    settle().await;
    assert_eq!((view.checkpoints(|it| it.chat_session_id.clone()), &last()["sessionId"]), ("chat-2".into(), &json!("chat-2")));
    assert_eq!(view.chat(|chat| chat.session_id.clone()), session, "the editor does not load the chat's session");
    assert_eq!(view.store.read(|state| state.route), Route::CheckpointGraph);
    assert!(window.sent("history/load").is_empty());

    window.send(&UiEvent::ActiveSessionChanged { session_id: None });
    settle().await;
    assert_eq!(last().get("sessionId"), None, "without a session the host lists all");
}

/// KN-375.
#[tokio::test(start_paused = true)]
async fn restoring_shows_first_what_it_changes() {
    let (window, view) = panel(2).await;
    window.reply("previewRestore", preview(&[]));
    window.reply("computeCheckpointDiff", diff(json!([file("a.ts", json!("const foo = 1"), json!("const bar = 1"))])));
    view.open_restore_preview("cp-0", false).await;
    assert_eq!(window.sent("previewRestore"), [json!({ "checkpointId": "cp-0" })]);
    assert!(view.checkpoints(|it| it.restore.as_ref().unwrap().is_selected("a.ts")));
    assert!(window.sent("restoreCheckpoint").is_empty(), "nothing is restored yet");

    view.toggle_restore_diff().await;
    assert_eq!(window.sent("computeCheckpointDiff"), [json!({ "checkpointId": "cp-0", "compareToWorkspace": true })]);
    view.checkpoints(|it| {
        let dialog = it.restore.as_ref().unwrap();
        let view = dialog.diff.as_ref().unwrap();
        assert!(dialog.shows_diff);
        assert_eq!((view.file().unwrap().path.as_str(), &view.names[1]), ("a.ts", &Text::key("currentWorkspaceOption")));
    });
    view.toggle_restore_diff().await;
    assert!(view.checkpoints(|it| !it.restore.as_ref().unwrap().shows_diff));

    window.reply("previewRestore", json!({ "success": false, "message": "Workspace is missing" }));
    view.open_restore_preview("cp-1", false).await;
    assert_eq!(view.checkpoints(|it| it.restore.clone().unwrap().error), Some(Text::Plain("Workspace is missing".into())));
    view.restore_all_files().await;
    assert!(window.sent("restoreCheckpoint").is_empty(), "there is no preview");
    assert!(view.checkpoint_key_down(press(Key::Escape, false), false));
    assert!(view.checkpoints(|it| it.restore.is_none()));
    window.reply("previewRestore", json!({ "success": false, "message": "  " }));
    view.open_restore_preview("cp-1", false).await;
    assert_eq!(view.checkpoints(|it| it.restore.clone().unwrap().error), Some(Text::key("restorePreviewFailed")));
}

#[tokio::test(start_paused = true)]
async fn extra_files_go_only_when_ticked_and_a_failed_restore_stays() {
    let (window, view) = panel(2).await;
    window.reply("previewRestore", preview(&["extra.ts"]));
    window.reply("restoreCheckpointFiles", json!({ "success": true, "restoredFiles": ["a.ts"], "failedFiles": [] }));
    window.reply("restoreCheckpoint", json!({ "success": false, "message": "disk full" }));
    view.open_restore_preview("cp-0", false).await;
    let ticked = |path: &'static str| view.checkpoints(|it| it.restore.as_ref().unwrap().is_selected(path));
    assert!(ticked("a.ts") && !ticked("extra.ts") && !view.checkpoints(|it| it.restore.as_ref().unwrap().removes_extras));
    view.restore_selected_files().await;
    assert_eq!(window.sent("restoreCheckpointFiles"), [json!({ "checkpointId": "cp-0", "relativePaths": ["a.ts"] })]);
    assert!(view.checkpoints(|it| it.restore.is_none() && it.restoring.as_deref() == Some("cp-0")));
    wait(1600).await;
    assert_eq!(view.checkpoints(|it| it.restoring.clone()), None);

    view.open_restore_preview("cp-0", false).await;
    view.select_restored_file("extra.ts", true);
    view.restore_selected_files().await;
    assert_eq!(window.sent("restoreCheckpointFiles")[1]["relativePaths"], json!(["a.ts", "extra.ts"]));
    wait(1600).await;

    view.open_restore_preview("cp-0", false).await;
    for removes_extras in [false, true] {
        view.set_restore_removes_extras(removes_extras);
        view.restore_all_files().await;
        let sent = window.sent("restoreCheckpoint").pop().unwrap();
        assert_eq!(sent, json!({ "checkpointId": "cp-0", "rewindMemory": false, "cleanupExtraFiles": removes_extras }));
        let dialog = view.checkpoints(|it| it.restore.clone().unwrap());
        assert!(dialog.preview.is_some() && dialog.is_restoring);
        assert_eq!(dialog.error, Some(Text::Plain("disk full".into())));
        view.close_checkpoint_dialog();
        assert!(view.checkpoints(|it| it.restore.is_some()), "a restore keeps its dialog");
        wait(1600).await;
        assert!(!view.checkpoints(|it| it.restore.as_ref().unwrap().is_restoring));
    }
    view.close_checkpoint_dialog();
    assert!(view.checkpoints(|it| it.restore.is_none()));
}

/// K-05: whatever is clicked first, the older checkpoint is on the left.
#[tokio::test(start_paused = true)]
async fn two_selected_checkpoints_compare_from_old_to_new() {
    let (window, view) = panel(3).await;
    window.reply("computeCheckpointDiff", diff(json!([file("a.ts", json!("1"), json!("2"))])));
    view.set_checkpoint_tab(Tab::Checkpoints);
    settle().await;
    view.click_checkpoint("cp-0", true);
    assert!(view.checkpoints(|it| it.list.is_selecting && it.list.is_selected("cp-0")));
    view.compare_selected_checkpoints().await;
    assert!(window.sent("computeCheckpointDiff").is_empty(), "there is one");
    view.click_checkpoint("cp-1", false);
    view.compare_selected_checkpoints().await;
    assert_eq!(window.sent("computeCheckpointDiff"), [json!({ "checkpointId": "cp-0", "compareToCheckpointId": "cp-1" })]);
    let dialog = view.checkpoints(|it| it.compare.clone().unwrap());
    assert_eq!((dialog.names, dialog.is_loading, dialog.error_key), (["step 1".into(), "step 0".into()], false, None));
    assert_eq!(dialog.diff.unwrap().names, [Text::Plain("before work".into()), Text::Plain("after work".into())]);
    assert!(view.checkpoint_key_down(press(Key::Escape, false), false));

    // The first one is picked, and the second compared with it.
    window.reply("computeCheckpointDiff", json!({ "success": false }));
    view.compare_checkpoint("cp-2").await;
    view.compare_checkpoint("cp-2").await;
    assert_eq!(view.checkpoints(|it| (it.pick.clone(), it.compare.is_some())), (Some("cp-2".into()), false));
    view.compare_checkpoint("cp-0").await;
    let dialog = view.checkpoints(|it| it.compare.clone().unwrap());
    assert_eq!((dialog.error_key, view.checkpoints(|it| it.pick.clone())), (Some("failedToCompareCheckpoints"), None));
}

/// K-07, K-12.
#[tokio::test(start_paused = true)]
async fn the_details_compare_with_the_checkpoint_before() {
    let (window, view) = panel(2).await;
    let snapshot = |content: &str| json!([{ "relativePath": "src/a.ts", "content": content, "encoding": "utf8", "size": content.len(), "lastModified": "2026-09-26T00:00:00.000Z" }]);
    let details = json!({ "id": "cp-0", "description": "{\"step\":2}", "created": "2026-09-26T01:00:00.000Z", "workspacePath": "/ws", "fileSnapshots": snapshot("const a = 2;") });
    window.reply("getCheckpointDetails", json!({ "success": true, "details": details }));
    window.reply("computeCheckpointDiff", json!({ "success": false, "diff": null }));
    let previous = json!({ "id": "cp-1", "description": "first", "created": "2026-09-26T00:00:00.000Z", "fileSnapshots": snapshot("const a = 1;") });
    window.reply("getPreviousCheckpoint", json!({ "success": true, "details": previous }));
    view.open_checkpoint_details("cp-0").await;
    let dialog = view.checkpoints(|it| it.details.clone().unwrap());
    assert_eq!((dialog.tab, &*dialog.file().unwrap().text), (DetailsTab::Files, "const a = 2;"));
    assert!(matches!(&dialog.details.as_ref().unwrap().description, Description::Json(text) if text.contains("\"step\": 2")));
    assert_eq!(window.sent("getPreviousCheckpoint"), [json!({ "checkpointId": "cp-0" })]);
    let diff_view = dialog.diff.unwrap();
    assert!(!dialog.is_diff_loading && diff_view.shown().unwrap().lines.is_some());

    view.copy_details_file();
    assert_eq!((locked(&window.copied).clone(), view.checkpoints(|it| it.details.clone().unwrap().is_copied)), (vec!["const a = 2;".into()], true));
    wait(3100).await;
    assert!(!view.checkpoints(|it| it.details.clone().unwrap().is_copied));

    // The workspace has no checkpoint before it that could stand in.
    view.compare_details(CompareTarget::Workspace).await;
    assert_eq!(window.sent("computeCheckpointDiff")[1], json!({ "checkpointId": "cp-0", "compareToWorkspace": true }));
    assert!(view.checkpoints(|it| it.details.clone().unwrap().diff.is_none()));
    assert_eq!(window.sent("getPreviousCheckpoint").len(), 1);

    window.reply("restoreCheckpointFiles", json!({ "success": true }));
    view.restore_details_file().await;
    view.restore_details_file().await;
    assert_eq!(window.sent("restoreCheckpointFiles"), [json!({ "checkpointId": "cp-0", "relativePaths": ["src/a.ts"] })]);

    view.toggle_checkpoint_file_tree();
    assert_eq!(window.stored(Scope::Profile, "knox.gui.checkpointFileTreeExpanded").as_deref(), Some("false"));
    assert!(view.checkpoint_key_down(press(Key::Escape, false), false));
    assert!(view.checkpoints(|it| it.details.is_none()));

    window.reply("getCheckpointDetails", json!({ "success": false }));
    view.open_checkpoint_details("cp-1").await;
    assert!(view.checkpoints(|it| it.details.is_none() && !it.file_tree.is_open));
}

/// K-08: the lines of a file are compared when it is selected.
#[tokio::test(start_paused = true)]
async fn a_diff_shows_one_file_at_a_time() {
    let (window, view) = panel(2).await;
    let old: Vec<String> = (1..=20).map(|line| format!("line {line}")).collect();
    let new: Vec<String> = old.iter().map(|line| if line == "line 2" { "line two".into() } else { line.clone() }).collect();
    let files = json!([file("src/long.ts", json!(old.join("\n")), json!(new.join("\n"))), file("src/z.ts", json!("a"), json!("b"))]);
    window.reply("computeCheckpointDiff", diff(files));
    view.compare_checkpoint("cp-1").await;
    view.compare_checkpoint("cp-0").await;
    let rows = || view.checkpoints(|it| it.compare.as_ref().unwrap().diff.as_ref().unwrap().shown().unwrap().rows.clone());
    let gap = rows().iter().find_map(|row| if let DiffRow::Gap { start, .. } = row { Some(*start) } else { None }).unwrap();
    let folded = rows().len();
    view.open_diff_gap(DiffPlace::Compare, gap);
    assert!(rows().len() > folded);
    let split = rows().len();
    view.set_diff_look(DiffLook { is_unified: true, ..DiffLook::default() });
    assert_eq!(rows().len(), split + 1, "the changed line takes two rows");

    view.select_diff_file(DiffPlace::Compare, 1).await;
    let shown = view.checkpoints(|it| it.compare.as_ref().unwrap().diff.as_ref().unwrap().file().unwrap().path.clone());
    assert_eq!((shown.as_str(), rows().len()), ("src/z.ts", 3));
    view.select_diff_file(DiffPlace::Restore, 1).await;
    view.select_diff_file(DiffPlace::Compare, 9).await;
}

/// K-17.
#[tokio::test(start_paused = true)]
async fn the_graph_asks_before_it_changes_something() {
    let (window, view) = panel(3).await;
    window.reply("createCheckpointBranch", json!({ "success": true }));
    window.reply("deleteCheckpoints", json!({ "results": [] }));
    window.reply("setCheckpointTag", json!({ "success": false, "message": " The tag exists. " }));
    view.open_graph_menu(10.0, 10.0, MenuTarget::Row("cp-1".into()));
    view.run_graph_menu(MenuAction::Ask(Prompt::CreateBranch { base: "cp-1".into() })).await;
    assert!(view.checkpoints(|it| it.graph.menu.is_none() && it.graph.prompt.is_some()));
    view.set_prompt_value("  ");
    view.confirm_graph_prompt().await;
    assert!(view.checkpoints(|it| it.graph.prompt.is_none()) && window.sent("createCheckpointBranch").is_empty(), "it needs a name");
    view.run_graph_menu(MenuAction::Ask(Prompt::CreateBranch { base: "cp-1".into() })).await;
    view.set_prompt_value(" feature ");
    view.confirm_graph_prompt().await;
    assert_eq!(window.sent("createCheckpointBranch"), [json!({ "name": "feature", "baseCheckpointId": "cp-1" })]);

    view.click_graph_row("cp-1", false);
    view.run_graph_menu(MenuAction::Ask(Prompt::Delete { id: "cp-1".into() })).await;
    assert!(window.sent("deleteCheckpoints").is_empty());
    view.confirm_graph_prompt().await;
    assert_eq!(window.sent("deleteCheckpoints"), [json!({ "checkpointIds": ["cp-1"] })]);
    assert_eq!(view.checkpoints(|it| it.graph.open.clone()), None);

    view.run_graph_menu(MenuAction::Ask(Prompt::AddTag { id: "cp-0".into() })).await;
    view.set_prompt_value("v1");
    view.confirm_graph_prompt().await;
    assert_eq!(window.sent("setCheckpointTag"), [json!({ "checkpointId": "cp-0", "tag": "v1", "present": true })]);
    assert_eq!(
        view.checkpoints(|it| it.graph.prompt.clone()),
        Some(Prompt::Notice { title: "checkpointGraph.addTagTitle", lines: vec!["The tag exists.".into()] })
    );
    view.confirm_graph_prompt().await;

    view.run_graph_menu(MenuAction::Ask(Prompt::RenameBranch { id: "main".into(), name: "main".into() })).await;
    assert_eq!(view.checkpoints(|it| it.graph.prompt_value.clone()), "main");
}

#[tokio::test(start_paused = true)]
async fn a_merge_with_conflicts_can_be_continued() {
    let (window, view) = panel(2).await;
    window.reply("mergeCheckpointBranches", json!({ "success": false, "conflicts": [{ "path": "a.ts" }], "mergeInProgress": true }));
    let mut merging = graph(2);
    merging["mergeInProgress"] = json!({ "operation": "merge", "sourceName": "other", "targetName": "feature", "conflictPaths": ["a.ts"] });
    window.reply("checkpointGraph", merging);
    view.run_graph_menu(MenuAction::Ask(Prompt::Merge { source: "other".into(), target: "main".into() })).await;
    view.confirm_graph_prompt().await;
    assert_eq!(window.sent("mergeCheckpointBranches"), [json!({ "sourceBranchId": "other", "targetBranchId": "main" })]);
    assert_eq!(view.checkpoints(|it| it.graph.prompt.clone()), Some(Prompt::Notice { title: "checkpointGraph.conflictsTitle", lines: vec!["a.ts".into()] }));
    assert_eq!(view.checkpoints(|it| it.graph.progress.merge.clone()).unwrap().conflicts, ["a.ts"]);

    window.reply("runCheckpointGraphAction", json!(true));
    window.reply("checkpointGraph", graph(2));
    view.run_graph_action(GraphAction::MergeAbort).await;
    assert_eq!(window.sent("runCheckpointGraphAction"), [json!({ "action": "mergeAbort" })]);
    assert!(view.checkpoints(|it| !it.graph.is_busy && it.graph.progress.merge.is_none()));
}

#[tokio::test(start_paused = true)]
async fn an_open_checkpoint_compares_with_another_or_the_workspace() {
    let (window, view) = panel(3).await;
    window.reply("computeCheckpointDiff", diff(json!([file("x.ts", json!("1"), json!("2")), file("y.ts", json!("1"), json!("2"))])));
    view.click_graph_row("cp-0", false);
    view.click_graph_row("cp-2", true);
    settle().await;
    assert_eq!(window.sent("computeCheckpointDiff"), [json!({ "checkpointId": "cp-0", "compareToCheckpointId": "cp-2" })]);
    assert_eq!(view.checkpoints(|it| it.graph.files.paths.to_vec()), ["x.ts", "y.ts"]);
    view.open_graph_file("cp-0", "x.ts");
    window.reply("computeCheckpointDiff", json!({ "success": false }));
    view.run_graph_menu(MenuAction::CompareWithWorkspace("cp-1".into())).await;
    settle().await;
    assert_eq!(view.checkpoints(|it| (it.graph.compare.clone(), it.graph.compared.clone())), (Some(Compare::Workspace), Compared::Failed));
    view.clear_graph_compare();
    view.open_graph_file("cp-1", "src/a.ts");
    view.open_graph_file(WORKING_TREE, "src/a.ts");
    settle().await;
    let opened = |id: &str, path: &str, workspace: bool| json!({ "checkpointId": id, "relativePath": path, "compareToWorkspace": workspace });
    let mut first = opened("cp-0", "x.ts", false);
    first["compareToCheckpointId"] = json!("cp-2");
    assert_eq!(window.sent("openCheckpointFileDiff"), [first, opened("cp-1", "src/a.ts", false), opened("cp-0", "src/a.ts", true)]);
}

#[tokio::test(start_paused = true)]
async fn the_list_loads_searches_and_deletes() {
    let (window, view) = panel(2).await;
    window.reply_with("listCheckpoints", |_, request| {
        let offset = request["offset"].as_u64().unwrap();
        let row = |index: u64| json!({ "id": format!("cp-{index}"), "description": if index == 3 { "needle" } else { "step" }, "dateCreated": "2026-09-26T10:00:00.000Z" });
        // The second page has a row of the first one again.
        let rows: Vec<Value> = if offset == 0 { (0..3).map(row).collect() } else { (2..5).map(row).collect() };
        Ok(json!({ "checkpoints": rows, "total": 5, "hasMore": offset == 0, "compareCatalog": [{ "id": "cp-0", "description": "newest", "dateCreated": "" }] }))
    });
    view.set_checkpoint_tab(Tab::Checkpoints);
    settle().await;
    let card = |list: &ListView, row: &ListRow| if let ListRow::Card(index) = row { Some(list.nodes[*index].id.clone()) } else { None };
    let ids = || view.checkpoints(|it| it.list.rows.iter().filter_map(|row| card(&it.list, row)).collect::<Vec<_>>());
    assert_eq!(window.sent("listCheckpoints")[0]["thisSessionOnly"], json!(true));
    view.toggle_this_session().await;
    assert_eq!(window.sent("listCheckpoints")[1]["thisSessionOnly"], json!(false));
    assert_eq!(ids(), ["cp-0", "cp-1", "cp-2"]);
    window.forget_sent();
    view.load_checkpoint_list(true).await;
    view.load_checkpoint_list(true).await;
    assert_eq!((ids().len(), window.sent("listCheckpoints").len()), (5, 1), "there is no third page");

    view.search_checkpoints(" need ");
    assert_eq!(ids(), ["cp-3"], "what is here is searched at once");
    view.search_checkpoints("step");
    wait(300).await;
    let sent = window.sent("listCheckpoints");
    assert_eq!((sent.len(), &sent[1]["query"], &sent[1]["offset"]), (2, &json!("step"), &json!(0)));
    view.search_checkpoints("");
    wait(300).await;
    assert!(view.checkpoints(|it| matches!(it.list.rows[0], ListRow::Head { .. })));

    window.reply("deleteCheckpoints", json!({ "results": [] }));
    view.ask_delete_checkpoints(None);
    assert!(!view.checkpoints(|it| it.list.asks_delete), "nothing is selected");
    view.confirm_delete_checkpoints().await;
    view.ask_delete_checkpoints(Some("cp-1"));
    assert!(!view.checkpoint_key_down(press(Key::Down, false), false), "the question has the keyboard");
    assert!(view.checkpoint_key_down(press(Key::Escape, false), false) && !view.checkpoints(|it| it.list.asks_delete));
    view.confirm_delete_checkpoints().await;
    assert!(window.sent("deleteCheckpoints").is_empty());
    view.ask_delete_checkpoints(Some("cp-1"));
    view.confirm_delete_checkpoints().await;
    assert_eq!(window.sent("deleteCheckpoints"), [json!({ "checkpointIds": ["cp-1"] })]);

    view.copy_checkpoint_id("cp-0");
    assert_eq!(view.checkpoints(|it| it.list.copied.clone()).as_deref(), Some("cp-0"));
    wait(3100).await;
    assert_eq!(view.checkpoints(|it| it.list.copied.clone()), None);
    assert!(view.checkpoint_key_down(press(Key::Char('/'), false), false));
    assert_eq!(view.checkpoints(|it| it.search_focus), 1);
}

#[tokio::test(start_paused = true)]
async fn a_checkpoint_shows_as_pinned_when_the_host_did_it() {
    let (window, view) = panel(2).await;
    let is_pinned = || view.checkpoints(|it| it.node("cp-0").unwrap().is_pinned);
    view.pin_checkpoint("cp-0", true).await;
    assert!(!is_pinned());
    window.reply("pinCheckpoint", json!({ "success": true }));
    window.reply_with("checkpointGraph", |_, _| {
        let mut pinned = graph(2);
        pinned["nodes"][0]["pinned"] = json!(true);
        Ok(pinned)
    });
    view.pin_checkpoint("cp-0", true).await;
    assert!(is_pinned());
    assert_eq!(window.sent("pinCheckpoint")[1], json!({ "checkpointId": "cp-0", "pinned": true }));
}

/// K-11.
#[tokio::test(start_paused = true)]
async fn the_timeline_branches_and_deletes_after_a_question() {
    let (window, view) = panel(3).await;
    window.reply("createCheckpointBranch", json!({ "success": true }));
    window.reply("switchCheckpointBranch", json!({ "success": false, "message": "Dirty files" }));
    window.reply("deleteCheckpoints", json!({ "results": [] }));
    view.set_checkpoint_tab(Tab::Timeline);
    settle().await;
    assert_eq!(window.sent("getCheckpointTimeline"), [json!({ "limit": 500 })]);
    assert_eq!(view.checkpoints(|it| (it.timeline.count, it.timeline.is_loading)), (3, false), "the graph's checkpoints");
    assert!(view.checkpoints(|it| matches!(it.timeline.rows[0], TimelineRow::Day(_))));

    view.switch_checkpoint_branch("other").await;
    assert_eq!(window.sent("switchCheckpointBranch"), [json!({ "branchId": "other" })]);
    assert!(view.checkpoints(|it| it.graph.prompt.is_none()), "the graph would show it only later: it is a toast here");

    view.ask_timeline_branch(Some("cp-0"));
    view.create_timeline_branch().await;
    assert!(window.sent("createCheckpointBranch").is_empty(), "it has no name");
    view.ask_timeline_branch(Some("cp-0"));
    view.set_timeline_branch_name("hotfix");
    view.create_timeline_branch().await;
    assert_eq!(window.sent("createCheckpointBranch"), [json!({ "name": "hotfix", "baseCheckpointId": "cp-0" })]);

    view.ask_delete_in_timeline(Some("cp-2"));
    assert!(window.sent("deleteCheckpoints").is_empty());
    view.confirm_delete_in_timeline().await;
    assert_eq!(window.sent("deleteCheckpoints"), [json!({ "checkpointIds": ["cp-2"] })]);

    view.compare_checkpoint("cp-1").await;
    view.search_timeline("nothing-matches");
    assert!(view.checkpoints(|it| it.timeline.rows.is_empty()));
    while view.checkpoint_key_down(press(Key::Escape, false), false) {}
    assert_eq!(view.checkpoints(|it| (it.timeline.query.clone(), it.pick.clone(), it.timeline.rows.is_empty())), (String::new(), None, false));
    view.filter_timeline(Some(Kind::Merge));
    assert!(view.checkpoints(|it| it.timeline.rows.is_empty()));
    assert!(view.checkpoint_key_down(press(Key::Char('/'), false), false));
}

/// KN-375.
#[tokio::test(start_paused = true)]
async fn the_newest_checkpoint_is_analysed_first() {
    let (window, view) = panel(2).await;
    window.reply(
        "listCheckpoints",
        json!({ "checkpoints": [], "total": 0, "compareCatalog": [{ "id": "cp-0", "description": "head" }, { "id": "cp-1", "description": "first" }] }),
    );
    let group = json!({ "groupName": "session s1", "kind": "session", "rationale": "same session", "confidence": 0.9, "checkpointIds": ["cp-1"] });
    window.reply("suggestCheckpointGroups", json!({ "success": true, "groups": [group] }));
    window.reply_with("analyzeCheckpoint", |_, request| {
        let analysis = json!({
            "checkpointId": request["checkpointId"], "generatedDescription": format!("touched {}", request["checkpointId"].as_str().unwrap()),
            "riskAssessment": { "level": "Low", "score": 1, "factors": [], "recommendations": [] },
            "impactAnalysis": { "affectedFeatures": [], "affectedLayers": [], "scope": "Isolated" },
        });
        Ok(json!({ "success": true, "analysis": analysis }))
    });
    view.set_checkpoint_tab(Tab::Analysis);
    settle().await;
    assert_eq!(window.sent("suggestCheckpointGroups"), [json!({ "limit": 50 })]);
    assert_eq!(window.sent("listCheckpoints"), [json!({ "limit": 50, "thisSessionOnly": false })]);
    let shown = || view.checkpoints(|it| (it.analysis.selected.clone().unwrap(), it.analysis.analysis.as_ref().map(|analysis| analysis.summary.clone())));
    assert_eq!(shown(), ("cp-0".into(), Some("touched cp-0".into())));
    assert_eq!(view.checkpoints(|it| it.analysis.groups[0].name.clone()), "session s1");

    view.toggle_analysis_group(0).await;
    assert!(view.checkpoints(|it| it.analysis.is_expanded(0)));
    assert_eq!(shown().0, "cp-1");
    view.choose_analyzed_checkpoint("cp-0").await;
    assert!(!view.checkpoints(|it| it.analysis.is_group_open()));

    window.reply("analyzeCheckpoint", json!({ "success": false }));
    view.choose_analyzed_checkpoint("cp-1").await;
    assert_eq!((shown(), view.checkpoints(|it| it.analysis.is_pending)), (("cp-1".into(), None), false));
}

/// K-15.
#[tokio::test(start_paused = true)]
async fn shared_checkpoints_reload_after_a_change() {
    let (window, view) = panel(1).await;
    let bundle = json!({ "id": "b1", "description": "Release", "sharedAt": "2026-09-26T00:00:00.000Z", "checkpointCount": 3, "filePath": "/tmp/knox-fixture/b1.knoxbundle", "machineId": "abcdef123456", "exists": true });
    window.reply("getSharedCheckpointBundles", json!({ "success": true, "bundles": [bundle], "auditRecords": [] }));
    view.set_checkpoint_tab(Tab::Share);
    assert!(view.checkpoints(|it| it.tab == Tab::Share));
    settle().await;
    assert_eq!(view.checkpoints(|it| (it.share.bundles.len(), it.share.is_loading)), (1, false));
    let asked = || window.sent("getSharedCheckpointBundles").len();
    window.reply("shareCheckpoints", json!({ "success": false }));
    view.share_checkpoints().await;
    assert_eq!(asked(), 1, "the user closed the dialog");
    window.reply("shareCheckpoints", json!({ "success": true }));
    view.share_checkpoints().await;
    assert_eq!((asked(), window.sent("shareCheckpoints")[1].clone()), (2, json!({})));
    window.forget_sent();
    window.reply("importSharedBundle", json!({ "success": true }));
    view.import_shared_bundle("/tmp/knox-fixture/b1.knoxbundle").await;
    assert_eq!((asked(), window.sent("checkpointGraph").len()), (1, 1));
}

/// K-16.
#[tokio::test(start_paused = true)]
async fn the_settings_are_checked_and_saved() {
    let (window, view) = panel(1).await;
    view.set_checkpoint_tab(Tab::Configuration);
    settle().await;
    assert_eq!(view.checkpoints(|it| it.config.status.clone()), Some(ConfigStatus::Defaults), "the host does not know them");
    window.reply("getCheckpointConfig", json!({ "config": { "maxCheckpoints": 20 } }));
    view.set_checkpoint_tab(Tab::Configuration);
    settle().await;
    assert_eq!(view.checkpoints(|it| (it.config.text(Field::MaxCheckpoints), it.config.is_dirty())), ("20".into(), false));

    view.type_checkpoint_setting(Field::MaxCheckpoints, "0");
    view.save_checkpoint_config().await;
    assert_eq!(view.checkpoints(|it| it.config.status.clone()), Some(ConfigStatus::Invalid));
    assert!(window.sent("saveCheckpointConfig").is_empty());
    view.type_checkpoint_setting(Field::MaxCheckpoints, "50");
    view.toggle_checkpoint_setting(Switch::AutoCleanup);
    view.save_checkpoint_config().await;
    assert!(matches!(view.checkpoints(|it| it.config.status.clone()), Some(ConfigStatus::Failed(_))), "the host does not answer");
    window.reply("saveCheckpointConfig", json!({ "status": "error" }));
    view.save_checkpoint_config().await;
    assert_eq!(view.checkpoints(|it| (it.config.status.clone(), it.config.is_dirty())), (Some(ConfigStatus::Failed(None)), true));
    window.reply("saveCheckpointConfig", json!({ "status": "success" }));
    view.save_checkpoint_config().await;
    let sent = window.sent("saveCheckpointConfig").pop().unwrap();
    assert_eq!((&sent["config"]["maxCheckpoints"], &sent["config"]["autoCleanup"]), (&json!(50), &json!(false)));
    assert_eq!(view.checkpoints(|it| (it.config.status.clone(), it.config.is_dirty())), (Some(ConfigStatus::Saved), false));
    wait(3100).await;
    assert_eq!(view.checkpoints(|it| it.config.status.clone()), None);

    view.reset_checkpoint_config();
    assert!(view.checkpoints(|it| it.config.is_dirty()), "the defaults are not saved yet");
    view.cancel_checkpoint_config();
    assert_eq!(view.checkpoints(|it| (it.config.text(Field::MaxCheckpoints), it.config.status.clone())), ("50".into(), None));
}

/// K-14.
#[tokio::test(start_paused = true)]
async fn the_dashboard_shows_thirty_days() {
    let (window, view) = panel(1).await;
    view.set_checkpoint_tab(Tab::Dashboard);
    settle().await;
    assert!(view.checkpoints(|it| it.dashboard.is_none() && !it.is_dashboard_loading));
    window.reply("getPerformanceDashboard", json!({ "currentStorage": { "totalBytes": 1024, "checkpointCount": 2 } }));
    view.set_checkpoint_tab(Tab::Dashboard);
    settle().await;
    assert_eq!(window.sent("getPerformanceDashboard")[1], json!({ "historyDays": 30.0 }));
    assert!(view.checkpoints(|it| it.dashboard.is_some()));
}

/// The chat has the panel too, with the preview above it.
#[tokio::test(start_paused = true)]
async fn the_chat_reads_the_checkpoints_when_it_opens_them() {
    let window = Window::new("file:///w");
    window.reply("getCheckpointGraphShell", json!({ "state": "ready", "checkpointCount": 1 }));
    window.reply("checkpointGraph", graph(1));
    let view = window.chat().await;
    assert!(window.sent("checkpointGraph").is_empty(), "nothing shows them");
    window.send(&UiEvent::CheckpointsChanged);
    settle().await;
    assert!(window.sent("checkpointGraph").is_empty());
    view.store.update(|state| state.navigate("/checkpoint-graph", false));
    settle().await;
    assert_eq!(view.rows(), ["cp-0"]);
}
