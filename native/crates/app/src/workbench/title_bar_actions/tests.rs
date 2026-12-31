use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use config::registry::Registry;
use config::service::Settings;
use exthost::scan::scan_extension;
use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Point, TestAppContext, VisualTestContext, point, px};
use serde_json::{Value, json};

use super::reveal_path_items;
use crate::host_sync::HostSync;
use crate::languages::Languages;
use crate::menus::{Entry, MenuAction, MenuId, MenuItem};
use crate::theme::load_theme;
use crate::workbench::Workbench;
use crate::workbench::window_title::default_title;

#[test]
fn the_title_menu_reveals_each_folder_of_the_file_from_the_file_up() {
    let items = reveal_path_items(Path::new("/Users/me/ws/notes.txt"));
    let expected = [("/Users", "/"), ("/Users/me", "Users"), ("/Users/me/ws", "me"), ("/Users/me/ws/notes.txt", "ws"), ("/Users/me/ws/notes.txt", "notes.txt")];
    assert_eq!(items, expected.map(|(path, label)| (PathBuf::from(path), label.to_string())));
}

fn menu_titles(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> Vec<String> {
    workbench.read_with(cx, |workbench, _| {
        let Some(menu) = workbench.context_menu.as_ref() else { return Vec::new() };
        menu.levels[0].actions
            .iter()
            .map(|action| match action {
                MenuAction::Command { title, checked: true, .. } => format!("{title} [x]"),
                MenuAction::Command { title, .. } => title.clone(),
                _ => "---".into(),
            })
            .collect()
    })
}

/// A point of the bar's empty drag region, left of its actions, the first of which opens Knox's memory.
fn drag_region(cx: &mut VisualTestContext) -> Point<Pixels> {
    let first = cx.debug_bounds("title-bar-action-workbench.action.knox.titlebar.openMemory").expect("the first action");
    point(first.left() - px(12.), px(15.))
}

fn right_click(position: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_event(MouseDownEvent { button: MouseButton::Right, position, modifiers: Modifiers::default(), click_count: 1, first_mouse: false });
    cx.simulate_event(MouseUpEvent { button: MouseButton::Right, position, modifiers: Modifiers::default(), click_count: 1 });
    cx.run_until_parked();
}

#[gpui::test]
fn the_title_bar_menus_toggle_the_command_center_and_the_layout_controls(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-title-bar-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let file = dir.join("notes.txt");
    std::fs::write(&file, "hello").unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), None)));
    let (workbench, cx) = cx.add_window_view(|window, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings.clone(), HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), dir.join("User/keybindings.json"));
        workbench.command_icons = crate::menus::command_icons(&[]);
        workbench.open_file(file.clone(), true, window, cx);
        workbench
    });
    let controls = frameless_on_linux(cx);
    cx.run_until_parked();
    let full_width = workbench.update_in(cx, |_, window, _| f32::from(window.viewport_size().width));
    let width = full_width - controls;
    let bar = drag_region(cx);
    let title = point(px(full_width / 2.), px(17.));
    let user_settings = || serde_json::from_str::<Value>(&std::fs::read_to_string(dir.join("User/settings.json")).unwrap()).unwrap();
    // layoutActions.ts adds Menu Bar, checked while the custom menu bar shows, first in the bar's menus off macOS.
    let toggles = |items: &[&str]| -> Vec<String> { cfg!(not(target_os = "macos")).then_some("Menu Bar [x]").into_iter().chain(items.iter().copied()).map(str::to_owned).collect() };
    let down = if cfg!(target_os = "macos") { "" } else { "down " };

    right_click(bar, cx);
    assert_eq!(menu_titles(&workbench, cx), toggles(&["Command Center [x]", "Navigation Controls [x]", "Layout Controls [x]"]));
    cx.simulate_keystrokes("escape");
    // The last layout control shows the secondary side bar, whose chat takes the focus, and hides it again.
    cx.simulate_click(point(px(width - 20.), px(17.)), Modifiers::default());
    cx.simulate_click(point(px(width - 20.), px(17.)), Modifiers::default());
    assert!(workbench.update_in(cx, |workbench, window, _| workbench.editor_focus.is_focused(window)), "focus goes back to the editor");

    // A click on the command center shows Quick Open with the help picks above the history.
    cx.simulate_click(title, Modifiers::default());
    let picker = workbench.read_with(cx, |workbench, _| {
        let input = workbench.quick_inputs.current().expect("Quick Open");
        let rows = input.order.iter().map(|row| &input.rows[*row]);
        (input.input_box.value.clone(), rows.map(|row| format!("{}|{}|{:?}", row.item.label, row.item.description.clone().unwrap_or_default(), row.item.keybinding)).collect::<Vec<_>>())
    });
    let (go_to_file, commands, symbols) = if matches!(crate::keybindings::OS, crate::keybindings::Os::Macintosh) {
        (r#"[["⌘", "P"]]"#, r#"[["⇧", "⌘", "P"]]"#, r#"[["⇧", "⌘", "O"]]"#)
    } else {
        (r#"[["Ctrl", "P"]]"#, r#"[["Ctrl", "Shift", "P"]]"#, r#"[["Ctrl", "Shift", "O"]]"#)
    };
    // labels.ts `normalizeDriveLetter`: `d:\a` shows as `D:\a`.
    let folder = dir.display().to_string();
    let folder = if cfg!(windows) { folder[..1].to_uppercase() + &folder[1..] } else { folder };
    assert_eq!(picker, (String::new(), vec![format!("Go to File||{go_to_file}"), format!("Show and Run Commands|>|{commands}"), format!("Go to Symbol in Editor|@|{symbols}"), "Start Debugging|debug |[]".into(), "More|?|[]".into(), format!("notes.txt|{folder}|[]")]));
    cx.simulate_click(point(px(full_width / 2.), px(20.)), Modifiers::default());
    assert!(workbench.read_with(cx, |workbench, _| workbench.quick_inputs.current().is_some()), "a press in the quick input over the bar keeps it");
    cx.simulate_keystrokes("down enter");
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.quick_inputs.current().unwrap().input_box.value.clone()), ">");
    cx.simulate_keystrokes("escape");
    assert_eq!(cx.window_requests(), [], "the no-drag parts do not move the window");

    // The command center's own toolbar menu: its Configure Keybinding, then the bar's toggles.
    right_click(title, cx);
    assert_eq!(menu_titles(&workbench, cx)[..2], ["Configure Keybinding", "---"]);
    assert_eq!(menu_titles(&workbench, cx)[2..], toggles(&["Command Center [x]", "Navigation Controls [x]", "Layout Controls [x]"]));
    cx.simulate_keystrokes("escape");

    // Cmd+click over the title shows the title's menu, which leads with the file's path, from the file up to `/`.
    let cmd = Modifiers { platform: true, ..Modifiers::default() };
    cx.simulate_click(title, cmd);
    assert!(workbench.read_with(cx, |workbench, _| workbench.quick_inputs.current().is_none()), "the title's menu, not Quick Open");
    let titles = menu_titles(&workbench, cx);
    let path_items = titles.iter().position(|title| title == "---").unwrap();
    assert_eq!(titles[0], "notes.txt");
    assert_eq!(titles[path_items - 1], "/");
    let opened = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().document().path.clone());
    assert_eq!(path_items, opened.components().count());
    assert_eq!(titles[path_items + 1..], toggles(&["Command Center [x]", "Navigation Controls [x]", "Layout Controls [x]"]));
    cx.simulate_keystrokes("escape");

    // Off, the command center leaves the window title, and Navigation Controls leave the menu with it.
    workbench.update_in(cx, |workbench, window, cx| workbench.execute_command("toggle.window.commandCenter", Vec::new(), window, cx));
    assert_eq!(user_settings(), json!({ "window.commandCenter": false }));
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.window_title()), default_title("notes.txt"));
    workbench.update(cx, |workbench, _| workbench.extension_development = true);
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.window_title()), format!("[Extension Development Host] {}", default_title("notes.txt")));
    workbench.update(cx, |workbench, _| workbench.extension_development = false);
    // titlebarpart.css `.has-center`: the plain title sits in the flex center between the growing left and right
    // areas, so the menu bar's minimum width can push it off the window's exact center; click the title itself.
    let plain_title = cx.debug_bounds("window-title").expect("the window title is drawn");
    right_click(plain_title.center(), cx);
    let titles = menu_titles(&workbench, cx);
    assert_eq!(titles[0], "notes.txt");
    assert_eq!(titles[path_items + 1..], toggles(&["Command Center", "Layout Controls [x]"]));
    cx.simulate_keystrokes("escape");
    right_click(bar, cx);
    assert_eq!(menu_titles(&workbench, cx), toggles(&["Command Center", "Layout Controls [x]"]));
    cx.simulate_keystrokes(&format!("{down}down down enter"));
    assert_eq!(user_settings(), json!({ "window.commandCenter": false, "workbench.layoutControl.enabled": false }));

    // Back to the default value, the key leaves settings.json.
    right_click(bar, cx);
    assert_eq!(menu_titles(&workbench, cx), toggles(&["Command Center", "Layout Controls"]));
    cx.simulate_keystrokes(&format!("{down}down enter"));
    assert_eq!(user_settings(), json!({ "workbench.layoutControl.enabled": false }));
    std::fs::remove_dir_all(dir).unwrap();
}

/// Linux: the platform gives the window client decorations, as it does for the default custom title bar; the width
/// the window controls take at the right of the bar. Elsewhere nothing.
fn frameless_on_linux(cx: &mut VisualTestContext) -> f32 {
    if !cfg!(target_os = "linux") {
        return 0.;
    }
    let window = cx.update(|window, _| window.window_handle());
    cx.simulate_window_decorations_change(window, gpui::Decorations::Client { tiling: gpui::Tiling::default() });
    cx.update(|window, _| window.refresh());
    138.
}

/// A workbench window, frameless on Linux when `frameless`, and a point on the bar's empty drag region.
fn title_bar_drag_region<'a>(dir: &str, frameless: bool, cx: &'a mut TestAppContext) -> (Point<Pixels>, &'a mut VisualTestContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let user = std::env::temp_dir().join(format!("{dir}-{}", std::process::id())).join("User");
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), user, None)));
    let (_, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.command_icons = crate::menus::command_icons(&[]);
        workbench
    });
    if frameless {
        frameless_on_linux(cx);
    }
    cx.run_until_parked();
    (drag_region(cx), cx)
}

fn press(position: Point<Pixels>, click_count: usize, cx: &mut VisualTestContext) {
    cx.simulate_event(MouseDownEvent { button: MouseButton::Left, position, modifiers: Modifiers::default(), click_count, first_mouse: false });
}

fn drag_to(position: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_event(gpui::MouseMoveEvent { position, pressed_button: Some(MouseButton::Left), modifiers: Modifiers::default() });
}

/// A press on the bar moves the window, once. On Linux the move starts once the press moved past the drag threshold,
/// and a further drag does not start another.
#[gpui::test]
fn a_press_on_the_empty_title_bar_moves_the_window(cx: &mut TestAppContext) {
    let (bar, cx) = title_bar_drag_region("code-gpui-title-bar-drag", true, cx);
    press(bar, 1, cx);
    if cfg!(target_os = "linux") {
        drag_to(point(bar.x - px(20.), bar.y), cx);
        drag_to(point(bar.x - px(40.), bar.y), cx);
    }
    assert_eq!(cx.window_requests(), [gpui::TestWindowRequest::Move]);
}

/// Linux: a click on the bar that moves less than the drag threshold leaves the window where it is, so a double
/// click reaches the bar; a later drag past it moves the window.
#[cfg(target_os = "linux")]
#[gpui::test]
fn a_click_on_the_title_bar_of_a_frameless_linux_window_within_the_drag_threshold_does_not_move_it(cx: &mut TestAppContext) {
    let (bar, cx) = title_bar_drag_region("code-gpui-title-bar-click", true, cx);
    press(bar, 1, cx);
    drag_to(point(bar.x + px(3.), bar.y + px(2.)), cx);
    cx.simulate_event(MouseUpEvent { button: MouseButton::Left, position: bar, modifiers: Modifiers::default(), click_count: 1 });
    assert_eq!(cx.window_requests(), []);
    press(bar, 1, cx);
    drag_to(point(bar.x - px(20.), bar.y), cx);
    assert_eq!(cx.window_requests(), [gpui::TestWindowRequest::Move]);
}

/// Linux: a drag that leaves the bar before it passes the threshold still moves the window.
#[cfg(target_os = "linux")]
#[gpui::test]
fn a_fast_drag_off_the_title_bar_of_a_frameless_linux_window_moves_it(cx: &mut TestAppContext) {
    let (bar, cx) = title_bar_drag_region("code-gpui-title-bar-fast-drag", true, cx);
    press(bar, 1, cx);
    drag_to(point(bar.x, bar.y + px(300.)), cx);
    assert_eq!(cx.window_requests(), [gpui::TestWindowRequest::Move]);
}

/// Linux: a press released off the bar does not move the window on a later drag elsewhere.
#[cfg(target_os = "linux")]
#[gpui::test]
fn a_press_released_off_the_title_bar_ends_the_drag(cx: &mut TestAppContext) {
    let (bar, cx) = title_bar_drag_region("code-gpui-title-bar-release", true, cx);
    press(bar, 1, cx);
    let elsewhere = point(bar.x, bar.y + px(300.));
    cx.simulate_event(MouseUpEvent { button: MouseButton::Left, position: elsewhere, modifiers: Modifiers::default(), click_count: 1 });
    drag_to(point(elsewhere.x - px(50.), elsewhere.y), cx);
    assert_eq!(cx.window_requests(), []);
}

/// Linux: a move without the left button down (released where the window did not see it) ends the drag.
#[cfg(target_os = "linux")]
#[gpui::test]
fn a_press_whose_button_was_released_unseen_ends_the_drag(cx: &mut TestAppContext) {
    let (bar, cx) = title_bar_drag_region("code-gpui-title-bar-lost-release", true, cx);
    press(bar, 1, cx);
    cx.simulate_event(gpui::MouseMoveEvent { position: point(bar.x - px(20.), bar.y), pressed_button: None, modifiers: Modifiers::default() });
    drag_to(point(bar.x - px(40.), bar.y), cx);
    assert_eq!(cx.window_requests(), []);
}

/// Linux: a double click on the bar of a frameless window maximizes it, and the drag after it does not move it.
#[cfg(target_os = "linux")]
#[gpui::test]
fn a_double_click_on_the_title_bar_of_a_frameless_linux_window_maximizes_it(cx: &mut TestAppContext) {
    let (bar, cx) = title_bar_drag_region("code-gpui-title-bar-zoom", true, cx);
    press(bar, 1, cx);
    press(bar, 2, cx);
    drag_to(point(bar.x - px(20.), bar.y), cx);
    assert_eq!(cx.window_requests(), [gpui::TestWindowRequest::Zoom]);
}

/// titlebarpart.css: a full-screen window has no caption controls or draggable frame.
#[cfg(any(windows, target_os = "linux"))]
#[gpui::test]
fn full_screen_hides_the_window_controls_and_disables_title_bar_drag(cx: &mut TestAppContext) {
    let (bar, cx) = title_bar_drag_region("code-gpui-title-bar-full-screen", true, cx);
    assert!(cx.debug_bounds("window-close").is_some());
    let toolbar_end = |cx: &mut VisualTestContext| cx.debug_bounds("workbench.action.toggleAuxiliaryBar").expect("the last layout toggle").right();
    let windowed = toolbar_end(cx);
    cx.update(|window, _| window.toggle_fullscreen());
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(cx.debug_bounds("window-close").is_none());
    assert_eq!(toolbar_end(cx) - windowed, px(138.), "the toolbar takes the room of the window controls");
    press(bar, 1, cx);
    drag_to(point(bar.x - px(20.), bar.y), cx);
    press(bar, 2, cx);
    assert_eq!(cx.window_requests(), []);
}

/// Linux: the desktop's title bar moves a server-decorated window; a drag on the workbench's bar does nothing.
#[cfg(target_os = "linux")]
#[gpui::test]
fn the_title_bar_of_a_server_decorated_linux_window_does_not_drag(cx: &mut TestAppContext) {
    let (bar, cx) = title_bar_drag_region("code-gpui-title-bar-native", false, cx);
    press(bar, 1, cx);
    drag_to(point(bar.x - px(20.), bar.y), cx);
    press(bar, 2, cx);
    assert_eq!(cx.window_requests(), []);
}

/// titlebarPart.ts `createActionToolBarMenus`: `MenuId.TitleBar`'s `0_leading` group leads the toolbar, its
/// `navigation` group follows the layout controls, sorted with the bell (order 10000), and its other groups go to the
/// overflow.
#[gpui::test]
fn the_title_bar_menu_shows_contributed_global_actions(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-title-bar-global-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    std::fs::write(dir.join("User/settings.json"), r#"{ "workbench.notifications.position": "top-right" }"#).unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), None)));
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx));
    workbench.update(cx, |workbench, _| {
        for (id, group) in [("port.lead", "0_leading"), ("port.nav", "navigation"), ("port.more", "1_more")] {
            let entry = Entry::Command { id: id.into(), precondition: None, toggled: None, alt: None };
            workbench.menus.push(MenuItem { menu: MenuId::TitleBar, entry, title: id.into(), group: group.into(), order: 1., when: None });
        }
        let entry = Entry::Command { id: "port.inside".into(), precondition: None, toggled: None, alt: None };
        workbench.menus.push(MenuItem { menu: MenuId::Test, entry, title: "port.inside".into(), group: String::new(), order: 1., when: None });
        let entry = Entry::Submenu { submenu: MenuId::Test, toggled: None };
        workbench.menus.push(MenuItem { menu: MenuId::TitleBar, entry, title: "port.submenu".into(), group: "navigation".into(), order: 2., when: None });
    });
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let left = |selector: &'static str, cx: &mut VisualTestContext| cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is drawn")).left();
    let lead = left("title-bar-action-port.lead", cx);
    let panel = left("workbench.action.togglePanel", cx);
    let nav = left("title-bar-action-port.nav", cx);
    let bell = left("title-bar-action-notifications.toggleList", cx);
    assert!(lead < panel && panel < nav && nav < bell, "{lead:?} {panel:?} {nav:?} {bell:?}");
    let submenu = cx.debug_bounds("title-bar-action-Test").expect("the submenu's dropdown");
    assert!(nav < submenu.left() && submenu.left() < bell, "the submenu sorts after port.nav: {submenu:?}");
    cx.simulate_click(submenu.center(), Modifiers::default());
    assert_eq!(menu_titles(&workbench, cx), ["port.inside"], "the dropdown opens the submenu");
    workbench.update(cx, |workbench, _| workbench.context_menu = None);
    let more = cx.debug_bounds("title-bar-more").expect("the overflow holds port.more");
    workbench.update_in(cx, |workbench, window, cx| workbench.show_editor_title_menu(more, true, window, cx));
    assert_eq!(menu_titles(&workbench, cx), ["port.more"]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// titlebarActions.ts `ToggleEditorActions`: shown while the editor actions can sit in the title bar; hiding keeps
/// the location in profile storage, showing restores it without tabs and picks the title bar with them.
#[gpui::test]
fn the_editor_actions_toggle_restores_the_hidden_location(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-title-bar-editor-actions-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    std::fs::write(dir.join("User/settings.json"), r#"{ "workbench.editor.editorActionsLocation": "titleBar" }"#).unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), None)));
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx));
    let menu = |cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| workbench.show_title_bar_context_menu(crate::menus::MenuId::TitleBarContext, point(px(300.), px(15.)), window, cx));
        let titles = menu_titles(&workbench, cx);
        cx.simulate_keystrokes("escape");
        titles
    };
    let toggle = |cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(crate::menus::EDITOR_ACTIONS_TOGGLE, Vec::new(), window, cx)));
        workbench.read_with(cx, |workbench, _| workbench.setting("workbench.editor.editorActionsLocation"))
    };
    let set = |key: &str, value: Value, cx: &mut VisualTestContext| workbench.update(cx, |workbench, _| workbench.update_setting(key, value));

    assert!(menu(cx).contains(&"Editor Actions [x]".to_string()));
    assert_eq!(toggle(cx), json!("hidden"));
    assert!(menu(cx).contains(&"Editor Actions".to_string()));
    assert_eq!(toggle(cx), json!("titleBar"), "with tabs the actions go to the title bar");

    set("workbench.editor.showTabs", json!("none"), cx);
    set("workbench.editor.editorActionsLocation", json!("default"), cx);
    assert_eq!(toggle(cx), json!("hidden"));
    assert_eq!(toggle(cx), json!("default"), "without tabs the stored location comes back");
    set("workbench.editor.showTabs", json!("multiple"), cx);
    assert!(!menu(cx).iter().any(|title| title.starts_with("Editor Actions")), "tabs with the default location hold the actions");
    std::fs::remove_dir_all(dir).unwrap();
}

/// titlebarpart.css `.has-center`: the left and right areas start from the same width and grow alike, so in a wide
/// window the command center's toolbar (the navigation buttons, the center and its 6px end) is centered in the bar.
/// The room the right area keeps for the window controls must not count toward its share.
#[gpui::test]
fn the_command_center_is_centered_in_a_wide_window(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-title-bar-centered-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), None)));
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx));
    // Without them the buttons show their titles, which take the room of the menus.
    workbench.update(cx, |workbench, _| workbench.command_icons = crate::menus::command_icons(&[]));
    for width in [1920., 2560.] {
        cx.simulate_resize(gpui::size(px(width), px(800.)));
        cx.run_until_parked();
        let center = cx.debug_bounds("command-center-center").expect("the command center is drawn");
        let back = cx.debug_bounds("workbench.action.navigateBack").expect("the back button is drawn");
        let middle = (f32::from(back.left()) + f32::from(center.right()) + 6.) / 2.;
        assert!((middle - width / 2.).abs() <= 0.5, "width {width}: back {back:?} center {center:?}, toolbar middle {middle}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// titlebarpart.css `.has-center`: in a narrow window the command center shrinks between the menu bar and the
/// actions instead of overlapping the last menus, as it did when the center was absolutely centered.
#[gpui::test]
fn the_command_center_clears_the_menu_bar_in_a_narrow_window(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-title-bar-narrow-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), None)));
    let (_workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx));
    cx.simulate_resize(gpui::size(px(760.), px(600.)));
    cx.run_until_parked();
    let center = cx.debug_bounds("command-center-center").expect("the command center is drawn");
    let back = cx.debug_bounds("workbench.action.navigateBack").expect("the back button is drawn");
    assert!(back.right() <= center.left(), "back {back:?} center {center:?}");
    #[cfg(target_os = "windows")]
    {
        let overflow = cx.debug_bounds("menubar-overflow").expect("the folded menus are drawn");
        assert!(overflow.right() <= back.left(), "overflow {overflow:?} back {back:?} center {center:?}");
    }
    // The custom menu bar's last title before Help is Terminal (menubar-6) when there is no overflow.
    #[cfg(target_os = "linux")]
    {
        let terminal = cx.debug_bounds("menubar-6").expect("the Terminal menu is drawn");
        assert!(terminal.right() <= back.left(), "terminal {terminal:?} back {back:?} center {center:?}");
    }
    assert!(center.right() <= px(760.), "center {center:?}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// menubar.ts `updateOverflowAction` and `showCustomMenu`: folding keeps the menu order and the hidden mnemonics.
#[cfg(target_os = "windows")]
#[gpui::test]
fn the_windows_menu_bar_overflows_before_the_command_center_and_restores_on_resize(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let user = std::env::temp_dir().join(format!("code-gpui-windows-menubar-overflow-{}", std::process::id())).join("User");
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), user, None)));
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx));
    // Without them the buttons show their titles, which take the room of the menus.
    workbench.update(cx, |workbench, _| workbench.command_icons = crate::menus::command_icons(&[]));
    let selectors = ["menubar-0", "menubar-1", "menubar-2", "menubar-3", "menubar-4", "menubar-5", "menubar-6", "menubar-7"];
    let names = ["File", "Edit", "Selection", "View", "Go", "Run", "Terminal", "Help"];
    let resize = |width, cx: &mut VisualTestContext| {
        cx.simulate_resize(gpui::size(px(width), px(600.)));
        cx.run_until_parked();
    };
    let check_wide = |cx: &mut VisualTestContext| {
        assert!(cx.debug_bounds("menubar-overflow").is_none());
        assert!(selectors.iter().all(|selector| cx.debug_bounds(selector).is_some()));
        let help = cx.debug_bounds("menubar-7").unwrap();
        let back = cx.debug_bounds("workbench.action.navigateBack").unwrap();
        assert!(help.right() <= back.left(), "help {help:?} back {back:?}");
        help
    };
    let check_folded = |cx: &mut VisualTestContext| {
        let overflow = cx.debug_bounds("menubar-overflow").expect("the overflow button is drawn");
        let back = cx.debug_bounds("workbench.action.navigateBack").unwrap();
        let forward = cx.debug_bounds("workbench.action.navigateForward").unwrap();
        let center = cx.debug_bounds("command-center-center").unwrap();
        assert!(overflow.right() <= back.left() && back.right() <= forward.left() && forward.right() <= center.left());
        let shown = selectors.iter().take_while(|selector| cx.debug_bounds(selector).is_some()).count();
        assert!(shown < selectors.len(), "a narrow title bar folds at least one menu");
        assert!(selectors[shown..].iter().all(|selector| cx.debug_bounds(selector).is_none()));
        for selector in &selectors[..shown] {
            assert!(cx.debug_bounds(selector).unwrap().right() <= overflow.left());
        }
        (shown, overflow)
    };
    let popup_titles = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| {
        let menu = workbench.context_menu.as_ref().expect("the menubar popup is open");
        assert!(menu.menubar);
        menu.levels[0].actions.iter().map(|action| match action {
            MenuAction::Submenu { title, .. } => crate::menus::mnemonic_menu_label(title),
            other => panic!("expected a folded menu, got {other:?}"),
        }).collect::<Vec<_>>()
    });

    // At 13px GPUI's NoopTextSystem needs 430px for the eight padded titles, plus 35px for the app icon.
    let wide = 1920.;
    resize(wide, cx);
    let help = check_wide(cx);
    cx.simulate_click(help.center(), Modifiers::default());
    let help_actions = workbench.read_with(cx, |workbench, _| workbench.context_menu.as_ref().unwrap().levels[0].actions.clone());
    cx.simulate_keystrokes("escape escape");

    resize(1200., cx);
    let (shown, overflow) = check_folded(cx);
    cx.simulate_click(overflow.center(), Modifiers::default());
    assert_eq!(popup_titles(cx), names[shown..]);
    cx.simulate_keystrokes("escape escape");
    assert!(shown > 0, "the window still fits a top-level menu before the overflow");
    cx.simulate_modifiers_change(Modifiers::alt());
    cx.simulate_modifiers_change(Modifiers::none());
    cx.simulate_keystrokes("left enter");
    assert_eq!(popup_titles(cx), names[shown..]);
    cx.simulate_keystrokes("escape escape");

    resize(700., cx);
    let (narrower, _) = check_folded(cx);
    assert!(narrower < shown, "shrinking the window folds more titles");
    cx.simulate_keystrokes("alt-h");
    assert_eq!(popup_titles(cx), names[narrower..]);
    workbench.read_with(cx, |workbench, _| {
        let menu = workbench.context_menu.as_ref().unwrap();
        assert_eq!(menu.levels.len(), 2);
        assert_eq!(menu.levels[1].parent, Some(names.len() - narrower - 1));
        assert_eq!(menu.levels[1].actions, help_actions);
    });

    resize(wide, cx);
    check_wide(cx);
    assert!(workbench.read_with(cx, |workbench, _| workbench.context_menu.is_none()));
}

/// menubar.ts `showCustomMenu` routes a hidden mnemonic through More even before the toggle bar appears.
#[cfg(target_os = "windows")]
#[gpui::test]
fn the_windows_toggle_menu_bar_keeps_folded_help_open_after_redraw(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let user = std::env::temp_dir().join(format!("code-gpui-windows-menubar-toggle-{}", std::process::id())).join("User");
    std::fs::create_dir_all(&user).unwrap();
    std::fs::write(user.join("settings.json"), r#"{ "window.menuBarVisibility": "toggle" }"#).unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), user.clone(), None)));
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx));
    cx.simulate_resize(gpui::size(px(700.), px(600.)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("menubar-0").is_none());
    assert!(cx.debug_bounds("menubar-overflow").is_none());

    let check_help = |cx: &mut VisualTestContext| {
        let overflow = cx.debug_bounds("menubar-overflow").expect("the overflow button is visible");
        assert!(cx.debug_bounds("menubar-7").is_none());
        workbench.read_with(cx, |workbench, _| {
            let menu = workbench.context_menu.as_ref().expect("the overflow menu stays open");
            assert!(menu.menubar);
            assert_eq!(menu.levels.len(), 2);
            assert_eq!(menu.levels[0].origin, overflow.bottom_left());
            let parent = menu.levels[1].parent.expect("Help opens as a submenu");
            let MenuAction::Submenu { title, .. } = &menu.levels[0].actions[parent] else { panic!("expected a folded menu") };
            assert_eq!(crate::menus::mnemonic_menu_label(title), "Help");
        });
    };
    cx.simulate_keystrokes("alt-h");
    cx.run_until_parked();
    check_help(cx);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    check_help(cx);
    std::fs::remove_dir_all(user.parent().unwrap()).unwrap();
}

/// layoutActions.ts `ToggleSidebarVisibilityAction` and auxiliaryBarActions.ts `ToggleAuxiliaryBarAction` in
/// `MenuId.LayoutControlMenu`: with the primary side bar on the right its toggle is the rightmost layout control (order 2,
/// the panel-right icons) and the secondary side bar's the leftmost (order 0, the auxiliarybar-left icons) (rscode#1193).
#[gpui::test]
fn with_the_side_bar_on_the_right_the_rightmost_layout_toggle_toggles_it(cx: &mut TestAppContext) {
    const PRIMARY: &str = "workbench.action.toggleSidebarVisibility";
    const PANEL: &str = "workbench.action.togglePanel";
    const SECONDARY: &str = "workbench.action.toggleAuxiliaryBar";
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-title-bar-side-bar-right-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), None)));
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx));
    frameless_on_linux(cx);
    cx.run_until_parked();
    let run = |command: &str, cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(command, Vec::new(), window, cx)));
        cx.run_until_parked();
    };
    let visible = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| (workbench.side_bar_visible(), workbench.is_part_visible(crate::workbench::layout::Part::AuxiliaryBar)));
    let bounds = |command: &'static str, cx: &mut VisualTestContext| cx.debug_bounds(command).unwrap_or_else(|| panic!("the {command} layout control"));

    run("workbench.action.toggleSidebarPosition", cx);
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.setting("workbench.sideBar.location")), json!("right"));
    let (primary, secondary) = visible(cx);
    if primary {
        run(PRIMARY, cx);
    }
    if secondary {
        run(SECONDARY, cx);
    }
    assert_eq!(visible(cx), (false, false));

    let toggles = workbench.read_with(cx, |workbench, _| workbench.layout_toggles().map(|toggle| (toggle.icon, toggle.command, toggle.on)));
    assert_eq!((toggles[0], toggles[2]), (("layout-sidebar-left", SECONDARY, false), ("layout-sidebar-right", PRIMARY, false)));
    let (secondary, panel, primary) = (bounds(SECONDARY, cx), bounds(PANEL, cx), bounds(PRIMARY, cx));
    // KnoxCoder's primary side bar toggle is at the left end of the title bar on either side.
    assert!(primary.origin.x < secondary.origin.x && secondary.origin.x < panel.origin.x, "secondary {secondary:?}, panel {panel:?}, primary {primary:?}");

    // Each toggle opens its own side bar.
    cx.simulate_click(primary.center(), Modifiers::default());
    assert_eq!(visible(cx), (true, false));
    let secondary = bounds(SECONDARY, cx);
    cx.simulate_click(secondary.center(), Modifiers::default());
    assert_eq!(visible(cx), (true, true));
    let toggles = workbench.read_with(cx, |workbench, _| workbench.layout_toggles().map(|toggle| (toggle.icon, toggle.on)));
    assert_eq!((toggles[0], toggles[2]), (("layout-sidebar-left", true), ("layout-sidebar-right", true)), "the color tells it, not the icon");
    std::fs::remove_dir_all(dir).unwrap();
}

/// The colors the icons inside `selector` are drawn with.
fn icon_colors(selector: &'static str, cx: &mut VisualTestContext) -> Vec<gpui::Hsla> {
    let bounds = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is drawn"));
    let scale = cx.update(|window, _| window.scale_factor());
    cx.read_rendered_frame(|scene, _| {
        let inside = |sprite: &gpui::MonochromeSprite| bounds.contains(&sprite.bounds.center().map(|v| px(v.0 / scale)));
        scene.monochrome_sprites.iter().filter(|sprite| inside(sprite)).map(|sprite| sprite.color).collect()
    })
}

/// titlebarpart.css of KnoxCoder: an action that is on has its own color and keeps its icon, and no action gets a
/// background under the pointer.
#[gpui::test]
fn an_action_that_is_on_has_the_color_of_one(cx: &mut TestAppContext) {
    const PANEL: &str = "workbench.action.togglePanel";
    const SETTINGS: &str = "title-bar-action-workbench.action.knox.titlebar.openSettings";
    let (workbench, cx, ..) = crate::workbench::goto_symbol::tests::open(cx, "title-bar-on", "text");
    workbench.update(cx, |workbench, cx| {
        workbench.command_icons = crate::workbench::knox::command_icons().collect();
        cx.notify();
    });
    cx.run_until_parked();
    let on: gpui::Hsla = gpui::rgb(super::super::TITLE_BAR_ACTION_ON).into();
    let is_on = |selector: &'static str, cx: &mut VisualTestContext| {
        let colors = icon_colors(selector, cx);
        assert!(!colors.is_empty(), "{selector} has an icon");
        colors.iter().all(|color| *color == on)
    };
    let shown = workbench.read_with(cx, |workbench, _| workbench.is_part_visible(crate::workbench::layout::Part::Panel));
    assert_eq!(is_on(PANEL, cx), shown);
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(PANEL, Vec::new(), window, cx)));
    cx.run_until_parked();
    assert_eq!(is_on(PANEL, cx), !shown);
    assert_eq!(is_on("workbench.action.toggleSidebarVisibility", cx), workbench.read_with(cx, |workbench, _| workbench.side_bar_visible()));

    assert!(!is_on(SETTINGS, cx));
    let settings = cx.debug_bounds(SETTINGS).unwrap();
    assert_eq!(settings.size, gpui::size(px(22.), px(22.)), "the button shows its icon, not its tooltip");
    cx.simulate_mouse_move(settings.center(), None, Modifiers::none());
    cx.executor().advance_clock(std::time::Duration::from_millis(1500));
    cx.run_until_parked();
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.hovers.shown_text().map(str::to_owned)).as_deref(), Some("Knox settings — General, Models, Tools, Prompts, and Rules"));
}

/// titlebarActions.ts of KnoxCoder (`TITLE_BAR_SHOWS_MANAGE_ACTION`, `TITLE_BAR_SHOWS_CUSTOMIZE_LAYOUT`): neither is in
/// the title bar, also not with the activity bar on top, and Customize Layout stays in the Command Palette.
#[gpui::test]
fn the_title_bar_has_no_manage_gear_and_no_customize_layout(cx: &mut TestAppContext) {
    let (workbench, cx, ..) = crate::workbench::goto_symbol::tests::open(cx, "title-bar-less", "text");
    workbench.update(cx, |workbench, cx| {
        workbench.update_setting("workbench.activityBar.location", json!("top"));
        cx.notify();
    });
    cx.run_until_parked();
    let keys: Vec<String> = workbench.read_with(cx, |workbench, _| workbench.action_bars.handles.borrow().keys().filter(|(bar, _)| bar.starts_with("title-actions")).map(|(_, key)| key.to_string()).collect());
    assert!(keys.iter().any(|key| key == "workbench.action.togglePanel"), "{keys:?}");
    assert!(!keys.iter().any(|key| key == "manage" || key == "workbench.action.customizeLayout"), "{keys:?}");
    workbench.read_with(cx, |workbench, _| assert!(workbench.commands.get("workbench.action.customizeLayout").is_some()));
    // `workbench.layoutControl.type`: with `menu` the toggles go.
    workbench.update(cx, |workbench, cx| {
        workbench.update_setting("workbench.layoutControl.type", json!("menu"));
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("workbench.action.togglePanel").is_none());
}

/// auxiliaryBarPart.ts of KnoxCoder (`hasTitle: false`): the chat takes the whole secondary side bar.
#[gpui::test]
fn the_secondary_side_bar_has_no_title(cx: &mut TestAppContext) {
    use crate::workbench::layout::Part;
    let (workbench, cx, ..) = crate::workbench::goto_symbol::tests::open(cx, "bare-secondary-side-bar", "text");
    let items = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        workbench.read_with(cx, |workbench, _| crate::workbench::panel::AUXILIARY_BAR_TITLE_BARS.iter().map(|bar| workbench.drawn_action_bar_item_count(bar)).sum::<usize>())
    };
    workbench.update_in(cx, |workbench, window, cx| {
        if !workbench.is_part_visible(Part::AuxiliaryBar) {
            drop(workbench.execute_command("workbench.action.toggleAuxiliaryBar", Vec::new(), window, cx));
        }
        cx.notify();
    });
    assert!(items(cx) > 0, "a title with actions before Knox starts");
    workbench.update(cx, |workbench, cx| {
        workbench.knox.pinned = true;
        cx.notify();
    });
    assert_eq!(items(cx), 0);
    let new_entries = workbench.read_with(cx, |workbench, _| workbench.is_part_visible(Part::AuxiliaryBar));
    assert!(new_entries, "it still shows");
}

/// tabs.css of KnoxCoder: the close action is a 16px target, and a changed file's circle turns into it while the tab,
/// not only the action, is under the pointer.
#[gpui::test]
fn a_tab_closes_by_a_small_target(cx: &mut TestAppContext) {
    let (workbench, cx, ..) = crate::workbench::goto_symbol::tests::open(cx, "tab-close", "text");
    let close = cx.debug_bounds("tab-action-0").expect("the close action is drawn");
    assert_eq!(close.size, gpui::size(px(16.), px(16.)));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("type", vec![json!({ "text": "a" })], window, cx)));
    cx.run_until_parked();
    cx.simulate_click(close.center(), Modifiers::default());
    cx.run_until_parked();
    assert!(workbench.read_with(cx, |workbench, _| workbench.editors.active().is_some()), "a changed file asks first");
}
