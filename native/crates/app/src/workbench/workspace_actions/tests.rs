use std::path::{Path, PathBuf};

use exthost::scan::scan_extension;
use gpui::{TestAppContext, VisualTestContext};
use serde_json::{Value, json};

use crate::commands::Outcome;
use crate::host_sync::HostSync;
use crate::languages::Languages;
use crate::theme::load_theme;
use crate::workbench::Workbench;

/// An empty window whose user settings are `settings`, over a fresh `rscode-open-<name>` folder holding
/// `project/a.txt`.
fn workbench_with<'a>(name: &str, settings: &str, cx: &'a mut TestAppContext) -> (PathBuf, gpui::Entity<Workbench>, &'a mut VisualTestContext) {
    let dir = std::env::temp_dir().join(format!("rscode-open-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    std::fs::create_dir_all(dir.join("project")).unwrap();
    std::fs::write(dir.join("project/a.txt"), "a").unwrap();
    std::fs::write(dir.join("User/settings.json"), settings).unwrap();
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None)));
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx));
    (dir, workbench, cx)
}

/// A `file` uri as the extension host sends it.
fn uri(path: &Path) -> Value {
    json!({ "scheme": "file", "authority": "", "path": path.to_string_lossy() })
}

fn run(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext, command: &str, args: Vec<Value>) -> Result<Value, Value> {
    let outcome = workbench.update_in(cx, |workbench, window, cx| workbench.execute_command(command, args, window, cx));
    cx.run_until_parked();
    match outcome {
        Outcome::Ready(result) => result,
        Outcome::Pending(_) => panic!("{command} answers at once"),
    }
}

/// Every open window's workspace location (`None` for an empty one), sorted.
fn window_folders(cx: &mut VisualTestContext) -> Vec<Option<PathBuf>> {
    let windows: Vec<_> = cx.windows().into_iter().filter_map(|handle| handle.downcast::<Workbench>()).collect();
    let mut folders: Vec<_> = windows.into_iter().filter_map(|handle| handle.read_with(cx, |workbench, _| workbench.workspace_location()).ok()).collect();
    folders.sort();
    folders
}

/// The active editor's file in the window on `folder` (`None` for an empty window).
fn active_file_in(folder: Option<&Path>, cx: &mut VisualTestContext) -> Option<PathBuf> {
    let windows: Vec<_> = cx.windows().into_iter().filter_map(|handle| handle.downcast::<Workbench>()).collect();
    let found = windows.into_iter().find(|handle| handle.read_with(cx, |workbench, _| workbench.workspace_location().as_deref() == folder).unwrap_or(false));
    found.unwrap().read_with(cx, |workbench, _| workbench.editors.active().map(|editor| editor.document().path.clone())).unwrap()
}

/// editorDropTarget.ts and dnd.ts `handleWorkspaceDrop`: a plain drop over text opens the folder.
#[gpui::test]
fn folder_dropped_on_text_opens_the_workspace(cx: &mut TestAppContext) {
    check_folder_drop("drop-text", "{}", false, cx);
}

#[gpui::test]
fn folder_dropped_on_text_respects_open_folders_in_new_window(cx: &mut TestAppContext) {
    check_folder_drop("drop-new", r#"{ "window.openFoldersInNewWindow": "on" }"#, true, cx);
}

fn check_folder_drop(name: &str, settings: &str, new_window: bool, cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with(name, settings, cx);
    let project = dir.join("project");
    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(project.join("a.txt"), true, window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    let lines = cx.debug_bounds("editor-view-lines").unwrap();
    let position = lines.origin + gpui::point(gpui::px(4.), gpui::px(8.));
    let paths = gpui::ExternalPaths(vec![project.clone()].into());
    cx.simulate_event(gpui::FileDropEvent::Entered { position, paths });
    cx.simulate_event(gpui::FileDropEvent::Pending { position });
    cx.simulate_event(gpui::FileDropEvent::Submit { position });
    cx.run_until_parked();
    if new_window {
        assert_eq!(window_folders(cx), [None, Some(project)]);
        assert_eq!(workbench.read_with(cx, |workbench, _| workbench.editors.group_ids_mru().len()), 1);
    } else {
        assert_eq!(window_folders(cx), [Some(project)]);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// workspaceCommands.ts `vscode.openFolder` with `forceReuseWindow` (windowsMainService.ts `shouldOpenNewWindow`):
/// the folder replaces this window even with `window.openFoldersInNewWindow` on.
#[gpui::test]
fn open_folder_forced_into_this_window_replaces_it(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("reuse", r#"{ "window.openFoldersInNewWindow": "on" }"#, cx);
    run(&workbench, cx, "vscode.openFolder", vec![uri(&dir.join("project")), json!({ "forceReuseWindow": true })]).unwrap();
    assert_eq!(window_folders(cx), [Some(dir.join("project"))]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `vscode.openFolder`'s `filesToOpen` open in the folder's window, and with both `forceNewWindow` and
/// `forceReuseWindow` the reuse wins (`shouldOpenNewWindow`).
#[gpui::test]
fn open_folder_opens_its_files_and_reuse_wins_over_new(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("reuse-wins", "{}", cx);
    let options = json!({ "forceNewWindow": true, "forceReuseWindow": true, "filesToOpen": [uri(&dir.join("project/a.txt"))] });
    run(&workbench, cx, "vscode.openFolder", vec![uri(&dir.join("project")), options]).unwrap();
    assert_eq!(window_folders(cx), [Some(dir.join("project"))], "this window is replaced, no new one opens");
    assert_eq!(active_file_in(Some(&dir.join("project")), cx), Some(dir.join("project/a.txt")));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A boolean second argument is `forceNewWindow`: the folder opens next to this window.
#[gpui::test]
fn open_folder_with_true_opens_a_new_window(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("new", "{}", cx);
    run(&workbench, cx, "vscode.openFolder", vec![uri(&dir.join("project")), json!(true)]).unwrap();
    assert_eq!(window_folders(cx), [None, Some(dir.join("project"))]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// windowsMainService.ts `doOpen`: a window already on the folder takes the files, even when this window would be
/// reused, and no second window opens on it.
#[gpui::test]
fn open_folder_already_open_elsewhere_goes_to_that_window(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("elsewhere", "{}", cx);
    run(&workbench, cx, "vscode.openFolder", vec![uri(&dir.join("project")), json!(true)]).unwrap();
    let options = json!({ "forceReuseWindow": true, "filesToOpen": [uri(&dir.join("project/a.txt"))] });
    run(&workbench, cx, "vscode.openFolder", vec![uri(&dir.join("project")), options]).unwrap();
    assert_eq!(window_folders(cx), [None, Some(dir.join("project"))]);
    assert_eq!(active_file_in(Some(&dir.join("project")), cx), Some(dir.join("project/a.txt")));
    assert_eq!(active_file_in(None, cx), None, "this window keeps nothing of it");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `shouldOpenNewWindow` of `OpenContext.API`: with `window.openFilesInNewWindow` `default` an extension's file opens
/// in a new window except on macOS, and `off` keeps it in this window everywhere.
#[gpui::test]
fn open_folder_of_a_file_follows_the_api_default(cx: &mut TestAppContext) {
    for (setting, new_window) in [("default", !cfg!(target_os = "macos")), ("off", false)] {
        let (dir, workbench, cx) = workbench_with(&format!("api-{setting}"), &format!(r#"{{ "window.openFilesInNewWindow": "{setting}" }}"#), cx);
        let file = dir.join("project/a.txt");
        let before = cx.windows().len();
        run(&workbench, cx, "vscode.openFolder", vec![uri(&file)]).unwrap();
        let here = workbench.read_with(cx, |workbench, _| workbench.editors.active().map(|editor| editor.document().path.clone()));
        match new_window {
            true => assert_eq!((cx.windows().len() - before, here), (1, None), "{setting}"),
            false => assert_eq!((cx.windows().len() - before, here), (0, Some(file)), "{setting}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// windowsMainService.ts `resolveOpenable`: a `fileUri` is a file even when it is a workspace file
/// (`forceOpenWorkspaceAsFile`).
#[gpui::test]
fn open_folder_opens_a_workspace_file_among_its_files_as_a_file(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("workspace-as-file", "{}", cx);
    let workspace = dir.join("project/w.code-workspace");
    std::fs::write(&workspace, r#"{ "folders": [{ "path": "." }] }"#).unwrap();
    run(&workbench, cx, "vscode.openFolder", vec![uri(&dir.join("project")), json!({ "filesToOpen": [uri(&workspace)] })]).unwrap();
    assert_eq!(window_folders(cx), [Some(dir.join("project"))]);
    assert_eq!(active_file_in(Some(&dir.join("project")), cx), Some(workspace));
    let _ = std::fs::remove_dir_all(&dir);
}

/// fileCommands.ts `openWindowCommand`: an `untitled` workspace uri is `<untitledWorkspacesHome>/<path>/workspace.json`,
/// which opens as the new window's workspace.
#[gpui::test]
fn open_folder_of_an_untitled_workspace_opens_its_file(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("untitled", "{}", cx);
    let user_data = dir.join("user-data");
    let file = user_data.join("Workspaces/1234/workspace.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, json!({ "folders": [{ "path": dir.join("project").to_string_lossy() }] }).to_string()).unwrap();
    cx.update(|_, cx| {
        let shared_storage = std::sync::Arc::new(std::sync::Mutex::new(storage::Storage::in_memory()));
        cx.set_global(crate::AppState { args: Vec::new(), runtime: exthost::Runtime::Bun, user_data: user_data.clone(), app_root: dir.clone(), builtins: Vec::new(), user_extensions_folder: dir.join("extensions"), shared_storage });
    });
    run(&workbench, cx, "vscode.openFolder", vec![json!({ "scheme": "untitled", "authority": "", "path": "1234" }), json!(true)]).unwrap();
    assert_eq!(window_folders(cx), [None, Some(file)]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// workspacesManagementMainService.ts `isWorkspacePath` takes only a file under `untitledWorkspacesHome` for an untitled
/// workspace: a user's own `Workspaces/<id>/workspace.json` elsewhere opens as a file.
#[gpui::test]
fn open_folder_of_a_workspace_json_outside_user_data_opens_it_as_a_file(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("notes", "{}", cx);
    let file = dir.join("notes").join("Workspaces").join("1234").join("workspace.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "{}").unwrap();
    run(&workbench, cx, "vscode.openFolder", vec![uri(&file), json!({ "forceReuseWindow": true })]).unwrap();
    assert_eq!(window_folders(cx), [None]);
    assert_eq!(active_file_in(None, cx), Some(file));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A folder of another scheme opens as a virtual workspace: its URI, not a local folder at its path.
#[gpui::test]
fn open_folder_of_another_scheme_opens_a_virtual_workspace(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("scheme", "{}", cx);
    let opened = |cx: &mut VisualTestContext| {
        let windows: Vec<_> = cx.windows().into_iter().filter_map(|handle| handle.downcast::<Workbench>()).collect();
        let mut opened: Vec<_> = windows.into_iter().filter_map(|handle| handle.read_with(cx, |workbench, _| workbench.workspace().map(|workspace| (workspace.folders[0].uri().scheme.clone(), workspace.is_virtual()))).ok()).collect();
        opened.sort();
        opened
    };
    // A local window on the same path is not the memfs folder's window.
    run(&workbench, cx, "vscode.openFolder", vec![uri(&dir), json!({ "forceReuseWindow": true })]).unwrap();
    let memfs = json!({ "scheme": "memfs", "authority": "", "path": dir.to_string_lossy() });
    let new_window = cx.windows().into_iter().find_map(|handle| handle.downcast::<Workbench>()).unwrap();
    new_window.update(cx, |workbench, window, cx| drop(workbench.execute_command("vscode.openFolder", vec![memfs, json!({ "forceNewWindow": true })], window, cx))).unwrap();
    cx.run_until_parked();
    assert_eq!(opened(cx), [Some(("file".to_owned(), false)), Some(("memfs".to_owned(), true))]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `vscode.openFolder` without a uri: `_files.pickFolderAndOpen` with its `forceNewWindow`.
#[gpui::test]
fn open_folder_without_a_uri_picks_one_for_a_new_window(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("pick", r#"{ "files.simpleDialog.enable": true }"#, cx);
    run(&workbench, cx, "vscode.openFolder", vec![Value::Null, json!(true)]).unwrap();
    let folder = dir.join("project").join("").to_string_lossy().into_owned();
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.with_current_quick_input(window, cx, |input| input.edit_input(|input_box| input_box.set_value(folder.clone())));
    });
    cx.run_until_parked();
    run(&workbench, cx, "workbench.action.acceptSelectedQuickOpenItem", vec![]).unwrap();
    assert_eq!(window_folders(cx), [None, Some(dir.join("project"))], "the picked folder opens next to this window");
    let _ = std::fs::remove_dir_all(&dir);
}

/// windowsMainService.ts `onUNCHostNotAllowed`: the request waits for the host prompt (`doExtractPathsFromAPI` resolves
/// every path first), then an allowed UNC folder opens as a folder with the command's own options, so a
/// `forceReuseWindow` folder still replaces this window and takes all the files, a workspace file among them as a file.
#[cfg(unix)]
#[gpui::test]
fn open_folder_on_an_allowed_unc_host_keeps_its_options(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("unc", r#"{ "window.openFoldersInNewWindow": "on", "window.dialogStyle": "custom" }"#, cx);
    std::fs::write(dir.join("project/b.code-workspace"), "{}").unwrap();
    // `//tmp/...` is `/tmp/...` on macOS and Linux, and a path on UNC host `tmp` to the check.
    let unc = PathBuf::from(format!("/{}", dir.join("project").display()));
    let host = dir.join("project").components().nth(1).unwrap().as_os_str().to_str().unwrap().to_owned();
    let on_host = |path: &Path| json!({ "scheme": "file", "authority": host, "path": path.to_string_lossy().strip_prefix(&format!("//{host}")).unwrap() });
    files::unc::restrict_unc_access_on_this_thread(Some(&[]));
    let files = json!([uri(&dir.join("project/a.txt")), on_host(&unc.join("b.code-workspace"))]);
    run(&workbench, cx, "vscode.openFolder", vec![on_host(&unc), json!({ "forceReuseWindow": true, "filesToOpen": files })]).unwrap();
    let shown = workbench.read_with(cx, |workbench, _| workbench.dialogs.iter().map(|shown| shown.dialog.message.clone()).collect::<Vec<_>>());
    assert_eq!(shown, [format!("The host '{host}' was not found in the list of allowed hosts. Do you want to allow it anyway?")]);
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.editors.editors.len()), 0, "nothing opens before the answer");
    workbench.update(cx, |workbench, cx| workbench.close_custom_dialog(0, cx));
    cx.run_until_parked();
    assert_eq!(window_folders(cx), [Some(unc.clone())], "Allow replaces this window");
    let handle = cx.windows().into_iter().find_map(|handle| handle.downcast::<Workbench>()).unwrap();
    let opened = handle.read_with(cx, |workbench, _| workbench.editors.editors.iter().map(|editor| editor.document().path.clone()).collect::<Vec<_>>()).unwrap();
    assert_eq!(opened, [dir.join("project/a.txt"), unc.join("b.code-workspace")]);
    files::unc::restrict_unc_access_on_this_thread(None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// windowsMainService.ts `onUNCHostNotAllowed`: after Allow every path on the host is resolved again, so a folder among
/// the files on the same host opens as a folder too (one prompt for the host).
#[cfg(unix)]
#[gpui::test]
fn open_folder_with_two_folders_on_an_allowed_unc_host_opens_both_as_folders(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("unc-two", r#"{ "window.dialogStyle": "custom" }"#, cx);
    std::fs::create_dir_all(dir.join("other")).unwrap();
    // `//tmp/...` is `/tmp/...` on macOS and Linux, and a path on UNC host `tmp` to the check.
    let unc = |name: &str| PathBuf::from(format!("/{}", dir.join(name).display()));
    let host = dir.components().nth(1).unwrap().as_os_str().to_str().unwrap().to_owned();
    let on_host = |path: &Path| json!({ "scheme": "file", "authority": host, "path": path.to_string_lossy().strip_prefix(&format!("//{host}")).unwrap() });
    files::unc::restrict_unc_access_on_this_thread(Some(&[]));
    run(&workbench, cx, "vscode.openFolder", vec![on_host(&unc("project")), json!({ "forceReuseWindow": true, "filesToOpen": [on_host(&unc("other"))] })]).unwrap();
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.dialogs.len()), 1, "one prompt for the host");
    workbench.update(cx, |workbench, cx| workbench.close_custom_dialog(0, cx));
    cx.run_until_parked();
    assert_eq!(window_folders(cx), [Some(unc("other")), Some(unc("project"))]);
    files::unc::restrict_unc_access_on_this_thread(None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `shouldOpenNewWindow`: an extension development window ignores `window.openFilesInNewWindow`, so an extension's
/// file opens by the API default (a new window except on macOS), as with `default`.
#[gpui::test]
fn open_folder_of_a_file_in_an_extension_development_window_ignores_the_setting(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("development", r#"{ "window.openFilesInNewWindow": "off" }"#, cx);
    workbench.update(cx, |workbench, _| workbench.development = Some(exthost::extension_development::ExtensionDevelopment { extension_path: dir.join("extension"), tests_path: None }));
    run(&workbench, cx, "vscode.openFolder", vec![uri(&dir.join("project/a.txt"))]).unwrap();
    let expected = match cfg!(target_os = "macos") {
        true => vec![None],
        false => vec![None, None],
    };
    assert_eq!(window_folders(cx), expected);
    let _ = std::fs::remove_dir_all(&dir);
}

/// workspaceCommands.ts `vscode.newWindow` -> windowsMainService.ts `openEmptyWindow`: a new empty window, opened
/// after the invoking window's update (as New Window).
#[gpui::test]
fn new_window_opens_an_empty_window(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("new-window", "{}", cx);
    let during = workbench.update_in(cx, |workbench, window, cx| {
        let before = cx.windows().len();
        drop(workbench.execute_command("vscode.newWindow", vec![], window, cx));
        cx.windows().len() - before
    });
    assert_eq!(during, 0, "nothing opens inside the invoking window's update");
    cx.run_until_parked();
    assert_eq!(window_folders(cx), [None, None]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `vscode.newWindow({ reuseWindow: true })`: `forceReuseWindow`, so this window is replaced by an empty one.
#[gpui::test]
fn new_window_with_reuse_empties_this_window(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("new-window-reuse", "{}", cx);
    run(&workbench, cx, "vscode.openFolder", vec![uri(&dir.join("project")), json!({ "forceReuseWindow": true })]).unwrap();
    assert_eq!(window_folders(cx), [Some(dir.join("project"))]);
    let folder_window = cx.windows().into_iter().find_map(|handle| handle.downcast::<Workbench>()).unwrap();
    let outcome = folder_window.update(cx, |workbench, window, cx| workbench.execute_command("vscode.newWindow", vec![json!({ "reuseWindow": true })], window, cx)).unwrap();
    drop(outcome);
    cx.run_until_parked();
    assert_eq!(window_folders(cx), [None]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// workspaceCommands.ts forwards `forceProfile` and `forceTempProfile` to windowsMainService.ts
/// `resolveProfileForBrowserWindow`: the window the folder opens in gets that profile, a new one or this one replaced.
#[gpui::test]
fn open_folder_opens_its_window_with_the_forced_profile(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("profile", "{}", cx);
    std::fs::create_dir_all(dir.join("other")).unwrap();
    run(&workbench, cx, "vscode.openFolder", vec![uri(&dir.join("project")), json!({ "forceNewWindow": true, "forceProfile": "Work" })]).unwrap();
    run(&workbench, cx, "vscode.openFolder", vec![uri(&dir.join("other")), json!({ "forceReuseWindow": true, "forceTempProfile": true })]).unwrap();
    let windows: Vec<_> = cx.windows().into_iter().filter_map(|handle| handle.downcast::<Workbench>()).collect();
    let mut profiles: Vec<_> = windows.into_iter().filter_map(|handle| handle.read_with(cx, |workbench, _| (workbench.workspace_location(), workbench.cli_profile.name.clone(), workbench.cli_profile.temp)).ok()).collect();
    profiles.sort();
    assert_eq!(profiles, [(Some(dir.join("other")), None, true), (Some(dir.join("project")), Some("Work".to_owned()), false)]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `noRecentEntry` (windowsMainService.ts `open` `addRecentlyOpened`): the files `vscode.openFolder` opens stay out of
/// the recently opened.
#[gpui::test]
fn open_folder_without_a_recent_entry_leaves_the_history_alone(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("no-recent", "{}", cx);
    let recent_files = |workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| crate::recently_opened::load(&mut workbench.shared_storage.lock().unwrap()).files.len());
    let before = recent_files(&workbench, cx);
    run(&workbench, cx, "vscode.openFolder", vec![uri(&dir.join("project/a.txt")), json!({ "noRecentEntry": true })]).unwrap();
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.editors.active().map(|editor| editor.document().path.clone())), Some(dir.join("project/a.txt")));
    assert_eq!(recent_files(&workbench, cx), before);
    let _ = std::fs::remove_dir_all(&dir);
}

/// `resolveOpenable` takes a `file` uri's path through `doResolveFilePath` (extpath.ts `sanitizeFilePath`):
/// `vscode.openFolder` of `project/` comes to the window on `project`, and a recent folder stored as `project/` opens
/// `project`.
#[gpui::test]
fn an_opened_or_recent_folder_with_a_trailing_separator_is_sanitized(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("sanitized", "{}", cx);
    for path in ["project", "project/", "project/."] {
        run(&workbench, cx, "vscode.openFolder", vec![uri(&dir.join(path)), json!(true)]).unwrap();
    }
    assert_eq!(window_folders(cx).len(), 2, "one window on the folder");
    let recent = json!({ "folderUri": crate::uri::Uri::file(&dir.join("project").join("").to_string_lossy()).to_string(false) });
    // The `fsPath` of the stored URI: Windows reads the drive letter back in lower case (windows_state.rs `scratch`).
    let stored = PathBuf::from(crate::uri::Uri::file(&dir.join("project").to_string_lossy()).fs_path());
    assert_eq!(super::recent_openable(&recent).path().as_os_str(), stored.as_os_str());
    let _ = std::fs::remove_dir_all(&dir);
}

/// windowActions.ts `OpenRecentAction` (Ctrl+R) picks with `contextKey: inRecentFilesPicker`, so Ctrl+R again runs
/// `quickOpenNavigateNextInRecentFilesPicker` (Ctrl+Shift+R the previous one): the list moves on and releasing Ctrl
/// accepts the pick (`quickInputService.navigate` with the command's keys).
#[gpui::test]
fn ctrl_r_again_in_open_recent_moves_on_and_releasing_ctrl_accepts(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("recent-navigate", "{}", cx);
    workbench.update(cx, |workbench, _| {
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), dir.join("keybindings.json"));
        let files = ["one.txt", "two.txt", "three.txt"].map(|name| crate::recently_opened::entry(crate::recently_opened::Kind::File, &dir.join("project").join(name), None));
        crate::recently_opened::add(&mut workbench.shared_storage.lock().unwrap(), files.to_vec());
    });
    let focused = |workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext| {
        workbench.read_with(cx, |workbench, _| workbench.quick_inputs.current().map(|input| input.focused.map(|row| input.rows[row].item.label.clone()).unwrap_or_default()))
    };
    // Ctrl+R on every platform, macOS included.
    let (open, next, previous) = ("ctrl-r", "ctrl-r", "ctrl-shift-r");
    cx.simulate_modifiers_change(gpui::Modifiers::control());
    cx.simulate_keystrokes(open);
    cx.run_until_parked();
    let first = focused(&workbench, cx).expect("Open Recent shows");
    let context = workbench.update_in(cx, |workbench, window, _| workbench.key_context(window));
    assert_eq!(context["inRecentFilesPicker"], json!(true));
    cx.simulate_keystrokes(next);
    cx.run_until_parked();
    let second = focused(&workbench, cx).expect("still showing");
    assert_ne!(first, second, "Ctrl+R again moves on");
    cx.simulate_modifiers_change(gpui::Modifiers::control_shift());
    cx.simulate_keystrokes(previous);
    cx.run_until_parked();
    assert_eq!(focused(&workbench, cx), Some(first), "Ctrl+Shift+R moves back");
    cx.simulate_modifiers_change(gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(focused(&workbench, cx), None, "releasing Ctrl accepts");
    let _ = std::fs::remove_dir_all(dir);
}

/// workspacesHistoryMainService.ts `macOSRecentDocumentsUpdater`: 800 ms after a change the Dock's recent documents
/// (App Exposé, the Dock menu) are the existing folders after the files; Clear Recently Opened empties them.
#[cfg(target_os = "macos")]
#[gpui::test]
fn the_dock_follows_the_recently_opened_list_after_800_ms(cx: &mut TestAppContext) {
    use crate::recently_opened::{Kind, add, clear, entry};
    let (dir, workbench, cx) = workbench_with("dock", "{}", cx);
    let (project, file) = (dir.join("project"), dir.join("project/a.txt"));
    let change = |cx: &mut VisualTestContext, edit: &dyn Fn(&mut storage::Storage)| {
        workbench.update_in(cx, |workbench, window, cx| {
            edit(&mut workbench.shared_storage.lock().unwrap());
            workbench.recently_opened_changed(window, cx);
        });
        cx.run_until_parked();
    };
    let dock = |cx: &mut VisualTestContext| cx.read(|cx| cx.try_global::<super::DockDocuments>().and_then(|dock| dock.sent.clone()));
    change(cx, &|shared| add(shared, vec![entry(Kind::Folder, &dir.join("gone"), None), entry(Kind::Folder, &project, None), entry(Kind::File, &file, None)]));
    cx.executor().advance_clock(std::time::Duration::from_millis(799));
    cx.run_until_parked();
    assert_eq!(dock(cx), None, "not before the delay");
    cx.executor().advance_clock(std::time::Duration::from_millis(1));
    cx.run_until_parked();
    assert_eq!(dock(cx), Some(vec![(file, false), (project, true)]));
    change(cx, &|shared| clear(shared));
    cx.executor().advance_clock(std::time::Duration::from_millis(800));
    cx.run_until_parked();
    assert_eq!(dock(cx), Some(vec![]));
    let _ = std::fs::remove_dir_all(&dir);
}

/// labels.ts `splitRecentLabel`: the Welcome page's Recent list and Open Recent show a Windows path's name with its
/// parent beside it (win32 `basename` and `dirname`), not the whole path followed by `.`.
#[test]
fn recent_labels_split_into_name_and_parent_like_labels_ts() {
    let split = |label: &str| super::split_recent_label(label);
    let pair = |name: &str, parent: &str| (name.to_string(), parent.to_string());
    // Windows paths take win32 `basename`/`dirname`: no "." parent after the whole path.
    assert_eq!(split(r"D:\work\src\app"), pair("app", r"D:\work\src"));
    assert_eq!(split(r"D:\work"), pair("work", r"D:\"));
    assert_eq!(split(r"C:\"), pair(r"C:\", ""));
    assert_eq!(split(r"C:\a\b\"), pair("b", r"C:\a"));
    assert_eq!(split(r"\\server\share\dir"), pair("dir", r"\\server\share\"));
    assert_eq!(split(r"D:\a\b (Workspace)"), pair("b (Workspace)", r"D:\a"));
    assert_eq!(split("/home/u/project"), pair("project", "/home/u"));
    assert_eq!(split("/project/"), pair("project", "/"));
    assert_eq!(split("/"), pair("/", ""));
    assert_eq!(split("project"), pair("project", "."));
    assert_eq!(split("/home/u/project [SSH: host]"), pair("project [SSH: host]", "/home/u"));
}

#[test]
fn open_recent_picks_show_the_icon_theme_icon_of_their_kind() {
    use crate::recently_opened::{Kind, entry};
    let icons = |kind, path: &Path| {
        let item = super::recent_pick(&entry(kind, path, None), 0, None);
        (item.file_icon, item.folder_icon, item.root_folder_icon)
    };
    let dir = std::env::temp_dir();
    let (folder, workspace, file) = (dir.join("app"), dir.join("app.code-workspace"), dir.join("app").join("main.rs"));
    assert_eq!(icons(Kind::Folder, &folder), (Some(folder.clone()), true, false));
    assert_eq!(icons(Kind::Workspace, &workspace), (Some(workspace.clone()), false, true));
    assert_eq!(icons(Kind::File, &file), (Some(file.clone()), false, false));
}
