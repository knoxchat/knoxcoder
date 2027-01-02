//! The native app: the workbench, themed from the built-in theme files, over the running extension host.
//! Usage: rscode [folder or .code-workspace file [file]] [--theme <settings id>] [--user-data-dir <dir>] [--screenshot <png>]
//! [--screenshot-keys "<keystroke> ..."] [--screenshot-input <steps>] [--node] [--export-default-keybindings [<folder>]]
//!   [--extensionDevelopmentPath=<dir> [--extensionTestsPath=<path>]]: the app exits with the test runner's code.
// A GUI binary as Electron's, so a start from Explorer opens no console; cli::route_stdio_to_console finds the terminal's.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg_attr(not(test), expect(dead_code, reason = "the code action menu of milestone 13 is its first desktop caller"))]
mod action_list;
mod app_icon;
mod accessibility_signals;
mod anything_quick_access;
mod argv;
mod cli;
mod cli_process;
mod backups;
mod brackets;
mod bulk_edit_preview;
mod clipboard;
mod codicons;
// wu's gpui_platform `current_headless_renderer` is Metal only, None elsewhere.
#[cfg(all(test, target_os = "macos"))]
mod corner_lab;
#[cfg(test)]
mod retained_check;
mod command_palette;
mod commands;
mod custom_tree;
mod decorations;
mod contextkey;
mod debug;
mod default_settings;
mod diff_editor;
mod dialog;
mod file_dialog;
mod editor;
mod editor_grid;
mod navigation;
mod editor_history;
mod explorer;
mod extension_enablement;
mod extension_host_start;
mod extension_point_messages;
mod extension_recommendations;
mod extensions_model;
mod file_actions;
mod file_icons;
mod product_icons;
mod filters;
mod full_screen;
mod history;
mod fuzzy_scorer;
mod hierarchy_model;
mod host_sync;
mod input_box;
mod keybinding_editing;
mod keybindings;
mod keybindings_editor;
mod keyboard_layout;
mod keyboard_mapper;
mod system_wide_keybindings;
mod language_feature_debounce;
mod language_features;
mod languages;
mod launch;
mod diagnostics;
mod list_tree;
mod link_computer;
mod local_history;
mod main_thread;
mod main_thread_commands;
mod main_thread_github;
mod main_thread_errors;
mod main_thread_message;
mod main_thread_output;
mod main_thread_progress;
mod main_thread_quick_open;
mod main_thread_status_bar;
mod markdown;
mod markers;
mod markers_filter;
mod menus;
mod merge_editor;
mod multi_diff_editor;
mod native_providers;
mod nls;
mod outline_model;
mod metered_connection;
mod notebook;
mod notifications;
mod output;
mod perf;
mod power;
// The process explorer (milestone 19 handoff) is its first caller; until then only its tests build it.
mod ps;
mod product;
mod portable;
mod update;
mod profile_template;
mod timer;
mod walkthroughs;
mod policy;
mod quick_input;
mod recently_opened;
mod references_model;
mod search_editor;
mod scm;
mod scm_history;
mod search_model;
mod semantic_tokens;
mod default_document_colors;
mod ghost_text;
mod language_detection;
mod encoding_guess;
mod settings_editor;
#[cfg(unix)]
mod shell_env;
mod settings_import;
mod smart_snippet_inserter;
mod snippets;
mod split_view;
mod symbol_kinds;
mod suggest;
mod symbol_icons;
mod syntax;
mod tasks;
mod terminal;
mod testing;
mod testing_coverage;
mod tf_idf;
mod theme;
mod timeline;
#[cfg(target_os = "macos")]
mod touch_bar;
mod trusted_domains;
mod undo_redo;
mod untitled;
mod variables;
mod webview;
use config::uri;
mod user_data_profile;
#[cfg(target_os = "windows")]
mod win32;
#[cfg(windows)]
mod windows_identity;
mod windows_state;
mod workbench;
mod workspace_trust;
#[cfg(target_os = "linux")]
mod x11;
mod zed_theme;

/// The display server GPUI's Linux platform picks before it connects: Wayland, then X11, else headless
/// (gpui_platform_linux `current_platform` and `select_backend`), as gpui's `guess_compositor` did before gpui-fast dropped it.
#[cfg(target_os = "linux")]
pub(crate) fn guess_compositor() -> &'static str {
    let environment = gpui::GraphicalEnvironment::detect();
    let is_set = |value: &Option<std::ffi::OsString>| value.as_ref().is_some_and(|value| !value.is_empty());
    if std::env::var_os("GPUI_HEADLESS").is_some() {
        "headless"
    } else if is_set(&environment.wayland_display) {
        "Wayland"
    } else if is_set(&environment.x11_display) {
        "X11"
    } else {
        "headless"
    }
}

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use config::configuration::Overrides;
use config::registry::Registry;
use config::service::Settings;
use config::workspace::Workspace;
use exthost::extension_development::{ExtensionDevelopment, ExtensionHostDebug};
use exthost::extension_management::{UserExtensions, add_user_extensions};
use exthost::main_thread_storage::MainThreadStorage;
use exthost::scan::{ScannedExtension, scan_builtin_extensions};
use exthost::session::SessionPaths;
use exthost::Runtime;
use gpui::{App, Bounds, Keystroke, TitlebarOptions, Window, WindowBounds, WindowOptions, point, prelude::*, px, size};
use gpui_platform::application;
use serde_json::json;
use anyhow::Context as _;
use extension_host_start::{HostLaunch, HostProcess, HostStart};
use languages::Languages;
use theme::load_theme;
use workbench::Workbench;

fn main() -> anyhow::Result<()> {
    perf::mark("code/didStartMain");
    let args: Vec<String> = std::env::args().collect();
    let cli_start = cli::is_cli_start(std::env::var_os("ELECTRON_RUN_AS_NODE").is_some(), &args);
    if !cli_start {
        // An inherited one would reach the extension host and every program the app starts.
        // SAFETY: the first statements of main, before any thread starts.
        unsafe { std::env::remove_var("ELECTRON_RUN_AS_NODE") };
        if let Ok(pid) = std::env::var(workbench::relauncher::AFTER_EXIT_OF) {
            // SAFETY: as above.
            unsafe { std::env::remove_var(workbench::relauncher::AFTER_EXIT_OF) };
            workbench::relauncher::wait_for_exit(&pid);
        }
    }
    // The CLI and an update start the app in a process group of its own, where Ctrl-C would do nothing in every terminal.
    if !cli_start {
        knox_util::console::allow_ctrl_c();
        knox_util::limits::raise_open_files();
    }
    // electron_main_win.cc: `base::RouteStdioToConsole` unless the CLI started the app with ELECTRON_NO_ATTACH_CONSOLE.
    #[cfg(windows)]
    if cli_start || std::env::var_os("ELECTRON_NO_ATTACH_CONSOLE").is_none() {
        cli::route_stdio_to_console();
    }
    if args.get(1).is_some_and(|arg| arg == update::install::APPLY_UPDATE) {
        return update::install::apply_update(&args[2..]);
    }
    let runtime = if args.iter().any(|arg| arg == "--node") { Runtime::Node } else { Runtime::Bun };
    let flag_value = |flag: &str| args.iter().position(|arg| arg == flag).and_then(|i| args.get(i + 1)).cloned();
    // Packaged (product::BUNDLED_APP) the app files sit beside the binary's folder; run from the
    // checkout they are the VS Code tree (VSCODE_SRC, native/vscode_src.rs).
    #[cfg(target_os = "macos")]
    let bundled = std::env::current_exe()?.parent().and_then(|macos| macos.parent()).map(|contents| contents.join("Resources/app"));
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    let bundled = std::env::current_exe()?.parent().map(|root| root.join("resources/app"));
    let bundled = bundled.filter(|app| app.join("product.json").is_file());
    let packaged = bundled.is_some();
    let app_root = bundled.unwrap_or_else(|| std::env::var_os("VSCODE_SRC").map_or_else(|| PathBuf::from(env!("VSCODE_SRC")), PathBuf::from));
    product::load(&app_root, product::is_bundled(&app_root));
    // bootstrap-node.ts `configurePortable`, before main.ts reads the user data path.
    // SAFETY: startup is still single-threaded, before launch::listen or the CLI starts any threads.
    let portable = unsafe { portable::configure(packaged) };
    // process.ts `cwd()`: cli.rs passes its folder in `VSCODE_CWD`, `open` starts the app in `/`.
    let working_dir = match std::env::var_os("VSCODE_CWD") {
        Some(cwd) => PathBuf::from(cwd),
        None => std::env::current_dir()?,
    };
    if product::is_stable() {
        config::registry::use_stable_quality();
    }
    encoding_guess::set_app_root(&app_root);
    languages::set_app_root(&app_root);
    if cli_start {
        std::process::exit(cli::main(args, &working_dir, &app_root));
    }
    let user_data = prepare_user_data(argv::user_data_dir(&args[1..]).as_deref())?;
    workbench::command_line::USER_DATA.set(user_data.clone()).expect("set once");
    zed_extensions::set_cache_directory(user_data.join("CachedData/zed-extensions"));
    treesitter::set_module_cache_directory(user_data.join("CachedData/tree-sitter"));
    knox_host::set_grammars(match packaged {
        true => app_root.join("knox/tree-sitter"),
        false => concat!(env!("CARGO_MANIFEST_DIR"), "/../../knox/grammars").into(),
    });
    log_panics_to(exthost::session::window_logs_path(&user_data).parent().expect("a session folder").join("main.log"));
    if args.iter().any(|arg| arg == "--version" || arg == "-v") {
        println!("{}", cli::version_message());
        return Ok(());
    }
    let socket = launch::socket_path(&user_data);
    if args.iter().any(|arg| arg == "--status" || arg == "-s") {
        diagnostics::print_status(&socket);
        return Ok(());
    }
    if launch::send_to_running_instance(&socket, &args, &working_dir) {
        return Ok(());
    }
    let launches = launch::listen(&socket);
    #[cfg(unix)]
    let listening = launches.is_some();
    // Only macOS has an `open-url` event: elsewhere `--open-url <url>` hands the url in.
    let (args, urls) = argv::take_urls(&args);
    let open_url = urls.into_iter().next();
    #[cfg(windows)]
    windows_identity::announce();
    let screenshot = flag_value("--screenshot").map(PathBuf::from);
    let screenshot_input = flag_value("--screenshot-input").unwrap_or_default();
    // Typed before the capture, as port/tools/reference/ref-screenshot types KEYS into the reference.
    let screenshot_keys: Vec<Keystroke> = flag_value("--screenshot-keys").unwrap_or_default().split_whitespace().map(parse_keystroke).collect::<Result<_, _>>()?;
    // Before any scan: the display language decides the manifests' messages and the `--goto` error below
    // (argvHelper.ts), so the NLS resolves before they are built.
    let home = home_dir().unwrap_or_default();
    let locale = nls::user_locale(flag_value("--locale").as_deref(), &output::log_levels::argv_file(&home));
    perf::mark("code/willGenerateNls");
    let resolved = resolve_display_language(&app_root, &user_data, &locale);
    nls::show(nls::load(&resolved));
    exthost::language_packs::set_nls(resolved);
    perf::mark("code/didGenerateNls");
    // argvHelper.ts `parseMainProcessArgv`: an invalid `--goto` ends the start.
    let parsed = match argv::parse_and_validate(&args[1..]) {
        Ok((parsed, warnings)) => {
            // `parseMainProcessArgv`'s reporter prints as it parses; a launch through the cli script already
            // printed them there (in English, as upstream's cli bootstraps its NLS as `en`).
            for warning in &warnings {
                eprintln!("{warning}");
            }
            parsed
        }
        Err(error) => anyhow::bail!(error),
    };
    let positional = &parsed.positional;
    // windowsMainService.ts keeps the path as given (no realpath), so /var stays /var on macOS; a file path alone
    // opens an empty window with the file.
    let command_line = workbench::command_line::CommandLine::from_args(&parsed, &working_dir);
    let development = ExtensionDevelopment::from_args(&args)?;
    let shell_env_error = apply_shell_env(args.iter().any(|arg| arg == "--force-disable-user-env"), &user_data);
    #[cfg(target_os = "linux")]
    use_shared_memory_webview_frames();
    // main.ts: `--export-default-keybindings [folder]`, a folder relative to the working directory, else `<appRoot>/doc`.
    // keybindingsExport.contribution.ts ignores it on a stable build.
    let export_default_keybindings = (args.iter().any(|arg| arg == "--export-default-keybindings") && !product::is_stable()).then(|| {
        flag_value("--export-default-keybindings").filter(|folder| !folder.starts_with("--")).map_or_else(|| app_root.join("doc"), |folder| working_dir.join(folder))
    });
    perf::mark("code/willLoadExtensions");
    let builtins = scan_system_extensions(&app_root)?;
    perf::mark("code/didScanExtensions");
    let extensions_folder = parsed.non_empty_string("extensions-dir").map_or_else(|| portable::extensions_folder(&user_data), PathBuf::from);
    #[cfg(windows)]
    configure_unc_access(&user_data, &extensions_folder);
    // code/electron-main/main.ts `initServices` makes the extensions folder; the extensions watcher watches it.
    std::fs::create_dir_all(&extensions_folder)?;
    UserExtensions::new(extensions_folder.clone(), &VERSION).clean_up()?;
    // storageMainService.ts: no storage during extension tests, so each test run starts empty.
    let extension_tests = development.as_ref().is_some_and(|development| development.tests_path.is_some());
    let shared_storage = match extension_tests {
        true => Arc::new(Mutex::new(storage::Storage::in_memory())),
        // Port decision: in portable mode the shared data stays in `<portable>/shared-data` too.
        false => Arc::new(Mutex::new(open_shared_storage(parsed.non_empty_string("shared-data-dir").map(PathBuf::from).or_else(|| portable.map(|portable| portable.join("shared-data"))))?)),
    };
    let cli_profile = CliProfile::from_args(&args, std::env::var("VSCODE_CLI").is_ok_and(|cli| cli == "1"));
    // app.ts: a start with a forced profile opens only its new empty window.
    let restores = !(development.is_some() || cli_profile.is_forced() || screenshot.is_some() || export_default_keybindings.is_some() || open_url.is_some());
    // Read once: a change of argv.json needs a restart, as upstream.
    let window_args = [args.as_slice(), &exthost::proposed_api::argv_json_arguments(&output::log_levels::argv_file(&home))].concat();
    let app = AppState { args: window_args, runtime, user_data, app_root, builtins, user_extensions_folder: extensions_folder, shared_storage };
    let mut startup: Vec<_> = startup_requests(command_line, WindowRequest { development, host_debug: ExtensionHostDebug::from_args(&args), open_url, screenshot, screenshot_keys, screenshot_input, export_default_keybindings, profile: cli_profile, ..WindowRequest::default() }).collect();
    #[cfg(target_os = "macos")]
    touch_bar::ignore_stale_finder_observations();
    let application = application();
    // A click on the Dock icon without a window opens an empty one, as `app.on('activate')` does in app.ts.
    application.on_reopen(|cx| {
        if cx.windows().is_empty() {
            open_window_or_log(WindowRequest::default(), cx);
        }
    });
    // app.ts `open-url` and `open-file`: the bundle's CFBundleURLTypes route `code-oss://` urls here, its
    // CFBundleDocumentTypes the files and folders opened from Finder or dropped on the Dock as `file://` urls.
    let (url_sender, mut urls) = futures::channel::mpsc::unbounded::<Vec<String>>();
    application.on_open_urls(move |opened| drop(url_sender.unbounded_send(opened)));
    let no_cli_paths = positional.is_empty() && parsed.strings("folder-uri").is_empty();
    application.run(move |cx: &mut App| {
        perf::mark("code/mainAppReady");
        workbench::accessibility::watch_assistive_apps(cx);
        full_screen::watch_closed_windows(cx);
        #[cfg(target_os = "linux")]
        {
            webview::pump_gtk(cx);
            workbench::warm_linux_monospace(cx);
        }
        // app.ts `macOpenFiles`: AppKit sends the launch's documents before `applicationDidFinishLaunching:`; they take the
        // startup window's place and open from the task, as effects deferred from this callback never run.
        let launch_urls: Vec<Vec<String>> = std::iter::from_fn(|| urls.try_recv().ok()).collect();
        let opens_documents = no_cli_paths && launch_urls.iter().flatten().any(|url| url.starts_with("file:"));
        let exact_restore = windows_state::take_exact_restore(&app.user_data);
        let mut restored = match restores {
            true => last_session_windows(&app.user_data, !no_cli_paths, opens_documents),
            false => Vec::new(),
        };
        // windowsMainService.ts `openInBrowserWindow`: a window comes back minimized only in an exact restore.
        for ui in restored.iter_mut().filter_map(|window| window.ui.as_mut()) {
            ui.minimized &= exact_restore.is_some();
        }
        reuse_startup_backup(&app.user_data, &mut startup[0], &mut restored);
        let opens_startup = !opens_documents && (!no_cli_paths || restored.is_empty());
        cx.spawn(async move |cx| {
            let mut opened_urls = futures::StreamExt::chain(futures::stream::iter(launch_urls), urls);
            while let Some(opened) = futures::StreamExt::next(&mut opened_urls).await {
                let opened = workbench::url_handler::with_following_documents(opened, &mut opened_urls, cx).await;
                cx.update(|cx| workbench::url_handler::open_system_urls(opened, cx));
            }
        })
        .detach();
        cx.set_global(user_data_profile::UserDataProfilesService::load(&app.user_data, &app.user_extensions_folder));
        cx.set_global(app);
        #[cfg(target_os = "macos")]
        workbench::watch_macos_quit(cx);
        for window in restored {
            open_window_or_log(restored_request(window), cx);
        }
        if opens_startup {
            let (opened, files_window) = open_startup_windows(startup.into_iter(), |request| open_window(request, cx));
            if opened == 0 && cx.windows().is_empty() {
                std::process::exit(1);
            }
            if let Some(handle) = files_window {
                let _ = handle.update(cx, |_, window, _| window.activate_window());
            }
        }
        // app.ts `resolveShellEnvironment(..., notifyOnError: true)` once the first window opened: to the focused one.
        if let Some(message) = shell_env_error
            && let Some(handle) = cx.window_stack().unwrap_or_else(|| cx.windows()).into_iter().find_map(|handle| handle.downcast::<Workbench>())
        {
            let _ = handle.update(cx, |workbench, window, cx| workbench.show_resolve_shell_env_error(message, window, cx));
        }
        workbench::menubar::install(cx);
        if let Some(launches) = launches {
            launch::handle_launches(launches, cx);
        }
        // windowsMainService.ts `open`: an exact restore of a hidden app hides it again.
        if exact_restore.is_some_and(|exact| exact.hide_application) {
            cx.hide();
        } else {
            cx.activate(true);
        }
    });
    // extensionHostStarter.ts `onWillShutdown`: the windows are closed; the extension hosts get their grace time to run
    // `deactivate` and exit before the process does. A launch meanwhile starts an instance of its own (main.ts unlinks
    // the instance lockfile on shutdown too).
    #[cfg(unix)]
    if listening {
        let _ = std::fs::remove_file(&socket);
    }
    exthost::wait_for_exits();
    Ok(())
}

/// What every window shares: the command line, the folders, the built-in extensions scanned at startup and the
/// application storage.
pub(crate) struct AppState {
    args: Vec<String>,
    runtime: Runtime,
    pub user_data: PathBuf,
    app_root: PathBuf,
    builtins: Vec<ScannedExtension>,
    user_extensions_folder: PathBuf,
    shared_storage: Arc<Mutex<storage::Storage>>,
}

impl gpui::Global for AppState {}

/// A window to open: its folder or workspace and file; the first window also takes the command line's extension
/// development, URL, capture and export flags.
#[derive(Default)]
pub(crate) struct WindowRequest {
    pub workspace: Option<Workspace>,
    pub files: workbench::command_line::FilesToOpen,
    pub development: Option<ExtensionDevelopment>,
    pub host_debug: ExtensionHostDebug,
    open_url: Option<String>,
    screenshot: Option<PathBuf>,
    screenshot_keys: Vec<Keystroke>,
    screenshot_input: String,
    export_default_keybindings: Option<PathBuf>,
    /// The empty window backup folder of a restored window.
    pub backup_folder: Option<PathBuf>,
    /// The size, place and mode of a restored window.
    pub ui: Option<windows_state::UiState>,
    pub profile: CliProfile,
    /// windowsMainService.ts `noRecentEntry`: the window's folder and files stay out of the recently opened.
    pub no_recent_entry: bool,
    /// The title bar style of a window that loads again (`load_in_window`): the frame it was created with, though
    /// `window.titleBarStyle` changed meanwhile (title_bar_style.rs).
    pub native_title_bar: Option<bool>,
}

/// windowsMainService.ts `open`: focus the window with files after opening the other workspaces.
fn open_startup_windows<T>(requests: impl Iterator<Item = WindowRequest>, mut open: impl FnMut(WindowRequest) -> anyhow::Result<T>) -> (usize, Option<T>) {
    let mut opened = 0;
    let mut files_window = None;
    for request in requests {
        let has_files = !request.files.is_empty();
        let wait_marker = request.files.wait_marker.clone();
        match open(request) {
            Ok(handle) => {
                opened += 1;
                if has_files {
                    files_window = Some(handle);
                }
            }
            Err(error) => {
                eprintln!("[windows] opening a window: {error:#}");
                // No window owns the marker, and `code --wait` waits for its deletion while another window keeps the app open.
                if let Some(marker) = wait_marker {
                    let _ = std::fs::remove_file(marker);
                }
            }
        }
    }
    // Only the first request can have files. A lone successful window already has focus.
    (opened, files_window.filter(|_| opened > 1))
}

/// windowsMainService.ts `open`: one window per workspace, with files and the wait marker on the first only.
fn startup_requests(mut command_line: workbench::command_line::CommandLine, mut first: WindowRequest) -> impl Iterator<Item = WindowRequest> {
    command_line.without_window();
    let multiple = command_line.workspaces.len() + command_line.folder_uris.len() > 1;
    let workspaces = command_line.workspaces.into_iter().map(Workspace::open).chain(command_line.folder_uris.into_iter().map(Workspace::folder_uri));
    // windowsMainService.ts `doOpen` keeps the first occurrence across paths and --folder-uri.
    let mut seen = std::collections::HashSet::new();
    let mut workspaces = workspaces.filter(move |workspace| {
        !multiple || seen.insert(match &workspace.file {
            Some(file) => config::workspace::local_folder_key(file),
            None => config::workspace::folder_key(&workspace.folders[0]),
        })
    });
    first.workspace = workspaces.next();
    first.files = command_line.files;
    let profile = first.profile.clone();
    let development = first.development.clone();
    // The environment only: the inspect port would be one for every host and `debug_id` finds the debugged window.
    let host_env = first.host_debug.env.clone();
    std::iter::once(first).chain(workspaces.map(move |workspace| WindowRequest {
        workspace: Some(workspace),
        profile: profile.clone(),
        development: development.clone(),
        host_debug: ExtensionHostDebug { env: host_env.clone(), ..ExtensionHostDebug::default() },
        ..WindowRequest::default()
    }))
}

/// `--profile <name>` and `--profile-temp`: windowsMainService.ts `forceProfile` and `forceTempProfile`, given only
/// to the windows a command line opens, never to the ones opened later from the menu. With what the window's
/// `config` tells unattendedRestartScheduler.ts `getWindowBlockers` of that command line.
#[derive(Default, Clone)]
pub(crate) struct CliProfile {
    pub name: Option<String>,
    pub temp: bool,
    /// `hasSessionArguments(window.config)`.
    pub session_arguments: bool,
    /// `isLaunchedFromCli(window.config.userEnv)`.
    pub launched_from_cli: bool,
    /// `--disable-extensions` of the command line that opens the window, as `environmentService.disableExtensions`
    /// reads it: a window opened later from the menu carries no flag, so its extensions load.
    pub disable_extensions: bool,
    /// Each `--disable-extension <id>` of that command line.
    pub disabled_extensions: Vec<String>,
    /// `--disable-workspace-trust` of the command line that opens the window.
    pub disable_workspace_trust: bool,
}

impl CliProfile {
    /// `args` with the program first, as `std::env::args`.
    pub fn from_args(args: &[String], launched_from_cli: bool) -> CliProfile {
        let name = args.iter().position(|arg| arg == "--profile").and_then(|i| args.get(i + 1)).cloned();
        let parsed = argv::parse_and_validate(args.get(1..).unwrap_or_default()).map(|(parsed, _)| parsed).unwrap_or_default();
        let session_arguments = workbench::unattended_restart::SESSION_ARGUMENTS.iter().any(|id| parsed.flag(id));
        let disable_extensions = parsed.flag("disable-extensions");
        let disabled_extensions = parsed.strings("disable-extension").into_iter().map(str::to_owned).collect();
        let disable_workspace_trust = parsed.flag("disable-workspace-trust");
        CliProfile { name, temp: args.iter().any(|arg| arg == "--profile-temp"), session_arguments, launched_from_cli, disable_extensions, disabled_extensions, disable_workspace_trust }
    }

    pub fn is_forced(&self) -> bool {
        self.name.is_some() || self.temp
    }
}

/// extensionEnablementService.ts `_isDisabledInEnv` reads `environmentService.disableExtensions` of the window, which
/// windowsMainService.ts takes from the command line that opened it. A second `code --disable-extensions <dir>` reaches
/// the running instance as its own command line (host.rs), and a window opened from the menu afterwards carries none.
#[test]
fn the_disable_flags_come_from_the_window_s_own_command_line() {
    let of = |args: &[&str]| {
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        let profile = CliProfile::from_args(&args, false);
        (profile.disable_extensions, profile.disabled_extensions, profile.disable_workspace_trust)
    };
    assert_eq!(of(&["code", "/work"]), (false, Vec::new(), false), "a window opened with no flag leaves every extension enabled");
    assert_eq!(of(&["code", "--disable-extensions", "/work"]), (true, Vec::new(), false));
    assert_eq!(of(&["code", "--disable-workspace-trust", "/work"]), (false, Vec::new(), true));
    assert_eq!(of(&["code", "--disable-extension", "ms-python.python", "/work"]), (false, vec!["ms-python.python".to_owned()], false));
    assert_eq!(
        of(&["code", "--disable-extension", "ms-python.python", "--disable-extension", "vscode.git", "/work"]),
        (false, vec!["ms-python.python".to_owned(), "vscode.git".to_owned()], false),
        "every `--disable-extension` of the command line is kept"
    );
    // A later flag-less window does not inherit the first launch's flags: its own command line is what it reads.
    assert_eq!(of(&["code"]), (false, Vec::new(), false));
}

/// `open_window` from a window's command: a failure is logged, the other windows stay.
pub(crate) fn open_window_or_log(request: WindowRequest, cx: &mut App) {
    if let Err(error) = open_window(request, cx) {
        eprintln!("[windows] opening a window: {error:#}");
    }
}

/// windowsMainService.ts `openInBrowserWindow`: a window with its own settings, storage, trust, extension host and
/// workbench, as each reference window has.
pub(crate) fn open_window(request: WindowRequest, cx: &mut App) -> anyhow::Result<gpui::WindowHandle<Workbench>> {
    let (prepared, ui) = prepare_window(request, cx)?;
    let (mut options, minimized, simple_full_screen) = window_options(&prepared, ui, cx);
    // windowImpl.ts `setFullScreen`: restore the window first so GPUI does not open a native full-screen Space.
    let enters_simple_full_screen = match options.window_bounds {
        Some(WindowBounds::Fullscreen(bounds)) if simple_full_screen => {
            options.window_bounds = Some(WindowBounds::Windowed(bounds));
            true
        }
        _ => false,
    };
    perf::mark("code/willOpenNewWindow");
    perf::mark("code/willCreateCodeWindow");
    let window = cx.open_window_sync(options, |window, cx| {
        full_screen::prepare_window(window, simple_full_screen);
        // Once per platform window, not per workbench: the callback has no entity to end with, and a window that
        // loads another workbench (`load_in_window`) keeps it.
        workbench::title_bar_style::refresh_on_decorations_change(window);
        cx.new(|cx| {
            let workbench = build_workbench(prepared, window, cx);
            workbench.report_startup_timings(None, cx);
            workbench
        })
    })?;
    if minimized {
        window.update(cx, |_, window, _| window.minimize_window())?;
    }
    if enters_simple_full_screen {
        window.update(cx, |_, window, _| full_screen::set_full_screen(window, true, true))?;
    }
    perf::mark("code/didCreateCodeWindow");
    Ok(window)
}

/// windowImpl.ts `load` and `reload`: `request` loads in the window `handle` with a new workbench, the window keeping
/// its size, place, frame and title bar style (`request.native_title_bar`); `activate` brings it to the front, as
/// windowsMainService.ts `open` focuses the window it reused.
#[cfg(not(test))]
pub(crate) fn load_in_window(handle: gpui::AnyWindowHandle, request: WindowRequest, activate: bool, cx: &mut App) -> anyhow::Result<()> {
    let (prepared, _) = prepare_window(request, cx)?;
    workbench::host::replace_workbench(handle, activate, cx, |window, cx| {
        // The window keeps the appearance it opened with; the workbench it takes now starts from this theme.
        window.set_background_appearance(prepared.theme.window_background());
        let workbench = build_workbench(prepared, window, cx);
        // A reload leaves the window where it is, another folder brings it to the front (`relaunch_with`).
        workbench.report_startup_timings(Some(if activate { "ReopenedWindow" } else { "ReloadedWindow" }), cx);
        workbench
    })
}

/// A window's request with what `prepare_window` read for it: everything its workbench starts from but the platform
/// window.
struct PreparedWindow {
    workspace: Option<Workspace>,
    files: workbench::command_line::FilesToOpen,
    development: Option<ExtensionDevelopment>,
    host_debug: ExtensionHostDebug,
    open_url: Option<String>,
    screenshot: Option<PathBuf>,
    screenshot_keys: Vec<Keystroke>,
    screenshot_input: String,
    export_default_keybindings: Option<PathBuf>,
    backup_folder: Option<PathBuf>,
    empty_window: Option<String>,
    cli_profile: CliProfile,
    native_title_bar: Option<bool>,
    args: Vec<String>,
    runtime: Runtime,
    user_data: PathBuf,
    app_root: PathBuf,
    builtins: Vec<ScannedExtension>,
    shared_storage: Arc<Mutex<storage::Storage>>,
    profile: user_data_profile::ProfileState,
    user_extensions: UserExtensions,
    extensions: Vec<ScannedExtension>,
    developed: Vec<String>,
    proposed_api: exthost::proposed_api::ProposedApi,
    storage: MainThreadStorage,
    application_storage: Arc<Mutex<storage::Storage>>,
    disabled_in_env: Vec<String>,
    disable_all_in_env: bool,
    settings: Arc<Mutex<Settings>>,
    workspace_trust: workspace_trust::WorkspaceTrust,
    theme: theme::Theme,
    file_icons: Option<file_icons::FileIconTheme>,
    color_themes: Vec<theme::ColorThemeEntry>,
    keybindings_file: PathBuf,
    window_decorations: Option<gpui::WindowDecorations>,
    extension_tests: bool,
}

/// What a window's workbench starts from, read before there is a platform window: its profile, extensions, storage,
/// settings, trust and theme; the request goes into the recently opened. With the size, place and mode of a restored
/// window.
fn prepare_window(request: WindowRequest, cx: &mut App) -> anyhow::Result<(PreparedWindow, Option<windows_state::UiState>)> {
    let WindowRequest { workspace, files, development, host_debug, open_url, screenshot, screenshot_keys, screenshot_input, export_default_keybindings, backup_folder, ui, profile: cli_profile, no_recent_entry, native_title_bar } = request;
    let app = cx.global::<AppState>();
    let (args, runtime, user_data, app_root, builtins, shared_storage) = (app.args.clone(), app.runtime, app.user_data.clone(), app.app_root.clone(), app.builtins.clone(), app.shared_storage.clone());
    let flag_value = |flag: &str| args.iter().position(|arg| arg == flag).and_then(|i| args.get(i + 1)).cloned();
    let user_extensions_folder = app.user_extensions_folder.clone();
    let (profile, default_profile, profiles_home) = cx.update_global(|service: &mut user_data_profile::UserDataProfilesService, _| {
        let profile = service.resolve(workspace.as_ref(), cli_profile.name.as_deref(), cli_profile.temp, development.is_some());
        (profile, service.profiles.default_profile().clone(), service.profiles.profiles_home.clone())
    });
    let user_extensions = UserExtensions { global_storage: Some(user_data.join("User/globalStorage")), extensions_file: profile.current.extensions_resource.clone(), profiles_home: Some(profiles_home), ..UserExtensions::new(user_extensions_folder, &VERSION) };
    let mut extensions = builtins.clone();
    add_user_extensions(&mut extensions, user_extensions.scan()?);
    if let Some(development) = &development {
        development.add_extension(&mut extensions)?;
    }
    exthost::zed_manifest::resolve_language_ids(&mut extensions, &[]);
    let proposed_api = exthost::proposed_api::ProposedApi::new(
        &exthost::proposed_api::Environment {
            is_built: product::is_bundled(&app_root),
            is_extension_development: development.is_some(),
            quality: product::quality(),
            enabled_proposed_api: exthost::proposed_api::enabled_proposed_api(&args),
        },
        product::get("extensionEnabledApiProposals"),
    );
    proposed_api.update_enabled_api_proposals(&mut extensions);
    let extension_tests = development.as_ref().is_some_and(|development| development.tests_path.is_some());
    perf::mark("code/willInitStorage");
    // windowsMainService.ts `openInBrowserWindow`: an empty window's backup folder is known before it loads, and
    // workspace.ts `toWorkspaceIdentifier` makes its name the id of the window's workspace storage; an extension
    // development window, which has no backups, keeps the fixed `ext-dev` one.
    let empty_window = workspace.is_none().then(|| match development {
        Some(_) => "ext-dev".to_owned(),
        None => workbench::empty_window_backup_folder(&user_data, backup_folder.as_deref(), &workbench::backup_folders_in_use(cx)),
    });
    let storage = match extension_tests {
        true => MainThreadStorage::in_memory(),
        false => MainThreadStorage::open(&SessionPaths { app_root: &app_root, user_data: &user_data, workspace: workspace.as_ref() }, &profile.current.global_storage_home, empty_window.as_deref())?,
    };
    let application_storage = match extension_tests || profile.current.is_default {
        true => storage.profile.clone(),
        false => {
            let home = &default_profile.global_storage_home;
            std::fs::create_dir_all(home)?;
            Arc::new(Mutex::new(storage::Storage::open(&home.join("state.vscdb"))))
        }
    };
    perf::mark("code/didInitStorage");
    // The extensions the user disabled stay out of the host and the registries (extensionEnablementService.ts).
    let developed: Vec<String> = extensions.iter().filter(|extension| extension.description["isUnderDevelopment"] == true).map(|extension| extension.id.clone()).collect();
    let installed = extensions.clone();
    // extensionEnablementService.ts `getDisabledExtensions`: `--disable-extensions` and each `--disable-extension`
    // keep an extension out of this window without being written to storage, and `--disable-extensions` leaves the
    // built-in extensions enabled (`_isDisabledInEnv`, which only excuses a resolver extension of a remote window).
    // The flags come from the command line that opens this window, which is not the first process's: a second
    // `code --disable-extensions <dir>` reaches the running instance through `CliProfile::from_args` (host.rs), and a
    // window opened from the menu afterwards carries no flag and loads its extensions.
    let (disabled_in_env, disable_all_in_env) = (cli_profile.disabled_extensions.clone(), cli_profile.disable_extensions);
    // Read before locking storage.profile: for the default profile application_storage is the same mutex.
    let bisect = workbench::extension_bisect::BisectState::read(&application_storage.lock().unwrap());
    let disabled = {
        let mut profile = storage.profile.lock().unwrap();
        let mut workspace_storage = storage.workspace.lock().unwrap();
        workbench::extensions_view::disabled_at_startup(&installed, &mut profile, workspace.is_some().then_some(&mut *workspace_storage), &disabled_in_env, disable_all_in_env, &developed, bisect.as_ref(), None)
    };
    extensions.retain(|extension| !disabled.contains(&extension.id));
    if extensions.len() != installed.len() {
        exthost::zed_manifest::resolve_language_ids(&mut extensions, &[]);
    }
    let load_settings = |extensions: &[ScannedExtension]| {
        let described: Vec<(&str, &serde_json::Value)> = extensions.iter().map(|extension| (extension.id.as_str(), &*extension.description)).collect();
        let mut settings = Settings::load_with_profile(Registry::with_extensions(&described), user_data.join("User"), user_data_profile::user_files(&profile.current, &default_profile), workspace.clone());
        settings.set_policy_values(policy::read_native_policies(&settings.registry, &policy::BUNDLE_IDENTIFIERS));
        settings
    };
    perf::mark("code/willInitWorkspaceService");
    let mut settings = load_settings(&extensions);
    perf::mark("code/didInitWorkspaceService");
    let setting = |key: &str| settings.get_value(Some(key), &Overrides::default());
    // Linux: `window.titleBarStyle` custom opens the window without the desktop's title bar (title_bar_style.rs); a
    // window that loads again keeps the style it was created with.
    let window_decorations = workbench::title_bar_style::window_options_decorations(native_title_bar.unwrap_or_else(|| setting("window.titleBarStyle") == Some(json!("native"))));
    // windowsMainService.ts: `--skip-add-to-recently-opened` (cli.ts sets it for the stdin file) and an open's
    // `noRecentEntry` keep them out.
    if !no_recent_entry && !args.iter().any(|arg| arg == "--skip-add-to-recently-opened") {
        add_recently_opened(&mut shared_storage.lock().unwrap(), workspace.as_ref(), files.open.iter().map(|file| file.path.as_path()));
    }
    let workspace_trust = workspace_trust::WorkspaceTrust::new(shared_storage.clone(), workspace_trust::Startup {
        // workspaceTrust.ts isWorkspaceTrustEnabled: only an explicit false turns the setting off.
        enabled: !(cli_profile.disable_workspace_trust || args.iter().any(|arg| arg == "--disable-workspace-trust")) && setting("security.workspace.trust.enabled") != Some(json!(false)),
        workspace: workspace.as_ref(),
        empty_window_trusted: setting("security.workspace.trust.emptyWindow") == Some(json!(true)),
        workspace_storage: &mut storage.workspace.lock().unwrap(),
        user_data: &user_data,
    });
    let virtual_workspace = workspace.as_ref().filter(|workspace| workspace.is_virtual()).map(|_| setting("extensions.supportVirtualWorkspaces").unwrap_or_default());
    if !workspace_trust.is_trusted() {
        let configured = setting("extensions.supportUntrustedWorkspaces").unwrap_or_default();
        let count = extensions.len();
        extensions.retain(|extension| !workspace_trust::disabled_when_untrusted(extension, workspace.as_ref(), &configured));
        if extensions.len() != count {
            exthost::zed_manifest::resolve_language_ids(&mut extensions, &[]);
            settings = load_settings(&extensions);
        }
        settings.update_workspace_trust(false);
    }
    // extensionEnablementService.ts `_isDisabledByVirtualWorkspace`, read once the settings hold the user's value.
    if let Some(configured) = &virtual_workspace {
        let disabled = {
            let mut profile = storage.profile.lock().unwrap();
            workbench::extensions_view::disabled_at_startup(&extensions, &mut profile, Some(&mut *storage.workspace.lock().unwrap()), &disabled_in_env, disable_all_in_env, &developed, bisect.as_ref(), Some(configured))
        };
        if !disabled.is_empty() {
            extensions.retain(|extension| !disabled.contains(&extension.id));
            exthost::zed_manifest::resolve_language_ids(&mut extensions, &[]);
            settings = load_settings(&extensions);
        }
    }
    let theme = match flag_value("--theme") {
        Some(theme_id) => load_theme(&extensions, &theme_id)?,
        None => settings_theme(&extensions, &settings, cx)?,
    };
    let file_icons = settings_file_icons(&extensions, &settings)?;
    let color_themes = theme::color_themes(&extensions)?;
    let keybindings_file = profile.current.keybindings_resource.clone();
    let settings = Arc::new(Mutex::new(settings));
    let prepared = PreparedWindow {
        workspace,
        files,
        development,
        host_debug,
        open_url,
        screenshot,
        screenshot_keys,
        screenshot_input,
        export_default_keybindings,
        backup_folder,
        empty_window,
        cli_profile,
        native_title_bar,
        args,
        runtime,
        user_data,
        app_root,
        builtins,
        shared_storage,
        profile,
        user_extensions,
        extensions,
        developed,
        proposed_api,
        storage,
        application_storage,
        disabled_in_env,
        disable_all_in_env,
        settings,
        workspace_trust,
        theme,
        file_icons,
        color_themes,
        keybindings_file,
        window_decorations,
        extension_tests,
    };
    Ok((prepared, ui))
}

/// The platform window of a new workbench window, which reads the other windows: windowsStateHandler.ts
/// `getNewWindowState`, a restored window's size, place and mode (`ui`), the title bar and the frame. With whether it
/// opens minimized and whether it uses simple full screen.
fn window_options(prepared: &PreparedWindow, ui: Option<windows_state::UiState>, cx: &mut App) -> (WindowOptions, bool, bool) {
    let PreparedWindow { workspace, backup_folder, user_data, settings, theme, window_decorations, extension_tests, screenshot, .. } = prepared;
    // Same size as the reference capture in port/tools/reference/ref-screenshot, so pixel diffs line up.
    let mut bounds = Bounds::centered(None, size(px(1024.), px(768.)), cx);
    // A half-point origin (an odd display height, e.g. 1650 px over screen sharing) makes the drawable 1 point taller.
    bounds.origin = point(bounds.origin.x.round(), bounds.origin.y.round());
    let open_windows: Vec<Bounds<gpui::Pixels>> = cx.windows().into_iter().filter_map(|handle| handle.downcast::<Workbench>()).filter_map(|handle| handle.update(cx, |_, window, _| window.bounds()).ok()).collect();
    let location = windows_state::WindowState::of(workspace.as_ref(), backup_folder.clone(), None);
    // Only a restored window of an exact restore asks for it; it must not take focus (windowImpl.ts `applyState`).
    let minimized = ui.is_some_and(|ui| ui.minimized);
    let ui = ui.or_else(|| windows_state::stored_ui_state(user_data, &location, open_windows.is_empty(), cx).filter(|_| !extension_tests));
    let restored = windows_state::restored_bounds(None, cx);
    // windowsStateHandler.ts `doGetNewWindowState` for a window without a stored state: `window.newWindowDimensions`.
    let last_active = cx.window_stack().unwrap_or_else(|| cx.windows()).into_iter().find_map(|handle| handle.downcast::<Workbench>());
    let last_active_bounds = last_active.and_then(|handle| handle.update(cx, |_, window, _| full_screen::window_bounds(window)).ok());
    let (default_bounds, fills_screen, simple_full_screen) = {
        let settings = settings.lock().unwrap();
        let setting = |key: &str| match key {
            "window.newWindowDimensions" if screenshot.is_some() => Some(json!("default")),
            _ => settings.get_value(Some(key), &Overrides::default()),
        };
        let simple = full_screen::uses_simple_full_screen(&setting("window.nativeFullScreen").unwrap_or_default(), &setting("window.nativeTabs").unwrap_or_default());
        let bounds = windows_state::new_window_bounds(keybindings::OS, last_active_bounds, bounds, restored, &open_windows, setting);
        (bounds, matches!(bounds, WindowBounds::Maximized(_)), simple)
    };
    let ui = ui.filter(|ui| !(fills_screen && ui.has_default_size()));
    // The workbench draws its own title bar, as the reference does with window.titleBarStyle custom (on Linux the
    // desktop draws it under `native`).
    let titlebar = TitlebarOptions { title: None, appears_transparent: true, traffic_light_position: Some(point(px(10.), px(10.))) };
    let (display_id, window_bounds) = ui.and_then(|ui| windows_state::window_bounds(ui, cx)).map_or((None, default_bounds), |(display, bounds)| (Some(display), bounds));
    // window.ts `WindowMinimumSize`.
    let window_min_size = Some(size(px(400.), px(270.)));
    // KWin's ext-background-effect draws the blur under the theme's translucent colors.
    let options = WindowOptions { window_background: theme.window_background(), window_bounds: Some(window_bounds), display_id, titlebar: Some(titlebar), app_owns_titlebar_drag: true, window_min_size, app_id: crate::app_icon::window_app_id(), icon: crate::app_icon::window_icon(), focus: !minimized, window_decorations: *window_decorations, ..Default::default() };
    (options, minimized, simple_full_screen)
}

/// The workbench of a window `prepare_window` read, in a new window (`open_window`) or in one that loads again
/// (`load_in_window`).
fn build_workbench(prepared: PreparedWindow, window: &mut Window, cx: &mut gpui::Context<Workbench>) -> Workbench {
    let PreparedWindow {
        workspace,
        files,
        development,
        host_debug,
        open_url,
        screenshot,
        screenshot_keys,
        screenshot_input,
        export_default_keybindings,
        backup_folder: _,
        empty_window,
        cli_profile,
        native_title_bar,
        args,
        runtime,
        user_data,
        app_root,
        builtins,
        shared_storage,
        profile,
        user_extensions,
        extensions,
        developed,
        proposed_api,
        storage,
        application_storage,
        disabled_in_env,
        disable_all_in_env,
        settings,
        workspace_trust,
        theme,
        file_icons,
        color_themes,
        keybindings_file,
        ..
    } = prepared;
    perf::mark("code/willStartWorkbench");
    let languages = Languages::new(&extensions);
    let (host_start, mut host) = HostStart::new(theme.kind, &languages);
    host.configuration_scopes = development.is_some();
    perf::mark("code/willCreateWorkbenchContributions/1");
    let mut workbench = Workbench::new(theme, app_root.clone(), workspace.clone(), languages, settings.clone(), host, cx);
    if let Some(native_title_bar) = native_title_bar {
        workbench.native_title_bar = native_title_bar;
    }
    perf::mark("code/didCreateWorkbench");
    perf::mark("code/didCreateWorkbenchContributions/2");
    cx.observe_window_appearance(window, |workbench, _, cx| workbench.host_color_scheme_changed(cx)).detach();
    app_icon::set(app_icon::image(product::is_bundled(&workbench.app_root)));
    workbench.apply_proxy_settings();
    let window_logs = exthost::session::window_logs_path(&user_data);
    workbench.register_window_log(window_logs.join("renderer.log"));
    let home = home_dir().unwrap_or_default();
    workbench.start_logs(output::log_levels::argv_file(&home), window_logs.parent().expect("a session folder").to_path_buf(), cx);
    workbench.skip_dialogs = development.as_ref().is_some_and(|development| development.tests_path.is_some());
    workbench.refresh_keyboard_mapper();
    workbench.extensions_viewlet.disabled_in_env = disabled_in_env.clone();
    workbench.extensions_viewlet.disable_all_in_env = disable_all_in_env;
    workbench.extension_development = development.is_some();
    workbench.development = development.clone();
    workbench.extension_host_debug = host_debug.clone();
    workbench.proposed_api = proposed_api.clone();
    workbench.cli_profile = cli_profile.clone();
    let defaults = keybindings::default_keybindings(&extensions);
    // QuickAccess already built the core menu. Complete it before binding the profile's keybindings URI.
    command_palette::append_extensions(&mut workbench.quick_access.menu, &extensions);
    workbench.load_keybindings(defaults, keybindings_file.clone());
    // The watchers' errors prompt on a later turn (workspace_watcher.rs `watch_errors`), after
    // `restore_workspace_state` below.
    workbench.watch_settings_files(window, cx);
    workbench.migrate_configurations(cx);
    workbench.watch_policies(cx);
    workbench.start_file_watcher(cx);
    workbench.start_keybindings_watcher(cx);
    workbench.start_snippets_watcher(cx);
    workbench.start_system_wide_keybindings(cx);
    workbench.register_update_actions(window, cx);
    workbench.menus.extend(menus::extension_menus(&extensions));
    workbench.command_icons = menus::command_icons(&extensions);
    workbench.submenu_icons = menus::submenu_icons(&extensions);
    workbench.submenu_ids = menus::submenu_ids(&extensions);
    workbench.status_entries = main_thread_status_bar::static_entries(&extensions);
    workbench.file_icons = file_icons;
    workbench.product_icons = product_icons::settings_product_icons(&extensions, &settings.lock().unwrap());
    workbench.color_themes = color_themes;
    workbench.set_tree_views(&extensions, cx);
    extension_point_messages::report(&extensions);
    workbench.host.set_running_extensions(&extensions);
    workbench.set_running_rscode_extensions(&extensions);
    workbench.extensions = extensions.clone();
    workbench.start_tasks();
    if let Some(folder) = &export_default_keybindings {
        match workbench.export_default_keybindings(folder) {
            Ok(path) => eprintln!("[workbench.contrib.keybindingsExport] Wrote {}", path.display()),
            Err(error) => eprintln!("[workbench.contrib.keybindingsExport] Failed to generate default keybindings {error}"),
        }
        cx.quit();
    }
    workbench.restore_profile_state(storage.profile.clone(), application_storage);
    workbench.start_kwin_blur(cx);
    workbench.decide_on_knox(&builtins, &extensions, workspace_trust.is_trusted());
    workbench.restore_workspace_state(storage.workspace.clone());
    workbench.workspace_trust = workspace_trust;
    workbench.shared_storage = shared_storage;
    workbench.watch_recently_opened(window, cx);
    workbench.watch_window_focus(window, cx);
    workbench.watch_window_close(window, cx);
    workbench.set_installed_extensions(builtins.clone(), user_extensions.clone_for_profile(), developed.clone(), cx);
    let user_data = cx.global::<AppState>().user_data.clone();
    workbench.open_knox(&user_data, window, cx);
    workbench.import_electron_secrets(user_data.clone(), cx);
    workbench.start_extensions_watcher(cx);
    workbench.set_user_data_profiles(profile, cx);
    workbench.install_template_extensions(window, cx);
    workbench.offer_settings_import(window, cx);
    workbench.start_terminal_host();
    workbench.watch_editor_focus(window, cx);
    workbench.watch_comment_reply_blur(window, cx);
    workbench.show_trust_modal_on_start(window, cx);
    workbench.restore_notebook_editors(window, cx);
    let backup_folder = empty_window.map(|folder| user_data.join("Backups").join(folder));
    workbench.start_backups(&user_data, backup_folder, window, cx);
    perf::mark("code/willRestoreEditors");
    let resolver_cache = workbench.take_editor_resolver_cache();
    let editors_known = workbench.restore_custom_editors_memento();
    if !editors_known {
        workbench.set_restored_editor_type_controls();
    }
    let restores_parts = files.is_empty();
    workbench.open_command_line_files(files, Some((&resolver_cache, editors_known)), window, cx);
    if restores_parts && workbench.editors.active().is_some() && window.focused(cx).is_none() {
        // editorGroupView.ts `restoreEditors`: the active group's restored editor takes the focus unless
        // something else took it meanwhile.
        window.focus(&workbench.editor_focus, cx);
    }
    // editorParts.ts `restoreParts`: the editor windows come back when the main part restored its state.
    if restores_parts {
        workbench.restore_auxiliary_windows(cx);
    }
    workbench.revive_terminals(window, cx);
    workbench.run_startup_page(args.iter().any(|arg| arg == "--skip-welcome"), window, cx);
    workbench.show_release_notes_after_update(args.iter().any(|arg| arg == "--skip-release-notes"), window, cx);
    perf::set_startup_editors(workbench.visible_editor_ids());
    perf::mark("code/didRestoreEditors");
    if let Some(url) = &open_url {
        workbench.open_protocol_url(url, window, cx);
    }
    let launch = HostLaunch { process: HostProcess::Runtime(runtime), user_data: user_data.clone() };
    workbench.host_launch = Some(launch.clone());
    let activated = workbench.spawn_extension_host(host_start, launch, development, window, cx);
    if let Some(path) = screenshot {
        cx.spawn_in(window, async move |workbench, cx| {
            if activated.await.is_err() {
                return;
            }
            // Captured once eager extensions are up, so the frame shows the workbench as the host left it.
            cx.background_executor().timer(Duration::from_millis(500)).await;
            if !screenshot_keys.is_empty() {
                cx.update(|window, cx| {
                    for keystroke in &screenshot_keys {
                        window.dispatch_keystroke(keystroke.clone(), cx);
                    }
                })
                .ok();
            }
            for step in screenshot_input.split(';').filter(|step| !step.trim().is_empty()) {
                let input = screenshot_step(step).with_context(|| format!("--screenshot-input step {step:?}"));
                let dispatched = input.and_then(|input| cx.update(|window, cx| window.dispatch_event(input, cx)));
                if let Err(error) = dispatched {
                    eprintln!("{error:#}");
                    std::process::exit(1);
                }
                cx.background_executor().timer(Duration::from_millis(300)).await;
            }
            // The editor's scrollbars show at open and after a scroll, hide 500ms later and fade out
            // over 800ms; ref-screenshot waits the same.
            cx.background_executor().timer(Duration::from_millis(1500)).await;
            // The capture reads the last frame: draw one now without the input carets.
            workbench.update(cx, |workbench, _| workbench.input_carets_hidden = true).ok();
            cx.update(|window, _| window.refresh()).ok();
            cx.background_executor().timer(Duration::from_millis(100)).await;
            let saved = cx.update(|window, _| save_screenshot(window, &path)).and_then(|result| result);
            if let Err(error) = saved {
                eprintln!("screenshot failed: {error:#}");
                std::process::exit(1);
            }
            cx.update(|_, cx| cx.quit()).ok();
        })
        .detach();
    }
    perf::mark("code/didStartWorkbench");
    workbench.restored_at = Some(std::time::Instant::now());
    workbench
}

/// package.json `version`, with `-<quality>` on a build that is not stable (`insider`), as gulpfile.vscode.ts writes it.
static VERSION: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| version_for_quality(product::quality()));

/// A panic in an AppKit or Win32 callback cannot unwind and aborts the app, and the crash report has no message
/// (rscode#539): the message and its backtrace go to the session's main.log too, as Electron's main process logs there.
fn log_panics_to(main_log: PathBuf) {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        default(info);
        let thread = std::thread::current();
        let message = format!("thread '{}' {info}\n{}", thread.name().unwrap_or("<unnamed>"), std::backtrace::Backtrace::force_capture());
        output::logger::LogFile { path: main_log.clone(), rotating: true, formatted: true }.append(5, &message);
    }));
}

#[test]
fn a_panic_is_written_to_the_main_log() {
    let main_log = std::env::temp_dir().join(format!("rscode-panic-log-{}/main.log", std::process::id()));
    let previous = std::panic::take_hook();
    log_panics_to(main_log.clone());
    let _ = std::thread::Builder::new().name("panicking".into()).spawn(|| panic!("index out of bounds")).unwrap().join();
    std::panic::set_hook(previous);
    let text = std::fs::read_to_string(&main_log).unwrap();
    std::fs::remove_dir_all(main_log.parent().unwrap()).unwrap();
    assert!(text.contains(concat!("[error] thread 'panicking' panicked at ", file!(), ":")), "{text}");
    assert!(text.contains("index out of bounds"), "{text}");
}

fn version_for_quality(quality: Option<&str>) -> String {
    match quality {
        Some(quality) if quality != "stable" => format!("1.151.0-{quality}"),
        _ => "1.151.0".to_owned(),
    }
}

/// The OS whose key conventions gpui-fast's keystroke parsing and printing take, before an `App` exists.
fn host_os() -> gpui::OperatingSystem {
    match () {
        _ if cfg!(target_os = "macos") => gpui::OperatingSystem::Mac,
        _ if cfg!(target_os = "windows") => gpui::OperatingSystem::Windows,
        _ => gpui::OperatingSystem::Linux,
    }
}

/// Wu's `Keystroke::parse`, which took `secondary-` as cmd on macOS and ctrl elsewhere.
fn parse_keystroke(source: &str) -> Result<Keystroke, gpui::InvalidKeystrokeError> {
    Keystroke::parse_with_os(source, host_os())
}

/// A step of `--screenshot-input`: `right X Y` (a right click), `move X Y` or `key KEYSTROKE`, in window points.
fn screenshot_step(step: &str) -> anyhow::Result<gpui::PlatformInput> {
    let parts: Vec<&str> = step.split_whitespace().collect();
    let position = || -> anyhow::Result<gpui::Point<gpui::Pixels>> { Ok(point(px(parts.get(1).context("no x")?.parse()?), px(parts.get(2).context("no y")?.parse()?))) };
    let modifiers = gpui::Modifiers::default();
    Ok(match parts[0] {
        "right" => gpui::PlatformInput::MouseDown(gpui::MouseDownEvent { button: gpui::MouseButton::Right, position: position()?, modifiers, click_count: 1, first_mouse: false }),
        "move" => gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent { position: position()?, pressed_button: None, modifiers }),
        "key" => gpui::PlatformInput::KeyDown(gpui::KeyDownEvent { keystroke: parse_keystroke(parts.get(1).context("no key")?)?, is_held: false, prefer_character_input: false }),
        other => anyhow::bail!("unknown step {other}"),
    })
}

/// Reads the last rendered frame back from Metal, so capture needs no Screen Recording permission.
#[cfg(feature = "screenshot")]
fn save_screenshot(window: &Window, path: &std::path::Path) -> anyhow::Result<()> {
    window.render_to_image()?.save(path)?;
    Ok(())
}

#[cfg(not(feature = "screenshot"))]
fn save_screenshot(_window: &Window, _path: &std::path::Path) -> anyhow::Result<()> {
    anyhow::bail!("built without the screenshot feature: cargo gc build --features screenshot")
}

/// The color theme setting for the host scheme (`getColorThemeSettingId`); a theme no extension contributes falls back to the default, as ThemeService does.
fn settings_theme(extensions: &[ScannedExtension], settings: &Settings, cx: &App) -> anyhow::Result<theme::Theme> {
    let key = workbench::themes::color_theme_setting_id(settings, workbench::themes::host_color_scheme(cx));
    let id = settings.get_value(Some(key), &Overrides::default());
    if let Some(theme) = id.as_ref().and_then(|id| id.as_str()).and_then(|id| load_theme(extensions, id).ok()) {
        return Ok(theme);
    }
    let default = &settings.registry.property(key).expect("the color theme settings are registered").default;
    load_theme(extensions, default.as_str().expect("the default theme is a settings id"))
}

/// workbenchThemeService.ts `initializeFileIconTheme`: `null` is the built-in "no icons" theme, an unknown id the default.
fn settings_file_icons(extensions: &[ScannedExtension], settings: &Settings) -> anyhow::Result<Option<file_icons::FileIconTheme>> {
    let id = settings.get_value(Some("workbench.iconTheme"), &Overrides::default());
    let id = match id {
        Some(serde_json::Value::Null) => return Ok(None),
        Some(serde_json::Value::String(id)) => id,
        _ => file_icons::DEFAULT_ICON_THEME.to_string(),
    };
    let theme = file_icons::FileIconTheme::load(extensions, &id).or_else(|_| file_icons::FileIconTheme::load(extensions, file_icons::DEFAULT_ICON_THEME))?;
    Ok(Some(theme))
}

#[cfg(test)]
fn default_settings() -> Arc<Mutex<Settings>> {
    Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), PathBuf::from("/nonexistent/User"), None)))
}

/// The running test's name, for a temporary folder of its own: tests run in parallel threads named after them, and
/// one that removes or rewrites a folder another test has open breaks it.
#[cfg(test)]
fn test_name() -> String {
    std::thread::current().name().unwrap_or("main").replace("::", "-")
}

/// A folder of another scheme at `path`'s URI path, where a local folder could also be.
#[cfg(test)]
fn vfs(path: &Path) -> uri::Uri {
    uri::Uri::new("vscode-vfs", "github", &uri::Uri::file(&path.to_string_lossy()).path, "", "").unwrap()
}

#[test]
fn icon_theme_follows_workbench_icon_theme() {
    let extensions = scan_builtin_extensions(&PathBuf::from(env!("VSCODE_SRC")).join("extensions")).unwrap();
    let user_home = std::env::temp_dir().join(format!("code-gpui-icon-theme-{}", std::process::id()));
    std::fs::create_dir_all(&user_home).unwrap();
    let icons_with = |settings_json: &str| {
        std::fs::write(user_home.join("settings.json"), settings_json).unwrap();
        let settings = Settings::load(Registry::with_extensions(&[]), user_home.clone(), None);
        settings_file_icons(&extensions, &settings).unwrap().is_some()
    };
    assert!(icons_with("{}"));
    assert!(!icons_with(r#"{ "workbench.iconTheme": null }"#));
    assert!(icons_with(r#"{ "workbench.iconTheme": "no-such-theme" }"#));
    std::fs::remove_dir_all(&user_home).unwrap();
}

/// Before the first window only the default profile's settings can override these startup defaults.
/// Use the same JSONC parser as Settings::load_user without building a separate registry and context keys.
fn startup_settings(user_data: &Path) -> config::model::ConfigurationModel {
    let Ok(content) = std::fs::read_to_string(user_data.join("User/settings.json")) else { return Default::default() };
    config::model::parse_content(&content, None, &Default::default()).model
}

#[test]
fn startup_settings_match_the_default_profile() {
    let root = std::env::temp_dir().join(format!("rscode-startup-settings-{}", std::process::id()));
    let user = root.join("User");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&user).unwrap();
    for content in [
        None,
        Some(r#"{ /* JSONC */ "window.restoreWindows": "preserve", "window.restoreFullscreen": true, "application.shellEnvironmentResolutionTimeout": 1.5, }"#),
        Some(r#"{ "window.restoreWindows": 42, "window.restoreFullscreen": "true", "application.shellEnvironmentResolutionTimeout": null }"#),
        Some(r#"{ "[rust]": { "window.restoreWindows": "none", "window.restoreFullscreen": true, "application.shellEnvironmentResolutionTimeout": 2 } }"#),
    ] {
        if let Some(content) = content {
            std::fs::write(user.join("settings.json"), content).unwrap();
        }
        let startup = startup_settings(&root);
        let full = Settings::load(Registry::with_extensions(&[]), user.clone(), None);
        for (key, default) in [("window.restoreWindows", json!("all")), ("window.restoreFullscreen", json!(false)), ("application.shellEnvironmentResolutionTimeout", json!(10))] {
            assert_eq!(startup.get_value(Some(key)).or(Some(default)), full.get_value(Some(key), &Overrides::default()), "{key} in {content:?}");
        }
    }
    std::fs::remove_dir_all(root).unwrap();
}

/// windowsMainService.ts `getPathsToOpen` at startup: the last session's windows open for a start without paths, and
/// next to the command line's paths or the documents Finder hands the app with `window.restoreWindows` `preserve`.
fn last_session_windows(user_data: &Path, cli_paths: bool, opens_documents: bool) -> Vec<windows_state::WindowState> {
    let user_settings = startup_settings(user_data);
    let setting = user_settings.get_value(Some("window.restoreWindows"));
    let setting = setting.as_ref().and_then(|value| value.as_str()).unwrap_or("all");
    if (cli_paths || opens_documents) && setting != "preserve" {
        return Vec::new();
    }
    let restore_fullscreen = user_settings.get_value(Some("window.restoreFullscreen")) == Some(json!(true));
    let (last_active, opened) = windows_state::load(user_data);
    let mut windows = windows_state::to_restore(setting, last_active, opened);
    // windowsStateHandler.ts `getNewWindowState`: fullscreen comes back only with `window.restoreFullscreen`.
    for ui in windows.iter_mut().filter_map(|window| window.ui.as_mut()).filter(|ui| ui.mode == windows_state::FULLSCREEN && !restore_fullscreen) {
        ui.mode = windows_state::NORMAL;
    }
    windows
}

/// windowsMainService.ts `doOpen`: open files in the restored empty window that already owns their hot-exit
/// backup. If a backup is not in the saved window list, let the new window recover it as usual.
fn reuse_startup_backup(user_data: &Path, startup: &mut WindowRequest, restored: &mut Vec<windows_state::WindowState>) {
    let owner = |backup: String| restored.iter().position(|window| {
        window.workspace.is_none() && window.folder.is_none()
            && window.backup_path.as_deref().and_then(Path::file_name).is_some_and(|name| name == backup.as_str())
    });
    if startup.workspace.is_none()
        && !startup.files.is_empty()
        && !restored.is_empty()
        && let Some(owners) = backups::empty_window_backups(user_data).into_iter().map(owner).collect::<Option<Vec<_>>>()
        && let Some(&index) = owners.first()
    {
        let window = restored.remove(index);
        startup.backup_folder = window.backup_path;
        // The file was asked for, so its window does not come back minimized.
        startup.ui = window.ui.map(|ui| windows_state::UiState { minimized: false, ..ui });
    }
}

/// windowsMainService.ts `doOpen` of a window of the last session: its workspace file, else its folder by URI
/// (`resolveOpenable`), with its empty window backup folder and its state.
fn restored_request(window: windows_state::WindowState) -> WindowRequest {
    let workspace = window.workspace.map(Workspace::open).or_else(|| window.folder.map(Workspace::open_uri));
    WindowRequest { workspace, backup_folder: window.backup_path, ui: window.ui, ..WindowRequest::default() }
}

#[test]
fn a_finder_launch_restores_the_last_session_only_with_preserve() {
    let user_data = std::env::temp_dir().join(format!("rscode-finder-launch-{}", std::process::id()));
    // The `fsPath` the stored folder URI reads back as: a lower-case drive letter on Windows.
    let user_data = PathBuf::from(uri::Uri::file(&user_data.to_string_lossy()).fs_path());
    let _ = std::fs::remove_dir_all(&user_data);
    std::fs::create_dir_all(user_data.join("User/globalStorage")).unwrap();
    std::fs::create_dir_all(user_data.join("folder")).unwrap();
    let folder = windows_state::WindowState { folder: Some(uri::Uri::file(&user_data.join("folder").to_string_lossy())), ..Default::default() };
    windows_state::save(&user_data, Some(&folder), &[], None);
    let restored_with = |setting: &str| {
        std::fs::write(user_data.join("User/settings.json"), format!(r#"{{ "window.restoreWindows": "{setting}" }}"#)).unwrap();
        last_session_windows(&user_data, false, true)
    };
    assert_eq!(restored_with("preserve"), [folder]);
    assert_eq!(restored_with("all"), []);
    std::fs::remove_dir_all(&user_data).unwrap();
}

#[test]
fn a_file_startup_reuses_only_the_window_that_owns_its_backup() {
    use workbench::command_line::{FileToOpen, FilesToOpen};
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("rscode-startup-backup-{}-{nanos:x}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let home = |id: &str| dir.join("Backups").join(id);
    let draft = uri::Uri::parse("untitled:Untitled-1").unwrap();
    let backed_up = |id: &str| {
        backups::register(&dir, "emptyWindows", json!({ "backupFolder": id }));
        windows_state::WindowState { backup_path: Some(home(id)), ..Default::default() }
    };
    let recovered = windows_state::WindowState {
        ui: Some(windows_state::UiState { mode: windows_state::NORMAL, display: None, x: 10., y: 20., width: 800., height: 600., minimized: true }),
        ..backed_up("after-last-session")
    };
    let old = backed_up("last-session");
    let mut restored = vec![old.clone()];
    backups::write(&home("after-last-session"), &draft, "", None, b"recovered").unwrap();
    let files = FilesToOpen {
        open: vec![FileToOpen { path: "requested.ts".into(), line: None, column: None }],
        wait_marker: Some("wait".into()),
        ..Default::default()
    };
    let mut startup = WindowRequest { files: files.clone(), ..Default::default() };
    reuse_startup_backup(&dir, &mut startup, &mut restored);
    assert!(startup.backup_folder.is_none(), "an older empty window must not shadow an unlisted backup");
    assert_eq!(restored, [old.clone()]);

    backups::write(&home("last-session"), &draft, "", None, b"older").unwrap();
    let mut restored = vec![recovered.clone()];
    reuse_startup_backup(&dir, &mut startup, &mut restored);
    assert!(startup.backup_folder.is_none(), "no other window recovers the unlisted backup");
    assert_eq!(restored, [recovered.clone()]);

    restored.push(old.clone());
    reuse_startup_backup(&dir, &mut startup, &mut restored);
    let shown = recovered.ui.map(|ui| windows_state::UiState { minimized: false, ..ui });
    assert_eq!((startup.backup_folder, startup.ui, startup.files), (recovered.backup_path, shown, files));
    assert_eq!(restored, [old]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// windowsMainService.ts `open` with `addRecentlyOpened`: the window's folder or workspace and its file.
fn add_recently_opened<'a>(shared: &mut storage::Storage, workspace: Option<&Workspace>, files: impl Iterator<Item = &'a Path>) {
    let mut opened = Vec::new();
    // workspacesHistoryMainService.ts: untitled workspaces are not remembered.
    if let Some(workspace) = workspace.filter(|workspace| !workspace.file.as_deref().is_some_and(config::workspace::is_untitled_workspace)) {
        opened.push(match &workspace.file {
            Some(file) => recently_opened::entry(recently_opened::Kind::Workspace, file, None),
            // `IRecentFolder.folderUri`: the folder's `uri` as `URI.toString()`.
            None => serde_json::json!({ "folderUri": workspace.folders[0].uri().to_string(false) }),
        });
    }
    opened.extend(files.map(|file| recently_opened::entry(recently_opened::Kind::File, file, None)));
    if !opened.is_empty() {
        recently_opened::add(shared, opened);
    }
}

/// A folder of another scheme is remembered by its URI (`IRecentFolder.folderUri`), not as a `file` URI of its path.
#[test]
fn a_folder_is_remembered_by_its_uri() {
    let mut shared = storage::Storage::in_memory();
    let uri = "vscode-vfs://github/home/p";
    let folder = config::workspace::WorkspaceFolder::new(uri::Uri::parse(uri).unwrap(), "p".into());
    add_recently_opened(&mut shared, Some(&Workspace { file: None, folders: vec![folder], transient: false }), std::iter::empty());
    assert_eq!(recently_opened::load(&mut shared).workspaces, [serde_json::json!({ "folderUri": uri })]);
}

/// The APPLICATION_SHARED storage, `sharedStorage/state.vscdb` in `--shared-data-dir`, else in
/// `~/<sharedDataFolderName>`.
fn open_shared_storage(shared_data: Option<PathBuf>) -> anyhow::Result<storage::Storage> {
    let shared_data = match shared_data {
        Some(dir) => dir,
        None => home_dir().context("HOME or USERPROFILE is not set")?.join(product::get("sharedDataFolderName").as_str().context("product.json has no sharedDataFolderName")?),
    };
    let dir = shared_data.join("sharedStorage");
    std::fs::create_dir_all(&dir)?;
    Ok(storage::Storage::open(&dir.join("state.vscdb")))
}

/// app.ts "UNC Host Allowlist" from the user's settings, and main.ts `allowWindowsUNCPath` of the extensions folder.
#[cfg(windows)]
fn configure_unc_access(user_data: &Path, extensions_folder: &Path) {
    let user_settings = Settings::load(Registry::with_extensions(&[]), user_data.join("User"), None);
    let setting = |key: &str| user_settings.get_value(Some(key), &Overrides::default());
    if setting("security.restrictUNCAccess") == Some(json!(false)) {
        files::unc::disable_unc_access_restrictions();
    } else {
        files::unc::add_unc_hosts_to_allowlist(&setting("security.allowedUNCHosts").unwrap_or_default());
    }
    if let Some(host) = files::unc::unc_host(&extensions_folder.to_string_lossy()) {
        files::unc::add_unc_host_to_allowlist(host);
    }
}

/// main.ts `resolveShellEnv` merged into `process.env`: a Dock launch gets the login shell's PATH for the host,
/// terminals and tasks. Runs before the host and the UI start.
#[cfg(unix)]
fn apply_shell_env(force_disable: bool, user_data: &Path) -> Option<String> {
    let env: std::collections::HashMap<String, String> = std::env::vars_os().filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?))).collect();
    let timeout = shell_env::resolution_timeout(startup_settings(user_data).get_value(Some("application.shellEnvironmentResolutionTimeout")));
    match shell_env::resolve_shell_env(&env, force_disable, timeout) {
        Some(Ok(resolved)) => {
            for (key, value) in resolved {
                // SAFETY: the host and the UI start later; the one other thread, `launch` (launch::listen), reads no environment variable.
                unsafe { std::env::set_var(key, value) };
            }
            None
        }
        Some(Err(message)) => {
            eprintln!("[shellEnv] {message}");
            Some(message)
        }
        None => None,
    }
}

/// Each Linux webview paints in a GtkOffscreenWindow, which has no GL. WebKitGTK's default DMA-BUF frames make the
/// view ask GDK for a GL context on that window, and GDK's `g_error` aborts the editor (rscode#327, #369, #494).
/// Shared-memory frames are drawn with cairo, the surface `pump_gtk` reads back; the web process keeps its GPU.
/// Set before GTK starts, unless the user set it.
#[cfg(target_os = "linux")]
fn use_shared_memory_webview_frames() {
    const FORCE_SHM: &str = "WEBKIT_DMABUF_RENDERER_FORCE_SHM";
    if std::env::var_os(FORCE_SHM).is_none() {
        // SAFETY: as in `apply_shell_env`: the host and the UI start later; the `launch` thread reads no environment variable.
        unsafe { std::env::set_var(FORCE_SHM, "1") };
    }
}

/// shellEnv.ts `getResolvedShellEnv` skips Windows: the process environment stays as it is.
#[cfg(windows)]
fn apply_shell_env(_force_disable: bool, _user_data: &Path) -> Option<String> {
    None
}

/// The port's own extensions in a checkout. A package has them among the others.
fn own_extensions() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../extensions/builtin"))
}

/// The language pack for `locale`: the user's, else the one that the app brings.
pub(crate) fn resolve_display_language(app_root: &Path, user_data: &Path, locale: &str) -> exthost::language_packs::Nls {
    let bundled = app_root.join("extensions");
    exthost::language_packs::resolve_nls(user_data, locale, || {
        exthost::language_packs::built_in_language_packs(if product::is_bundled(app_root) { &bundled } else { own_extensions() })
    })
}

/// The built-in extensions: `VSCODE_GPUI_EXTENSIONS` (a checkout's set) or `<app root>/extensions`, then the dev
/// system extensions and, run from a checkout, the port's own (extensions/builtin, which a package copies into `extensions`).
pub(crate) fn scan_system_extensions(app_root: &Path) -> anyhow::Result<Vec<ScannedExtension>> {
    let extensions_dir = std::env::var_os("VSCODE_GPUI_EXTENSIONS").map(PathBuf::from).unwrap_or_else(|| app_root.join("extensions"));
    let mut extensions = scan_builtin_extensions(&extensions_dir)?;
    let lists = ["builtInExtensions", "portBuiltInExtensions"].map(|key| product::get(key).as_array().into_iter().flatten());
    let names = lists.into_iter().flatten().filter_map(|extension| extension["name"].as_str());
    extensions.extend(exthost::scan::scan_dev_system_extensions(app_root, names)?);
    if !product::is_bundled(app_root) {
        extensions.extend(scan_builtin_extensions(own_extensions())?);
    }
    Ok(extensions)
}

#[test]
fn the_only_color_themes_are_knoxcoders_own() {
    let extensions = scan_system_extensions(Path::new(env!("VSCODE_SRC"))).unwrap();
    let mut themes: Vec<_> = theme::color_themes(&extensions).unwrap().into_iter().map(|entry| (entry.settings_id, entry.extension_id)).collect();
    themes.sort();
    assert_eq!(themes, ["Dark", "Light"].map(|id| (id.to_owned(), "knoxcoder.knoxcoder-theme".to_owned())));
    let icons = extensions.iter().flat_map(|extension| extension.description["contributes"]["iconThemes"].as_array().cloned().unwrap_or_default());
    let mut icons: Vec<_> = icons.map(|theme| theme["id"].as_str().unwrap().to_owned()).collect();
    icons.sort();
    assert_eq!(icons, ["vs-minimal", "vs-seti", "vscode-modern-color-icons", "vscode-modern-icons"]);

    // The names 2.x replaces (workbenchThemeService.test.ts, `migrateThemeSettingsId`), VS Code's defaults for high contrast too.
    let load = |id: &str| theme::load_theme(&extensions, id).ok().map(|theme| theme.settings_id);
    let dark = ["Dark", "Default Dark Modern", "Default Dark+", "Dark 2026", "One Dark Pro", "Experimental Dark", "VS Code Dark", "Monokai", "Abyss", "Default High Contrast"];
    assert_eq!(dark.map(load), dark.map(|_| Some("Dark".to_owned())));
    let light = ["Light", "Default Light Modern", "Default Light+", "Light 2026", "Experimental Light", "VS Code Light", "Quiet Light", "Solarized Light", "Default High Contrast Light"];
    assert_eq!(light.map(load), light.map(|_| Some("Light".to_owned())));
    assert_eq!(load("Some Custom Theme"), None);
}

#[test]
fn a_checkout_run_scans_the_port_extensions() {
    let ids: Vec<String> = scan_system_extensions(Path::new(env!("VSCODE_SRC"))).unwrap().into_iter().map(|extension| extension.id).collect();
    for port_extension in ["vscode.knox", "knoxcoder.knoxcoder-theme", "knoxcoder.language-pack-zh-cn", "rscode.zed-support"] {
        assert!(ids.iter().any(|id| id == port_extension), "{port_extension} in {ids:?}");
    }
}

/// `os.homedir()`: a Windows session started from Explorer has `USERPROFILE` but no `HOME`.
pub(crate) fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from)
}

fn prepare_user_data(override_dir: Option<&str>) -> anyhow::Result<PathBuf> {
    let dir = match (override_dir, portable::data()) {
        (Some(dir), _) => PathBuf::from(dir),
        (None, Some(portable)) => portable.join("user-data"),
        (None, None) => default_user_data(product::name_short())?,
    };
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    Ok(dir)
}

/// userDataPath.ts `getUserDataPath`: the folder KnoxCoder 2.x keeps settings, keybindings and window state in.
pub(crate) fn default_user_data(product_name: &str) -> anyhow::Result<PathBuf> {
    let variable = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from);
    let app_data = match variable("VSCODE_APPDATA") {
        Some(dir) => dir,
        None if cfg!(windows) => variable("APPDATA").or_else(|| Some(variable("USERPROFILE")?.join("AppData").join("Roaming"))).context("APPDATA is not set")?,
        None => {
            let home = home_dir().context("HOME is not set")?;
            if cfg!(target_os = "macos") { home.join("Library/Application Support") } else { variable("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config")) }
        }
    };
    Ok(app_data.join(product_name))
}
