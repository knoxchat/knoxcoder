use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use config::registry::Registry;
use config::service::Settings;
use exthost::extension_development::{ExtensionDevelopment, ExtensionHostDebug};
use exthost::scan::scan_extension;
use exthost::session::ForwardedRequest;
use gpui::{AppContext, TestAppContext, VisualTestContext};
use serde_json::json;

use crate::debug::session::Session;
use crate::host_sync::HostSync;
use crate::languages::Languages;
use crate::quick_input::Event;
use crate::theme::load_theme;
use crate::uri::Uri;
use crate::windows_state::WindowState;
use crate::workbench::Workbench;

fn empty_window(cx: &mut TestAppContext) -> (gpui::Entity<Workbench>, gpui::AnyWindowHandle) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let user_data = std::env::temp_dir().join("rscode-switch-window-user");
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), user_data.clone(), None)));
    // Closing the last window saves the windows state on Linux and Windows (lifecycle.rs `save_windows_state`), which reads AppState.
    cx.update(|cx| {
        let shared_storage = Arc::new(Mutex::new(storage::Storage::in_memory()));
        cx.set_global(crate::AppState { args: Vec::new(), runtime: exthost::Runtime::Bun, user_data: user_data.clone(), app_root: app_root.clone(), builtins: Vec::new(), user_extensions_folder: user_data.join("extensions"), shared_storage });
    });
    let (workbench, vcx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root, None, Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx));
    vcx.run_until_parked();
    (workbench, vcx.update(|window, _| window.window_handle()))
}

/// rawDebugSession.ts `launchVsCode`: js-debug's `launchVSCode` opens an extension development window with the
/// debug flags, and the adapter hears it opened.
#[gpui::test]
fn launch_vs_code_opens_an_extension_development_window_with_the_debug_flags(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let (sender, host) = std::sync::mpsc::channel();
    let (workbench, vcx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root, None, Languages::new(&[]), crate::default_settings(), HostSync::new(sender), cx));
    let request = json!({ "type": "request", "seq": 3, "command": "launchVSCode", "arguments": {
        "args": [{ "prefix": "--debugId=s" }, { "prefix": "--inspect-brk-extensions=9229" }, { "prefix": "--extensionDevelopmentPath=", "path": { "$mid": 1, "scheme": "file", "path": "/tmp/ext" } }],
        "env": { "A": "1" },
    } });
    workbench.update_in(vcx, |workbench, window, cx| {
        workbench.debug.sessions.push(Session::new("s".into(), 1, json!({ "name": "Run Extension", "type": "pwa-extensionHost", "request": "launch" }), json!({}), None, json!({})));
        drop(workbench.handle_debug_request(ForwardedRequest { req: 1, proxy: "MainThreadDebugService", method: "$acceptDAMessage".into(), args: vec![json!(1), request] }, window, cx));
    });
    vcx.run_until_parked();
    let response = host.try_iter().find(|message| message.method == "$sendDAMessage").expect("the response").args[1].clone();
    assert_eq!((response["command"].clone(), response["success"].clone()), (json!("launchVSCode"), json!(true)));
    let opened: Vec<_> = vcx.windows().into_iter().filter_map(|handle| handle.downcast::<Workbench>()).filter_map(|handle| handle.read_with(vcx, |workbench, _| workbench.development.clone().map(|development| (development.extension_path, workbench.extension_host_debug.clone()))).ok().flatten()).collect();
    let env = [("A".to_owned(), "1".to_owned())].into_iter().collect();
    assert_eq!(opened, [(std::path::absolute("/tmp/ext").unwrap(), ExtensionHostDebug { port: Some(9229), break_on_start: true, debug_id: Some("s".into()), env })]);
}

/// debugService.ts `onDidEndAdapter` (#3905): the end of a 'Run Without Debugging' extension host session closes its
/// development window, and only that one.
#[gpui::test]
fn the_end_of_a_run_without_debugging_session_closes_its_extension_development_window(cx: &mut TestAppContext) {
    let (workbench, window) = empty_window(cx);
    let development = |debug_id: &str| crate::WindowRequest { development: Some(ExtensionDevelopment { extension_path: "/tmp/ext".into(), tests_path: None }), host_debug: ExtensionHostDebug { debug_id: Some(debug_id.into()), ..Default::default() }, ..Default::default() };
    cx.update(|cx| {
        open_request_window(development("s"), cx);
        open_request_window(development("another"), cx);
    });
    let vcx = &mut VisualTestContext::from_window(window, cx);
    workbench.update_in(vcx, |workbench, window, cx| {
        let mut session = Session::new("s".into(), 1, json!({ "name": "Run Extension", "type": "extensionHost", "request": "launch", "noDebug": true }), json!({}), None, json!({}));
        session.initialized = true;
        workbench.debug.sessions.push(session);
        workbench.session_ended("s", window, cx);
        let mut debugged = Session::new("another".into(), 2, json!({ "name": "Run Extension", "type": "extensionHost", "request": "launch" }), json!({}), None, json!({}));
        debugged.initialized = true;
        workbench.debug.sessions.push(debugged);
        workbench.session_ended("another", window, cx);
    });
    vcx.run_until_parked();
    let debug_ids: Vec<_> = vcx.windows().into_iter().filter_map(|handle| handle.downcast::<Workbench>()).filter_map(|handle| handle.read_with(vcx, |workbench, _| workbench.extension_host_debug.debug_id.clone()).ok()).collect();
    assert_eq!(debug_ids, [None, Some("another".to_owned())], "the debugging window and the other session's window stay");
}

/// nativeExtensionService.ts `_onExtensionHostExit`: an extension development window closes with its host, but not for
/// the exit of a host a restart replaced.
#[gpui::test]
fn an_extension_development_window_closes_when_its_current_host_exits(cx: &mut TestAppContext) {
    let (workbench, window) = empty_window(cx);
    let vcx = &mut VisualTestContext::from_window(window, cx);
    let replaced = workbench.update(vcx, |workbench, cx| {
        workbench.extension_development = true;
        let replaced = workbench.extension_host_started(cx);
        workbench.extension_host_started(cx);
        replaced
    });
    workbench.update_in(vcx, |workbench, window, cx| workbench.extension_host_exited(replaced, window, cx));
    vcx.run_until_parked();
    assert_eq!(vcx.windows().len(), 1, "a replaced host's exit leaves the window open");
    workbench.update_in(vcx, |workbench, window, cx| workbench.extension_host_exited(replaced + 1, window, cx));
    vcx.run_until_parked();
    assert_eq!(vcx.windows().len(), 0);
}

/// abstractExtensionService.ts `_doStopExtensionHosts` disposes the host's manager, whose exit then fires nothing: the
/// exit of a host stopped for a profile switch or a workspace does not close an extension development window.
#[gpui::test]
fn the_exit_of_a_stopped_host_leaves_an_extension_development_window_open(cx: &mut TestAppContext) {
    let (workbench, window) = empty_window(cx);
    let vcx = &mut VisualTestContext::from_window(window, cx);
    let start = workbench.update(vcx, |workbench, cx| {
        workbench.extension_development = true;
        let start = workbench.extension_host_started(cx);
        workbench.stop_extension_host(cx);
        start
    });
    workbench.update_in(vcx, |workbench, window, cx| workbench.extension_host_exited(start, window, cx));
    vcx.run_until_parked();
    assert_eq!(vcx.windows().len(), 1);
}

/// `_doStopExtensionHosts` during the host's eager activations: the stopped host does not count as started once the
/// activations it was asked for end.
#[gpui::test]
fn a_host_stopped_during_its_activations_is_not_started(cx: &mut TestAppContext) {
    let (workbench, window) = empty_window(cx);
    let vcx = &mut VisualTestContext::from_window(window, cx);
    workbench.update(vcx, |workbench, cx| {
        let start = workbench.extension_host_started(cx);
        workbench.extension_host_activated(start, cx);
        workbench.stop_extension_host(cx);
    });
    vcx.run_until_parked();
    assert!(!workbench.read_with(vcx, |workbench, _| workbench.host.started), "the stopped host counts as started");
}

/// `_doStopExtensionHosts` disposed a replaced host's manager: its late activations and its late exit leave `started`
/// to the new host, whose own activations set it.
#[gpui::test]
fn a_replaced_hosts_activations_leave_the_new_host_unstarted(cx: &mut TestAppContext) {
    let (workbench, window) = empty_window(cx);
    let vcx = &mut VisualTestContext::from_window(window, cx);
    let (replaced, current) = workbench.update(vcx, |workbench, cx| (workbench.extension_host_started(cx), workbench.extension_host_started(cx)));
    workbench.update(vcx, |workbench, cx| workbench.extension_host_activated(replaced, cx));
    vcx.run_until_parked();
    assert!(!workbench.read_with(vcx, |workbench, _| workbench.host.started), "the replaced host's activations started the new host");
    workbench.update(vcx, |workbench, cx| workbench.extension_host_activated(current, cx));
    vcx.run_until_parked();
    assert!(workbench.read_with(vcx, |workbench, _| workbench.host.started), "the new host's activations start it");
    workbench.update_in(vcx, |workbench, window, cx| workbench.extension_host_exited(replaced, window, cx));
    vcx.run_until_parked();
    assert!(workbench.read_with(vcx, |workbench, _| workbench.host.started), "the replaced host's late exit stopped the new host");
}

/// abstractExtensionService.ts `_onExtensionHostCrashOrExit` -> `_doStopExtensionHosts`: the exit of a window's current
/// host disposes the commands it registered (MainThreadCommands), in a window that is not for extension development too.
#[gpui::test]
fn the_exit_of_the_current_host_disposes_its_commands(cx: &mut TestAppContext) {
    let (workbench, window) = empty_window(cx);
    let vcx = &mut VisualTestContext::from_window(window, cx);
    let start = workbench.update(vcx, |workbench, cx| {
        let start = workbench.extension_host_started(cx);
        workbench.extension_host_activated(start, cx);
        start
    });
    workbench.update_in(vcx, |workbench, window, cx| {
        let register = ForwardedRequest { req: 1, proxy: "MainThreadCommands", method: "$registerCommand".into(), args: vec![json!("ext.cmd")] };
        drop(workbench.handle_host_request(register, window, cx));
    });
    vcx.run_until_parked();
    assert!(workbench.read_with(vcx, |workbench, _| workbench.commands.get("ext.cmd").is_some() && workbench.host.started));
    workbench.update_in(vcx, |workbench, window, cx| workbench.extension_host_exited(start, window, cx));
    vcx.run_until_parked();
    assert!(workbench.read_with(vcx, |workbench, _| workbench.commands.get("ext.cmd").is_none()), "the exited host's command is gone");
    assert!(!workbench.read_with(vcx, |workbench, _| workbench.host.started), "the exited host no longer counts as started");
    assert_eq!(vcx.windows().len(), 1, "the window stays");
}

/// localProcessExtensionHost.ts `attachSession` and debugService.ts `onAttachSession`: a debugged extension host's
/// start has the session that launched it attach to its inspector port on a new adapter.
#[gpui::test]
fn a_debugged_extension_host_start_attaches_its_session(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let (sender, host) = std::sync::mpsc::channel();
    let (workbench, vcx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root, None, Languages::new(&[]), crate::default_settings(), HostSync::new(sender), cx));
    workbench.update(vcx, |workbench, cx| {
        workbench.debug.sessions.push(Session::new("s".into(), 7, json!({ "name": "Run Extension", "type": "pwa-extensionHost", "request": "launch" }), json!({}), None, json!({})));
        let host_debug = ExtensionHostDebug { port: Some(9229), break_on_start: true, debug_id: Some("s".into()), env: Default::default() };
        workbench.extension_host_debug = host_debug;
        workbench.extension_host_started(cx);
    });
    vcx.run_until_parked();
    let messages: Vec<_> = host.try_iter().filter(|message| message.method.ends_with("DASession")).map(|message| (message.method, message.args[0].clone())).collect();
    let (handle, configuration) = workbench.read_with(vcx, |workbench, _| {
        let session = workbench.debug.session("s").unwrap();
        (session.handle, session.configuration.clone())
    });
    assert_eq!(messages, [("$stopDASession", json!(7)), ("$startDASession", json!(handle))]);
    assert_ne!(handle, 7);
    assert_eq!((configuration["request"].clone(), configuration["port"].clone()), (json!("attach"), json!(9229)));
}

/// `open_window_or_log` for a test: an empty workbench window with the request's files.
pub(crate) fn open_request_window(request: crate::WindowRequest, cx: &mut gpui::App) {
    let opened = cx.open_window_sync(gpui::WindowOptions::default(), |window, cx| cx.new(|cx| build_request_workbench(request, window, cx)));
    opened.unwrap();
}

/// main.rs `load_in_window` for a test: the request's bare workbench in the window `handle`.
pub(crate) fn load_request_in_window(handle: gpui::AnyWindowHandle, request: crate::WindowRequest, activate: bool, cx: &mut gpui::App) -> anyhow::Result<()> {
    super::replace_workbench(handle, activate, cx, |window, cx| build_request_workbench(request, window, cx))
}

/// main.rs `build_workbench` for a test: an empty workbench with the request's folder, files, development flags,
/// profile and title bar style.
fn build_request_workbench(request: crate::WindowRequest, window: &mut gpui::Window, cx: &mut gpui::Context<Workbench>) -> Workbench {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let mut workbench = Workbench::new(theme, app_root, request.workspace, Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx);
    if let Some(native_title_bar) = request.native_title_bar {
        workbench.native_title_bar = native_title_bar;
    }
    workbench.open_command_line_files(request.files, None, window, cx);
    workbench.extension_development = request.development.is_some();
    workbench.development = request.development;
    workbench.extension_host_debug = request.host_debug;
    // main.rs `open_window` resolves the window's profile from it.
    workbench.cli_profile = request.profile;
    workbench
}

/// windowActions.ts `BaseSwitchWindow`: each window with its close button, the next window active, and a row's
/// button closes that window.
#[gpui::test]
fn switch_window_lists_the_windows_and_closes_one_from_its_row(cx: &mut TestAppContext) {
    empty_window(cx);
    let (current, current_window) = empty_window(cx);
    let (_, last_window) = empty_window(cx);
    let vcx = &mut VisualTestContext::from_window(current_window, cx);
    current.update_in(vcx, |workbench, window, cx| _ = workbench.execute_command("workbench.action.switchWindow", vec![], window, cx));
    vcx.run_until_parked();
    let (rows, active, id) = current.read_with(vcx, |workbench, _| {
        let input = workbench.quick_inputs.current().expect("the window picker");
        let rows: Vec<(Option<String>, Option<String>)> = input.order.iter().map(|row| &input.rows[*row].item).map(|item| (item.description.clone(), item.buttons[0].codicon.clone())).collect();
        (rows, input.active_handles(), input.id)
    });
    assert_eq!(rows, [(None, Some("remove-close".into())), (Some("Current Window".into()), Some("window-active".into())), (None, Some("remove-close".into()))]);
    assert_eq!(active, [2]);
    current.update_in(vcx, |workbench, window, cx| workbench.switch_window_event(id, Event::TriggerItemButton(2, 0, None), window, cx));
    vcx.run_until_parked();
    let rows = current.read_with(vcx, |workbench, _| workbench.quick_inputs.current().map(|input| input.order.len()));
    assert_eq!(rows, Some(2), "`context.removeItem` drops the closed window's row");
    let open: Vec<_> = vcx.windows().into_iter().map(|window| window.window_id()).collect();
    assert!(!open.contains(&last_window.window_id()), "the last window closed");
    assert_eq!(open.len(), 2);
}

/// windowsMainService.ts `open` with `window.openFilesInNewWindow` `off`: a file from the command line or Finder opens
/// in the window whose folder holds it (`findWindowOnFile`), the nearest folder first, not in the last active window.
#[gpui::test]
fn a_file_opens_in_the_window_whose_folder_holds_it(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("rscode-window-on-file-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("project/sub")).unwrap();
    std::fs::write(dir.join("project/top.txt"), "").unwrap();
    std::fs::write(dir.join("project/sub/deep.txt"), "").unwrap();
    empty_window(cx);
    for folder in ["project", "project/sub"] {
        cx.update(|cx| open_request_window(crate::WindowRequest { workspace: Some(config::workspace::Workspace::open(dir.join(folder))), ..Default::default() }, cx));
    }
    let top = dir.join("PROJECT/top.txt").to_string_lossy().into_owned();
    cx.update(|cx| super::start_open_window(vec![String::new(), top], "/".into(), false, false, cx));
    cx.update(|cx| crate::workbench::url_handler::open_system_urls(vec![Uri::file(&dir.join("project/sub/deep.txt").to_string_lossy()).to_string(false)], cx));
    cx.run_until_parked();
    let opened: Vec<(Option<PathBuf>, Option<String>)> = cx.update(|cx| {
        let workbenches = cx.windows().into_iter().filter_map(|handle| handle.downcast::<Workbench>()).filter_map(|handle| handle.entity(cx).ok());
        workbenches.map(|workbench| workbench.read(cx)).map(|workbench| (workbench.workspace().map(|workspace| workspace.folders[0].fs_path().to_path_buf()), workbench.editors.active().map(|editor| editor.document().path.file_name().unwrap().to_string_lossy().into_owned()))).collect()
    });
    assert_eq!(opened, [(None, None), (Some(dir.join("project")), Some("top.txt".into())), (Some(dir.join("project/sub")), Some("deep.txt".into()))]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Chromium keeps a Linux window's z-order level: the toggle sets `isWindowAlwaysOnTop` and toggles it back.
#[cfg(target_os = "linux")]
#[gpui::test]
fn always_on_top_toggles_the_context_key_on_linux(cx: &mut TestAppContext) {
    let (workbench, window) = empty_window(cx);
    let on_top = |cx: &mut TestAppContext| window.update(cx, |_, window, _| super::is_always_on_top(window)).unwrap();
    let toggle = |cx: &mut TestAppContext| window.update(cx, |_, window, cx| workbench.update(cx, |workbench, cx| _ = workbench.execute_command("workbench.action.toggleWindowAlwaysOnTop", vec![], window, cx))).unwrap();
    assert!(!on_top(cx));
    toggle(cx);
    assert!(on_top(cx));
    toggle(cx);
    assert!(!on_top(cx));
}

/// The window's GPUI full screen state, the port's (windowImpl.ts `isFullScreen`) and its `isFullscreen` key.
fn full_screen_states(workbench: &gpui::Entity<Workbench>, window: gpui::AnyWindowHandle, cx: &mut TestAppContext) -> (bool, bool, bool) {
    window
        .update(cx, |_, window, cx| {
            let mut context = crate::contextkey::KeyContext::default();
            workbench.read(cx).host_context(window, &mut context);
            (window.is_fullscreen(), crate::full_screen::is_full_screen(window), context["isFullscreen"] == json!(true))
        })
        .unwrap()
}

fn toggle_full_screen(workbench: &gpui::Entity<Workbench>, window: gpui::AnyWindowHandle, cx: &mut TestAppContext) {
    window.update(cx, |_, window, cx| workbench.update(cx, |workbench, cx| _ = workbench.execute_command("workbench.action.toggleFullScreen", vec![], window, cx))).unwrap();
    cx.run_until_parked();
}

/// windowImpl.ts `setFullScreen` with the default `window.nativeFullScreen`: the toggle is native full screen.
#[gpui::test]
fn toggle_full_screen_is_native_full_screen_by_default(cx: &mut TestAppContext) {
    let (workbench, window) = empty_window(cx);
    toggle_full_screen(&workbench, window, cx);
    assert_eq!(full_screen_states(&workbench, window, cx), (true, true, true));
    toggle_full_screen(&workbench, window, cx);
    assert_eq!(full_screen_states(&workbench, window, cx), (false, false, false));
}

/// windowImpl.ts `setFullScreen` with `window.nativeFullScreen` off on macOS: the toggle is simple full screen
/// (`setSimpleFullScreen`), never the native one, and `isFullscreen` follows it (rscode#393).
#[cfg(target_os = "macos")]
#[gpui::test]
fn toggle_full_screen_with_native_full_screen_off_is_simple_full_screen(cx: &mut TestAppContext) {
    let user = std::env::temp_dir().join(format!("rscode-simple-full-screen-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&user);
    std::fs::create_dir_all(&user).unwrap();
    std::fs::write(user.join("settings.json"), r#"{ "window.nativeFullScreen": false }"#).unwrap();
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), user.clone(), None)));
    let (workbench, vcx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root, None, Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx));
    vcx.run_until_parked();
    let window = vcx.update(|window, _| window.window_handle());
    toggle_full_screen(&workbench, window, cx);
    assert_eq!(full_screen_states(&workbench, window, cx), (false, true, true));
    toggle_full_screen(&workbench, window, cx);
    assert_eq!(full_screen_states(&workbench, window, cx), (false, false, false));
    std::fs::remove_dir_all(&user).unwrap();
}

/// windowImpl.ts `load`: opening a folder in the only window loads it in that same window (`Workbench::relaunch`), so
/// the window count never drops to zero and the app does not quit, even with `QuitMode::LastWindowClosed`.
#[gpui::test]
fn relaunching_the_last_window_does_not_quit_the_app(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("rscode-relaunch-folder-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (workbench, window) = empty_window(cx);
    cx.update(|cx| cx.set_quit_mode(gpui::QuitMode::LastWindowClosed));
    let ids = |cx: &mut TestAppContext| workbenches(cx).iter().map(|handle| handle.window_id()).collect::<Vec<_>>();
    window
        .update(cx, |_, window, cx| {
            workbench.update(cx, |workbench, cx| {
                workbench.open_window(vec![crate::workbench::workspace_actions::Openable::Workspace(dir.clone())], None, false, window, cx);
            });
        })
        .unwrap();
    cx.run_until_parked();
    assert!(!cx.did_quit(), "relaunching the only window must not quit the app");
    let locations: Vec<Option<PathBuf>> = cx.update(|cx| {
        cx.windows()
            .into_iter()
            .filter_map(|handle| handle.downcast::<Workbench>())
            .filter_map(|handle| handle.read(cx).ok().map(|workbench| workbench.workspace_location()))
            .collect()
    });
    assert_eq!(locations, [Some(dir.clone())]);
    assert_eq!(ids(cx), [window.window_id()], "the folder loads in the same window");
    #[cfg(not(target_os = "macos"))]
    {
        let handle = cx.windows().into_iter().find_map(|handle| handle.downcast::<Workbench>()).unwrap();
        handle
            .update(cx, |workbench, window, cx| {
                _ = workbench.execute_command("workbench.action.closeWindow", vec![], window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        assert!(cx.did_quit(), "closing the last window normally still quits on Linux and Windows");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// windowImpl.ts `load` navigates the same BrowserWindow: a folder opened in this window keeps the window, and the
/// old workbench is released, which its extension host session waits for (`watch_session_end`) before the folder
/// loads. The old workbench's last frame holds it (render closures, the platform input handler) until a frame of the
/// placeholder replaces it.
#[gpui::test]
fn a_folder_opened_in_this_window_keeps_the_window_and_releases_the_old_workbench(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("rscode-load-in-window-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("project")).unwrap();
    std::fs::write(dir.join("a.txt"), "a").unwrap();
    let (workbench, window) = empty_window(cx);
    // The session thread answers `ended` once the workbench is released, as extension_host_start.rs wires it.
    let (ended, session_ended) = futures::channel::oneshot::channel();
    workbench.update(cx, |workbench, cx| {
        workbench.lifecycle.session_ended = Some(session_ended);
        cx.on_release(move |_, _| _ = ended.send(())).detach();
    });
    let old = workbench.downgrade();
    // A drawn frame with a focused editor, whose input handler the platform window keeps, holds the workbench.
    let vcx = &mut VisualTestContext::from_window(window, cx);
    workbench.update_in(vcx, |workbench, window, cx| {
        workbench.open_file(dir.join("a.txt"), true, window, cx);
        window.focus(&workbench.editor_focus, cx);
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let project = dir.join("project");
    workbench.update_in(vcx, |workbench, window, cx| workbench.open_window(vec![crate::workbench::workspace_actions::Openable::Workspace(project.clone())], None, false, window, cx));
    drop(workbench);
    cx.run_until_parked();
    let handles = workbenches(cx);
    assert_eq!(handles.iter().map(|handle| handle.window_id()).collect::<Vec<_>>(), [window.window_id()], "the folder loads in the same window");
    assert_eq!(cx.update(|cx| handles[0].read(cx).map(|workbench| workbench.workspace_location()).ok()), Some(Some(project)), "the folder loaded once the old session ended");
    assert!(old.upgrade().is_none(), "the old workbench is released");
    std::fs::remove_dir_all(dir).unwrap();
}

/// windowImpl.ts `reload` loads the same BrowserWindow again: reload after reload, one window with the same id and a
/// new workbench.
#[gpui::test]
fn reloading_twice_keeps_the_one_window(cx: &mut TestAppContext) {
    let (workbench, window) = empty_window(cx);
    let mut previous = workbench.entity_id();
    drop(workbench);
    for _ in 0..2 {
        let handle = workbenches(cx)[0];
        handle.update(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.reloadWindow", vec![], window, cx))).unwrap();
        cx.run_until_parked();
        let handles = workbenches(cx);
        assert_eq!(handles.iter().map(|handle| handle.window_id()).collect::<Vec<_>>(), [window.window_id()]);
        let current = cx.update(|cx| handles[0].entity(cx).unwrap().entity_id());
        assert_ne!(current, previous, "the window has a new workbench");
        previous = current;
    }
}

/// The window keeps the frame it was created with (window.ts `getTitleBarStyle` is read when the BrowserWindow is
/// created): a reload keeps the window's `window.titleBarStyle` though the setting changed meanwhile.
#[gpui::test]
fn a_reloaded_window_keeps_its_title_bar_style(cx: &mut TestAppContext) {
    let (workbench, _) = empty_window(cx);
    assert!(!workbench.read_with(cx, |workbench, _| workbench.native_title_bar), "the settings of the reloaded window say custom");
    workbench.update(cx, |workbench, _| workbench.native_title_bar = true);
    drop(workbench);
    let handle = workbenches(cx)[0];
    handle.update(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.reloadWindow", vec![], window, cx))).unwrap();
    cx.run_until_parked();
    let handle = workbenches(cx)[0];
    assert!(cx.update(|cx| handle.read(cx).unwrap().native_title_bar), "the window's native title bar is kept");
}

/// A scratch dir holding `p/sub/deep.txt`, a local folder on `p`, and a `vscode-vfs` folder at the same path.
fn local_and_vfs(name: &str) -> (PathBuf, config::workspace::Workspace, config::workspace::Workspace) {
    let dir = std::env::temp_dir().join(format!("rscode-{name}-{}", std::process::id()));
    // The `fsPath` of the stored URI: Windows reads the drive letter back in lower case (windows_state.rs `scratch`).
    // Elsewhere the path stays as it is: `fsPath` would also drop the leading `/` of a `TMPDIR` such as `/C:/tmp`.
    #[cfg(windows)]
    let dir = PathBuf::from(Uri::file(&dir.to_string_lossy()).fs_path());
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("p/sub")).unwrap();
    std::fs::write(dir.join("p/sub/deep.txt"), "").unwrap();
    let vfs = crate::vfs(&dir.join("p"));
    (dir.clone(), config::workspace::Workspace::folder(dir.join("p")), config::workspace::Workspace::open_uri(vfs))
}

fn open_workspace(workspace: &config::workspace::Workspace, cx: &mut TestAppContext) {
    cx.update(|cx| open_request_window(crate::WindowRequest { workspace: Some(workspace.clone()), ..Default::default() }, cx));
}

fn workbenches(cx: &mut TestAppContext) -> Vec<gpui::WindowHandle<Workbench>> {
    cx.update(|cx| cx.windows().into_iter().filter_map(|handle| handle.downcast::<Workbench>()).collect())
}

fn open_workspaces(cx: &mut TestAppContext) -> Vec<Option<config::workspace::Workspace>> {
    let handles = workbenches(cx);
    cx.update(|cx| handles.into_iter().map(|handle| handle.read(cx).unwrap().workspace().cloned()).collect())
}

/// windowImpl.ts `reload`: a window loads its own workspace again, so a folder of another scheme comes back by its
/// URI and a local folder at the same path by its path, reload after reload.
#[gpui::test]
fn reloading_a_window_reopens_its_folder_by_its_uri(cx: &mut TestAppContext) {
    let (dir, local, vfs) = local_and_vfs("reload-uri");
    open_workspace(&local, cx);
    open_workspace(&vfs, cx);
    for _ in 0..2 {
        for handle in workbenches(cx) {
            handle.update(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.reloadWindow", vec![], window, cx))).unwrap();
            cx.run_until_parked();
        }
        assert_eq!(open_workspaces(cx), [Some(local.clone()), Some(vfs.clone())]);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// windowsFinder.ts `findWindowOnWorkspaceOrFolder` compares URIs: a command line folder opens a window of its own
/// beside a folder of another scheme at its path, and the next time comes to that window.
#[gpui::test]
fn a_command_line_folder_does_not_reuse_a_window_of_another_scheme(cx: &mut TestAppContext) {
    let (dir, local, vfs) = local_and_vfs("cli-uri");
    open_workspace(&vfs, cx);
    for _ in 0..2 {
        cx.update(|cx| super::open_new_window(Some(dir.join("p")), cx));
        cx.run_until_parked();
        assert_eq!(open_workspaces(cx), [Some(vfs.clone()), Some(local.clone())]);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// windowsFinder.ts `findWindowOnFile` (`isEqualOrParent` of URIs): a local file opens in the window of the local
/// folder holding it, not in a deeper folder of another scheme at its path.
#[gpui::test]
fn a_file_opens_in_the_window_whose_local_folder_holds_it(cx: &mut TestAppContext) {
    let (dir, local, _) = local_and_vfs("window-on-file-uri");
    let sub = crate::vfs(&dir.join("p/sub"));
    open_workspace(&local, cx);
    open_workspace(&config::workspace::Workspace::open_uri(sub), cx);
    let deep = dir.join("p/sub/deep.txt").to_string_lossy().into_owned();
    cx.update(|cx| super::start_open_window(vec![String::new(), deep], "/".into(), false, false, cx));
    cx.run_until_parked();
    let handles = workbenches(cx);
    let active: Vec<Option<PathBuf>> = cx.update(|cx| handles.into_iter().map(|handle| handle.read(cx).unwrap().editors.active().map(|editor| editor.document().path.clone())).collect());
    assert_eq!(active, [Some(dir.join("p/sub/deep.txt")), None]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// `findWindowOnWorkspaceOrFolder` compares folder URIs: a window on a path `URI.file` rejects (four leading slashes) is
/// found by that path, and looking past it for another path does not panic.
#[gpui::test]
fn a_window_on_a_path_uri_file_rejects_is_found_by_its_path(cx: &mut TestAppContext) {
    open_workspace(&config::workspace::Workspace::folder(PathBuf::from("////x")), cx);
    let found = |path: &str| cx.update(|cx| super::window_on(Path::new(path), None, cx).is_some());
    assert_eq!((found("////x"), found("/x")), (true, false));
}

/// windowsMainService.ts `doGetPathsFromLastSession` and `resolveOpenable`: a window of the last session on a folder of
/// another scheme comes back on its URI without a disk check, one on a missing local folder does not.
#[gpui::test]
fn a_folder_of_another_scheme_comes_back_from_the_last_session(cx: &mut TestAppContext) {
    let (dir, local, _) = local_and_vfs("restore-uri");
    let gone = Uri::file(&dir.join("gone").to_string_lossy());
    let vfs = crate::vfs(&dir.join("gone"));
    std::fs::create_dir_all(dir.join("User/globalStorage")).unwrap();
    let window = |folder: &Uri| WindowState { folder: Some(folder.clone()), ..Default::default() };
    crate::windows_state::save(&dir, None, &[window(local.folders[0].uri()), window(&gone), window(&vfs)], None);
    for window in crate::last_session_windows(&dir, false, false) {
        cx.update(|cx| open_request_window(crate::restored_request(window), cx));
    }
    let folders: Vec<(Uri, String, bool)> = open_workspaces(cx).into_iter().flatten().map(|workspace| (workspace.folders[0].uri().clone(), workspace.folders[0].name.clone(), workspace.file.is_none())).collect();
    assert_eq!(folders, [(local.folders[0].uri().clone(), "p".into(), true), (vfs, "gone".into(), true)], "the name is `basenameOrAuthority`");
    std::fs::remove_dir_all(dir).unwrap();
}

/// windowsMainService.ts `doResolveFilePath` sanitizes a command line path (extpath.ts `sanitizeFilePath`): `code p/`
/// and `code ./p/.` come to the window `code p` opened.
#[gpui::test]
fn a_command_line_folder_with_a_trailing_separator_finds_its_window(cx: &mut TestAppContext) {
    let (dir, local, _) = local_and_vfs("cli-sanitized");
    for arg in ["p", "p/", "./p/."] {
        cx.update(|cx| super::start_open_window(vec![String::new(), arg.into()], dir.clone(), false, false, cx));
        cx.run_until_parked();
    }
    assert_eq!(open_workspaces(cx), [Some(local)]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// `doGetPathsFromLastSession` resolves each window through `doResolveFilePath` before `doOpen` drops duplicates: a
/// stored folder URI or workspace file spelled with `.` comes back once beside its plain spelling, and one with a
/// trailing separator comes back on its sanitized path.
#[test]
fn a_window_of_the_last_session_comes_back_once_on_its_sanitized_path() {
    let (dir, local, _) = local_and_vfs("restore-sanitized");
    std::fs::create_dir_all(dir.join("User/globalStorage")).unwrap();
    std::fs::write(dir.join("w.code-workspace"), "{}").unwrap();
    std::fs::write(dir.join("v.code-workspace"), "{}").unwrap();
    let folder = |path: &Path| WindowState { folder: Some(Uri::file(&path.to_string_lossy())), ..Default::default() };
    let file = |path: PathBuf| WindowState { workspace: Some(path), ..Default::default() };
    let workspace = dir.join("w.code-workspace");
    let alone = dir.join("v.code-workspace");
    let stored = [folder(&dir.join("p").join(".").join("")), folder(&dir.join("p")), file(dir.join(".").join("w.code-workspace")), file(workspace.clone()), file(alone.join(""))];
    crate::windows_state::save(&dir, None, &stored, None);
    let restored: Vec<_> = crate::last_session_windows(&dir, false, false).into_iter().map(|window| crate::restored_request(window).workspace.unwrap()).collect();
    let locations: Vec<_> = restored.iter().map(|workspace| (workspace.folders.first().map(|folder| folder.uri().clone()), workspace.file.clone().map(PathBuf::into_os_string))).collect();
    assert_eq!(locations, [(Some(local.folders[0].uri().clone()), None), (None, Some(workspace.into_os_string())), (None, Some(alone.into_os_string()))]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Before paths were sanitized `code .` stored `<cwd>/.`, and the window's id hashed those bytes: on restore its hot-exit
/// backups move to the sanitized folder's id, and workspace storage already under that id stays as it is.
#[test]
fn a_window_stored_with_a_dot_keeps_its_hot_exit_backups() {
    let (dir, local, _) = local_and_vfs("restore-dot-backups");
    assert_eq!(super::super::command_line::USER_DATA.get_or_init(|| dir.clone()), &dir, "the one test that sets it");
    std::fs::create_dir_all(dir.join("User/globalStorage")).unwrap();
    let given = dir.join("p").join(".");
    let old = exthost::session::workspace_id(&config::workspace::Workspace::folder(given.clone()));
    let new = exthost::session::workspace_id(&local);
    assert_ne!(old, new);
    crate::backups::write(&dir.join("Backups").join(&old), &Uri::file(&dir.join("p/a.txt").to_string_lossy()), "", None, b"unsaved").unwrap();
    for (id, state) in [(&old, "old"), (&new, "new")] {
        std::fs::create_dir_all(dir.join("User/workspaceStorage").join(id)).unwrap();
        std::fs::write(dir.join("User/workspaceStorage").join(id).join("state.vscdb"), state).unwrap();
    }
    crate::windows_state::save(&dir, None, &[WindowState { folder: Some(Uri::file(&given.to_string_lossy())), ..Default::default() }], None);
    let restored: Vec<_> = crate::last_session_windows(&dir, false, false).into_iter().map(|window| crate::restored_request(window).workspace.unwrap()).collect();
    assert_eq!(restored, [local]);
    assert_eq!(crate::backups::list(&dir.join("Backups").join(&new)).len(), 1, "the backup is under the restored window's id");
    let state = |id: &str| std::fs::read_to_string(dir.join("User/workspaceStorage").join(id).join("state.vscdb")).unwrap();
    assert_eq!((state(&old), state(&new)), ("old".into(), "new".into()), "nothing is overwritten");
    std::fs::remove_dir_all(dir).unwrap();
}

/// rscode#161: `--remove --folder-uri <uri> --wait` waits on the window the folder left, as upstream counts the
/// `--folder-uri` as a path to open: no empty window opens for the marker, even with `--new-window`.
#[gpui::test]
fn removing_a_folder_uri_with_wait_waits_on_the_window_it_left(cx: &mut TestAppContext) {
    let (dir, _, vfs) = local_and_vfs("cli-remove-uri-wait");
    let uri = vfs.folders[0].uri().to_string(false);
    let file = dir.join("w.code-workspace");
    std::fs::write(&file, json!({ "folders": [{ "path": "p" }, { "uri": uri }] }).to_string()).unwrap();
    open_workspace(&config::workspace::Workspace::from_file(file), cx);
    cx.run_until_parked();
    let marker = dir.join("marker").to_string_lossy().into_owned();
    let args = ["", "--remove", "--folder-uri", &uri, "--new-window", "--wait", "--waitMarkerFilePath", &marker].map(String::from).to_vec();
    cx.update(|cx| super::start_open_window(args, dir.clone(), false, true, cx));
    cx.run_until_parked();
    let handles = workbenches(cx);
    assert_eq!(handles.len(), 1, "no empty window opens for the marker");
    let markers = cx.update(|cx| handles[0].read(cx).unwrap().wait_markers.clone());
    assert_eq!(markers, [PathBuf::from(&marker)]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// windowsMainService.ts `open` turns `addMode` off without a last active window: `code --add <folder>` with no window
/// open (the last one closed) opens the folder, as a plain `code <folder>` does, instead of dropping it.
#[gpui::test]
fn adding_a_folder_with_no_window_opens_it(cx: &mut TestAppContext) {
    let (dir, local, _) = local_and_vfs("cli-add-no-window");
    cx.update(|cx| super::start_open_window(["", "--add", "p"].map(String::from).to_vec(), dir.clone(), false, true, cx));
    cx.run_until_parked();
    assert_eq!(open_workspaces(cx), [Some(local)]);
    std::fs::remove_dir_all(dir).unwrap();
}
