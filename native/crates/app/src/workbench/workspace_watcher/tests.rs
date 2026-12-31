use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use config::registry::Registry;
use config::service::Settings;
use exthost::scan::scan_extension;
use files::watcher::{OnError, RECURSIVE_WATCH_LIMIT, WatchError, WatchErrorKind, Watcher};
use gpui::{TestAppContext, VisualTestContext};
use serde_json::json;

use super::{IGNORE_ENOSPC_KEY, INSTRUCTIONS_COMMAND, INSTRUCTIONS_URL, RELOAD_WINDOW};
use crate::host_sync::HostSync;
use crate::languages::Languages;
use crate::notifications::{Priority, Severity};
use crate::theme::load_theme;
use crate::workbench::Workbench;
use crate::workbench::workspace_editing::file_folder_to_add;

const MESSAGE: &str = "Unable to watch for file changes. Please follow the instructions link to resolve this issue.";

/// A window on `folder` with its file watcher started, as main.rs starts it before it restores the workspace state.
fn open<'a>(folder: &Path, cx: &'a mut TestAppContext) -> (gpui::Entity<Workbench>, &'a mut VisualTestContext) {
    open_workspace(config::workspace::Workspace::folder(folder.to_path_buf()), folder.join("user"), cx)
}

fn open_workspace(workspace: config::workspace::Workspace, user: PathBuf, cx: &mut TestAppContext) -> (gpui::Entity<Workbench>, &mut VisualTestContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), user, Some(workspace.clone()))));
    // The watcher's thread wakes the window from outside the test scheduler, on Windows before this returns.
    cx.executor().allow_parking();
    cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), Some(workspace), Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.start_file_watcher(cx);
        workbench
    })
}

/// The watch limit as the workspace's recursive watch reports it; files' `a_folder_created_past_the_watch_limit_reaches_on_error`
/// meets it for real (the test scheduler takes no wake from the watcher's thread).
fn hit_the_watch_limit(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) {
    let on_error = workbench.read_with(cx, |workbench, _| workbench.text_files.watcher.as_ref().unwrap().error_handler().expect("the watcher reports its errors"));
    on_error(&WatchError::generic(RECURSIVE_WATCH_LIMIT));
}

fn prompts(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> Vec<u64> {
    workbench.read_with(cx, |workbench, _| workbench.notifications.model.items.iter().filter(|item| item.message.raw == MESSAGE).map(|item| item.key).collect())
}

/// workspaceWatcher.ts `onDidWatchError` with ENOSPC: one sticky warning per window (parcelWatcher.ts
/// `enospcErrorLogged`), whose Instructions open the fwlink through the opener.
#[gpui::test]
fn the_watch_limit_prompts_once_with_instructions(cx: &mut TestAppContext) {
    let folder = std::env::temp_dir().join(format!("code-gpui-enospc-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let (workbench, cx) = open(&folder, cx);
    workbench.read_with(cx, |workbench, _| (workbench.watch_errors)(&WatchError::path_not_found()));
    cx.run_until_parked();
    assert!(prompts(&workbench, cx).is_empty(), "only the watch limit prompts");

    hit_the_watch_limit(&workbench, cx);
    hit_the_watch_limit(&workbench, cx);
    cx.run_until_parked();
    let [key] = prompts(&workbench, cx)[..] else { panic!("one prompt: {:?}", prompts(&workbench, cx)) };
    workbench.read_with(cx, |workbench, _| {
        let item = workbench.notifications.model.item(key).unwrap();
        assert!(item.sticky());
        assert_eq!(item.severity, Severity::Warning);
        assert_eq!(item.primary.iter().map(|action| action.label.as_str()).collect::<Vec<_>>(), ["Instructions"]);
        assert_eq!(item.secondary.iter().map(|action| action.label.as_str()).collect::<Vec<_>>(), ["Don't Show Again"]);
    });
    // Through the opener: the trusted domains prompt (which refuses in tests) holds back an untrusted domain.
    workbench.update_in(cx, |workbench, window, cx| workbench.run_notification_action(key, 0, window, cx));
    cx.run_until_parked();
    assert!(prompts(&workbench, cx).is_empty(), "Instructions closes the notification");
    assert_eq!(cx.opened_url(), None, "the link goes through the opener's domain check");
    hit_the_watch_limit(&workbench, cx);
    cx.run_until_parked();
    assert!(prompts(&workbench, cx).is_empty(), "once per window");

    workbench.read_with(cx, |workbench, _| workbench.application_storage.lock().unwrap().set(crate::trusted_domains::STORAGE_KEY, json!(["https://go.microsoft.com"]).to_string()));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(INSTRUCTIONS_COMMAND, Vec::new(), window, cx)));
    cx.run_until_parked();
    assert_eq!(cx.opened_url().as_deref(), Some(INSTRUCTIONS_URL));
    std::fs::remove_dir_all(&folder).unwrap();
}

/// nodejsWatcherLib.ts has no `enospcErrorLogged`: a flat watch that meets the limit prompts again once the warning
/// is closed, also after the recursive watcher's one.
#[gpui::test]
fn a_flat_watch_at_the_watch_limit_prompts_again_after_the_warning_closes(cx: &mut TestAppContext) {
    let folder = std::env::temp_dir().join(format!("code-gpui-enospc-flat-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let (workbench, cx) = open(&folder, cx);
    let flat = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| (workbench.watch_errors)(&WatchError::new(WatchErrorKind::MaxFilesWatch)));
    hit_the_watch_limit(&workbench, cx);
    for _ in 0..2 {
        cx.run_until_parked();
        let [key] = prompts(&workbench, cx)[..] else { panic!("one prompt: {:?}", prompts(&workbench, cx)) };
        workbench.update_in(cx, |workbench, window, cx| workbench.close_notification(key, window, cx));
        flat(cx);
    }
    cx.run_until_parked();
    let shown = prompts(&workbench, cx).len();
    std::fs::remove_dir_all(&folder).unwrap();
    assert_eq!(shown, 1);
}

/// notificationService.ts `neverShowAgain` (WORKSPACE scope): Don't Show Again closes the warning and is kept in
/// workspace storage.
#[gpui::test]
fn dont_show_again_closes_the_warning_and_is_kept_for_the_workspace(cx: &mut TestAppContext) {
    let folder = std::env::temp_dir().join(format!("code-gpui-enospc-never-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let (workbench, cx) = open(&folder, cx);
    hit_the_watch_limit(&workbench, cx);
    cx.run_until_parked();
    let [key] = prompts(&workbench, cx)[..] else { panic!("one prompt: {:?}", prompts(&workbench, cx)) };
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_notifications.runSecondaryAction", vec![json!(key), json!(0)], window, cx)));
    assert!(prompts(&workbench, cx).is_empty(), "Don't Show Again closes the notification");
    workbench.read_with(cx, |workbench, _| {
        assert_eq!(workbench.workspace_storage.lock().unwrap().get(IGNORE_ENOSPC_KEY), Some("true"));
        assert_eq!(workbench.profile_storage.lock().unwrap().get(IGNORE_ENOSPC_KEY), None, "workspace scope");
    });
    std::fs::remove_dir_all(&folder).unwrap();
}

/// Set by the test that runs the ignored one in a user namespace it made (files' watcher tests use the same marker).
#[cfg(target_os = "linux")]
const UNSHARED: &str = "RSCODE_TEST_IN_NEW_USER_NAMESPACE";

/// The workspace watch meets the watch limit for real at startup: the error `Watcher::watch` returns reaches the
/// window, which prompts once main.rs has restored the workspace storage. Linux: in a user namespace whose
/// `max_inotify_watches` is 0 (the host's limit is untouched).
#[cfg(target_os = "linux")]
#[test]
fn a_watch_that_failed_at_startup_prompts() {
    if !std::process::Command::new("unshare").args(["-r", "true"]).status().is_ok_and(|status| status.success()) {
        return eprintln!("skipped: no unprivileged user namespace");
    }
    let inner = "workbench::workspace_watcher::tests::a_watch_that_failed_at_startup_prompts_in_a_user_namespace";
    let output = std::process::Command::new("unshare").arg("-r").arg(std::env::current_exe().unwrap()).args(["--exact", inner, "--ignored"]).env(UNSHARED, "1").output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success() && stdout.contains("1 passed"), "{stdout}{}", String::from_utf8_lossy(&output.stderr));
}

#[cfg(target_os = "linux")]
#[gpui::test]
#[ignore = "run by a_watch_that_failed_at_startup_prompts inside a user namespace"]
fn a_watch_that_failed_at_startup_prompts_in_a_user_namespace(cx: &mut TestAppContext) {
    assert!(std::env::var_os(UNSHARED).is_some(), "run only by the test above: it would lower the limit of this user namespace");
    std::fs::write("/proc/sys/user/max_inotify_watches", "0").unwrap();
    let folder = std::env::temp_dir().join(format!("code-gpui-enospc-fresh-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let (workbench, cx) = open(&folder, cx);
    workbench.update(cx, |workbench, _| workbench.restore_workspace_state(Arc::new(Mutex::new(storage::Storage::in_memory()))));
    cx.run_until_parked();
    let prompted = prompts(&workbench, cx).len();
    std::fs::remove_dir_all(&folder).unwrap();
    assert_eq!(prompted, 1);
}

/// main.rs starts the watcher before it restores the workspace storage: an error the watch met at once is answered
/// with the restored storage.
#[gpui::test]
fn dont_show_again_of_an_earlier_session_holds_for_a_watch_that_failed_at_startup(cx: &mut TestAppContext) {
    let mut restored = storage::Storage::in_memory();
    restored.set(IGNORE_ENOSPC_KEY, "true".into());
    let folder = std::env::temp_dir().join(format!("code-gpui-enospc-restored-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let (workbench, cx) = open(&folder, cx);
    hit_the_watch_limit(&workbench, cx);
    workbench.update(cx, |workbench, _| workbench.restore_workspace_state(Arc::new(Mutex::new(restored))));
    cx.run_until_parked();
    let shown = prompts(&workbench, cx);
    std::fs::remove_dir_all(&folder).unwrap();
    assert!(shown.is_empty());
}

/// workspaceWatcher.ts `onDidWatchError` with EUNKNOWN (parcelWatcher.ts `onUnexpectedError`): a sticky, silent
/// warning with Reload.
#[gpui::test]
fn an_unexpected_watcher_error_offers_a_reload(cx: &mut TestAppContext) {
    let folder = std::env::temp_dir().join(format!("code-gpui-eunknown-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let (workbench, cx) = open(&folder, cx);
    let on_error = workbench.read_with(cx, |workbench, _| workbench.text_files.watcher.as_ref().unwrap().error_handler().unwrap());
    on_error(&WatchError::generic("Unexpected error: read failed (EUNKNOWN)"));
    cx.run_until_parked();
    const STOPPED: &str = "File changes watcher stopped unexpectedly. A reload of the window may enable the watcher again unless the workspace cannot be watched for file changes.";
    let stopped = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.notifications.model.items.iter().filter(|item| item.message.raw == STOPPED).map(|item| item.key).collect::<Vec<_>>());
    let [key] = stopped(cx)[..] else { panic!("one warning: {:?}", stopped(cx)) };
    workbench.read_with(cx, |workbench, _| {
        let item = workbench.notifications.model.item(key).unwrap();
        assert!(item.sticky());
        assert_eq!(item.severity, Severity::Warning);
        assert_eq!(item.priority, Priority::Silent);
        assert_eq!(item.primary.iter().map(|action| (action.id.as_str(), action.label.as_str())).collect::<Vec<_>>(), [(RELOAD_WINDOW, "Reload")]);
    });
    std::fs::remove_dir_all(&folder).unwrap();
}

/// workspaceWatcher.ts `onDidWatchError` with a folder inotify refuses (no read permission): the error reaches the
/// window's `onDidWatchError`, the window and the extension host session go on, and the session still gets the
/// changes of the folder after it from the window's watcher (mainThreadFileSystemEventService.ts, `FileChanges`).
#[cfg(unix)]
#[gpui::test]
fn a_folder_that_cannot_be_watched_ends_neither_the_window_nor_the_session(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt;

    let root = std::env::temp_dir().join(format!("code-gpui-watch-denied-{}", std::process::id()));
    let denied = root.join("denied");
    let watched = root.join("watched");
    std::fs::create_dir_all(&denied).unwrap();
    std::fs::create_dir_all(&watched).unwrap();
    std::fs::set_permissions(&denied, std::fs::Permissions::from_mode(0o000)).unwrap();
    let readable = std::fs::read_dir(&denied).is_ok();
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    // A path it cannot stat (a NUL byte) is suspended without an error (parcelWatcher.ts `isPathValid`); the refused
    // folder comes before the watched one.
    let mut workspace = config::workspace::Workspace::folder(PathBuf::from("/nonexistent/fol\0der"));
    for folder in [&denied, &watched] {
        workspace.folders.push(config::workspace::WorkspaceFolder::file(folder.clone(), folder.file_name().unwrap().to_string_lossy().into_owned()));
    }
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), root.join("user"), Some(workspace.clone()))));
    let (errors, reported) = std::sync::mpsc::channel::<String>();
    let errors = Mutex::new(errors);
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), Some(workspace), Languages::new(&[]), settings.clone(), HostSync::new(std::sync::mpsc::channel().0), cx);
        let window_errors = workbench.watch_errors.clone();
        workbench.watch_errors = Arc::new(move |error: &WatchError| {
            errors.lock().unwrap().send(error.to_string()).unwrap();
            window_errors(error);
        });
        workbench
    });
    // The watcher's thread wakes the window from outside the test scheduler.
    cx.executor().allow_parking();
    workbench.update(cx, |workbench, cx| workbench.start_file_watcher(cx));
    // extension_host_start.rs `run_session`: the session takes the workspace's changes from the window's watcher.
    let mut session = workbench.read_with(cx, |workbench, _| {
        exthost::main_thread_files::MainThreadFiles::new(&workbench.file_changes, &[], settings, exthost::Inbox::default().waker(), workbench.watch_errors.clone())
    });
    let file = watched.join("a.txt");
    let mut seen = false;
    for _ in 0..100 {
        std::fs::write(&file, "x").unwrap();
        std::thread::sleep(Duration::from_millis(50));
        if session.take_events().iter().any(|event| event.to_string().contains("a.txt")) {
            seen = true;
            break;
        }
    }
    cx.run_until_parked();
    let window_watches = workbench.read_with(cx, |workbench, _| workbench.text_files.watcher.as_ref().map(|watcher| watcher.roots().len()));
    std::fs::set_permissions(&denied, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    // Root, and FSEvents, watch the folder anyway.
    if cfg!(target_os = "linux") && !readable {
        let reported: Vec<String> = reported.try_iter().collect();
        assert_eq!(reported.len(), 1, "the refused folder reaches onDidWatchError once: {reported:?}");
        assert!(reported[0].contains("denied"), "{reported:?}");
    }
    assert_eq!(window_watches, Some(3), "the window's watcher goes on with every folder");
    assert!(seen, "the session gets the changes of the folder after the refused one");
}

/// A mount that does not answer never ends its walk, and the queue waits for it (rscode#1079): here a listener holds the
/// queue in the first request of the first change, and "stuck" leaves in the second.
#[gpui::test]
fn a_folder_that_leaves_while_the_queue_is_busy_does_not_hold_the_others(cx: &mut TestAppContext) {
    let root = std::env::temp_dir().join(format!("code-gpui-stuck-folder-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for folder in ["a", "b/stuck", "c", "slow", "stuck"] {
        std::fs::create_dir_all(root.join(folder)).unwrap();
    }
    let mut held_back = Vec::new();
    let cases: [(&str, &[&str], usize, &[&str], usize, &[&str]); 3] = [
        ("starting", &["a"], 0, &["stuck", "c"], 1, &["a", "c"]),
        ("behind another", &["a"], 0, &["slow", "stuck", "c"], 2, &["a", "c", "slow"]),
        ("covered until b left", &["a", "b", "b/stuck"], 1, &[], 1, &["a"]),
    ];
    for (case, opened, removed, added, stuck, left) in cases {
        let file = root.join(format!("{case}.code-workspace"));
        let folders: Vec<_> = opened.iter().map(|folder| json!({ "path": folder })).collect();
        std::fs::write(&file, json!({ "folders": folders }).to_string()).unwrap();
        let (workbench, cx) = open_workspace(config::workspace::Workspace::open(file), root.join(format!("user {case}")), cx);
        let (held, holding) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let released = Mutex::new(Some(released));
        let _subscription = workbench.read_with(cx, |workbench, _| {
            workbench.text_files.watcher.as_ref().unwrap().roots();
            workbench.file_changes.subscribe(move |_| {
                let first = released.lock().unwrap().take();
                if let Some(released) = first {
                    held.send(()).unwrap();
                    let _ = released.recv_timeout(Duration::from_secs(20));
                }
            })
        });
        workbench.update_in(cx, |workbench, window, cx| {
            let added = added.iter().map(|folder| file_folder_to_add(root.join(folder), None)).collect();
            workbench.update_workspace_folders(1, removed, added, false, window, cx).unwrap();
            holding.recv_timeout(Duration::from_secs(10)).unwrap();
            workbench.update_workspace_folders(stuck, 1, Vec::new(), false, window, cx).unwrap();
            let mut watched = workbench.text_files.watcher.as_ref().unwrap().roots();
            watched.sort();
            assert_eq!(watched, left.iter().map(|folder| root.join(folder)).collect::<Vec<_>>(), "{case}");
        });
        if release.send(()).is_err() {
            held_back.push(case);
        }
    }
    std::fs::remove_dir_all(&root).unwrap();
    assert!(held_back.is_empty(), "the folder that left held the others back: {held_back:?}");
}

/// The end of a watch starts those it covered, which would walk a folder that leaves in the same change.
#[gpui::test]
fn folders_that_leave_with_the_one_above_them_are_not_watched_again(cx: &mut TestAppContext) {
    let root = std::env::temp_dir().join(format!("code-gpui-leave-together-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for folder in ["a", "above/1/2/3/4"] {
        std::fs::create_dir_all(root.join(folder)).unwrap();
    }
    // Its path is shorter than the one that covers it. Windows has no such folder.
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("above/1"), root.join("s")).unwrap();
    let leaving = ["above", "above/1", "above/1/2", "above/1/2/3", "above/1/2/3/4", "s"];
    let file = root.join("w.code-workspace");
    let folders: Vec<_> = std::iter::once("a").chain(leaving).map(|folder| json!({ "path": folder })).collect();
    std::fs::write(&file, json!({ "folders": folders }).to_string()).unwrap();
    let (workbench, cx) = open_workspace(config::workspace::Workspace::open(file), root.join("user"), cx);
    let coverage_changes = Arc::new(Mutex::new(0));
    let counted = coverage_changes.clone();
    let _subscription = workbench.read_with(cx, |workbench, _| {
        workbench.text_files.watcher.as_ref().unwrap().roots();
        workbench.file_changes.subscribe(move |batch| {
            if batch.is_empty() {
                *counted.lock().unwrap() += 1;
            }
        })
    });
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.update_workspace_folders(1, leaving.len(), Vec::new(), false, window, cx).unwrap();
        assert_eq!(workbench.text_files.watcher.as_ref().unwrap().roots(), [root.join("a")]);
    });
    let coverage_changes = *coverage_changes.lock().unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    assert_eq!(coverage_changes, 1, "only the end of the folder above changes what is watched");
}

/// A folder added above another one reports what only the one below excludes.
#[gpui::test]
fn a_folder_added_above_another_one_reports_what_that_one_excludes(cx: &mut TestAppContext) {
    let root = std::env::temp_dir().join(format!("code-gpui-added-above-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for folder in ["above/below/.vscode", "above/below/excluded"] {
        std::fs::create_dir_all(root.join(folder)).unwrap();
    }
    std::fs::write(root.join("above/below/.vscode/settings.json"), r#"{ "files.watcherExclude": { "**/excluded/**": true } }"#).unwrap();
    let file = root.join("w.code-workspace");
    std::fs::write(&file, r#"{ "folders": [{ "path": "above/below" }] }"#).unwrap();
    let (workbench, cx) = open_workspace(config::workspace::Workspace::open(file), root.join("user"), cx);
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.update_workspace_folders(0, 0, vec![file_folder_to_add(root.join("above"), None)], false, window, cx).unwrap();
        assert_eq!(workbench.text_files.watcher.as_ref().unwrap().roots().len(), 2);
    });
    let (changes, reported) = std::sync::mpsc::channel();
    let _subscription = workbench.read_with(cx, |workbench, _| workbench.file_changes.subscribe(move |batch| _ = changes.send(batch.to_vec())));
    let written = root.join("above/below/excluded/a.txt");
    std::fs::write(&written, "x").unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let seen = std::iter::from_fn(|| reported.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())).ok()).any(|batch| batch.iter().any(|change| change.path == written));
    std::fs::remove_dir_all(&root).unwrap();
    assert!(seen, "the folder above does not report what the one below excludes");
}

/// workspaceWatcher.ts `onDidChangeWorkspaceFolders` and parcelWatcher.ts `doWatch`: a folder that is added or removed
/// leaves the watches of the others alone (rscode#1641).
#[gpui::test]
fn a_folder_change_keeps_the_watches_of_the_other_folders(cx: &mut TestAppContext) {
    let root = std::env::temp_dir().join(format!("code-gpui-folder-change-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for folder in ["a/sub", "b"] {
        std::fs::create_dir_all(root.join(folder)).unwrap();
    }
    let file = root.join("w.code-workspace");
    std::fs::write(&file, r#"{ "folders": [{ "path": "a" }] }"#).unwrap();
    let (workbench, cx) = open_workspace(config::workspace::Workspace::open(file), root.join("user"), cx);
    let watcher = |workbench: &Workbench| workbench.text_files.watcher.as_ref().map(Watcher::roots).unwrap();
    // Only this watcher has it: another one would report to the window's handler.
    let handler: OnError = Arc::new(|_: &_| {});
    let before = workbench.read_with(cx, |workbench, _| {
        workbench.text_files.watcher.as_ref().unwrap().on_error(handler.clone());
        workbench.text_files.watched_folders.clone()
    });
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.update_workspace_folders(1, 0, vec![file_folder_to_add(root.join("b"), None)], false, window, cx).unwrap();
        let mut watched = watcher(workbench);
        watched.sort();
        assert_eq!(watched, [root.join("a"), root.join("b")]);
        workbench.update_workspace_folders(1, 1, Vec::new(), false, window, cx).unwrap();
        assert_eq!(watcher(workbench), [root.join("a")]);
    });
    workbench.read_with(cx, |workbench, _| {
        let same = workbench.text_files.watcher.as_ref().unwrap().error_handler().is_some_and(|current| Arc::ptr_eq(&current, &handler));
        assert!(same, "the folder change made another watcher");
        assert_eq!(workbench.text_files.watched_folders, before, "the first folder was watched again");
    });
    assert!(reports(&workbench, &root.join("a/sub/a.txt"), cx), "the first folder still reports its changes");
    std::fs::remove_dir_all(&root).unwrap();
}

/// Writes `file` and waits until the window's watcher publishes its change.
fn reports(workbench: &gpui::Entity<Workbench>, file: &Path, cx: &mut VisualTestContext) -> bool {
    let (changes, reported) = std::sync::mpsc::channel();
    let _subscription = workbench.read_with(cx, |workbench, _| workbench.file_changes.subscribe(move |batch| _ = changes.send(batch.to_vec())));
    std::fs::write(file, "x").unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    std::iter::from_fn(|| reported.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())).ok()).any(|batch| batch.iter().any(|change| change.path == file))
}

/// workspaceWatcher.ts `onDidChangeConfiguration`: `files.watcherExclude` and `files.watcherInclude` apply without a
/// reload (rscode#1644). An include is relative to the folder or an absolute path inside it.
#[gpui::test]
fn the_watcher_settings_apply_without_a_reload(cx: &mut TestAppContext) {
    let root = std::env::temp_dir().join(format!("code-gpui-watcher-settings-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let folder = root.join("a");
    let outside = root.join("outside");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::create_dir_all(outside.join("sub")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, folder.join("link")).unwrap();
    let (workbench, cx) = open_workspace(config::workspace::Workspace::folder(folder.clone()), root.join("user"), cx);
    let set = |key: &str, value: serde_json::Value, cx: &mut VisualTestContext| {
        workbench.update(cx, |workbench, cx| {
            let before = workbench.model_creation_options();
            let change = workbench.settings.lock().unwrap().update_value(key, Some(&value), config::service::Target::User, None, &[]).unwrap();
            workbench.configuration_changed(&change, before, cx);
            let mut watched: Vec<_> = workbench.text_files.watched_folders.keys().cloned().collect();
            watched.sort();
            let mut roots = workbench.text_files.watcher.as_ref().unwrap().roots();
            roots.sort();
            assert_eq!(roots, watched.iter().map(|(path, _)| path.clone()).collect::<Vec<_>>());
            watched
        })
    };
    let watched = set("files.watcherExclude", json!({ "**/build/**": true, "**/kept/**": false }), cx);
    let [(path, excludes)] = &watched[..] else { panic!("one watch: {watched:?}") };
    assert_eq!(path, &folder);
    assert!(excludes.contains(&"**/build/**".to_owned()) && !excludes.contains(&"**/kept/**".to_owned()), "{excludes:?}");
    let includes = json!(["", ".", "link/", "./x/../link", folder.join("inside"), outside]);
    let paths: Vec<_> = set("files.watcherInclude", includes, cx).into_iter().map(|(path, _)| path).collect();
    assert_eq!(paths, [folder.clone(), folder.join("inside"), folder.join("link")]);
    #[cfg(unix)]
    {
        let written = folder.join("link/sub/a.txt");
        assert!(reports(&workbench, &written, cx), "a folder that is a symbolic link reports its changes");
    }
    assert_eq!(set("files.watcherInclude", json!([]), cx), watched);
    std::fs::remove_dir_all(&root).unwrap();
}
