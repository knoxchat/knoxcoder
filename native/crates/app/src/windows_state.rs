//! windowsStateHandler.ts: the windows of the last session in `storage.json` (`windowsState`), the ones a start
//! without paths opens again (`window.restoreWindows`), and their size and place.

use std::path::{Path, PathBuf};

use config::workspace::Workspace;
use gpui::{App, Bounds, DisplayId, Pixels, Window, WindowBounds, point, px, size};
use serde_json::{Value, json};
use storage::state::FileStorage;

use crate::keybindings::Os;
use crate::uri::Uri;

const WINDOWS_STATE_KEY: &str = "windowsState";
const EXACT_RESTORE_KEY: &str = "windowsExactRestore";

/// `WindowMode`.
pub const MAXIMIZED: u64 = 0;
pub const NORMAL: u64 = 1;
pub const FULLSCREEN: u64 = 3;

/// `IWindowState` of one window: its workspace file, folder (`folderUri`, of any scheme) or empty window backup
/// folder, and `uiState`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WindowState {
    pub workspace: Option<PathBuf>,
    pub folder: Option<Uri>,
    pub backup_path: Option<PathBuf>,
    pub ui: Option<UiState>,
}

impl WindowState {
    /// `toWindowState` of a window on `workspace`: its workspace file, else its folder's URI.
    pub fn of(workspace: Option<&Workspace>, backup_path: Option<PathBuf>, ui: Option<UiState>) -> WindowState {
        WindowState {
            workspace: workspace.and_then(|workspace| workspace.file.clone()),
            folder: workspace.filter(|workspace| workspace.file.is_none()).map(|workspace| workspace.folders[0].uri().clone()),
            backup_path,
            ui,
        }
    }
}

/// `IWindowUIState`: the mode, and the bounds in points from the top left of the display.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiState {
    pub mode: u64,
    pub display: Option<u64>,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// Only recorded and restored when the app restores the windows exactly.
    pub minimized: bool,
}

/// The size of a new window on every screen: of 2.x (window.ts `DEFAULT_EMPTY_WINDOW_SIZE`, `DEFAULT_WORKSPACE_WINDOW_SIZE`)
/// and of this app under `window.newWindowDimensions` `default`.
const DEFAULT_SIZES: [(f64, f64); 3] = [(1200., 800.), (1440., 900.), (1024., 768.)];

impl UiState {
    /// Nobody gave the window this size, so it may fill the screen as a new one does.
    pub fn has_default_size(&self) -> bool {
        self.mode == NORMAL && DEFAULT_SIZES.contains(&(self.width, self.height))
    }
}

/// `IExactRestoreState`: the next start restores the windows exactly as they were, minimized ones minimized, after
/// the app restarted while the user was away.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ExactRestore {
    /// macOS: hide the app again after showing its windows.
    pub hide_application: bool,
}

/// windowsStateHandler.ts `nextExactRestore`, written as the app quits without a veto (`setNextExactRestore`).
#[derive(Default)]
pub struct NextExactRestore(pub Option<ExactRestore>);

impl gpui::Global for NextExactRestore {}

/// windowsStateHandler.ts `lastClosedState`: the last window closed, the last active one of a quit without windows;
/// forgotten once another window opens.
pub struct LastClosedWindow(pub Option<WindowState>);

impl gpui::Global for LastClosedWindow {}

/// `doGetNewWindowState` from the stored state: a window last seen on the same workspace, folder or empty window
/// backup takes its place, and the first window the last active one's.
pub fn stored_ui_state(user_data: &Path, window: &WindowState, first_window: bool, cx: &App) -> Option<UiState> {
    let (last_active, opened) = load(user_data);
    let same = |other: &&WindowState| match (&window.workspace, &window.folder) {
        (Some(workspace), _) => other.workspace.as_ref() == Some(workspace),
        (None, Some(folder)) => other.folder.as_ref().is_some_and(|other| other.is_equal_biased_ignore_path_case(folder)),
        (None, None) => window.backup_path.is_some() && other.backup_path == window.backup_path,
    };
    if let Some(ui) = opened.iter().find(same).and_then(|other| other.ui) {
        return Some(ui);
    }
    let last_closed = cx.try_global::<LastClosedWindow>().and_then(|closed| closed.0.clone());
    last_closed.or(last_active).filter(|_| first_window).and_then(|last| last.ui)
}

/// windowsStateHandler.ts `doGetNewWindowState` for a window without a stored state. The default is `maximized`, not
/// upstream's `default` (port/notes.md "Window state"); `restored` is where such a window goes when it no longer fills the screen.
pub fn new_window_bounds(os: Os, last_active: Option<WindowBounds>, bounds: Bounds<Pixels>, restored: Bounds<Pixels>, open: &[Bounds<Pixels>], setting: impl Fn(&str) -> Option<Value>) -> WindowBounds {
    let dimensions = setting("window.newWindowDimensions");
    match (dimensions.as_ref().and_then(Value::as_str).unwrap_or("maximized"), last_active) {
        ("fullscreen", _) => WindowBounds::Fullscreen(bounds),
        // windowsStateHandler.ts (vscode#19331): inherit only the mode of a full-screen window.
        ("inherit" | "offset", Some(WindowBounds::Fullscreen(_))) => WindowBounds::Fullscreen(bounds),
        ("inherit", Some(inherited)) => inherited,
        ("offset", Some(WindowBounds::Windowed(inherited))) => WindowBounds::Windowed(cascade(inherited, open)),
        ("offset", Some(inherited)) => inherited,
        // GPUI shows the NSWindow before handing it to the app. Request the new Space at creation and
        // keep the new window's own restore bounds. window.ts `useNativeFullScreen`: native tabs require it.
        ("default" | "maximized", Some(WindowBounds::Fullscreen(_))) if os == Os::Macintosh
            && (setting("window.nativeFullScreen") != Some(Value::Bool(false)) || setting("window.nativeTabs") == Some(Value::Bool(true))) => {
            WindowBounds::Fullscreen(cascade(bounds, open))
        }
        ("maximized", _) => WindowBounds::Maximized(restored),
        _ => WindowBounds::Windowed(cascade(bounds, open)),
    }
}

/// Most of the room that the display (the primary one without `display`) has for windows, in its center.
pub fn restored_bounds(display: Option<DisplayId>, cx: &App) -> Bounds<Pixels> {
    let room = display.and_then(|id| cx.find_display(id)).or_else(|| cx.primary_display()).map_or(gpui::DEFAULT_WINDOW_SIZE, |display| display.visible_bounds().size);
    let bounds = Bounds::centered(display, size((room.width * 0.85).round(), (room.height * 0.85).round()), cx);
    Bounds::new(point(bounds.origin.x.round(), bounds.origin.y.round()), bounds.size)
}

/// `ensureNoOverlap`: 30 points right and down until no open window shares the left or top edge.
fn cascade(mut bounds: Bounds<Pixels>, open: &[Bounds<Pixels>]) -> Bounds<Pixels> {
    while open.iter().any(|other| other.origin.x == bounds.origin.x || other.origin.y == bounds.origin.y) {
        bounds.origin = bounds.origin + point(px(30.), px(30.));
    }
    bounds
}

/// `restoreWindowsState`: the last active window and the opened windows.
pub fn load(user_data: &Path) -> (Option<WindowState>, Vec<WindowState>) {
    let storage = FileStorage::open(&storage_file(user_data));
    let Some(state) = storage.get_item(WINDOWS_STATE_KEY) else { return (None, Vec::new()) };
    let opened = state["openedWindows"].as_array().into_iter().flatten().map(parse).collect();
    (state.get("lastActiveWindow").filter(|window| window.is_object()).map(parse), opened)
}

/// `getWindowsStateStoreData` written as the app quits, with `nextExactRestore` (`onWillShutdown`).
pub fn save(user_data: &Path, last_active: Option<&WindowState>, opened: &[WindowState], exact: Option<ExactRestore>) {
    let mut storage = FileStorage::open(&storage_file(user_data));
    let mut state = json!({ "openedWindows": opened.iter().map(serialize).collect::<Vec<_>>() });
    if let Some(last_active) = last_active {
        state["lastActiveWindow"] = serialize(last_active);
    }
    storage.set_item(WINDOWS_STATE_KEY, Some(state));
    if let Some(exact) = exact {
        storage.set_item(EXACT_RESTORE_KEY, Some(json!({ "hideApplication": exact.hide_application })));
    }
}

/// windowsMainService.ts `restoreExactlyOnNextStartup`: the app hidden now is hidden again then.
pub fn restore_exactly_on_next_startup(restore: bool, cx: &mut App) {
    let next = restore.then(|| ExactRestore { hide_application: app_hidden() });
    cx.set_global(NextExactRestore(next));
}

/// `app.isHidden()`; tests run off the main thread, without an NSApplication.
fn app_hidden() -> bool {
    #[cfg(target_os = "macos")]
    return objc2::MainThreadMarker::new().is_some_and(|mtm| objc2_app_kit::NSApplication::sharedApplication(mtm).isHidden());
    #[cfg(not(target_os = "macos"))]
    false
}

/// `takeExactRestore`: the exact restore the last quit asked for, which applies to this start only.
pub fn take_exact_restore(user_data: &Path) -> Option<ExactRestore> {
    let mut storage = FileStorage::open(&storage_file(user_data));
    let hide_application = storage.get_item(EXACT_RESTORE_KEY)?["hideApplication"].as_bool();
    storage.set_item(EXACT_RESTORE_KEY, None);
    eprintln!("[WindowsStateHandler] restoring windows exactly");
    Some(ExactRestore { hide_application: hide_application? })
}

/// `doGetPathsFromLastSession`: `none` nothing, `one` the last active window, `folders` the opened windows and the
/// last active one with a folder or workspace, `all` and `preserve` every one; each window once.
pub fn to_restore(setting: &str, last_active: Option<WindowState>, opened: Vec<WindowState>) -> Vec<WindowState> {
    if setting == "none" {
        return Vec::new();
    }
    let mut windows = match setting {
        "one" => Vec::new(),
        _ => opened,
    };
    windows.extend(last_active);
    let mut restore: Vec<WindowState> = Vec::new();
    for mut window in windows {
        // windowsMainService.ts `resolveOpenable`: a `file` path is sanitized (`doResolveFilePath`) before the disk check
        // and the duplicate check, which `doOpen` runs on the resolved workspaces (`distinct`).
        let sanitized = crate::workbench::command_line::sanitized;
        window.workspace = window.workspace.map(|file| sanitized(&file));
        window.folder = window.folder.map(|folder| match folder.scheme == "file" {
            true => Uri::file(&sanitized(Path::new(&folder.fs_path())).to_string_lossy()),
            false => folder,
        });
        // Only a `file` folder is checked on disk.
        let has_workspace = window.workspace.as_ref().is_some_and(|file| file.is_file()) || window.folder.as_ref().is_some_and(|folder| folder.scheme != "file" || Path::new(&folder.fs_path()).is_dir());
        let empty_with_backups = window.backup_path.is_some() && setting != "folders";
        if !has_workspace && !empty_with_backups {
            continue;
        }
        let same = |other: &WindowState| (other.workspace.is_some() && other.workspace == window.workspace) || other.folder.as_ref().zip(window.folder.as_ref()).is_some_and(|(other, folder)| other.is_equal_biased_ignore_path_case(folder)) || (other.backup_path.is_some() && other.backup_path == window.backup_path);
        if let Some(index) = restore.iter().position(same) {
            restore.remove(index);
        }
        restore.push(window);
    }
    restore
}

/// `serializeWindowState` of an open window; simple full screen is the full screen mode over the bounds it restores.
pub fn ui_state(window: &Window, cx: &App) -> UiState {
    let (mode, bounds) = match crate::full_screen::window_bounds(window) {
        WindowBounds::Fullscreen(bounds) => (FULLSCREEN, bounds),
        WindowBounds::Maximized(bounds) => (MAXIMIZED, bounds),
        WindowBounds::Windowed(bounds) => (if window.is_maximized() { MAXIMIZED } else { NORMAL }, bounds),
    };
    let display = window.display(cx).map(|display| u64::from(display.id()));
    let points = |pixels: Pixels| f64::from(f32::from(pixels));
    UiState { mode, display, x: points(bounds.origin.x), y: points(bounds.origin.y), width: points(bounds.size.width), height: points(bounds.size.height), minimized: false }
}

/// `isMinimized`; none on GPUI's test platform.
pub fn is_minimized(window: &Window) -> bool {
    #[cfg(target_os = "macos")]
    return crate::dialog::app_kit_window(window).is_some_and(|window| window.isMiniaturized());
    // shortcut: GPUI has no minimized state on Linux, upgrade when gpui_platform_linux exposes one.
    #[cfg(not(target_os = "macos"))]
    {
        let _ = window;
        false
    }
}

/// `validateWindowState`: the display and bounds to open a restored window with, none when its display is gone or
/// the bounds lie off it.
pub fn window_bounds(ui: UiState, cx: &App) -> Option<(DisplayId, WindowBounds)> {
    let display = cx.find_display(DisplayId::new(ui.display?))?;
    let bounds = Bounds::new(point(px(ui.x as f32), px(ui.y as f32)), size(px(ui.width as f32), px(ui.height as f32)));
    if !Bounds::new(point(px(0.), px(0.)), display.bounds().size).intersects(&bounds) {
        return None;
    }
    let room = display.visible_bounds().size;
    let window_bounds = match ui.mode {
        // macOS and Linux store the frame that fills the screen, on X11 without the title bar. NSWindow `zoom:` takes a window out of that
        // frame again, and a window that is no longer maximized would hardly change.
        MAXIMIZED if bounds.size.width >= room.width * 0.9 && bounds.size.height >= room.height * 0.9 => WindowBounds::Maximized(restored_bounds(Some(display.id()), cx)),
        MAXIMIZED => WindowBounds::Maximized(bounds),
        FULLSCREEN => WindowBounds::Fullscreen(bounds),
        _ => WindowBounds::Windowed(bounds),
    };
    Some((display.id(), window_bounds))
}

pub(crate) fn storage_file(user_data: &Path) -> PathBuf {
    user_data.join("User/globalStorage/storage.json")
}

fn parse(window: &Value) -> WindowState {
    let path = |uri: &Value| uri.as_str().and_then(|uri| Uri::parse(uri).ok()).filter(|uri| uri.scheme == "file").map(|uri| PathBuf::from(uri.fs_path()));
    let ui = &window["uiState"];
    let number = |key: &str| ui[key].as_f64();
    let ui = match (number("x"), number("y"), number("width"), number("height")) {
        (Some(x), Some(y), Some(width), Some(height)) => Some(UiState { mode: ui["mode"].as_u64().unwrap_or(NORMAL), display: ui["display"].as_u64(), x, y, width, height, minimized: ui["minimized"] == true }),
        _ => None,
    };
    // `restoreWindowState`: `URI.parse` of the folder, any scheme.
    let folder = window["folder"].as_str().and_then(|uri| Uri::parse(uri).ok());
    WindowState { workspace: path(&window["workspaceIdentifier"]["configURIPath"]), folder, backup_path: window["backupPath"].as_str().map(PathBuf::from), ui }
}

fn serialize(window: &WindowState) -> Value {
    let uri = |path: &PathBuf| json!(Uri::file(&path.to_string_lossy()).to_string(false));
    let mut state = json!({});
    if let Some(workspace) = &window.workspace {
        let id = window.backup_path.as_ref().and_then(|path| path.file_name()).map(|id| id.to_string_lossy().into_owned());
        state["workspaceIdentifier"] = json!({ "id": id, "configURIPath": uri(workspace) });
    }
    if let Some(folder) = &window.folder {
        state["folder"] = json!(folder.to_string(false));
    }
    if let Some(backup_path) = &window.backup_path {
        state["backupPath"] = json!(backup_path.to_string_lossy());
    }
    if let Some(ui) = window.ui {
        state["uiState"] = json!({ "mode": ui.mode, "display": ui.display, "x": ui.x, "y": ui.y, "width": ui.width, "height": ui.height });
        if ui.minimized {
            state["uiState"]["minimized"] = json!(true);
        }
    }
    state
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rscode-windows-state-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("folder")).unwrap();
        std::fs::create_dir_all(dir.join("User/globalStorage")).unwrap();
        // The `fsPath` of the stored URI: Windows reads the drive letter back in lower case.
        PathBuf::from(Uri::file(&dir.to_string_lossy()).fs_path())
    }

    fn file_uri(path: &Path) -> Uri {
        Uri::file(&path.to_string_lossy())
    }

    #[test]
    fn the_state_round_trips_through_storage_json() {
        let dir = scratch("save");
        let ui = Some(UiState { mode: NORMAL, display: Some(1), x: 10., y: 20., width: 1024., height: 768., minimized: true });
        let folder = WindowState { folder: Some(file_uri(&dir.join("folder"))), backup_path: Some(dir.join("Backups/abc")), ui, ..WindowState::default() };
        let empty = WindowState { backup_path: Some(dir.join("Backups/123")), ..WindowState::default() };
        save(&dir, Some(&folder), &[empty.clone(), folder.clone()], None);
        assert_eq!(load(&dir), (Some(folder), vec![empty, WindowState { folder: Some(file_uri(&dir.join("folder"))), backup_path: Some(dir.join("Backups/abc")), ui, ..WindowState::default() }]));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A `file` folder is stored as it was before folders kept their URI (`URI.file` of the path); a path `URI.file`
    /// rejects (four leading slashes) is stored by its folder's URI and reads back as no folder.
    #[test]
    fn a_file_folder_is_stored_as_before() {
        let dir = scratch("file-bytes");
        let folder = |path: PathBuf| WindowState { folder: Some(config::workspace::Workspace::folder(path).folders[0].uri().clone()), ..WindowState::default() };
        save(&dir, None, &[folder(dir.join("folder")), folder(PathBuf::from("////x"))], None);
        let before = serde_json::to_string(&Uri::file(&dir.join("folder").to_string_lossy()).to_string(false)).unwrap();
        let expected = format!("{{\n    \"windowsState\": {{\n        \"openedWindows\": [\n            {{\n                \"folder\": {before}\n            }},\n            {{\n                \"folder\": \"file://////x\"\n            }}\n        ]\n    }}\n}}");
        assert_eq!(std::fs::read_to_string(storage_file(&dir)).unwrap(), expected);
        assert_eq!(load(&dir).1, [WindowState { folder: Some(file_uri(&dir.join("folder"))), ..WindowState::default() }, WindowState::default()]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// windowsStateHandler.test.ts 'storing and restoring': a folder of another scheme is stored as `toString()` and
    /// parsed back.
    #[test]
    fn a_folder_of_another_scheme_round_trips_through_storage_json() {
        let dir = scratch("vfs");
        let vfs = crate::vfs(&dir.join("gone"));
        let window = WindowState { folder: Some(vfs), ..WindowState::default() };
        save(&dir, Some(&window), std::slice::from_ref(&window), None);
        let stored: Value = serde_json::from_str(&std::fs::read_to_string(storage_file(&dir)).unwrap()).unwrap();
        let expected = format!("vscode-vfs://github{}", file_uri(&dir.join("gone")).to_string(false).strip_prefix("file://").unwrap());
        assert_eq!((stored[WINDOWS_STATE_KEY]["lastActiveWindow"]["folder"].as_str(), stored[WINDOWS_STATE_KEY]["openedWindows"][0]["folder"].as_str()), (Some(expected.as_str()), Some(expected.as_str())));
        assert_eq!(load(&dir), (Some(window.clone()), vec![window]));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `doGetNewWindowState` matches a stored window by its folder URI (`extUriBiasedIgnorePathCase.isEqual`): a folder
    /// of another scheme at a stored local folder's path does not take that window's place, and its path case does not
    /// count.
    #[gpui::test]
    fn a_folder_of_another_scheme_does_not_take_a_local_windows_place(cx: &mut gpui::TestAppContext) {
        let dir = scratch("ui-state");
        let local = file_uri(&dir.join("folder"));
        let ui = UiState { mode: NORMAL, display: Some(1), x: 10., y: 20., width: 800., height: 600., minimized: false };
        let vfs_ui = UiState { x: 30., ..ui };
        let stored = |folder: Uri, ui: UiState| WindowState { folder: Some(folder), ui: Some(ui), ..WindowState::default() };
        save(&dir, None, &[stored(local.clone(), ui), stored(crate::vfs(&dir.join("vfs")), vfs_ui)], None);
        let place = |folder: &Uri| cx.update(|cx| stored_ui_state(&dir, &WindowState { folder: Some(folder.clone()), ..WindowState::default() }, false, cx));
        assert_eq!((place(&local), place(&crate::vfs(&dir.join("folder"))), place(&crate::vfs(&dir.join("VFS")))), (Some(ui), None, Some(vfs_ui)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_exact_restore_applies_to_the_next_start_only() {
        let dir = scratch("exact");
        save(&dir, None, &[], None);
        assert_eq!(take_exact_restore(&dir), None);
        save(&dir, None, &[], Some(ExactRestore { hide_application: true }));
        assert_eq!(take_exact_restore(&dir), Some(ExactRestore { hide_application: true }));
        assert_eq!(take_exact_restore(&dir), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_default_new_window_follows_native_full_screen_only_on_mac() {
        let bounds = Bounds::new(point(px(100.), px(50.)), size(px(1024.), px(768.)));
        let previous = Bounds::new(point(px(20.), px(40.)), size(px(800.), px(600.)));
        let fullscreen = Some(WindowBounds::Fullscreen(previous));
        let restored = Bounds::new(point(px(90.), px(60.)), size(px(1020.), px(680.)));
        let new = |os, last, settings: Value| new_window_bounds(os, last, bounds, restored, &[], |key| settings.get(key).cloned());
        let filled = WindowBounds::Maximized(restored);
        assert_eq!(new(Os::Macintosh, fullscreen, json!({"window.newWindowDimensions": "default"})), WindowBounds::Fullscreen(bounds));
        assert_eq!(new(Os::Macintosh, fullscreen, json!({})), WindowBounds::Fullscreen(bounds));
        assert_eq!(new(Os::Macintosh, Some(WindowBounds::Windowed(previous)), json!({})), filled);
        assert_eq!(new(Os::Macintosh, None, json!({})), filled);
        assert_eq!(new(Os::Macintosh, None, json!({"window.newWindowDimensions": "default"})), WindowBounds::Windowed(bounds));
        assert_eq!(new(Os::Macintosh, fullscreen, json!({"window.nativeFullScreen": false})), filled);
        assert_eq!(new(Os::Macintosh, fullscreen, json!({"window.nativeFullScreen": false, "window.nativeTabs": true})), WindowBounds::Fullscreen(bounds));
        for os in [Os::Linux, Os::Windows] {
            assert_eq!(new(os, fullscreen, json!({})), filled);
        }
    }

    #[test]
    fn explicit_new_window_dimensions_take_precedence_over_native_full_screen() {
        let bounds = Bounds::new(point(px(100.), px(50.)), size(px(1024.), px(768.)));
        let previous = Bounds::new(point(px(20.), px(40.)), size(px(800.), px(600.)));
        let new = |dimensions: &str, last| new_window_bounds(Os::Macintosh, Some(last), bounds, bounds, &[], |key| {
            (key == "window.newWindowDimensions").then(|| json!(dimensions))
        });
        let fullscreen = WindowBounds::Fullscreen(previous);
        assert_eq!(new("maximized", WindowBounds::Windowed(previous)), WindowBounds::Maximized(bounds));
        for dimensions in ["inherit", "offset"] {
            assert_eq!(new(dimensions, fullscreen), WindowBounds::Fullscreen(bounds));
            assert_eq!(new(dimensions, WindowBounds::Windowed(previous)), WindowBounds::Windowed(previous));
        }
        assert_eq!(new("fullscreen", WindowBounds::Windowed(previous)), WindowBounds::Fullscreen(bounds));
    }

    #[test]
    fn only_a_window_whose_size_nobody_chose_has_a_default_size() {
        let ui = UiState { mode: NORMAL, display: Some(1), x: 10., y: 20., width: 1440., height: 900., minimized: false };
        assert!(ui.has_default_size());
        assert!(!UiState { width: 1441., ..ui }.has_default_size());
        assert!(!UiState { mode: MAXIMIZED, ..ui }.has_default_size());
    }

    /// The screen of GPUI's tests is 1920x1080.
    #[gpui::test]
    fn a_maximized_window_returns_to_a_part_of_its_screen(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let display = cx.primary_display().unwrap();
            let id = u64::from(display.id());
            let part = Bounds::new(point(px(144.), px(81.)), size(px(1632.), px(918.)));
            assert_eq!(restored_bounds(None, cx), part);
            let maximized = |width: f64, height: f64| window_bounds(UiState { mode: MAXIMIZED, display: Some(id), x: 0., y: 0., width, height, minimized: false }, cx).unwrap().1;
            assert_eq!(maximized(1920., 1080.), WindowBounds::Maximized(part));
            assert_eq!(maximized(1920., 1061.), WindowBounds::Maximized(part), "without its title bar");
            assert_eq!(maximized(800., 600.), WindowBounds::Maximized(Bounds::new(point(px(0.), px(0.)), size(px(800.), px(600.)))));
        });
    }

    #[test]
    fn a_new_window_cascades_off_the_open_ones() {
        let at = |x: f32, y: f32| Bounds::new(point(px(x), px(y)), size(px(1024.), px(768.)));
        assert_eq!(cascade(at(100., 50.), &[]), at(100., 50.));
        assert_eq!(cascade(at(100., 50.), &[at(100., 50.), at(130., 300.)]), at(160., 110.));
    }

    #[test]
    fn restore_follows_window_restore_windows() {
        let dir = scratch("restore");
        let folder = WindowState { folder: Some(file_uri(&dir.join("folder"))), ..WindowState::default() };
        let gone = WindowState { folder: Some(file_uri(&dir.join("gone"))), ..WindowState::default() };
        let empty = WindowState { backup_path: Some(dir.join("Backups/1")), ..WindowState::default() };
        let opened = vec![folder.clone(), gone, empty.clone()];
        assert_eq!(to_restore("all", Some(folder.clone()), opened.clone()), vec![empty.clone(), folder.clone()], "each window once, the last active last");
        assert_eq!(to_restore("one", Some(empty.clone()), opened.clone()), vec![empty]);
        assert_eq!(to_restore("folders", None, opened.clone()), vec![folder]);
        assert!(to_restore("none", None, opened).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_virtual_folder_window_is_stored_and_restored_by_its_uri() {
        let dir = scratch("virtual");
        let memfs = WindowState { folder: Some(Uri::parse("memfs:/sample").unwrap()), ..WindowState::default() };
        save(&dir, Some(&memfs), &[], None);
        assert_eq!(load(&dir).0, Some(memfs.clone()));
        assert_eq!(to_restore("all", Some(memfs.clone()), Vec::new()), vec![memfs], "not checked on the disk");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
