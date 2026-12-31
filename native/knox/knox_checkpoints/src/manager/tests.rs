// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a window does with its folders and sessions (the manager's half of `checkpointIntegration.test.ts`,
//! `checkpoints.test.ts`, `checkpointBaseline.test.ts`, `landing.vitest.ts` and `auditDashboard.test.ts`).

use super::*;
use crate::engine::restore::{OnConflict, RestoreOptions};
use crate::testing::Window;
use knox_types::checkpoint::{DiffRequest, RestoreRequest};
use knox_types::ide::WorkspaceCheckpoints;
use knox_util::testing::Patience;
use serde_json::json;

fn events(window: &Window) -> Arc<Mutex<Vec<Event>>> {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let keep = seen.clone();
    std::mem::forget(window.manager.shared.events.subscribe(move |event| keep.lock().unwrap().push(event.clone())));
    seen
}

fn history(window: &Window) -> usize {
    window.manager.active().unwrap().engine.history().len()
}

#[tokio::test]
async fn without_a_folder_there_are_no_checkpoints() {
    let window = Window::open(&[], &[]).await;
    let manager = &window.manager;
    assert!(!manager.is_ready());
    assert_eq!(manager.create_for_message("m1", None, None, None, None).await.unwrap(), None);
    assert_eq!(manager.create_for_agent(AgentOptions::default()).await.unwrap(), None);
    assert!(!manager.delete("cp_x").await.unwrap() && !manager.has_changes().await.unwrap());
    assert_eq!(manager.changeset_stats().mode, "fallback");
    assert!(manager.restore("cp_x", RestoreOptions::default()).await.is_err());
    assert!(!WorkspaceCheckpoints::restore(&**manager, RestoreRequest::default()).await.unwrap().success);
    assert_eq!(WorkspaceCheckpoints::list(&**manager, None).await.unwrap(), []);
}

#[tokio::test]
async fn folders_come_and_go() {
    let window = Window::open(&["a"], &[("a/x.ts", "1"), ("b/x.ts", "1")]).await;
    let seen = events(&window);
    let id = window.checkpoint("in a").await;
    seen.lock().unwrap().clear();
    let engine = window.manager.active().unwrap();
    window.set_folders(&["b", "a", "a/"]);
    window.manager.folders_changed().await;
    assert_eq!(window.manager.folders().len(), 2);
    assert!(Arc::ptr_eq(&engine, &window.manager.active().unwrap()), "the active folder is still open");
    assert_eq!(*seen.lock().unwrap(), []);
    assert!(window.manager.activate(&window.path("b")) && !window.manager.activate(&window.path("c")));
    assert_eq!(history(&window), 0);
    assert!(Arc::ptr_eq(&engine, &window.manager.folder_of(&id).unwrap()));
    window.set_folders(&["a"]);
    window.manager.folders_changed().await;
    window.set_folders(&[]);
    window.manager.folders_changed().await;
    let active = |name: &str| Event::ActiveFolder(Some(window.path(name)));
    assert_eq!(*seen.lock().unwrap(), [active("b"), active("a"), Event::ActiveFolder(None)]);
}

#[tokio::test]
async fn a_checkpoint_is_one_of_every_folder() {
    let window = Window::open(&["a", "b"], &[("a/x.ts", "a1"), ("b/x.ts", "b1")]).await;
    window.manager.set_watched(true);
    let id = window.checkpoint("both").await;
    let [a, b] = ["a", "b"].map(|name| window.manager.folder_at(&window.path(name)).unwrap());
    assert_eq!((a.engine.history().len(), b.engine.history().len()), (1, 1));
    assert_eq!(a.engine.history()[0].id, id, "the id is that of the active folder");
    assert!(!window.manager.has_changes().await.unwrap());

    // Only the other folder changed.
    window.write("b/x.ts", "b2");
    window.manager.file_changed(&window.path("b/x.ts"), ChangeType::Modified);
    assert!(window.manager.has_changes().await.unwrap());
    let second = window.checkpoint("b only").await;
    assert_eq!((a.engine.history().len(), b.engine.history().len()), (1, 2));
    assert!(Arc::ptr_eq(&b, &window.manager.folder_of(&second).unwrap()));

    // The active folder is `a`, but the checkpoint is found where it is.
    let first = b.engine.history()[0].id.clone();
    assert!(window.manager.restore(&first, RestoreOptions::default()).await.unwrap().success);
    assert_eq!((window.read("a/x.ts"), window.read("b/x.ts")), ("a1".into(), "b1".into()));
    assert!(window.manager.set_pinned(&first, true).await.unwrap() && window.manager.set_label(&first, Some("start".into())).await.unwrap());
    assert!(window.manager.set_tag(&second, "good", true).await.unwrap() && window.manager.delete(&second).await.unwrap());
    let first = b.engine.find(&first).unwrap();
    assert_eq!((first.is_pinned(), first.label.as_deref()), (true, Some("start")));
}

#[tokio::test]
async fn a_turn_has_one_checkpoint() {
    let window = Window::open(&["a"], &[("a/src/x.ts", "1"), ("a/src/y.ts", "1")]).await;
    let manager = &window.manager;
    let id = manager.ensure_turn_checkpoint("s1", "t1", "edit_file").await.unwrap().unwrap();
    let again = manager.ensure_turn_checkpoint("s1", "t1", "run_command").await.unwrap();
    assert_eq!((again.as_ref(), manager.turn_checkpoint("s1", "t1").as_ref()), (Some(&id), Some(&id)));
    assert_eq!(manager.agent_session().as_deref(), Some("s1"));
    let checkpoint = manager.active().unwrap().engine.find(&id).unwrap();
    assert_eq!(checkpoint.capture_mode, Some(crate::model::CaptureMode::Baseline));
    assert_eq!((checkpoint.description.as_str(), checkpoint.intent.as_deref()), ("Agent turn before edit_file", Some("the wish of s1")));
    let context = checkpoint.conversation_context.unwrap();
    assert_eq!((context.role.as_str(), context.message_content.as_str(), context.session_id.as_deref()), ("agent-turn", "Before edit_file", Some("s1")));

    // The next turn has one too, though nothing changed.
    let second = manager.ensure_turn_checkpoint("s1", "t2", "edit_file").await.unwrap().unwrap();
    assert_ne!(second, id);
    window.write("a/src/x.ts", "2");
    window.write("a/src/new.ts", "2");
    assert!(manager.restore(&id, RestoreOptions::default()).await.unwrap().success);
    assert_eq!((window.read("a/src/x.ts"), window.read("a/src/y.ts"), window.read("a/src/new.ts")), ("1".into(), "1".into(), "-".into()));
    assert_eq!(*window.host.turns.lock().unwrap(), [("s1".into(), id), ("s1".into(), second)]);
}

#[tokio::test]
async fn a_turn_takes_over_a_checkpoint() {
    let window = Window::open(&["a"], &[("a/x.ts", "1")]).await;
    let id = window.checkpoint("pre-risky").await;
    window.manager.adopt_turn_checkpoint("s1", "t1", &id);
    window.manager.adopt_turn_checkpoint("s1", "t1", "cp_later");
    window.manager.adopt_turn_checkpoint("s1", "", "cp_none");
    assert_eq!(window.manager.ensure_turn_checkpoint("s1", "t1", "edit_file").await.unwrap(), Some(id));
    assert_eq!((history(&window), window.manager.agent_session().as_deref()), (1, Some("s1")));
}

#[tokio::test]
async fn new_checkpoints_name_the_session() {
    let window = Window::open(&["a"], &[("a/x.ts", "1")]).await;
    let manager = &window.manager;
    let sessions =
        |manager: &CheckpointManager| manager.active().unwrap().engine.history().into_iter().map(|checkpoint| checkpoint.session_id).collect::<Vec<_>>();
    manager.bind_workspace_session("work");
    window.checkpoint("1").await;
    manager.start_agent_session("agent").await;
    window.write("a/x.ts", "2");
    window.checkpoint("2").await;
    manager.stop_agent_session().await;
    manager.clear_workspace_session(Some("another"));
    window.write("a/x.ts", "3");
    window.checkpoint("3").await;
    manager.clear_workspace_session(None);
    window.write("a/x.ts", "4");
    window.checkpoint("4").await;
    assert_eq!(sessions(manager), [Some("work".into()), Some("agent".into()), Some("work".into()), None]);
    let history = manager.active().unwrap().engine.history();
    assert!(history.iter().all(|checkpoint| checkpoint.conversation_context.is_none()), "a session does not make them checkpoints of the agent");
}

#[tokio::test]
async fn an_agent_session_is_in_the_audit_log() {
    let window = Window::open(&["a"], &[("a/x.ts", "1")]).await;
    let manager = &window.manager;
    let logged = || async { manager.audit_trail(10, Some(Action::AiSession)).await };
    manager.start_agent_session("idle").await;
    manager.start_agent_session("s1").await;
    assert_eq!(logged().await, [], "an idle session is not logged");
    let id = manager.ensure_turn_checkpoint("s1", "t1", "edit_file").await.unwrap().unwrap();
    window.write("a/x.ts", "2");
    manager.track_ai_files(&["x.ts".into(), " ".into(), window.path("a/y.ts"), "/somewhere/else.ts".into()]);
    let stats = manager.changeset_stats();
    assert_eq!((stats.mode, stats.files_tracked, stats.session_id.as_deref()), ("agent", 3, Some("s1")));
    assert_eq!(stats.tracked_files, ["x.ts", "y.ts", "/somewhere/else.ts"]);
    assert!(manager.restore(&id, RestoreOptions::default()).await.unwrap().success);
    manager.clear_ai_files();
    manager.stop_agent_session().await;
    let [event] = <[_; 1]>::try_from(logged().await).unwrap();
    assert_eq!(event.resource_id.as_deref(), Some("s1"));
    assert_eq!(serde_json::to_value(&event.counts).unwrap(), json!({ "filesChanged": 3, "checkpointsCreated": 1, "rollbacks": 1 }));
    assert!(event.duration_ms.is_some() && event.details.contains_key("startedAt") && event.details.contains_key("endedAt"));
    assert_eq!((manager.agent_session(), manager.turn_checkpoint("s1", "t1")), (None, None));

    // Whoever knows more logs it, and then it is not logged twice.
    manager.start_agent_session("s2").await;
    manager.track_ai_files(&["x.ts".into()]);
    manager.record_session(&SessionMetrics { session_id: "s2".into(), lines_added: Some(7), ..SessionMetrics::default() }).await;
    manager.start_agent_session("s3").await;
    let sessions = logged().await;
    assert_eq!(sessions.len(), 2);
    assert_eq!(serde_json::to_value(&sessions[0].counts).unwrap(), json!({ "filesChanged": 0, "checkpointsCreated": 0, "linesAdded": 7 }));
}

#[tokio::test]
async fn an_agent_checkpoint_has_the_files_of_the_agent() {
    let window = Window::open(&["a"], &[("a/x.ts", "1"), ("a/y.ts", "1")]).await;
    window.checkpoint("base").await;
    window.write("a/x.ts", "2");
    window.write("a/y.ts", "2");
    window.manager.track_ai_files(&[window.path("a/x.ts")]);
    let id = window.manager.create_for_agent(AgentOptions::default()).await.unwrap().unwrap();
    let engine = &window.manager.active().unwrap().engine;
    let saved: Vec<String> = engine.load(&id).unwrap().file_snapshots.into_iter().map(|file| file.relative_path).collect();
    assert_eq!(saved, ["x.ts"]);
}

#[tokio::test]
async fn changes_of_a_folder_wait_for_each_other() {
    let window = Window::open(&["a"], &[("a/x.ts", "1"), ("a/y.ts", "1")]).await;
    let first = window.checkpoint("first").await;
    window.write("a/x.ts", "2");
    window.write("a/y.ts", "2");
    let second = window.checkpoint("second").await;
    // Two restores at the same time would mix their files and lose a journal.
    for _ in 0..5 {
        let (one, two) = tokio::join!(window.manager.restore(&first, RestoreOptions::default()), window.manager.restore(&second, RestoreOptions::default()));
        assert!(one.unwrap().success && two.unwrap().success);
        assert_eq!((window.read("a/x.ts"), window.read("a/y.ts")), ("2".into(), "2".into()));
    }
    let folder = window.manager.active().unwrap();
    assert!(folder.engine.journal().is_none() && folder.running().is_none());
}

#[tokio::test]
async fn a_restore_that_asks_can_be_called_off() {
    let window = Window::open(&["a"], &[("a/x.ts", "1")]).await;
    let id = window.checkpoint("first").await;
    window.write("a/x.ts", "2");
    window.host.take_shown();
    let folder = window.manager.active().unwrap();
    let ask = RestoreOptions { on_conflict: OnConflict::Ask, ..RestoreOptions::default() };
    // Closing the question is a no as well.
    for answer in [Some(2), None] {
        let _busy = folder.turn("create").await;
        window.host.answers.lock().unwrap().extend(answer);
        let restored = window.manager.restore(&id, ask.clone()).await.unwrap();
        assert!(!restored.success && restored.conflicts == ["*"] && window.read("a/x.ts") == "2");
    }
    let prompt = "Checkpoint Conflict: Concurrent checkpoint operations on overlapping files (create)";
    assert_eq!(window.host.take_shown(), [prompt, prompt]);

    // Waiting for the other change, and then yes for the changed file.
    window.host.answers.lock().unwrap().extend([1, 0]);
    let busy = folder.turn("create").await;
    let release = async {
        let patience = Patience::default();
        while window.host.shown.lock().unwrap().is_empty() {
            patience.check();
            tokio::task::yield_now().await;
        }
        assert_eq!(window.read("a/x.ts"), "2");
        drop(busy);
    };
    let (restored, ()) = tokio::join!(window.manager.restore(&id, ask), release);
    assert!(restored.unwrap().success && window.read("a/x.ts") == "1");
}

#[tokio::test]
async fn a_direct_restore_reports_everything() {
    let window = Window::open(&["a"], &[("a/x.ts", "1"), ("a/y.ts", "1")]).await;
    let manager = &window.manager;
    let id = manager.ensure_turn_checkpoint("s1", "t1", "edit_file").await.unwrap().unwrap();
    manager.stop_agent_session().await;
    window.host.take_shown();

    // Nothing to do: no safety checkpoint.
    let restored = manager.restore_direct(&id, DirectRestore::default()).await;
    assert!(restored.success && restored.restored_files.is_empty() && history(&window) == 1);
    assert_eq!(window.host.take_shown(), ["✅ Restored: 0 file(s)"]);

    window.write("a/x.ts", "2");
    window.write("a/extra.ts", "2");
    let kept = manager.restore_direct(&id, DirectRestore { keep_extra: true, silent: true, ..DirectRestore::default() }).await;
    // A file that was right all along counts as restored.
    assert_eq!((kept.success, kept.restored_files.len(), window.read("a/x.ts"), window.read("a/extra.ts")), (true, 2, "1".into(), "2".into()));
    assert_eq!(window.host.take_shown(), [""; 0]);

    window.write("a/x.ts", "2");
    let request = RestoreRequest { checkpoint_id: id.clone(), rewind_memory: true };
    let restored = WorkspaceCheckpoints::restore(&**manager, request).await.unwrap();
    assert_eq!((restored.success, restored.restored_files.as_slice(), window.read("a/extra.ts")), (true, &["x.ts".to_owned(), "y.ts".into()][..], "-".into()));
    assert_eq!((restored.memory_rewound, restored.memory_message.as_deref()), (Some(true), Some("The memory went back")));
    let news = window.host.restored.lock().unwrap().pop().unwrap();
    assert_eq!((news.checkpoint_id, news.files, news.session_id.as_deref(), news.rewind_memory), (id, restored.restored_files, Some("s1"), true));

    let missing = manager.restore_direct("cp_missing", DirectRestore::default()).await;
    assert_eq!((missing.success, missing.message.as_deref()), (false, Some("Checkpoint not found")));
}

#[tokio::test]
async fn a_direct_restore_that_fails_changes_nothing() {
    let window = Window::open(&["a"], &[("a/x.ts", "1"), ("a/y.ts", "1")]).await;
    let id = window.checkpoint("first").await;
    window.write("a/x.ts", "2");
    window.write("a/y.ts", "2");
    let cancelled = window.host.cancelled.clone();
    // The user cancels after the first file.
    let mut files = 0;
    *window.host.on_progress.lock().unwrap() = Some(Box::new(move |_| {
        files += 1;
        cancelled.store(files > 2, Ordering::Relaxed);
    }));
    let restored = window.manager.restore_direct(&id, DirectRestore::default()).await;
    assert_eq!((restored.success, restored.message.as_deref()), (false, Some("Partial failure")));
    assert!(restored.failed_files.iter().any(|file| file.error == "cancelled"));
    assert_eq!((window.read("a/x.ts"), window.read("a/y.ts")), ("2".into(), "2".into()));
    assert!(window.host.restored.lock().unwrap().is_empty() && window.manager.active().unwrap().engine.journal().is_none());
}

#[tokio::test]
async fn opening_finishes_a_restore_that_was_cut_off() {
    let window = Window::open(&["a", "b"], &[("a/x.ts", "1"), ("b/x.ts", "1"), ("b/y.ts", "1")]).await;
    window.checkpoint("first").await;
    let b = window.manager.folder_at(&window.path("b")).unwrap();
    let id = b.engine.history()[0].id.clone();
    window.write("b/x.ts", "2");
    window.write("b/y.ts", "2");
    let backup = b.engine.create(&CreateOptions::default()).unwrap();
    // The window died after the first file.
    window.write("b/x.ts", "1");
    let mut journal = crate::engine::journal::Journal::new(&id);
    journal.backup_checkpoint_id = backup;
    journal.planned_writes = vec!["x.ts".into(), "y.ts".into()];
    b.engine.write_journal(&journal).unwrap();

    let next = window.again();
    next.open().await;
    assert_eq!((window.read("b/x.ts"), window.read("b/y.ts")), ("2".into(), "2".into()));
    assert!(b.engine.journal().is_none());
}

#[tokio::test]
async fn landings_are_in_the_folder_they_name() {
    let window = Window::open(&["a", "b"], &[("a/x.ts", "a"), ("b/x.ts", "b")]).await;
    let manager = &window.manager;
    let request =
        |root: String| LandingCheckpointRequest { root, description: "landing".into(), tags: vec!["org".into()], paths: vec!["x.ts".into(), "new.ts".into()] };
    let made = manager.create_landing(request(window.path("b"))).await.unwrap();
    let id = made.id.unwrap();
    assert_eq!((made.problem, history(&window)), (None, 0));
    window.write("b/x.ts", "landed");
    window.write("b/new.ts", "landed");
    window.write("b/mine.ts", "mine");
    let undone = WorkspaceCheckpoints::restore_landing(&**manager, &window.path("b"), &id, &["x.ts".into(), "new.ts".into()]).await.unwrap();
    assert_eq!((undone.success, undone.message), (true, None));
    assert_eq!(
        (window.read("b/x.ts"), window.read("b/new.ts"), window.read("b/mine.ts"), window.read("a/x.ts")),
        ("b".into(), "-".into(), "mine".into(), "a".into())
    );

    let nowhere = "/nowhere is not an open workspace folder";
    assert_eq!(manager.create_landing(request("/nowhere".into())).await.unwrap().problem.as_deref(), Some(nowhere));
    let undone = WorkspaceCheckpoints::restore_landing(&**manager, "/nowhere", &id, &[]).await.unwrap();
    assert_eq!((undone.success, undone.message), (false, Some(format!("*: {nowhere}"))));
    assert_eq!(manager.put_blobs("/nowhere", &["x".into()]).await.unwrap_err().to_string(), nowhere);
    assert_eq!(manager.read_blob("/nowhere", "x").await.unwrap(), None);
}

#[tokio::test]
async fn the_blobs_of_a_recipe_stay_while_they_are_pinned() {
    let window = Window::open(&["a"], &[("a/x.ts", "1")]).await;
    let manager = &window.manager;
    let text = "the text of a landing recipe";
    let hash = knox_util::crypto::sha256_hex(text.as_bytes());
    let pinned = hash.clone();
    manager.shared.pins.register_blobs("test-recipes", Arc::new(move || Ok(vec![pinned.clone()])));
    let root = window.path("a");
    manager.put_blobs(&root, &[text.into()]).await.unwrap();
    let other = manager.pin_blob(b"not named by anything".to_vec()).await.unwrap();
    let folder = manager.active().unwrap();
    folder.change("delete", Engine::collect_garbage).await.unwrap();
    assert_eq!(manager.read_blob(&root, &hash).await.unwrap().as_deref(), Some(text.as_bytes()));
    assert_eq!(manager.read_blob(&root, &other).await.unwrap(), None);
    for no_hash in ["", "../../../etc/passwd"] {
        assert_eq!(manager.read_blob(&root, no_hash).await.unwrap(), None);
    }
    manager.shared.pins.unregister_blobs("test-recipes");
    folder.change("delete", Engine::collect_garbage).await.unwrap();
    assert_eq!(manager.read_blob(&root, &hash).await.unwrap(), None);
}

#[tokio::test]
async fn the_department_has_the_encryption_of_checkpoints() {
    let window = Window::open(&["a"], &[("a/x.ts", "1")]).await;
    let manager = &window.manager;
    assert!(manager.cipher().await.unwrap().is_none());
    window.host.set("knox.checkpoints.encryptAtRest", true.into());
    manager.settings_changed().await;
    let cipher = manager.cipher().await.unwrap().unwrap();
    let sealed = cipher.seal(b"tree").unwrap().unwrap();
    assert_ne!(sealed, b"tree");
    assert_eq!(cipher.open(&sealed).unwrap(), b"tree");
    window.checkpoint("encrypted").await;

    // Off again: old data still opens, new data stays plain.
    window.host.set("knox.checkpoints.encryptAtRest", false.into());
    manager.settings_changed().await;
    let cipher = manager.cipher().await.unwrap().unwrap();
    assert!(cipher.seal(b"tree").is_none() && cipher.open(&sealed).unwrap() == b"tree" && cipher.open(b"tree").is_err());
    window.host.secrets.lock().unwrap().clear();
    assert!(manager.cipher().await.is_err(), "there are encrypted blobs and no key");
}

#[tokio::test]
async fn settings_take_effect_at_once() {
    let window = Window::open(&["a"], &[("a/x.ts", "1")]).await;
    let manager = &window.manager;
    window.host.set("knox.checkpoints.maxCheckpoints", 7.into());
    window.host.set("knox.checkpoints.autoCleanup", false.into());
    manager.settings_changed().await;
    assert_eq!((manager.shared.settings().max_checkpoints, manager.shared.settings().auto_cleanup), (7, false));
    assert!(manager.cleanup.lock().unwrap().is_none());
    manager.set_max_scan_depth(3);
    manager.set_max_file_size(1024).unwrap();
    assert_eq!(manager.set_max_file_size(1023).unwrap_err().to_string(), "Max file size must be at least 1KB");
    assert_eq!((manager.shared.settings().max_scan_depth, manager.shared.settings().max_file_size), (3, 1024));
}

#[tokio::test]
async fn old_checkpoints_of_all_folders_go() {
    let window = Window::open(&["a", "b"], &[("a/x.ts", "1"), ("b/x.ts", "1")]).await;
    for text in ["1", "2", "3"] {
        window.write("a/x.ts", text);
        window.write("b/x.ts", text);
        window.checkpoint(text).await;
    }
    for folder in window.manager.folders() {
        for checkpoint in &mut folder.engine.state().history {
            checkpoint.created.0 -= 10 * 24 * 60 * 60 * 1000;
        }
    }
    assert_eq!(window.manager.clean_up(30).await, 0);
    // The newest one of a folder always stays.
    assert_eq!(window.manager.clean_up(7).await, 4);
    assert!(window.manager.folders().iter().all(|folder| folder.engine.history().len() == 1));
}

#[tokio::test(start_paused = true)]
async fn the_cleanup_runs_every_few_hours() {
    let window = Window::closed(&["a"], &[("a/x.ts", "1")]);
    window.host.set("knox.checkpoints.cleanupIntervalHours", 2.into());
    window.manager.settings_changed().await;
    window.manager.open().await;
    window.checkpoint("1").await;
    window.write("a/x.ts", "2");
    window.checkpoint("2").await;
    window.manager.active().unwrap().engine.state().history[0].created.0 -= 10 * 24 * 60 * 60 * 1000;
    tokio::time::sleep(Duration::from_secs(3600)).await;
    assert_eq!(history(&window), 2);
    tokio::time::sleep(Duration::from_secs(3700)).await;
    let folder = window.manager.active().unwrap();
    drop(folder.turn("test").await);
    assert_eq!(history(&window), 1);
}

#[tokio::test]
async fn a_changed_file_is_one_of_the_innermost_folder() {
    let window = Window::open(&["a", "a/inner"], &[("a/x.ts", "1"), ("a/inner/x.ts", "1")]).await;
    window.manager.set_watched(true);
    let seen = events(&window);
    for path in ["a/x.ts", "a/inner/x.ts", "a/node_modules/x.ts", "b/x.ts"] {
        window.manager.file_changed(&window.path(path), ChangeType::Modified);
    }
    let file = |folder: &str, path: &str| Event::File { folder: window.path(folder), path: window.path(path), change: ChangeType::Modified };
    assert_eq!(*seen.lock().unwrap(), [file("a", "a/x.ts"), file("a/inner", "a/inner/x.ts")]);
    assert_eq!(window.manager.changeset_stats().changes_detected, 1);
}

#[tokio::test]
async fn tools_see_the_newest_checkpoints() {
    let window = Window::open(&["a"], &[("a/x.ts", "0"), ("a/y.ts", "0")]).await;
    let tools: &dyn WorkspaceCheckpoints = &*window.manager;
    for text in 1..=17 {
        window.write("a/x.ts", format!("{text}\n"));
        window.checkpoint(&text.to_string()).await;
    }
    let listed = tools.list(None).await.unwrap();
    assert_eq!((listed.len(), listed[0].description.as_str(), listed[0].file_count), (15, "17", Some(2)));
    assert_eq!((listed[0].branch.as_deref(), listed[0].label.as_deref()), (Some("main"), Some("17")));
    assert_eq!((tools.list(Some(0)).await.unwrap().len(), tools.list(Some(99)).await.unwrap().len()), (1, 17));

    let diff = tools.diff(DiffRequest { checkpoint_id: listed[0].id.clone(), ..DiffRequest::default() }).await.unwrap().unwrap();
    assert_eq!((diff.old_checkpoint.unwrap().id, diff.files[0].additions), (listed[1].id.clone(), 1));
    window.write("a/y.ts", "1");
    let diff = tools.diff(DiffRequest { checkpoint_id: listed[0].id.clone(), compare_to_workspace: true, ..DiffRequest::default() }).await.unwrap().unwrap();
    assert_eq!(diff.files[0].relative_path, "y.ts");
    assert_eq!(tools.preview_restore(&listed[0].id).await.unwrap().unwrap().write_paths, ["y.ts"]);

    assert_eq!(tools.pin(&listed[0].id, true).await.unwrap(), knox_types::checkpoint::CheckpointOutcome { success: true, message: None });
    assert_eq!(tools.pin("cp_x", true).await.unwrap().message.as_deref(), Some("Checkpoint not found or pin state could not be updated"));
    assert!(tools.delete(&listed[1].id).await.unwrap().success);
    assert_eq!(tools.delete("cp_x").await.unwrap().message.as_deref(), Some("Checkpoint not found or could not be deleted"));
    let made = tools.create(Some("by a tool"), Some("s9")).await.unwrap().unwrap();
    let newest = tools.list(Some(1)).await.unwrap().remove(0);
    assert_eq!((newest.id, newest.description.as_str(), newest.session_id.as_deref()), (made, "by a tool", Some("s9")));
}

#[tokio::test]
async fn the_list_restores_what_the_user_confirms() {
    let window = Window::open(&["a"], &[("a/x.ts", "old")]).await;
    window.manager.show_list().await;
    assert_eq!(window.host.take_shown(), ["No checkpoints available"]);
    window.checkpoint("the old one").await;
    window.write("a/x.ts", "new");
    window.checkpoint("the new one").await;
    window.host.take_shown();
    // The second row, then "restore", then "yes" for the changed file.
    window.host.answers.lock().unwrap().extend([1, 0, 0]);
    window.manager.show_list().await;
    assert_eq!(window.read("a/x.ts"), "old");
    let shown = window.host.take_shown();
    assert_eq!(shown[..2], ["$(history) the new one", "$(history) the old one"]);
    assert!(shown[2].contains("the old one") && shown.last().unwrap().contains("1 files restored"), "{shown:?}");
    window.write("a/x.ts", "new");
    window.host.answers.lock().unwrap().extend([2, 3]);
    window.manager.show_list().await;
    assert_eq!(window.read("a/x.ts"), "new", "the user said no");
}

#[tokio::test]
async fn the_question_offers_single_files_and_the_memory() {
    let window = Window::open(&["a"], &[("a/x.ts", "old\n"), ("a/y.ts", "old\n")]).await;
    let id = window.checkpoint("old").await;
    let checkpoint = window.manager.active().unwrap().engine.find(&id).unwrap();
    let ask = async |answers: &[usize]| {
        window.host.answers.lock().unwrap().extend(answers);
        window.manager.restore_with_question(&checkpoint).await;
        window.host.take_shown()
    };
    let same = "Workspace already matches checkpoint \"old\". Restore anyway?\n0 modified, 0 added, 0 deleted";
    assert_eq!(ask(&[1]).await, [same, "✅ Checkpoint restored successfully! Workspace is already in the correct state."]);
    assert_eq!(ask(&[0]).await.len(), 2);

    window.write("a/x.ts", "new\nnew\n");
    window.write("a/extra.ts", "extra\n");
    let shown = ask(&[1]).await;
    assert_eq!(shown[1..], ["extra.ts: not in checkpoint +0 / -2 · 1 hunks", "x.ts: overwrite +1 / -2 · 1 hunks", "✅ 1 file(s) restored from checkpoint."]);
    assert_eq!((window.read("a/x.ts"), window.read("a/extra.ts")), ("old\n".into(), "extra\n".into()), "an extra file is not checked at first");

    window.host.restored.lock().unwrap().clear();
    // The question, and whether to delete the extra file.
    let shown = ask(&[2, 0]).await;
    assert_eq!(shown.last().unwrap(), "✅ Checkpoint restored successfully! 2 files restored, 1 files removed.", "{shown:?}");
    assert_eq!(window.read("a/extra.ts"), "-");
    assert!(window.host.restored.lock().unwrap()[0].rewind_memory);
}

#[test]
fn stores_are_in_the_global_folder() {
    let global = knox_util::testing::GlobalDir::new();
    let shared = Shared::new(Arc::new(crate::testing::TestHost::default()));
    assert_eq!(shared.common, global.path().join("checkpoints"));
    assert_eq!(shared.hmac_key_file(), global.path().join("checkpoints/hmac.key"));
}
