use std::path::Path;

use exthost::scan::scan_extension;
use gpui::TestAppContext;

use super::*;
use crate::host_sync::HostSync;
use crate::languages::Languages;
use crate::theme::load_theme;

fn workbench<'a>(file: Option<&Path>, cx: &'a mut TestAppContext) -> (gpui::Entity<Workbench>, &'a mut gpui::VisualTestContext) {
    workbench_with_settings(file, "{}", cx)
}

fn workbench_with_settings<'a>(file: Option<&Path>, settings_json: &str, cx: &'a mut TestAppContext) -> (gpui::Entity<Workbench>, &'a mut gpui::VisualTestContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let keybindings = std::env::temp_dir().join(format!("code-gpui-menubar-{}.json", std::process::id()));
    // A fresh writable User folder, so commands that toggle a setting can write it.
    let user = std::env::temp_dir().join(format!("code-gpui-menubar-user-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&user);
    std::fs::create_dir_all(&user).unwrap();
    std::fs::write(user.join("settings.json"), settings_json).unwrap();
    let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), user, None)));
    cx.add_window_view(|window, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), keybindings);
        if let Some(file) = file {
            workbench.open_file(file.to_path_buf(), true, window, cx);
        }
        workbench
    })
}

fn command<'a>(menubar: &'a Menubar, menu: &str, id: &str) -> &'a MenuAction {
    let (_, actions) = menubar.menus.iter().find(|(title, _)| title == menu).unwrap();
    actions.iter().find(|action| matches!(action, MenuAction::Command { id: found, .. } if found == id)).unwrap()
}

/// The Preferences menu is a top-level menu on macOS only, for the app menu; elsewhere it is in File.
fn main_menu_titles() -> Vec<&'static str> {
    let mut titles = vec!["File", "Edit", "Selection", "View", "Go", "Run", "Terminal", "Help"];
    if matches!(crate::keybindings::OS, crate::keybindings::Os::Macintosh) {
        titles.push("Preferences");
    }
    titles
}

fn enabled(action: &MenuAction) -> bool {
    matches!(action, MenuAction::Command { enabled: true, .. })
}

#[gpui::test]
fn a_menu_click_runs_its_command_with_from_menu_in_the_active_window(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench(None, cx);
    let runs = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    workbench.update(cx, |workbench, _| {
        let runs = runs.clone();
        workbench.commands.register("port.menu", move |_, args, _, _| {
            runs.borrow_mut().push(args);
            crate::commands::Outcome::Ready(Ok(serde_json::Value::Null))
        });
    });
    cx.update(|_, cx| install(cx));
    cx.dispatch_action(RunMenuCommand { id: "port.menu".into() });
    cx.run_until_parked();
    assert_eq!(*runs.borrow(), [vec![json!({ "from": "menu" })]]);
}

#[gpui::test]
fn menus_follow_the_reference_order_and_enablement(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench(None, cx);
    let menubar = cx.update(|window, cx| workbench.read(cx).menubar(window));
    let titles: Vec<&str> = menubar.menus.iter().map(|(title, _)| title.as_str()).collect();
    assert_eq!(titles, main_menu_titles());
    // The empty window of the reference capture: Save, Save All and Revert File are disabled.
    for id in ["workbench.action.files.save", "saveAll", "workbench.action.files.revert"] {
        assert!(!enabled(command(&menubar, "File", id)), "{id}");
    }
    assert!(enabled(command(&menubar, "Edit", "undo")));
    let (_, edit) = menubar.menus.iter().find(|(title, _)| title == "Edit").unwrap();
    assert_eq!(edit.iter().filter(|action| **action == MenuAction::Separator).count(), 4);
    assert!(enabled(command(&menubar, "Edit", "editor.action.commentLine")));

    // With no debugger installed, discovery is still available from Run.
    assert!(enabled(command(&menubar, "Run", "debug.installAdditionalDebuggers")));
    let (_, actions) = menubar.menus.iter().find(|(title, _)| title == "Run").unwrap();
    assert_eq!(actions.len(), 1);

    workbench.update(cx, |workbench, _| {
        workbench.debug.debuggers.push(crate::debug::configuration::Debugger { debug_type: "node".into(), contribution: json!({}), extension_id: "a.node".into() });
    });
    let menubar = cx.update(|window, cx| workbench.read(cx).menubar(window));
    assert!(enabled(command(&menubar, "Run", "workbench.action.debug.start")));
    assert!(enabled(command(&menubar, "Run", "workbench.action.debug.run")));
    assert!(!enabled(command(&menubar, "Run", "workbench.action.debug.stop")));
    assert!(!enabled(command(&menubar, "Run", "workbench.action.debug.stepInto")));
}

/// terminalMenus.ts: the Terminal menu lists the commands the port has.
#[gpui::test]
fn the_terminal_menu_lists_the_commands_the_port_has(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench(None, cx);
    let menubar = cx.update(|window, cx| workbench.read(cx).menubar(window));
    // terminalMenus.ts: New Terminal runs without a terminal; Split and New Terminal Window need one open.
    let (_, terminal) = menubar.menus.iter().find(|(title, _)| title == "Terminal").unwrap();
    let ids: Vec<&str> = terminal.iter().filter_map(|action| match action {
        MenuAction::Command { id, .. } => Some(id.as_str()),
        _ => None,
    }).collect();
    assert_eq!(ids, ["workbench.action.terminal.new", "workbench.action.terminal.split", "workbench.action.terminal.newInNewWindow", "workbench.action.terminal.runActiveFile", "workbench.action.terminal.runSelectedText"], "{ids:?}");
    assert!(enabled(command(&menubar, "Terminal", "workbench.action.terminal.new")));
    assert!(!enabled(command(&menubar, "Terminal", "workbench.action.terminal.split")));
    assert!(!enabled(command(&menubar, "Terminal", "workbench.action.terminal.newInNewWindow")));
}

#[gpui::test]
fn an_open_file_enables_save_and_revert(cx: &mut TestAppContext) {
    let file = std::env::temp_dir().join(format!("code-gpui-menubar-{}.txt", std::process::id()));
    std::fs::write(&file, "a").unwrap();
    let (workbench, cx) = workbench(Some(&file), cx);
    let menubar = cx.update(|window, cx| workbench.read(cx).menubar(window));
    assert!(enabled(command(&menubar, "File", "workbench.action.files.save")));
    assert!(enabled(command(&menubar, "File", "workbench.action.files.revert")));
    assert!(!enabled(command(&menubar, "File", "saveAll")));
    std::fs::remove_file(&file).unwrap();
}

#[gpui::test]
fn the_selection_menu_names_the_multi_cursor_modifier_it_switches_to(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench(None, cx);
    let title = |cx: &mut gpui::VisualTestContext| {
        let menubar = cx.update(|window, cx| workbench.read(cx).menubar(window));
        let MenuAction::Command { title, .. } = command(&menubar, "Selection", "workbench.action.toggleMultiCursorModifier") else { unreachable!() };
        title.clone()
    };
    assert_eq!(title(cx), "Switch to Cmd+Click for Multi-Cursor");
    cx.update(|window, cx| workbench.update(cx, |workbench, cx| workbench.execute_command("workbench.action.toggleMultiCursorModifier", Vec::new(), window, cx)));
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.setting("editor.multiCursorModifier")), json!("ctrlCmd"));
    assert_eq!(title(cx), "Switch to Alt+Click for Multi-Cursor");
}

// The macOS app menu holds Preferences and the Cmd key equivalents.
#[cfg(target_os = "macos")]
#[gpui::test]
fn native_menus_show_keybindings_as_key_equivalents_or_in_the_label(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench(None, cx);
    let menubar = cx.update(|window, cx| workbench.read(cx).menubar(window));
    let (menus, key_equivalents) = cx.update(|_, cx| native_menus(&menubar, cx));
    let names: Vec<&str> = menus.iter().map(|menu| menu.name.as_ref()).collect();
    assert_eq!(names, ["KnoxCoder", "File", "Edit", "Selection", "View", "Go", "Run", "Terminal", "Window", "Help"]);
    let MenuItem::Action { name, .. } = &menus[0].items[0] else { panic!("About first") };
    assert_eq!(name.as_ref(), "About KnoxCoder");
    let names: Vec<&str> = menus[0].items.iter().filter_map(|item| match item {
        MenuItem::Action { name, .. } => Some(name.as_ref()),
        _ => None,
    }).collect();
    assert!(names.contains(&"Hide KnoxCoder") && names.contains(&"Quit KnoxCoder"), "{names:?}");
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.window_title()), "KnoxCoder", "the empty window's title");
    let MenuItem::Submenu(preferences) = &menus[0].items[2] else { panic!("Preferences after a separator") };
    let themes = preferences.items.iter().find_map(|item| match item {
        MenuItem::Submenu(menu) if menu.name.as_ref() == "Themes" => Some(menu),
        _ => None,
    });
    let themes = themes.expect("Themes");
    assert!(preferences.items.iter().any(|item| matches!(item, MenuItem::Action { name, .. } if name.as_ref() == "Keyboard Shortcuts [⌘K ⌘S]")));
    let MenuItem::Action { name, .. } = &themes.items[0] else { panic!("Color Theme") };
    assert_eq!(name.as_ref(), "Color Theme [⌘K ⌘T]");
    let MenuItem::Action { name, .. } = &menus[4].items[0] else { panic!("Command Palette") };
    assert_eq!(name.as_ref(), "Command Palette…");
    let keystrokes: Vec<String> = key_equivalents.iter().map(|binding| binding.keystrokes().iter().map(|keystroke| keystroke.unparse(crate::host_os())).collect()).collect();
    for keystroke in ["cmd-q", "cmd-s", "alt-cmd-s", "cmd-z", "cmd-shift-z", "cmd-a", "cmd-shift-p", "cmd-p"] {
        assert!(keystrokes.iter().any(|found| found == keystroke), "{keystroke} in {keystrokes:?}");
    }
}

/// menubar.ts `getUpdateMenuItems`: the app menu's item after About follows the update state.
#[gpui::test]
fn the_app_menu_shows_the_update_state_after_about(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench(None, cx);
    let item = |state: crate::update::State, cx: &mut gpui::VisualTestContext| {
        workbench.update(cx, |workbench, _| workbench.update_state = state);
        let menubar = cx.update(|window, cx| workbench.read(cx).menubar(window));
        let (menus, _) = cx.update(|_, cx| native_menus(&menubar, cx));
        match &menus[0].items[1] {
            MenuItem::Action { name, .. } => name.to_string(),
            _ => "-".into(),
        }
    };
    assert_eq!(item(crate::update::State::Idle { error: None, not_available: false }, cx), "Check for Updates…");
    assert_eq!(item(crate::update::State::CheckingForUpdates { explicit: true }, cx), "Checking for Updates…");
    assert_eq!(item(crate::update::State::Uninitialized, cx), "-", "no update item: a separator before Preferences");
}

#[test]
fn the_custom_menu_bar_visibility_defaults_to_classic() {
    for (setting, visibility) in [(json!("compact"), "compact"), (json!("hidden"), "hidden"), (json!("toggle"), "toggle"), (json!("visible"), "visible"), (json!("default"), "classic"), (Value::Null, "classic")] {
        assert_eq!(menubar_visibility(&setting), visibility, "{setting}");
    }
}

/// menubarControl.ts `insertActionsBefore`: Windows' Help menu has the update item and a separator before About.
#[gpui::test]
fn the_custom_help_menu_shows_the_update_state_before_about(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench(None, cx);
    workbench.update(cx, |workbench, _| workbench.update_state = crate::update::State::Idle { error: None, not_available: false });
    let menubar = cx.update(|window, cx| workbench.read(cx).menubar(window));
    let about = MenuAction::Command { id: "workbench.action.showAboutDialog".into(), title: "&&About".into(), enabled: true, checked: false, alt: None };
    let help = custom_menu_actions(&menubar, &[MenuAction::Separator, about.clone()]);
    let check = MenuAction::Command { id: "update.checkForUpdate".into(), title: "Check for Updates...".into(), enabled: true, checked: false, alt: None };
    assert_eq!(help, [MenuAction::Separator, check, MenuAction::Separator, about]);
}

/// A title of the custom menu bar opens its menu as a context menu below it; `compact` lists the menus.
#[gpui::test]
fn a_custom_menu_bar_title_opens_its_menu(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench(None, cx);
    let anchor = gpui::bounds(gpui::point(px(0.), px(0.)), gpui::size(px(30.), px(30.)));
    let shown = |index, cx: &mut gpui::VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| {
            workbench.show_custom_menu(index, anchor, false, window, cx);
            let actions = workbench.context_menu.as_ref().unwrap().levels[0].actions.clone();
            workbench.hide_context_menu(window, cx);
            actions
        })
    };
    let menubar = cx.update(|window, cx| workbench.read(cx).menubar(window));
    assert_eq!(shown(Some(1), cx), menubar.menus[1].1);
    let titles: Vec<String> = shown(None, cx).into_iter().map(|action| match action {
        MenuAction::Submenu { title, .. } => title,
        _ => "-".into(),
    }).collect();
    assert_eq!(titles, main_menu_titles());
}

/// menubar.ts `setMacWindowMenu`: Always on Top, checked from the window level, then Switch Window.
#[gpui::test]
fn the_window_menu_has_always_on_top_and_switch_window(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench(None, cx);
    let mut menubar = cx.update(|window, cx| workbench.read(cx).menubar(window));
    menubar.always_on_top = true;
    let (menus, _) = cx.update(|_, cx| native_menus(&menubar, cx));
    let window_menu = menus.iter().find(|menu| menu.name.as_ref() == "Window").unwrap();
    let items: Vec<(String, bool)> = window_menu
        .items
        .iter()
        .map(|item| match item {
            MenuItem::Action { name, checked, .. } => (name.to_string(), *checked),
            _ => ("-".into(), false),
        })
        .collect();
    assert_eq!(items, vec![("Always on Top".into(), true), ("-".into(), false), ("Switch Window…".into(), false)]);
}

#[gpui::test]
fn open_recent_lists_folders_then_files_before_more(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench(None, cx);
    let menubar = cx.update(|window, cx| {
        workbench.update(cx, |workbench, _| {
            let mut storage = workbench.shared_storage.lock().unwrap();
            let entries = vec![
                crate::recently_opened::entry(crate::recently_opened::Kind::Folder, Path::new("/tmp/a&b"), None),
                crate::recently_opened::entry(crate::recently_opened::Kind::File, Path::new("/tmp/one.txt"), None),
            ];
            crate::recently_opened::add(&mut storage, entries);
            drop(storage);
            workbench.recently_opened = crate::recently_opened::load(&mut workbench.shared_storage.lock().unwrap());
        });
        workbench.read(cx).menubar(window)
    });
    let (folder, file) = (crate::uri::Uri::file("/tmp/a&b").fs_path(), crate::uri::Uri::file("/tmp/one.txt").fs_path());
    assert_eq!(menubar.recent.iter().map(|(label, _)| label.as_str()).collect::<Vec<_>>(), [folder.as_str(), file.as_str()]);
    assert_eq!(menubar.recent_workspaces, 1);
    let (menus, _) = cx.update(|_, cx| native_menus(&menubar, cx));
    let MenuItem::Submenu(recent) = menus[1].items.iter().find(|item| matches!(item, MenuItem::Submenu(menu) if menu.name.as_ref() == "Open Recent")).unwrap() else { unreachable!() };
    let names: Vec<String> = recent.items.iter().map(|item| match item {
        MenuItem::Action { name, .. } => name.to_string(),
        MenuItem::Separator => "-".into(),
        _ => "?".into(),
    }).collect();
    assert_eq!(names[..7], ["Reopen Closed Editor", "-", folder.as_str(), "-", file.as_str(), "-", "More…"]);
}

#[test]
fn truncate_middle_keeps_both_ends() {
    assert_eq!(truncate_middle("abcdefghij", 5), "ab…ij");
    assert_eq!(truncate_middle("abc", 5), "abc");
}

#[cfg(target_os = "macos")]
/// The menu bar against 1.147.0's `IMenubarData` (`port/tools/reference/ref-menubar`, menus and keybinding labels kept in
/// `reference-empty.json` and `reference-file.json`): every reference item whose command the port registers, in the
/// reference's order, groups, labels and enablement, nothing more. Open Recent's entries depend on the history.
fn assert_menubar_matches_the_reference(reference: &str, folder: Option<&Path>, file: Option<&Path>, cx: &mut TestAppContext) {
    let reference: Value = serde_json::from_str(reference).unwrap();
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let user = std::env::temp_dir().join(format!("code-gpui-menubar-reference-{}-{:?}", std::process::id(), std::thread::current().id()));
    let _ = std::fs::remove_dir_all(&user);
    std::fs::create_dir_all(&user).unwrap();
    let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), user.clone(), None)));
    let workspace = folder.map(|folder| config::workspace::Workspace::folder(folder.to_path_buf()));
    let (workbench, cx) = cx.add_window_view(|window, cx| {
        let mut profiles = crate::user_data_profile::UserDataProfilesService::load(&user.join("data"), &user.join("extensions"));
        let profile = profiles.resolve(workspace.as_ref(), None, false, false);
        cx.set_global(profiles);
        let mut workbench = Workbench::new(theme, app_root.clone(), workspace, Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.set_user_data_profiles(profile, cx);
        // The reference captures have a debugger, but no active debug session.
        workbench.debug.debuggers.push(crate::debug::configuration::Debugger { debug_type: "node".into(), contribution: json!({}), extension_id: "a.node".into() });
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), user.join("keybindings.json"));
        if let Some(file) = file {
            workbench.open_file(file.to_path_buf(), true, window, cx);
        }
        workbench
    });
    cx.run_until_parked();
    let (menubar, registered) = cx.update(|window, cx| {
        let workbench = workbench.read(cx);
        let menubar = workbench.menubar(window);
        let ids = reference_ids(&reference["menus"]);
        (menubar, ids.into_iter().filter(|id| workbench.commands.get(id).is_some()).collect::<Vec<_>>())
    });
    let mut port = Vec::new();
    let mut expected = Vec::new();
    for (title, actions) in &menubar.menus {
        port.push(format!("{title}:"));
        port_lines(actions, 1, &mut port);
        expected.push(format!("{title}:"));
        reference_lines(&reference["menus"][title]["items"], 1, &registered, &mut expected);
    }
    // Show Release Notes needs product.json `releaseNotesUrl`, which the reference has not.
    let release_notes = port.iter().position(|line| line == "  Show Release Notes [update.showCurrentReleaseNotes]").expect("in the Help menu");
    port.remove(release_notes);
    assert_eq!(port.join("\n"), expected.join("\n"));
    let labels = |id: &str| reference["keybindings"][id].as_str().map(str::to_string);
    for (id, chords) in &menubar.keybindings {
        // menubarControl.ts: one chord as its Electron accelerator, a chord sequence as its label.
        let label = match chords.as_slice() {
            [chord] => chord.user_settings_label().split('+').map(|part| part[..1].to_uppercase() + &part[1..]).collect::<Vec<_>>().join("+"),
            _ => crate::keybindings::label(chords),
        };
        assert_eq!(Some(label), labels(id), "{id}");
    }
    std::fs::remove_dir_all(user).unwrap();
}

#[cfg(target_os = "macos")]
fn reference_ids(menus: &Value) -> Vec<String> {
    let mut ids = Vec::new();
    let mut stack: Vec<&Value> = menus.as_object().unwrap().values().map(|menu| &menu["items"]).collect();
    while let Some(items) = stack.pop() {
        for item in items.as_array().unwrap() {
            ids.push(item["id"].as_str().unwrap().to_string());
            if let Some(submenu) = item.get("submenu") {
                stack.push(&submenu["items"]);
            }
        }
    }
    ids
}

#[cfg(target_os = "macos")]
fn label(title: &str) -> String {
    title.replace("&&", "")
}

#[cfg(target_os = "macos")]
fn port_lines(actions: &[MenuAction], depth: usize, lines: &mut Vec<String>) {
    let indent = "  ".repeat(depth);
    for action in actions {
        match action {
            MenuAction::Command { id, title, enabled, checked, .. } => lines.push(format!("{indent}{} [{id}]{}{}", label(title), if *enabled { "" } else { " disabled" }, if *checked { " checked" } else { "" })),
            MenuAction::Submenu { title, actions, .. } => {
                lines.push(format!("{indent}{} >", label(title)));
                port_lines(actions, depth + 1, lines);
            }
            MenuAction::Separator => lines.push(format!("{indent}---")),
        }
    }
}

#[cfg(target_os = "macos")]
/// The reference items the port can show; separators collapse as `getFlatContextMenuActions` leaves them.
fn reference_lines(items: &Value, depth: usize, registered: &[String], lines: &mut Vec<String>) {
    let indent = "  ".repeat(depth);
    let start = lines.len();
    for item in items.as_array().into_iter().flatten() {
        let id = item["id"].as_str().unwrap();
        if id == "vscode.menubar.separator" {
            if lines.len() > start && !lines.last().unwrap().ends_with("---") {
                lines.push(format!("{indent}---"));
            }
        } else if let Some(submenu) = item.get("submenu") {
            let mut children = Vec::new();
            reference_lines(&submenu["items"], depth + 1, registered, &mut children);
            if !children.is_empty() {
                lines.push(format!("{indent}{} >", label(item["label"].as_str().unwrap())));
                lines.extend(children);
            }
        } else if !id.starts_with("openRecent") && registered.iter().any(|known| known == id) {
            let disabled = if item["enabled"] == json!(false) { " disabled" } else { "" };
            let checked = if item["checked"] == json!(true) { " checked" } else { "" };
            lines.push(format!("{indent}{} [{id}]{disabled}{checked}", label(item["label"].as_str().unwrap())));
        }
    }
    if lines.len() > start && lines.last().unwrap().ends_with("---") {
        lines.pop();
    }
}

// The references are macOS captures.
#[cfg(target_os = "macos")]
#[gpui::test]
fn the_empty_window_menu_bar_matches_the_reference(cx: &mut TestAppContext) {
    assert_menubar_matches_the_reference(include_str!("reference-empty.json"), None, None, cx);
}

#[cfg(target_os = "macos")]
#[gpui::test]
fn the_folder_and_file_menu_bar_matches_the_reference(cx: &mut TestAppContext) {
    let folder = std::env::temp_dir().join(format!("code-gpui-menubar-folder-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("notes.txt"), "notes\n").unwrap();
    assert_menubar_matches_the_reference(include_str!("reference-file.json"), Some(&folder), Some(&folder.join("notes.txt")), cx);
    std::fs::remove_dir_all(folder).unwrap();
}

#[gpui::test]
fn a_frame_updates_the_menu_bar_200_ms_later(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench(None, cx);
    let draw = |cx: &mut gpui::VisualTestContext| cx.update(|window, cx| window.draw(cx).clear(cx));
    let checking = |cx: &mut gpui::VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.installed_menubar.as_ref().unwrap().update_item.as_ref().is_some_and(|(_, id, _)| *id == "update.checking"));
    draw(cx);
    assert!(!checking(cx));
    workbench.update(cx, |workbench, _| workbench.update_state = crate::update::State::CheckingForUpdates { explicit: true });
    draw(cx);
    cx.run_until_parked();
    assert!(!checking(cx));
    cx.executor().advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    assert!(checking(cx));
}

#[cfg(not(target_os = "macos"))]
fn menubar_state(workbench: &gpui::Entity<Workbench>, cx: &mut gpui::VisualTestContext) -> (MenubarState, Option<usize>, bool) {
    workbench.read_with(cx, |workbench, _| (workbench.menubar_focus.state, workbench.menubar_focus.focused, workbench.menubar_focus.show_mnemonics))
}

/// The open menu bar menu's root items, and the item its keyboard focus is on.
#[cfg(not(target_os = "macos"))]
fn open_menu(workbench: &gpui::Entity<Workbench>, cx: &mut gpui::VisualTestContext) -> Option<(Vec<MenuAction>, Option<usize>, usize)> {
    workbench.read_with(cx, |workbench, _| workbench.context_menu.as_ref().filter(|menu| menu.menubar).map(|menu| (menu.levels[0].actions.clone(), menu.levels[0].focused, menu.levels.len())))
}

#[cfg(not(target_os = "macos"))]
fn press_alt(cx: &mut gpui::VisualTestContext) {
    cx.simulate_modifiers_change(gpui::Modifiers::alt());
    cx.simulate_modifiers_change(gpui::Modifiers::none());
    cx.run_until_parked();
}

/// menubar.ts: Alt alone focuses the first title with its mnemonics shown; Left and Right move between titles and
/// switch an open menu, Down opens one with its first item focused, Escape closes it back to its title and then
/// leaves the bar; Alt+mnemonic opens a menu whose items take their own mnemonics.
#[cfg(not(target_os = "macos"))]
#[gpui::test]
fn alt_arrows_and_mnemonics_drive_the_custom_menu_bar(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench(None, cx);
    cx.run_until_parked();
    press_alt(cx);
    assert_eq!(menubar_state(&workbench, cx), (MenubarState::Focused, Some(0), true));
    cx.simulate_keystrokes("right");
    assert_eq!(menubar_state(&workbench, cx), (MenubarState::Focused, Some(1), true));
    cx.simulate_keystrokes("down");
    let menubar = cx.update(|window, cx| workbench.read(cx).menubar(window));
    let (actions, focused, _) = open_menu(&workbench, cx).expect("the Edit menu opens");
    assert_eq!(actions, custom_menu_actions(&menubar, &menubar.menus[1].1));
    assert_eq!(focused, Some(0), "the first item has the focus");
    cx.simulate_keystrokes("right");
    assert_eq!(menubar_state(&workbench, cx).1, Some(2));
    assert_eq!(open_menu(&workbench, cx).unwrap().0, custom_menu_actions(&menubar, &menubar.menus[2].1));
    cx.simulate_keystrokes("escape");
    assert_eq!(menubar_state(&workbench, cx).0, MenubarState::Focused);
    assert!(open_menu(&workbench, cx).is_none());
    cx.simulate_keystrokes("escape");
    assert_eq!(menubar_state(&workbench, cx), (MenubarState::Visible, None, false));

    cx.simulate_keystrokes("alt-f");
    assert_eq!(menubar_state(&workbench, cx).0, MenubarState::Open);
    assert_eq!(menubar_state(&workbench, cx).1, Some(0));
    assert!(workbench.read_with(cx, |workbench, _| workbench.context_menu.as_ref().unwrap().mnemonics));
    // File > Open &&Recent opens its submenu.
    cx.simulate_keystrokes("r");
    assert_eq!(open_menu(&workbench, cx).unwrap().2, 2);
    cx.simulate_modifiers_change(gpui::Modifiers::none());
    cx.update(|window, cx| workbench.update(cx, |workbench, cx| workbench.hide_context_menu(window, cx)));
    assert_eq!(menubar_state(&workbench, cx).0, MenubarState::Visible, "a hidden menu leaves the bar");
}

/// menubar.ts `MOUSE_ENTER`: with a menu open the pointer over another title opens that one, nothing focused.
#[cfg(not(target_os = "macos"))]
#[gpui::test]
fn the_pointer_switches_between_open_menus(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench(None, cx);
    cx.update(|window, cx| workbench.update(cx, |workbench, cx| workbench.menubar_title_mouse_down(0, window, cx)));
    assert_eq!(open_menu(&workbench, cx).unwrap().1, None);
    cx.update(|window, cx| workbench.update(cx, |workbench, cx| workbench.menubar_title_hover(3, window, cx)));
    assert_eq!(menubar_state(&workbench, cx), (MenubarState::Open, Some(3), false));
    let menubar = cx.update(|window, cx| workbench.read(cx).menubar(window));
    assert_eq!(open_menu(&workbench, cx).unwrap().0, custom_menu_actions(&menubar, &menubar.menus[3].1));
    cx.update(|window, cx| workbench.update(cx, |workbench, cx| workbench.menubar_title_mouse_down(3, window, cx)));
    assert_eq!(menubar_state(&workbench, cx).0, MenubarState::Visible, "a press on the open title closes it");
    assert!(open_menu(&workbench, cx).is_none());
}

/// `window.menuBarVisibility: toggle`: the bar draws only while Alt has focused it.
#[cfg(not(target_os = "macos"))]
#[gpui::test]
fn a_toggle_menu_bar_shows_on_alt(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench_with_settings(None, r#"{ "window.menuBarVisibility": "toggle" }"#, cx);
    let drawn = |cx: &mut gpui::VisualTestContext| cx.update(|window, cx| workbench.update(cx, |workbench, cx| workbench.custom_menubar(gpui::rgba(0xffffffff), None, None, window, cx).is_some()));
    assert!(!drawn(cx));
    press_alt(cx);
    assert!(drawn(cx));
    cx.simulate_keystrokes("escape");
    assert_eq!(menubar_state(&workbench, cx).0, MenubarState::Hidden);
    assert!(!drawn(cx));
}

/// menubarControl.ts `insertActionsBefore` in the custom menu: the recent entries before Open Recent's More....
#[gpui::test]
fn the_custom_open_recent_menu_lists_the_entries(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench(None, cx);
    let mut menubar = cx.update(|window, cx| workbench.read(cx).menubar(window));
    menubar.recent = vec![("/a".into(), Value::Null), ("/b.txt".into(), Value::Null)];
    menubar.recent_workspaces = 1;
    let more = MenuAction::Command { id: "workbench.action.openRecent".into(), title: "&&More...".into(), enabled: true, checked: false, alt: None };
    let file = custom_menu_actions(&menubar, &[MenuAction::Submenu { title: "Open &&Recent".into(), actions: vec![more.clone()], checked: false }]);
    let entry = |index: usize, title: &str| MenuAction::Command { id: format!("{OPEN_RECENT_ENTRY}{index}"), title: title.into(), enabled: true, checked: false, alt: None };
    let recent = vec![entry(0, "/a"), MenuAction::Separator, entry(1, "/b.txt"), MenuAction::Separator, more];
    assert_eq!(file, [MenuAction::Submenu { title: "Open &&Recent".into(), actions: recent, checked: false }]);
}

#[cfg(not(target_os = "macos"))]
fn compact_menu_placement(workbench: &gpui::Entity<Workbench>, cx: &mut gpui::VisualTestContext) -> (bool, bool) {
    cx.update(|window, cx| {
        workbench.update(cx, |workbench, cx| (workbench.custom_menubar(gpui::rgba(0xffffffff), None, None, window, cx).is_some(), workbench.activity_bar_compact_menu(window, cx).is_some()))
    })
}

/// activitybarPart.ts `shouldInstallMenubar` and titlebarPart.ts `updateMenubarInstallation`: a compact menu goes to
/// the top of a side activity bar, and stays in the title bar when the activity bar is at the top, bottom or hidden.
#[cfg(not(target_os = "macos"))]
#[gpui::test]
fn a_compact_menu_moves_to_the_activity_bar(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench_with_settings(None, r#"{ "window.menuBarVisibility": "compact" }"#, cx);
    assert_eq!(compact_menu_placement(&workbench, cx), (false, true), "(title bar, activity bar)");
    for location in ["top", "bottom", "hidden"] {
        workbench.update(cx, |workbench, _| workbench.update_setting("workbench.activityBar.location", json!(location)));
        assert_eq!(compact_menu_placement(&workbench, cx), (true, false), "{location}");
    }
    workbench.update(cx, |workbench, _| workbench.update_setting("window.menuBarVisibility", json!("classic")));
    assert_eq!(compact_menu_placement(&workbench, cx), (true, false), "a classic menu bar stays in the title bar");
}

/// activitybarpart.css `.menubar.compact .toolbar-toggle-more`: the button is as wide as the bar inside its 1px border.
#[cfg(not(target_os = "macos"))]
#[gpui::test]
fn the_compact_menu_button_spans_the_activity_bar(cx: &mut TestAppContext) {
    let (_, cx) = workbench_with_settings(None, r#"{ "window.menuBarVisibility": "compact" }"#, cx);
    cx.run_until_parked();
    let menu = cx.debug_bounds("activitybar-menubar").expect("the compact menu");
    let explorer = cx.debug_bounds("workbench.view.explorer").expect("the Explorer item");
    assert_eq!(menu.size.width, px(42.));
    assert_eq!(explorer.center().x, menu.center().x, "the items stay centered under it");
}

/// menubar.ts `createOverflowMenu`: the compact button has `tabindex` 0, and Enter opens its menus.
#[cfg(not(target_os = "macos"))]
#[gpui::test]
fn enter_opens_the_focused_compact_menu(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench_with_settings(None, r#"{ "window.menuBarVisibility": "compact" }"#, cx);
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, cx| assert!(workbench.focus_action_bar("activity", window, cx)));
    cx.simulate_keystrokes("shift-tab");
    assert_eq!(workbench.update_in(cx, |workbench, window, _| workbench.focused_action_bar(window)), Some("activity-menubar"));
    cx.simulate_keystrokes("enter");
    cx.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse("enter").unwrap() });
    cx.run_until_parked();
    assert!(workbench.read_with(cx, |workbench, _| workbench.context_menu.is_some()));
}

/// window.ts `getMenuBarVisibility`: with the native menu `compact` is `classic`, a row of titles that Alt focuses.
#[cfg(target_os = "linux")]
#[gpui::test]
fn a_native_menu_ignores_compact(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench_with_settings(None, r#"{ "window.menuBarVisibility": "compact" }"#, cx);
    workbench.update(cx, |workbench, cx| {
        workbench.native_title_bar = true;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("menubar-0").is_some(), "the File title");
    assert!(cx.debug_bounds("menubar-compact").is_none());
    assert!(cx.debug_bounds("activitybar-menubar").is_none());
}

/// menubar.ts `compactMode`: the activity bar's compact menu lists the menus beside its button.
#[cfg(not(target_os = "macos"))]
#[gpui::test]
fn the_activity_bar_compact_menu_lists_the_menus(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench_with_settings(None, r#"{ "window.menuBarVisibility": "compact" }"#, cx);
    let anchor = gpui::bounds(gpui::point(px(4.), px(40.)), gpui::size(px(36.), px(36.)));
    let titles = workbench.update_in(cx, |workbench, window, cx| {
        workbench.recently_opened.files = vec![crate::recently_opened::entry(crate::recently_opened::Kind::File, Path::new("/a.txt"), None)];
        workbench.show_custom_menu(None, anchor, true, window, cx);
        assert_eq!(workbench.menubar_focus.recent, workbench.recently_opened.files, "Open Recent's items open these entries");
        let menu = &workbench.context_menu.as_ref().unwrap().levels[0];
        let titles: Vec<String> = menu.actions.iter().map(|action| match action {
            MenuAction::Submenu { title, .. } => title.clone(),
            _ => "-".into(),
        }).collect();
        (titles, menu.origin.x >= px(40.))
    });
    assert_eq!(titles, (main_menu_titles().into_iter().map(str::to_owned).collect(), true), "the menus, right of the button");
}

/// layout.ts `toggleMenuBar`: a shown menu bar goes compact, a compact, hidden or toggled one comes back as classic.
#[cfg(not(target_os = "macos"))]
#[gpui::test]
fn toggle_menu_bar_switches_between_classic_and_compact(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench(None, cx);
    let mut values = Vec::new();
    for _ in 0..2 {
        cx.update(|window, cx| workbench.update(cx, |workbench, cx| drop(workbench.execute_command("workbench.action.toggleMenuBar", Vec::new(), window, cx))));
        values.push(workbench.read_with(cx, |workbench, _| workbench.setting("window.menuBarVisibility")));
    }
    assert_eq!(values, [json!("compact"), json!("classic")]);
    workbench.update(cx, |workbench, _| workbench.update_setting("window.menuBarVisibility", json!("hidden")));
    cx.update(|window, cx| workbench.update(cx, |workbench, cx| drop(workbench.execute_command("workbench.action.toggleMenuBar", Vec::new(), window, cx))));
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.setting("window.menuBarVisibility")), json!("classic"));
}

/// layoutActions.ts `ToggleMenubarAction`: View > Appearance > Menu Bar, checked while the custom menu bar shows
/// (`CustomMenuBarVisibleContext`), and View: Toggle Menu Bar in the Command Palette.
#[cfg(not(target_os = "macos"))]
#[gpui::test]
fn appearance_and_the_command_palette_toggle_the_menu_bar(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench(None, cx);
    let menu_bar_item = |cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| {
            let workbench = workbench.read(cx);
            let context = workbench.key_context(window);
            crate::menus::menu_actions(&workbench.menus, MenuId::MenubarAppearanceMenu, &context).into_iter().find_map(|action| match action {
                MenuAction::Command { id, title, checked, .. } if id == "workbench.action.toggleMenuBar" => Some((title, checked)),
                _ => None,
            })
        })
    };
    assert_eq!(menu_bar_item(cx), Some(("Menu &&Bar".to_owned(), true)));
    workbench.update(cx, |workbench, _| workbench.update_setting("window.menuBarVisibility", json!("compact")));
    assert_eq!(menu_bar_item(cx), Some(("Menu &&Bar".to_owned(), false)));
    let in_title_bar_menu = |cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| {
            let workbench = workbench.read(cx);
            let actions = crate::menus::menu_actions(&workbench.menus, MenuId::TitleBarContext, &workbench.key_context(window));
            actions.iter().any(|action| matches!(action, MenuAction::Command { id, .. } if id == "workbench.action.toggleMenuBar"))
        })
    };
    assert!(in_title_bar_menu(cx));
    workbench.update(cx, |workbench, _| workbench.update_setting("window.titleBarStyle", json!("native")));
    assert!(!in_title_bar_menu(cx), "not under the desktop's title bar");
    let palette = crate::command_palette::menu(&[]);
    let item = palette.iter().find(|item| item.id == "workbench.action.toggleMenuBar").expect("a Command Palette item");
    assert_eq!(item.label(), "View: Toggle Menu Bar");
    assert_eq!(crate::command_palette::reference_label("workbench.action.toggleMenuBar"), Some("View: Toggle Menu Bar"));
}

/// activitybarPart.ts `fillContextMenuActions`: Menu, checked while compact, leads the activity bar's context menu once
/// the menu bar is compact, hidden or toggled; Hide Menu comes before it on the compact menu itself.
#[cfg(not(target_os = "macos"))]
#[gpui::test]
fn the_activity_bar_context_menu_toggles_the_compact_menu(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench(None, cx);
    let leading = |on_compact_menu: bool, cx: &mut gpui::VisualTestContext| {
        workbench.read_with(cx, |workbench, _| {
            workbench.activity_bar_menu_toggles(on_compact_menu).into_iter().filter_map(|action| match action {
                MenuAction::Command { id, checked, .. } => Some((id, checked)),
                _ => None,
            }).collect::<Vec<_>>()
        })
    };
    assert!(leading(false, cx).is_empty(), "classic: no Menu item");
    workbench.update(cx, |workbench, _| workbench.update_setting("window.menuBarVisibility", json!("compact")));
    assert_eq!(leading(false, cx), [("toggleMenuVisibility".to_owned(), true)]);
    assert_eq!(leading(true, cx), [("hideCompactMenu".to_owned(), false), ("toggleMenuVisibility".to_owned(), true)]);
    cx.update(|window, cx| workbench.update(cx, |workbench, cx| drop(workbench.execute_command("toggleMenuVisibility", Vec::new(), window, cx))));
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.setting("window.menuBarVisibility")), json!("toggle"));
    assert_eq!(leading(false, cx), [("toggleMenuVisibility".to_owned(), false)]);
    cx.update(|window, cx| workbench.update(cx, |workbench, cx| drop(workbench.execute_command("toggleMenuVisibility", Vec::new(), window, cx))));
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.setting("window.menuBarVisibility")), json!("compact"));
}
