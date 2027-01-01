use std::path::Path;
use std::sync::{Arc, Mutex};

use config::registry::Registry;
use config::service::Settings;
use config::workspace::{Workspace, WorkspaceFolder};
use exthost::scan::scan_extension;
use gpui::TestAppContext;
use serde_json::json;

use crate::commands::Outcome;
use crate::editor::TextDocument;
use crate::host_sync::HostSync;
use crate::languages::Languages;
use crate::terminal::ShellLaunchConfig;
use crate::theme::load_theme;
use crate::uri::Uri;
use crate::workbench::Workbench;
use crate::workbench::opener::Target;
use crate::workbench::window_title::default_title;
use crate::workbench::workspace_editing::{file_folder_to_add, uri_folder_to_add, workspace_folders_to_remove};

/// mainThreadWorkspace.ts `$getWorkspaceFolderLocations`: once the host asks, each folder's one location (itself)
/// goes to it, now and after each folder change; a new host asks again.
#[gpui::test]
fn workspace_folder_locations_go_to_the_host_once_it_asks(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("rscode-folder-locations-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for folder in ["User", "a", "b"] {
        std::fs::create_dir_all(dir.join(folder)).unwrap();
    }
    let file = dir.join("w.code-workspace");
    std::fs::write(&file, r#"{ "folders": [{ "path": "a" }] }"#).unwrap();
    let workspace = Workspace::open(file);
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), Some(workspace.clone()))));
    let (sender, messages) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), Some(workspace), Languages::new(&[]), settings, HostSync::new(sender), cx));
    cx.run_until_parked();
    let locations = || messages.try_iter().filter(|message| message.method == "$acceptWorkspaceFolderLocations").map(|message| message.args[0][0].clone()).collect::<Vec<_>>();
    let add_b = |cx: &mut gpui::VisualTestContext| drop(workbench.update_in(cx, |workbench, window, cx| workbench.update_workspace_folders(1, 0, vec![file_folder_to_add(dir.join("b"), None)], false, window, cx)));
    let ask = |cx: &mut gpui::VisualTestContext| {
        let request = exthost::session::ForwardedRequest { req: 1, proxy: "MainThreadWorkspace", method: "$getWorkspaceFolderLocations".into(), args: Vec::new() };
        drop(workbench.update_in(cx, |workbench, window, cx| workbench.handle_host_request(request, window, cx)));
    };
    let location = |name: &str| {
        let uri = exthost::scan::file_uri(&dir.join(name));
        json!({ "folder": uri, "locations": [{ "uri": uri, "name": name }] })
    };

    ask(cx);
    assert_eq!(locations(), [location("a")]);
    ask(cx);
    assert!(locations().is_empty(), "asked once");
    add_b(cx);
    assert_eq!(locations(), [location("a"), location("b")]);

    workbench.update(cx, |workbench, cx| workbench.stop_extension_host(cx));
    drop(workbench.update_in(cx, |workbench, window, cx| workbench.update_workspace_folders(1, 1, Vec::new(), false, window, cx)));
    assert!(locations().is_empty(), "a new host has not asked");
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn folders_added_and_removed_in_a_workspace_reach_its_file_the_explorer_settings_and_host(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-workspace-editing-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for folder in ["User", "a", "b/.vscode", "c"] {
        std::fs::create_dir_all(dir.join(folder)).unwrap();
    }
    std::fs::write(dir.join("b/.vscode/settings.json"), r#"{ "files.trimFinalNewlines": true }"#).unwrap();
    let file = dir.join("w.code-workspace");
    std::fs::write(&file, "{\n\t\"folders\": [\n\t\t{\n\t\t\t\"path\": \"a\"\n\t\t}\n\t]\n}").unwrap();
    let workspace = Workspace::open(file.clone());
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), Some(workspace.clone()))));
    let (sender, messages) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), Some(workspace), Languages::new(&[]), settings.clone(), HostSync::new(sender), cx));
    cx.run_until_parked();
    _ = messages.try_iter().count();
    let folder_names = |cx: &mut gpui::VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.workspace().unwrap().folders.iter().map(|folder| folder.name.clone()).collect::<Vec<_>>());

    let added = workbench.update_in(cx, |workbench, window, cx| workbench.update_workspace_folders(1, 0, vec![file_folder_to_add(dir.join("b/"), Some("B".into())), file_folder_to_add(dir.join("a"), None)], false, window, cx));
    assert_eq!(added, Ok(()));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "{\n\t\"folders\": [\n\t\t{\n\t\t\t\"path\": \"a\"\n\t\t},\n\t\t{\n\t\t\t\"name\": \"B\",\n\t\t\t\"path\": \"b\"\n\t\t}\n\t]\n}");
    assert_eq!(folder_names(cx), ["a", "B"]);
    let mut watched = workbench.read_with(cx, |workbench, _| workbench.text_files.watcher.as_ref().map(files::watcher::Watcher::roots)).unwrap();
    watched.sort();
    assert_eq!(watched, [dir.join("a"), dir.join("b")]);
    let overrides = config::configuration::Overrides { resource: Some(&dir.join("b/x.txt")), ..Default::default() };
    assert_eq!(settings.lock().unwrap().get_value(Some("files.trimFinalNewlines"), &overrides), Some(json!(true)), "the added folder's settings apply");
    let sent: Vec<_> = messages.try_iter().filter(|message| matches!(message.method, "$acceptWorkspaceData" | "setWorkspaceFolders")).collect();
    let [search_folders, data] = &sent[..] else { panic!("one folder update for the session, one for the host: {}", sent.len()) };
    assert_eq!((&data.args[0]["folders"][1]["name"], &data.args[1]), (&json!("B"), &json!(1)), "WorkbenchMode.Editor");
    let delivered: Vec<_> = search_folders.args.iter().filter_map(exthost::session::folder_of_data).collect();
    assert_eq!(delivered, workbench.read_with(cx, |workbench, _| workbench.workspace().unwrap().folders.clone()), "the session's search folders are the workspace's");

    let removed = workbench.update_in(cx, |workbench, window, cx| workbench.update_workspace_folders(1, 1, Vec::new(), false, window, cx));
    assert_eq!(removed, Ok(()));
    assert_eq!(folder_names(cx), ["a"]);
    assert_eq!(settings.lock().unwrap().get_value(Some("files.trimFinalNewlines"), &overrides), Some(json!(false)));
    // workspaceWatcher.test.ts (1.150.0 #350718): a folder removed after Add Folder is no longer watched.
    let watched = workbench.read_with(cx, |workbench, _| workbench.text_files.watcher.as_ref().map(files::watcher::Watcher::roots));
    assert_eq!(watched, Some(vec![dir.join("a")]));

    std::fs::write(&file, r#"{ "folders": [{ "path": "a" }, { "path": "c" }] }"#).unwrap();
    workbench.update(cx, |workbench, cx| workbench.reload_changed_settings_files(cx));
    assert_eq!(folder_names(cx), ["a", "c"], "an edit of the workspace file on disk changes the folders");

    // workspaceCommands.ts PICK_WORKSPACE_FOLDER_COMMAND_ID: each folder shows the theme's ROOT_FOLDER icon.
    let icons = workbench.update_in(cx, |workbench, window, cx| {
        workbench.execute_command("workbench.action.removeRootFolder", Vec::new(), window, cx);
        let picker = workbench.quick_inputs.current().expect("the folder picker shows");
        assert_eq!(picker.placeholder.as_deref(), Some("Select workspace folder"));
        let mut icons = Vec::new();
        for entry in picker.items() {
            if let crate::quick_input::Entry::Item(item) = entry {
                icons.push((item.file_icon.clone(), item.root_folder_icon));
            }
        }
        icons
    });
    assert_eq!(icons, [(Some(dir.join("a")), true), (Some(dir.join("c")), true)]);

    std::fs::remove_file(&file).unwrap();
    let error = workbench.update_in(cx, |workbench, window, cx| workbench.add_workspace_folders(vec![file_folder_to_add(dir.join("b"), None)], None, window, cx)).unwrap_err();
    assert!(error.contains(file.to_str().unwrap()), "the failed workspace file, not the selected folder: {error}");
}

/// fileCommands.ts REMOVE_ROOT_FOLDER_COMMAND_ID with a folder's URI, then configurationService.ts `doUpdateFolders`:
/// both compare with `extUri.isEqual`, so on Linux, whose disk provider is `PathCaseSensitive`, only the folder in the
/// argument's case leaves; elsewhere both entries are one folder.
#[gpui::test]
fn removing_a_root_takes_the_folder_in_the_arguments_path_case_only(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("rscode-two-case-roots-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for folder in ["User", "Folder", "folder"] {
        std::fs::create_dir_all(dir.join(folder)).unwrap();
    }
    let file = dir.join("w.code-workspace");
    std::fs::write(&file, json!({ "folders": [{ "path": "Folder" }, { "path": "folder" }] }).to_string()).unwrap();
    let workspace = Workspace::open(file);
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), Some(workspace.clone()))));
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), Some(workspace), Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx));
    cx.run_until_parked();
    let folder_names = |cx: &mut gpui::VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.workspace().unwrap().folders.iter().map(|folder| folder.name.clone()).collect::<Vec<_>>());
    let (opened, left) = if cfg!(target_os = "linux") { (vec!["Folder", "folder"], vec!["folder"]) } else { (vec!["Folder"], Vec::new()) };
    assert_eq!(folder_names(cx), opened);
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("removeRootFolder", vec![Uri::file(&dir.join("Folder").to_string_lossy()).to_json()], window, cx)));
    cx.run_until_parked();
    assert_eq!(folder_names(cx), left);
    std::fs::remove_dir_all(dir).unwrap();
}

/// mainThreadWorkspace.ts `$updateWorkspaceFolders` with a folder of a file system provider (the fsprovider sample's
/// `memfs:/`): the workspace file stores it by its URI and the window has it as a folder of that scheme.
#[gpui::test]
fn an_extension_adds_a_folder_of_its_file_system_provider(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("rscode-provider-folder-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for folder in ["User", "a"] {
        std::fs::create_dir_all(dir.join(folder)).unwrap();
    }
    let file = dir.join("w.code-workspace");
    std::fs::write(&file, r#"{ "folders": [{ "path": "a" }] }"#).unwrap();
    let workspace = Workspace::open(file.clone());
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), Some(workspace.clone()))));
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), Some(workspace), Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx));
    cx.run_until_parked();

    let args = [json!("vscode.memfs"), json!(0), json!(0), json!([{ "uri": { "$mid": 1, "scheme": "memfs", "path": "/" }, "name": "MemFS" }])];
    // The folder change restarts the file watcher, whose thread reports to the test scheduler.
    cx.executor().allow_parking();
    let added = workbench.update_in(cx, |workbench, window, cx| workbench.api_update_workspace_folders(&args, window, cx));
    assert!(matches!(added, Outcome::Ready(Ok(_))));
    let stored: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(stored["folders"], json!([{ "name": "MemFS", "uri": "memfs:/" }, { "path": "a" }]));
    let folders = workbench.read_with(cx, |workbench, _| workbench.workspace().unwrap().folders.iter().map(|folder| (folder.name.clone(), folder.uri().scheme.clone())).collect::<Vec<_>>());
    assert_eq!(folders, [("MemFS".to_string(), "memfs".to_string()), ("a".to_string(), "file".to_string())]);
    // `updateFolders` removes a trailing separator: `memfs:/x/` is stored as `memfs:/x`.
    let args = [json!("vscode.memfs"), json!(2), json!(0), json!([{ "uri": { "$mid": 1, "scheme": "memfs", "path": "/x/" } }])];
    let added = workbench.update_in(cx, |workbench, window, cx| workbench.api_update_workspace_folders(&args, window, cx));
    assert!(matches!(added, Outcome::Ready(Ok(_))));
    let stored: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(stored["folders"][2], json!({ "uri": "memfs:/x" }));
    std::fs::remove_dir_all(dir).unwrap();
}

/// nativeWorkspaceEditingService.ts `enterWorkspace`: a folder added to a folder window enters an untitled workspace
/// in the same window, its storage carried over and the extension host restarted; Save Workspace As then enters the
/// saved file and deletes the untitled one.
#[gpui::test]
fn adding_a_folder_enters_an_untitled_workspace_in_the_same_window(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("rscode-enter-workspace-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for folder in ["user-data/User", "a", "b", "extensions"] {
        std::fs::create_dir_all(dir.join(folder)).unwrap();
    }
    let user_data = dir.join("user-data");
    let workspace = Workspace::folder(dir.join("a"));
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), user_data.join("User"), Some(workspace.clone()))));
    let (sender, messages) = std::sync::mpsc::channel();
    cx.update(|cx| {
        let shared_storage = Arc::new(Mutex::new(storage::Storage::in_memory()));
        cx.set_global(crate::AppState { args: Vec::new(), runtime: exthost::Runtime::Bun, user_data: user_data.clone(), app_root: dir.clone(), builtins: Vec::new(), user_extensions_folder: dir.join("extensions"), shared_storage });
    });
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), Some(workspace), Languages::new(&[]), settings.clone(), HostSync::new(sender), cx));
    workbench.update(cx, |workbench, _| workbench.workspace_storage.lock().unwrap().set("memento/sample", "kept".into()));
    cx.run_until_parked();
    _ = messages.try_iter().count();

    let added = workbench.update_in(cx, |workbench, window, cx| workbench.add_workspace_folders(vec![file_folder_to_add(dir.join("b"), None)], None, window, cx));
    assert_eq!(added, Ok(()));
    // The folder change restarts the file watcher, whose thread reports to the test scheduler.
    cx.executor().allow_parking();
    cx.run_until_parked();
    let (file, folders, title) = workbench.read_with(cx, |workbench, _| {
        let workspace = workbench.workspace().unwrap();
        (workspace.file.clone(), workspace.folders.iter().map(|folder| folder.fs_path().to_path_buf()).collect::<Vec<_>>(), workbench.window_title())
    });
    let untitled = file.expect("the window entered a workspace");
    assert!(untitled.starts_with(user_data.join("Workspaces")), "{}", untitled.display());
    assert_eq!(folders, [dir.join("a"), dir.join("b")]);
    assert_eq!(title, default_title("Untitled (Workspace)"));
    assert_eq!(settings.lock().unwrap().workspace.as_ref().and_then(|workspace| workspace.file.clone()), Some(untitled.clone()));
    assert!(messages.try_iter().any(|message| message.method == "stopExtensionHost"), "the old extension host was stopped");
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.extension_host_starts), 1, "a new extension host started");
    let id = exthost::session::workspace_id(&Workspace::open(untitled.clone()));
    let stored = storage::Storage::open(&user_data.join("User/workspaceStorage").join(&id).join("state.vscdb"));
    assert_eq!(stored.get("memento/sample"), Some("kept"), "the workspace storage moved with its data");

    let target = dir.join("saved.code-workspace");
    workbench.update_in(cx, |workbench, window, cx| workbench.save_workspace_as(target.clone(), window, cx));
    cx.run_until_parked();
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.workspace().unwrap().file.clone()), Some(target.clone()));
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.window_title()), default_title("saved (Workspace)"));
    assert!(!untitled.exists(), "entering the saved workspace deletes the untitled one");
    assert_eq!(cx.update(|_, cx| cx.windows().len()), 1);
}

/// abstractWorkspaceEditingService.ts `updateFolders`: replacing the folder of a single-folder window (one of any
/// scheme: `includesSingleFolderWorkspace` is `extUri.isEqual` with its folder) creates an untitled workspace of the
/// folder added, not of both.
fn replacing_the_single_folder(name: &str, window_on: impl Fn(&Path) -> Workspace, cx: &mut TestAppContext) -> Vec<String> {
    let replace = |dir: &Path, workbench: &mut Workbench, window: &mut gpui::Window, cx: &mut gpui::Context<Workbench>| workbench.update_workspace_folders(0, 1, vec![file_folder_to_add(dir.join("b"), None)], true, window, cx);
    changing_the_folders_of(name, window_on, replace, cx).1
}

/// The test's `<dir>`, the folder names after `change` in a window of `window_on(<dir>/a)` and the paths its workspace
/// file stores.
fn changing_the_folders_of(name: &str, window_on: impl Fn(&Path) -> Workspace, change: impl FnOnce(&Path, &mut Workbench, &mut gpui::Window, &mut gpui::Context<Workbench>) -> Result<(), String>, cx: &mut TestAppContext) -> (std::path::PathBuf, Vec<String>, Vec<String>) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("rscode-replace-single-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for folder in ["user-data/User", "a", "b", "extensions"] {
        std::fs::create_dir_all(dir.join(folder)).unwrap();
    }
    let user_data = dir.join("user-data");
    let workspace = window_on(&dir.join("a"));
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), user_data.join("User"), Some(workspace.clone()))));
    cx.update(|cx| {
        let shared_storage = Arc::new(Mutex::new(storage::Storage::in_memory()));
        cx.set_global(crate::AppState { args: Vec::new(), runtime: exthost::Runtime::Bun, user_data: user_data.clone(), app_root: dir.clone(), builtins: Vec::new(), user_extensions_folder: dir.join("extensions"), shared_storage })
    });
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), Some(workspace), Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx));
    cx.run_until_parked();
    let changed = workbench.update_in(cx, |workbench, window, cx| change(&dir, workbench, window, cx));
    assert_eq!(changed, Ok(()));
    cx.executor().allow_parking();
    cx.run_until_parked();
    let (names, file) = workbench.read_with(cx, |workbench, _| {
        let workspace = workbench.workspace().unwrap();
        (workspace.folders.iter().map(|folder| folder.name.clone()).collect(), workspace.file.clone())
    });
    let stored: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(file.expect("the window entered a workspace")).unwrap()).unwrap();
    let paths = stored["folders"].as_array().unwrap().iter().map(|folder| folder["path"].as_str().unwrap().to_owned()).collect();
    // Windows cannot remove a folder while the live workbench holds a file in it.
    let _ = std::fs::remove_dir_all(&dir);
    (dir, names, paths)
}

#[gpui::test]
fn replacing_the_folder_of_a_window_enters_a_workspace_of_the_new_folder_only(cx: &mut TestAppContext) {
    assert_eq!(replacing_the_single_folder("file", |path| Workspace::folder(path.to_path_buf()), cx), ["b"]);
}

#[gpui::test]
fn replacing_the_folder_of_another_scheme_enters_a_workspace_of_the_new_folder_only(cx: &mut TestAppContext) {
    let vfs = |_: &Path| Workspace::folder_uri(Uri::new("vscode-vfs", "github", "/a", "", "").unwrap());
    assert_eq!(replacing_the_single_folder("vfs", vfs, cx), ["b"]);
}

/// `$updateWorkspaceFolders` adds a `file` folder as the folder pickers do, every trailing separator removed: `b//`
/// enters the untitled workspace as `b` (upstream `removeTrailingPathSeparator` takes one `/` off and stores `b/`).
#[gpui::test]
fn an_extension_adds_a_file_folder_without_its_trailing_separators(cx: &mut TestAppContext) {
    let add = |dir: &Path, workbench: &mut Workbench, window: &mut gpui::Window, cx: &mut gpui::Context<Workbench>| {
        let mut uri = Uri::file(&dir.join("b").to_string_lossy());
        uri.path.push_str("//");
        match workbench.api_update_workspace_folders(&[json!("x"), json!(1), json!(0), json!([{ "uri": uri.to_json() }])], window, cx) {
            Outcome::Ready(added) => added.map(drop).map_err(|error| error.to_string()),
            _ => Err("not ready".into()),
        }
    };
    let (dir, names, paths) = changing_the_folders_of("extension-file", |path| Workspace::folder(path.to_path_buf()), add, cx);
    assert_eq!(names, ["a", "b"]);
    let uris: Vec<String> = paths.iter().map(|path| Uri::file(path).to_string(false)).collect();
    assert_eq!(uris, ["a", "b"].map(|folder| Uri::file(&dir.join(folder).to_string_lossy()).to_string(false)));
}

/// abstractWorkspaceEditingService.ts `createAndEnterWorkspace` and `saveWorkspaceAs`: a window on a profile other
/// than the default gives it to the untitled workspace it creates and to the file it saves the workspace as.
#[gpui::test]
fn a_new_workspace_keeps_the_window_profile(cx: &mut TestAppContext) {
    use crate::user_data_profile::UserDataProfilesService;
    let user_data = crate::workbench::user_data_profile::tests::profiles_service(&crate::test_name(), cx);
    let dir = user_data.join("folders");
    std::fs::create_dir_all(dir.join("a")).unwrap();
    cx.update(|cx| {
        let shared_storage = Arc::new(Mutex::new(storage::Storage::in_memory()));
        cx.set_global(crate::AppState { args: Vec::new(), runtime: exthost::Runtime::Bun, user_data: user_data.clone(), app_root: dir.clone(), builtins: Vec::new(), user_extensions_folder: dir.join("extensions"), shared_storage });
    });
    let mut request = crate::WindowRequest::default();
    request.profile.name = Some("Work".into());
    let handle = cx.update(|cx| crate::workbench::user_data_profile::tests::open_window(request, cx));
    let profile_of = |file: &Path, cx: &mut TestAppContext| {
        let workspace = storage::profiles::WorkspaceId::Uri(crate::editor_history::file_uri_string(file));
        cx.read(|cx| cx.global::<UserDataProfilesService>().profiles.profile_for_workspace(&workspace).map(|profile| profile.name.clone()))
    };

    handle.update(cx, |workbench, window, cx| workbench.create_and_enter_workspace(vec![file_folder_to_add(dir.join("a"), None)], None, window, cx)).unwrap();
    // The folder change restarts the file watcher, whose thread reports to the test scheduler.
    cx.executor().allow_parking();
    cx.run_until_parked();
    let untitled = handle.read_with(cx, |workbench, _| workbench.workspace().unwrap().file.clone().unwrap()).unwrap();
    assert_eq!(profile_of(&untitled, cx).as_deref(), Some("Work"));

    let target = dir.join("saved.code-workspace");
    handle.update(cx, |workbench, window, cx| workbench.save_workspace_as(target.clone(), window, cx)).unwrap();
    cx.run_until_parked();
    assert_eq!(profile_of(&target, cx).as_deref(), Some("Work"));
}

/// A workspace whose first folder is of another scheme (`vscode-vfs`) at a local path holding the files a disk reader
/// would find there, and a `file` folder holding the same files.
fn workbench_with_a_vfs_folder<'a>(name: &str, cx: &'a mut TestAppContext) -> (std::path::PathBuf, gpui::Entity<Workbench>, &'a mut gpui::VisualTestContext) {
    workbench_with_a_vfs_folder_and(name, &["folder"], cx)
}

/// `workbench_with_a_vfs_folder` with the `file` folders `local` after the vfs one.
fn workbench_with_a_vfs_folder_and<'a>(name: &str, local: &[&str], cx: &'a mut TestAppContext) -> (std::path::PathBuf, gpui::Entity<Workbench>, &'a mut gpui::VisualTestContext) {
    let folders: Vec<&str> = std::iter::once("vfs").chain(local.iter().copied()).collect();
    workbench_with_folders(name, &folders, json!({}), cx)
}

/// A workspace of `folders` in that order, `vfs` the folder of another scheme and the rest `file` folders, each a local
/// folder holding the same files, with these user settings.
fn workbench_with_folders<'a>(name: &str, folders: &[&str], user_settings: serde_json::Value, cx: &'a mut TestAppContext) -> (std::path::PathBuf, gpui::Entity<Workbench>, &'a mut gpui::VisualTestContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("rscode-vfs-folder-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    std::fs::write(dir.join("User/settings.json"), user_settings.to_string()).unwrap();
    for folder in folders {
        std::fs::create_dir_all(dir.join(folder).join(".vscode")).unwrap();
        std::fs::create_dir_all(dir.join(folder).join("sub")).unwrap();
        std::fs::write(dir.join(folder).join("sub/marker.json"), "{}").unwrap();
        std::fs::write(dir.join(folder).join(".vscode/extensions.json"), json!({ "recommendations": [format!("pub.{folder}")] }).to_string()).unwrap();
    }
    let tasks = json!({ "version": "2.0.0", "tasks": [{ "label": "ws", "type": "shell", "command": "echo" }] });
    std::fs::write(dir.join("w.code-workspace"), json!({ "folders": [], "tasks": tasks }).to_string()).unwrap();
    let folder = |name: &&str| match *name {
        "vfs" => config::workspace::WorkspaceFolder::new(Uri::new("vscode-vfs", "github", &Uri::file(&dir.join("vfs").to_string_lossy()).path, "", "").unwrap(), "vfs".into()),
        name => config::workspace::WorkspaceFolder::file(dir.join(name), name.into()),
    };
    let workspace = Workspace { file: Some(dir.join("w.code-workspace")), folders: folders.iter().map(folder).collect(), transient: false };
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), Some(workspace.clone()))));
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), Some(workspace), Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx));
    cx.run_until_parked();
    (dir, workbench, cx)
}

/// fileCommands.ts REMOVE_ROOT_FOLDER_COMMAND_ID over `getMultiSelectedResources`: the focused explorer's selected
/// rows that are roots, else the argument, else the active editor's resource, each compared to a folder's `uri` (the
/// scheme and the path): a file or an untitled model at a folder's path is not that folder.
#[gpui::test]
fn removing_roots_takes_the_focused_selection_and_never_an_editor_that_is_not_the_folder(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with_folders("selected-roots", &["vfs", "folder", "other"], json!({}), cx);
    let roots = |workbench: &gpui::Entity<Workbench>, cx: &mut gpui::VisualTestContext| workbench.update_in(cx, |workbench, window, _| workbench.selected_roots(&[], window).into_iter().map(|folder| folder.name).collect::<Vec<_>>());
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.folder.as_mut().unwrap().set_selection(&dir.join("folder"));
        window.focus(&workbench.explorer.focus.clone(), cx);
    });
    assert_eq!(roots(&workbench, cx), ["folder"], "the selected row is a root; the other roots are not");
    workbench.update_in(cx, |workbench, window, cx| window.focus(&workbench.editor_focus.clone(), cx));
    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(dir.join("other/sub/marker.json"), true, window, cx));
    cx.run_until_parked();
    assert_eq!(roots(&workbench, cx), Vec::<String>::new(), "a file in a folder is not a root");
    workbench.update_in(cx, |workbench, _, _| {
        let document = TextDocument::untitled(&dir.join("folder"), "", None, &workbench.languages, &workbench.settings.lock().unwrap());
        workbench.editors.open(document, false);
    });
    assert_eq!(roots(&workbench, cx), Vec::<String>::new(), "an untitled model at a root's path is not that root");
    // `extUri.isEqual` as with the argument: path case counts only on a `PathCaseSensitive` provider, the Linux disk.
    workbench.update_in(cx, |workbench, _, _| {
        let mut document = TextDocument::untitled(&dir.join("Folder"), "", None, &workbench.languages, &workbench.settings.lock().unwrap());
        document.scheme = "file".into();
        workbench.editors.open(document, false);
    });
    let other_case = if cfg!(target_os = "linux") { Vec::<String>::new() } else { vec!["folder".to_owned()] };
    assert_eq!(roots(&workbench, cx), other_case, "the active file editor compares as the argument does");
    let argument = workbench.update_in(cx, |workbench, window, _| workbench.selected_roots(&[Uri::file(&dir.join("Folder").to_string_lossy()).to_json()], window).into_iter().map(|folder| folder.name).collect::<Vec<_>>());
    assert_eq!(argument, other_case);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A folder of another scheme is read by its file system provider (none here), never from the disk at its path:
/// search, quick open's relative paths, the terminal and file dialog folders, debug, and the folder's
/// extension recommendations take the `file` folder only (searchService.ts by scheme, historyService.ts
/// `getLastActiveWorkspaceRoot(Schemas.file)`, workspaceExtensionsConfig.ts through the file service).
#[gpui::test]
fn disk_readers_leave_out_a_folder_of_another_scheme(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with_a_vfs_folder("readers", cx);
    let folder = dir.join("folder");
    let query = crate::search_editor::SearchConfiguration { query: "x".into(), ..Default::default() };
    let searched = workbench.read_with(cx, |workbench, _| workbench.text_query(&query).unwrap().folder_queries.into_iter().map(|folder_query| folder_query.folder).collect::<Vec<_>>());
    assert_eq!(searched, [folder.clone()], "ripgrep runs in the file folder only");
    let read = workbench.read_with(cx, |workbench, _| {
        let picks = crate::anything_quick_access::file_picks(&[], &crate::fuzzy_scorer::prepare_query("sub/marker.json"), &[], workbench.workspace(), "/home", &mut Default::default());
        let recommended: Vec<String> = workbench.extensions_configs().into_iter().flat_map(|config| config.recommendations.unwrap_or_default()).collect();
        (workbench.search_folders(), picks.into_iter().map(|pick| pick.path).collect::<Vec<_>>(), workbench.terminal_cwd_without_setting(), workbench.terminal_initial_cwd(), workbench.default_file_path(), workbench.workspace_folders(), recommended)
    });
    let (search_folders, picks, terminal_cwd, initial_cwd, dialog_path, debug_folders, recommended) = read;
    assert_eq!(search_folders, [folder.clone()], "search results group under the file folder only");
    assert_eq!(picks, [folder.join("sub/marker.json")], "a relative path is looked up in the file folder only");
    assert_eq!((terminal_cwd, initial_cwd), (folder.clone(), folder.clone()), "the terminal cwd is the first file folder");
    assert_eq!(dialog_path, folder, "a file dialog starts in the file folder");
    assert_eq!(debug_folders, [dir.join("folder")], "debug lists the file folder only");
    assert_eq!(recommended, ["pub.folder"], "extensions.json of the file folder only");
    // fileCommands.ts `revealResourcesInOS` keeps local resources (`toLocalFileUri`); REMOVE_ROOT_FOLDER_COMMAND_ID compares the selection with each folder's URI.
    let vfs = workbench.read_with(cx, |workbench, _| workbench.workspace().unwrap().folders[0].clone());
    let selected = workbench.update_in(cx, |workbench, window, _| {
        let args = [vfs.uri().to_json()];
        (workbench.paths_to_reveal(workbench.selected_resources(&args, true, window)), workbench.selected_roots(&args, window))
    });
    assert_eq!(selected, (Vec::new(), vec![vfs]), "Reveal in Finder never reveals the local folder at the vfs folder's path");
    let task_folders: Vec<_> = workbench.update(cx, |workbench, _| workbench.configured_tasks().into_iter().map(|task| task.workspace_folder).collect());
    assert_eq!(task_folders, [Some(folder)], "the workspace file's task gets the file folder only");
    std::fs::remove_dir_all(dir).unwrap();
}

/// `${workspaceFolder}` without a folder: terminalTaskSystem.ts `_executeCommand` gives a task `folders[0]`, of any
/// scheme; terminal.sendSequence.contribution.ts resolves against `getLastActiveWorkspaceRoot(Schemas.file)`, which
/// is none without a `file` folder.
#[gpui::test]
fn without_a_folder_a_task_takes_the_first_folder_and_send_sequence_a_file_folder(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with_a_vfs_folder("default-folder", cx);
    assert_eq!(send_workspace_folder(&dir.join("folder"), &workbench, cx), dir.join("folder").to_string_lossy(), "send sequence: the file folder");
    let vfs = workbench.read_with(cx, |workbench, _| workbench.workspace().unwrap().folders[0].fs_path().to_path_buf());
    let execution = json!({ "process": "rscode-no-such-task-process", "args": ["${workspaceFolder}"] });
    let task = crate::tasks::configuration::Task { id: "no-folder".into(), label: "no-folder".into(), execution: Some(execution), ..Default::default() };
    let args = workbench.update_in(cx, |workbench, window, cx| {
        drop(workbench.run_task(task, window, cx));
        let id = workbench.terminal_view.active_instance_id().unwrap();
        workbench.terminal_view.instance(id).unwrap().launch.args.clone()
    });
    assert_eq!(args, [vfs.to_string_lossy()], "a task: the first folder, the vfs one");
    std::fs::remove_dir_all(dir).unwrap();
    let (dir, workbench, cx) = workbench_with_folders("send-vfs-only", &["vfs"], json!({}), cx);
    // terminal.sendSequence.contribution.ts resolves only `if (instance)`: no terminal, no error.
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.terminal.sendSequence", vec![json!({ "text": "${workspaceFolder}" })], window, cx)));
    let notified = workbench.read_with(cx, |workbench, _| workbench.notifications.model.items.iter().map(|item| item.message.raw.clone()).collect::<Vec<_>>());
    assert_eq!(notified, Vec::<String>::new(), "no terminal: nothing resolved");
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.terminal.sendSequence", vec![], window, cx)));
    assert!(workbench.read_with(cx, |workbench, _| workbench.quick_inputs.current().is_none()), "no terminal: no sequence input");
    // variableResolver.ts `getFolderUri`: no `file` folder to resolve against, so the error and nothing sent.
    assert_eq!(send_workspace_folder(&dir, &workbench, cx), "", "send sequence: nothing without a file folder");
    let errors = workbench.update(cx, |workbench, _| workbench.notifications.model.items.drain(..).map(|item| item.message.raw).collect::<Vec<_>>());
    assert_eq!(errors, ["Variable workspaceFolder can not be resolved. Please open a folder."]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// historyService.ts `getLastActiveWorkspaceRoot` takes `getWorkspaceFolder` of the last editor: the nearest folder,
/// not the first one in the list that holds it.
#[gpui::test]
fn send_sequence_takes_the_nearest_folder_of_the_last_editor(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with_folders("nearest-root", &["folder", "folder/sub"], json!({}), cx);
    workbench.update(cx, |workbench, _| workbench.quick_access.editor_history.add(crate::editor_history::Recent::File(dir.join("folder/sub/sub/marker.json"))));
    assert_eq!(send_workspace_folder(&dir, &workbench, cx), dir.join("folder/sub").to_string_lossy());
    std::fs::remove_dir_all(dir).unwrap();
}

/// What `workbench.action.terminal.sendSequence` of `${workspaceFolder}` sends to a new active terminal.
fn send_workspace_folder(dir: &Path, workbench: &gpui::Entity<Workbench>, cx: &mut gpui::VisualTestContext) -> String {
    let received = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
    let sink = received.clone();
    workbench.update_in(cx, |workbench, window, cx| {
        let launch = ShellLaunchConfig { extension_pty: true, cwd: dir.to_path_buf(), ..Default::default() };
        let id = workbench.add_terminal_at(launch, crate::workbench::terminal_view::TerminalLocation::Panel { split_from: None }, window, cx);
        workbench.terminal_view.instance_mut(id).unwrap().process_input = Some(Box::new(move |data: &str| sink.borrow_mut().push_str(data)));
        workbench.terminal_view.set_active(id);
        drop(workbench.execute_command("workbench.action.terminal.sendSequence", vec![json!({ "text": "${workspaceFolder}" })], window, cx));
    });
    received.take()
}

/// startupPage.ts `tryOpenWalkthroughForFolder` compares the stored folder with the first folder's `uri.toString()`:
/// a walkthrough left for a local folder does not continue in a `vscode-vfs` folder at the same path.
#[gpui::test]
fn a_walkthrough_restores_in_the_folder_of_its_uri(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with_a_vfs_folder("walkthrough", cx);
    let vfs = workbench.read_with(cx, |workbench, _| workbench.workspace().unwrap().folders[0].uri().to_string(false));
    let restores = |folder: String, cx: &mut gpui::VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| {
            workbench.profile_storage.lock().unwrap().set("workbench.welcomePage.restorableWalkthroughs", json!({ "folder": folder }).to_string());
            workbench.open_restored_walkthrough(window, cx)
        })
    };
    assert!(!restores(crate::editor_history::file_uri_string(&dir.join("vfs")), cx), "the local folder at the same path is another folder");
    assert!(restores(vfs, cx), "the vscode-vfs folder's own URI");
    crate::workbench::text_files::tests::remove_workspace_from_disk(&workbench, &dir, cx);
}

/// The label, description and handle of each row the open quick pick shows.
fn picks(workbench: &gpui::Entity<Workbench>, cx: &mut gpui::VisualTestContext) -> Vec<(String, Option<String>, i64)> {
    workbench.read_with(cx, |workbench, _| {
        let input = workbench.quick_inputs.current().expect("a quick pick");
        input.order.iter().map(|row| &input.rows[*row].item).map(|item| (item.label.clone(), item.description.clone(), item.handle)).collect()
    })
}

/// The labels of `picks`.
fn labels(workbench: &gpui::Entity<Workbench>, cx: &mut gpui::VisualTestContext) -> Vec<String> {
    picks(workbench, cx).into_iter().map(|(label, _, _)| label).collect()
}

/// welcomePage.contribution.ts startup editor `readme`: a folder's README is read from the disk only for a `file`
/// folder.
#[gpui::test]
fn the_startup_readme_comes_from_a_file_folder_only(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with_a_vfs_folder("readme", cx);
    for folder in ["vfs", "folder"] {
        std::fs::write(dir.join(folder).join("README.txt"), "readme").unwrap();
    }
    workbench.update_in(cx, |workbench, window, cx| workbench.open_readme(window, cx));
    cx.run_until_parked();
    let open = |folder: &str, cx: &mut gpui::VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.editors.model("file", &dir.join(folder).join("README.txt")).is_some());
    assert_eq!((open("folder", cx), open("vfs", cx)), (true, false));
    std::fs::remove_dir_all(dir).unwrap();
}

/// snippetsService.ts workspace snippet files live in a folder's `.vscode` on the disk: Configure Snippets offers a
/// new file for the `file` folder only.
#[gpui::test]
fn configure_snippets_offers_a_file_folder_only(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with_a_vfs_folder("snippets", cx);
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.openSnippets", vec![], window, cx)));
    cx.run_until_parked();
    let new_files: Vec<String> = labels(&workbench, cx).into_iter().filter(|label| label.starts_with("New Snippets file for")).collect();
    assert_eq!(new_files, ["New Snippets file for 'folder'..."]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// taskService `_runConfigureTasks` and `$createTaskId`: a first folder of another scheme has no tasks.json on the
/// disk to open and is no task's folder.
#[gpui::test]
fn tasks_take_no_folder_of_another_scheme(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with_a_vfs_folder("tasks", cx);
    std::fs::write(dir.join("vfs/.vscode/tasks.json"), "{}").unwrap();
    workbench.update_in(cx, |workbench, window, cx| workbench.show_configure_tasks(Vec::new(), window, cx));
    cx.run_until_parked();
    assert_eq!(labels(&workbench, cx), ["Create tasks.json file from template"], "not Open: the vfs folder's tasks.json is not read from the disk");
    let dto = json!({ "name": "build", "definition": { "type": "npm", "script": "build" }, "source": { "label": "npm", "extensionId": "vscode.npm" }, "execution": { "commandLine": "npm run build" }, "problemMatchers": [] });
    let task = workbench.read_with(cx, |workbench, _| workbench.task_from_dto(&dto)).expect("a task");
    assert_eq!((task.label.as_str(), task.workspace_folder), ("npm: build", None));
    std::fs::remove_dir_all(dir).unwrap();
}

/// externalTerminal.contribution.ts `openNativeConsole`: a picked folder of another scheme is no cwd, the active
/// file's folder is.
#[gpui::test]
fn the_native_console_opens_in_the_active_file_folder_for_a_folder_of_another_scheme(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with_a_vfs_folder("console", cx);
    let file = dir.join("folder/sub/marker.json");
    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(file.clone(), true, window, cx));
    cx.run_until_parked();
    let cwd = workbench.update_in(cx, |workbench, window, cx| workbench.native_console_cwd(window, cx));
    cx.run_until_parked();
    assert_eq!(picks(&workbench, cx)[0].0, "vfs");
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.acceptSelectedQuickOpenItem", vec![], window, cx)));
    cx.run_until_parked();
    assert_eq!(futures::executor::block_on(cwd), Some(Some(dir.join("folder/sub"))));
    std::fs::remove_dir_all(dir).unwrap();
}

/// workspaceExtensionsConfig.ts reads and writes a folder's extensions.json through the file service: the folder
/// picks of Configure Recommended Extensions and of a recommendation toggle list the `file` folders only, each
/// with the handle of its extensions.json.
#[gpui::test]
fn recommendation_pickers_list_file_folders_only(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with_a_vfs_folder_and("recommend", &["folder", "other"], cx);
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.extensions.action.configureWorkspaceFolderRecommendedExtensions", vec![], window, cx)));
    cx.run_until_parked();
    assert_eq!(labels(&workbench, cx), ["folder", "other"]);
    for command in ["workbench.action.quickOpenSelectNext", "workbench.action.acceptSelectedQuickOpenItem"] {
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(command, vec![], window, cx)));
        cx.run_until_parked();
    }
    let extensions_file = dir.join("other/.vscode/extensions.json");
    assert!(workbench.read_with(cx, |workbench, _| workbench.editors.model("file", &extensions_file).is_some()), "the picked folder's extensions.json");
    workbench.update_in(cx, |workbench, window, cx| workbench.toggle_workspace_recommendation("pub.new", window, cx));
    cx.run_until_parked();
    let folder = || Some("Workspace Folder".to_owned());
    assert_eq!(picks(&workbench, cx), [("folder".into(), folder(), 0), ("other".into(), folder(), 1), ("Workspace".into(), None, 2)]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// workspaceExtensionsConfig.ts `pickWorkspaceOrFolders`: the toggle's picks are pickable (`canPickMany`), so
/// checking `other` and `Workspace` and accepting writes the recommendation to those two only.
#[gpui::test]
fn accepting_a_recommendation_toggle_pick_writes_the_checked_folder(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with_a_vfs_folder_and("recommend-accept", &["folder", "other"], cx);
    workbench.update_in(cx, |workbench, window, cx| workbench.toggle_workspace_recommendation("pub.new", window, cx));
    cx.run_until_parked();
    // The first SelectNext focuses `folder`, the second `other`, the third `Workspace`.
    let (next, toggle) = ("workbench.action.quickOpenSelectNext", "workbench.action.quickPickManyToggle");
    for command in [next, next, toggle, next, toggle, "workbench.action.acceptSelectedQuickOpenItem"] {
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(command, vec![], window, cx)));
        cx.run_until_parked();
    }
    let recommended = |folder: &str| crate::extension_recommendations::read_folder_config(&dir.join(folder)).recommendations.unwrap_or_default();
    assert_eq!(recommended("other"), ["pub.other", "pub.new"]);
    assert_eq!(recommended("folder"), ["pub.folder"]);
    let workspace = crate::extension_recommendations::read_workspace_file_config(&dir.join("w.code-workspace")).and_then(|config| config.recommendations);
    assert_eq!(workspace, Some(vec!["pub.new".to_owned()]));
    std::fs::remove_dir_all(dir).unwrap();
}

/// abstractTaskService.ts `_runConfigureTasks`: with only user tasks configured the template entry shows too
/// ("If the only configured tasks are user tasks, then we should also show the option to create from a template").
#[gpui::test]
fn configure_tasks_offers_the_template_with_user_tasks_only(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with_a_vfs_folder("user-tasks", cx);
    let user = crate::tasks::configuration::Task { label: "u".into(), source: json!({ "label": "User" }), ..Default::default() };
    workbench.update_in(cx, |workbench, window, cx| workbench.show_configure_tasks(vec![user], window, cx));
    cx.run_until_parked();
    assert_eq!(labels(&workbench, cx), ["u", "Create tasks.json file from template"]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// historyService.ts `getLastActiveWorkspaceRoot`: the folder of the active `file` editor, not the first folder.
#[gpui::test]
fn the_last_active_workspace_root_is_the_active_files_folder(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with_a_vfs_folder_and("active-root", &["folder", "other"], cx);
    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(dir.join("other/sub/marker.json"), true, window, cx));
    cx.run_until_parked();
    let root = workbench.read_with(cx, |workbench, _| workbench.last_active_workspace_root());
    assert_eq!(root, Some(dir.join("other").to_string_lossy().into_owned()));
    std::fs::remove_dir_all(dir).unwrap();
}

/// opener.contribution.ts `WorkbenchOpenerContribution`: a link to a folder inside the workspace reveals it in the
/// Explorer (`REVEAL_IN_EXPLORER_COMMAND_ID`).
#[gpui::test]
fn a_link_to_a_folder_in_the_workspace_reveals_it_in_the_explorer(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with_a_vfs_folder("folder-link", cx);
    let sub = dir.join("folder/sub");
    let target = Target::Uri(Uri::file(&sub.to_string_lossy()));
    let opened = workbench.update_in(cx, |workbench, window, cx| workbench.open_link(target, Default::default(), window, cx));
    cx.run_until_parked();
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.folder.as_ref().unwrap().focused.clone()), Some(sub));
    assert_eq!(futures::executor::block_on(opened).unwrap(), Ok(json!(true)));
    std::fs::remove_dir_all(dir).unwrap();
}

/// terminalInstance.ts `description` (`terminal.integrated.tabs.description`): `${workspaceFolderName}` is the folder
/// the terminal was launched in.
#[gpui::test]
fn a_terminal_description_names_the_folder_of_its_launch(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with_a_vfs_folder_and("terminal-description", &["folder", "other"], cx);
    let launch = ShellLaunchConfig { extension_pty: true, cwd: dir.join("other/sub"), ..Default::default() };
    let (instance, _) = crate::terminal::TerminalInstance::new(1, launch, 20, 4, ghostty_vt::Config::default());
    let description = workbench.update(cx, |workbench, _| {
        workbench.settings.lock().unwrap().update_value("terminal.integrated.tabs.description", Some(&json!("${workspaceFolderName}")), config::service::Target::User, None, &[]).unwrap();
        workbench.terminal_description(&instance)
    });
    assert_eq!(description, "other");
    std::fs::remove_dir_all(dir).unwrap();
}

/// environmentVariableCollection.ts `applyToProcessEnvironment`: a mutator scoped to a workspace folder applies to a
/// terminal launched in that folder only.
#[gpui::test]
fn a_folder_scoped_environment_mutator_applies_in_its_folder_only(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with_a_vfs_folder_and("terminal-env", &["folder", "other"], cx);
    let mutator = json!({ "value": "other", "type": 1, "variable": "SCOPED", "scope": { "workspaceFolder": { "index": 2 } } });
    workbench.update(cx, |workbench, _| workbench.terminal_view.host.environment_collections.set("pub.ext", false, Some(&json!([["SCOPED", mutator]])), &serde_json::Value::Null));
    let scoped = |cwd: std::path::PathBuf, cx: &mut gpui::VisualTestContext| {
        let mut launch = ShellLaunchConfig { cwd, is_feature_terminal: true, ..Default::default() };
        workbench.read_with(cx, |workbench, _| workbench.prepare_terminal_launch(&mut launch));
        launch.env.get("SCOPED").cloned()
    };
    assert_eq!(scoped(dir.join("other/sub"), cx).as_deref(), Some("other"));
    assert_eq!(scoped(dir.join("folder/sub"), cx), None);
    std::fs::remove_dir_all(dir).unwrap();
}

/// explorerView.ts `onContextMenu`: below the rows of several folders the menu's argument is an empty object.
#[gpui::test]
fn the_explorer_empty_space_menu_takes_no_folder_of_several(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with_a_vfs_folder("empty-space-menu", cx);
    workbench.update_in(cx, |workbench, window, cx| workbench.show_explorer_context_menu(None, gpui::Point::default(), window, cx));
    let args = workbench.read_with(cx, |workbench, _| workbench.context_menu.as_ref().expect("the Explorer menu").args.clone());
    assert_eq!(args, [json!({}), json!([])]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A local path is inside a folder only by its `file` URI (`isInsideWorkspace`, `getWorkspaceFolder`), never inside a
/// folder of another scheme at that path: auto save's `autoSaveWorkspaceFilesOnly`, a terminal's folder for its
/// environment scope and its description (terminalEnvironment.ts `getWorkspaceForTerminal`), the last active root
/// (historyService.ts `getLastActiveWorkspaceRoot`), `${fileWorkspaceFolder}` and a link to a folder (opener.contribution.ts).
#[gpui::test]
fn a_local_path_is_never_inside_a_folder_of_another_scheme(cx: &mut TestAppContext) {
    let settings = json!({ "files.autoSave": "afterDelay", "files.autoSaveWorkspaceFilesOnly": true, "terminal.integrated.tabs.description": "${workspaceFolder}" });
    let (dir, workbench, cx) = workbench_with_folders("inside", &["folder", "vfs"], settings, cx);
    let (vfs, folder) = (dir.join("vfs"), dir.join("folder"));
    let scoped = json!([["A", { "variable": "A", "value": "vfs", "type": 1, "scope": { "workspaceFolder": { "index": 1 } } }], ["B", { "variable": "B", "value": "folder", "type": 1, "scope": { "workspaceFolder": { "index": 0 } } }]]);
    let terminal = |cwd: &Path, cx: &mut gpui::VisualTestContext| {
        workbench.update(cx, |workbench, _| {
            workbench.terminal_view.host.environment_collections.set("pub.ext", false, Some(&scoped), &serde_json::Value::Null);
            let mut launch = ShellLaunchConfig { cwd: cwd.to_path_buf(), ..Default::default() };
            workbench.prepare_terminal_launch(&mut launch);
            let env = (launch.env.get("A").cloned(), launch.env.get("B").cloned());
            let (instance, _) = crate::terminal::TerminalInstance::new(1, ShellLaunchConfig { extension_pty: true, ..launch }, 10, 4, ghostty_vt::Config::default());
            (env, workbench.terminal_description(&instance))
        })
    };
    assert_eq!(terminal(&folder.join("sub"), cx), ((None, Some("folder".into())), "folder".into()), "the file folder's scope and name");
    assert_eq!(terminal(&vfs.join("sub"), cx), ((None, None), "folder".into()), "no folder's scope; named after the last active root");

    let (in_vfs, in_folder) = (vfs.join("sub/marker.json"), folder.join("sub/marker.json"));
    for path in [&in_folder, &in_vfs] {
        workbench.update_in(cx, |workbench, window, cx| workbench.open_file(path.clone(), true, window, cx));
    }
    let read = workbench.read_with(cx, |workbench, _| {
        let out_of_workspace = |path: &Path| workbench.auto_save_configuration(workbench.editors.model("file", path)).out_of_workspace;
        (out_of_workspace(&in_vfs), out_of_workspace(&in_folder), workbench.last_active_workspace_root())
    });
    assert_eq!(read, (true, false, Some(folder.to_string_lossy().into_owned())), "the active file under the vfs path has no folder: the first folder");
    let resolved = workbench.read_with(cx, |workbench, _| workbench.resolve_string_arguments(json!({ "a": "${fileWorkspaceFolder}" })).map_err(|error| error.message));
    assert_eq!(resolved, Err("Variable ${fileWorkspaceFolder}: can not find workspace folder of 'marker.json'.".into()), "a search argument");

    let link = |path: &Path, cx: &mut gpui::VisualTestContext| {
        let target = Target::Uri(Uri::file(&path.to_string_lossy()));
        let _ = workbench.update_in(cx, |workbench, window, cx| workbench.open_link(target, Default::default(), window, cx));
        cx.run_until_parked();
        workbench.read_with(cx, |workbench, _| workbench.folder.as_ref().unwrap().selected.clone())
    };
    // fileCommands.ts `revealResourcesInOS`: the first folder only when nothing is selected.
    let args = [crate::vfs(&vfs).to_json()];
    let revealed = workbench.update_in(cx, |workbench, window, _| (workbench.paths_to_reveal(workbench.selected_resources(&args, true, window)), workbench.paths_to_reveal(None)));
    assert_eq!(revealed, (Vec::new(), vec![folder.clone()]), "a vfs resource is no local path to reveal");
    // fileActions.contribution.ts REVEAL_ACTIVE_FILE_IN_OS keeps a `file` editor only: with a vfs or a user data
    // editor active, the first folder. A vfs document in the vfs folder is inside the workspace (`getWorkspaceFolder`).
    let reveal_with_active = |scheme: &str, cx: &mut gpui::VisualTestContext| {
        // A vscode-vfs model's path leads with its `//github` authority (`uri_parts`).
        let path = match scheme {
            "vscode-vfs" => crate::workbench::host_requests::uri_parts(&crate::vfs(&vfs.join("x")).to_json()).unwrap().1,
            _ => vfs.join("x"),
        };
        workbench.update_in(cx, |workbench, _, _| {
            let mut document = TextDocument::untitled(&path, "", None, &workbench.languages, &workbench.settings.lock().unwrap());
            document.scheme = scheme.into();
            workbench.editors.open(document, false);
            let out_of_workspace = workbench.auto_save_configuration(workbench.editors.model(scheme, &path)).out_of_workspace;
            (workbench.paths_to_reveal(workbench.active_file_to_reveal()), out_of_workspace)
        })
    };
    assert_eq!(reveal_with_active("vscode-vfs", cx), (vec![folder.clone()], false), "Reveal Active File in Finder of a vfs editor reveals the first folder");
    assert_eq!(reveal_with_active(files::user_data::SCHEME, cx).0, [folder.clone()], "a user data editor is no `file` editor either");
    assert_eq!(link(&folder.join("sub"), cx), [folder.join("sub")], "a link to a file folder's folder reveals it");
    assert_eq!(link(&vfs.join("sub"), cx), [folder.join("sub")], "the vfs folder's path is no folder of the workspace");
    std::fs::remove_dir_all(dir).unwrap();
}

/// fileCommands.ts REMOVE_ROOT_FOLDER_COMMAND_ID and abstractWorkspaceEditingService.ts `removeFolders` compare URIs
/// (`extUri.isEqual`): removing a `vscode-vfs` root keeps the local folder at its path, and that local folder becoming
/// the first is a change of the first folder (`WorkspaceChangeExtHostRelauncher` compares URIs), so the extension host
/// restarts.
#[gpui::test]
fn removing_a_vfs_root_keeps_the_local_folder_at_its_path(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("rscode-remove-vfs-root-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for folder in ["User", "p", "P", "q"] {
        std::fs::create_dir_all(dir.join(folder)).unwrap();
    }
    let vfs = crate::vfs(&dir.join("p")).to_string(true);
    let file = dir.join("w.code-workspace");
    std::fs::write(&file, json!({ "folders": [{ "uri": vfs }, { "path": "p" }, { "path": "q" }] }).to_string()).unwrap();
    let workspace = Workspace::open(file.clone());
    assert_eq!(workspace.folders.len(), 3, "the vfs root and the local folder at its path are two folders");
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), Some(workspace.clone()))));
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), Some(workspace), Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx));
    cx.run_until_parked();
    cx.executor().allow_parking();
    let stored = || serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(&file).unwrap()).unwrap()["folders"].clone();
    let starts = workbench.read_with(cx, |workbench, _| workbench.extension_host_starts);
    let argument = Uri::parse(&vfs).unwrap().to_json();
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("removeRootFolder", vec![argument], window, cx)));
    cx.run_until_parked();
    assert_eq!(stored(), json!([{ "path": "p" }, { "path": "q" }]));
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.extension_host_starts), starts + 1, "the first folder changed");
    // `isEqual` keeps the path's case: `p` replaced by `P` is a change of the first folder too.
    let replaced = workbench.update_in(cx, |workbench, window, cx| workbench.update_workspace_folders(0, 1, vec![file_folder_to_add(dir.join("P"), None)], true, window, cx));
    assert_eq!(replaced, Ok(()));
    cx.run_until_parked();
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.extension_host_starts), starts + 2, "the first folder's path case changed");
    std::fs::remove_dir_all(dir).unwrap();
}

/// abstractWorkspaceEditingService.ts `updateFolders` strips a trailing separator off every folder to add: of another
/// scheme one `/` off a path longer than `/` whose `fsPath` is not a drive root (resources.ts
/// `removeTrailingPathSeparator`); the name stays.
#[test]
fn a_folder_of_another_scheme_is_added_without_a_trailing_separator() {
    let strip = |uri: &str| uri_folder_to_add(Uri::parse(uri).unwrap(), Some("n".into()));
    let stripped = [strip("vscode-vfs://github/a/"), strip("vscode-vfs://github/"), strip("vscode-vfs://github/a"), strip("memfs:/c:/"), strip("memfs:c:/")];
    let stripped: Vec<(String, Option<String>)> = stripped.into_iter().map(|(folder, name)| (folder.uri().to_string(false), name)).collect();
    let n = Some("n".to_owned());
    assert_eq!(stripped, [("vscode-vfs://github/a".to_owned(), n.clone()), ("vscode-vfs://github/".to_owned(), n.clone()), ("vscode-vfs://github/a".to_owned(), n.clone()), ("memfs:/c%3A/".to_owned(), n.clone()), ("memfs:c%3A/".to_owned(), n)]);
}

/// `--remove` takes the workspace's own folder, under the name the workspace gave it; a folder it lacks is left out.
#[test]
fn a_folder_to_remove_takes_the_name_the_workspace_gave_it() {
    let existing = [WorkspaceFolder::file(std::path::PathBuf::from("/work/api"), "Backend".to_owned()), WorkspaceFolder::new(Uri::parse("vscode-vfs://github/a/web").unwrap(), "Web".to_owned())];
    let names = |paths: &[&str], uris: &[&str]| {
        let paths = paths.iter().map(std::path::PathBuf::from).collect();
        let uris = uris.iter().map(|uri| Uri::parse(uri).unwrap()).collect();
        workspace_folders_to_remove(&existing, paths, uris).into_iter().map(|folder| folder.name).collect::<Vec<_>>()
    };
    assert_eq!(names(&["/work/api/"], &[]), ["Backend"]);
    assert_eq!(names(&[], &["vscode-vfs://github/a/web"]), ["Web"]);
    assert_eq!(names(&["/work/other"], &[]), Vec::<String>::new());
}

/// Two folders with one `fsPath` but another authority are two folders: the one named is the one removed, under its own name.
#[test]
fn a_folder_to_remove_is_matched_by_uri_not_by_path() {
    let existing = [WorkspaceFolder::new(Uri::parse("vscode-vfs://other/a/web").unwrap(), "Other".to_owned()), WorkspaceFolder::new(Uri::parse("vscode-vfs://github/a/web").unwrap(), "Web".to_owned())];
    let removed = workspace_folders_to_remove(&existing, Vec::new(), vec![Uri::parse("vscode-vfs://github/a/web").unwrap()]);
    let removed: Vec<_> = removed.iter().map(|folder| (folder.name.as_str(), folder.uri().to_string(false))).collect();
    assert_eq!(removed, [("Web", "vscode-vfs://github/a/web".to_owned())]);
    assert!(workspace_folders_to_remove(&existing, Vec::new(), vec![Uri::parse("vscode-vfs://third/a/web").unwrap()]).is_empty());
}

/// rscode#434, rscode#520: `do_enter_workspace` into an untrusted workspace shows the workspace trust startup prompt
/// (matching initial window start), and picks up newly-persisted trust entries from `shared_storage`.
#[gpui::test]
fn entering_an_untrusted_workspace_shows_the_workspace_trust_prompt(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("rscode-enter-untrusted-workspace-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for folder in ["user-data/User", "untrusted", "trusted", "extensions"] {
        std::fs::create_dir_all(dir.join(folder)).unwrap();
    }
    let user_data = dir.join("user-data");
    std::fs::write(user_data.join("User/settings.json"), json!({ "security.workspace.trust.startupPrompt": "once" }).to_string()).unwrap();
    let untrusted_file = dir.join("untrusted.code-workspace");
    std::fs::write(&untrusted_file, json!({ "folders": [{ "path": "untrusted" }] }).to_string()).unwrap();
    let trusted_file = dir.join("trusted.code-workspace");
    std::fs::write(&trusted_file, json!({ "folders": [{ "path": "trusted" }] }).to_string()).unwrap();

    let shared_storage = Arc::new(Mutex::new(storage::Storage::in_memory()));
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), user_data.join("User"), None)));
    cx.update(|cx| {
        cx.set_global(crate::AppState {
            args: Vec::new(),
            runtime: exthost::Runtime::Bun,
            user_data: user_data.clone(),
            app_root: dir.clone(),
            builtins: Vec::new(),
            user_extensions_folder: dir.join("extensions"),
            shared_storage: shared_storage.clone(),
        });
    });
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx);
        let workspace_storage = workbench.workspace_storage.clone();
        let startup = crate::workspace_trust::Startup {
            enabled: true,
            workspace: None,
            empty_window_trusted: true,
            workspace_storage: &mut workspace_storage.lock().unwrap(),
            user_data: &user_data,
        };
        workbench.workspace_trust = crate::workspace_trust::WorkspaceTrust::new(shared_storage.clone(), startup);
        workbench.shared_storage = shared_storage.clone();
        workbench
    });
    assert!(workbench.read_with(cx, |workbench, _| workbench.workspace_trust.is_trusted()));

    cx.executor().allow_parking();
    workbench.update_in(cx, |workbench, window, cx| workbench.do_enter_workspace(untrusted_file.clone(), window, cx));
    cx.run_until_parked();
    let (trusted, prompt_open, dialogs) = workbench.read_with(cx, |workbench, _| {
        (workbench.workspace_trust.is_trusted(), workbench.workspace_trust.startup_prompt_open, workbench.dialogs.len())
    });
    assert_eq!((trusted, prompt_open, dialogs), (false, true, 1), "entering an untrusted workspace shows the trust modal");

    // Dismiss the prompt ("No, I don't trust") and simulate another window trusting `trusted` + `trusted_file` in shared_storage.
    workbench.update(cx, |workbench, cx| workbench.close_custom_dialog(1, cx));
    cx.run_until_parked();
    let trusted_entries = json!({
        "uriTrustInfo": [
            { "uri": Uri::file(&dir.join("trusted").to_string_lossy()).to_json(), "trusted": true },
            { "uri": Uri::file(&trusted_file.to_string_lossy()).to_json(), "trusted": true }
        ]
    });
    shared_storage.lock().unwrap().set(crate::workspace_trust::STORAGE_KEY, trusted_entries.to_string());

    workbench.update_in(cx, |workbench, window, cx| workbench.do_enter_workspace(trusted_file.clone(), window, cx));
    cx.run_until_parked();
    let (trusted, prompt_open, dialogs) = workbench.read_with(cx, |workbench, _| {
        (workbench.workspace_trust.is_trusted(), workbench.workspace_trust.startup_prompt_open, workbench.dialogs.len())
    });
    assert_eq!((trusted, prompt_open, dialogs), (true, false, 0), "newly persisted shared_storage trust entries are recognized");
    let _ = std::fs::remove_dir_all(dir);
}

/// rscode#1373: `default_workspace_path` ignores untitled workspace files (matching upstream `isSavedWorkspace`), and
/// `delete_untitled_workspace` removes only `workspace.json` and an empty folder so a `.code-workspace` saved in that
/// folder is never deleted.
#[gpui::test]
fn save_workspace_as_does_not_default_into_or_delete_untitled_workspace_siblings(cx: &mut TestAppContext) {
    use config::workspace::UNTITLED_WORKSPACE_NAME;
    use super::delete_untitled_workspace;
    let (dir, workbench, cx) = workbench_with_folders("save-ws-as", &["first", "second"], json!({}), cx);
    let user_data = dir.join("user-data");
    let untitled_dir = user_data.join("Workspaces/12345");
    std::fs::create_dir_all(&untitled_dir).unwrap();
    let untitled_file = untitled_dir.join(UNTITLED_WORKSPACE_NAME);
    std::fs::write(&untitled_file, json!({ "folders": [{ "path": dir.join("first") }, { "path": dir.join("second") }] }).to_string()).unwrap();

    workbench.update(cx, |workbench, _| {
        if let Some(tree) = workbench.folder.as_mut() {
            tree.workspace.file = Some(untitled_file.clone());
        }
    });
    let default_path = workbench.read_with(cx, |workbench, _| workbench.default_workspace_path());
    assert_ne!(default_path, untitled_dir, "Save Workspace As must not default into the untitled workspace folder");
    assert_eq!(default_path, dir);

    // Even if a user explicitly saves a `.code-workspace` inside `Workspaces/<id>`, deleting the old untitled workspace
    // removes `workspace.json` while keeping the saved file intact.
    let saved_sibling = untitled_dir.join("saved.code-workspace");
    std::fs::write(&saved_sibling, "{}").unwrap();
    delete_untitled_workspace(&user_data, &untitled_file);
    assert!(!untitled_file.exists(), "workspace.json is deleted");
    assert!(saved_sibling.exists(), "a saved workspace file in the same folder is preserved");

    // When no sibling file remains, the empty untitled folder is cleaned up.
    std::fs::remove_file(&saved_sibling).unwrap();
    std::fs::write(&untitled_file, "{}").unwrap();
    delete_untitled_workspace(&user_data, &untitled_file);
    assert!(!untitled_dir.exists(), "an empty untitled workspace folder is removed");

    std::fs::remove_dir_all(dir).unwrap();
}
