use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use exthost::scan::scan_extension;
use gpui::{TestAppContext, VisualTestContext, px};

use crate::editor::MODAL_GROUP;
use crate::host_sync::HostSync;
use crate::languages::Languages;
use crate::theme::load_theme;
use crate::workbench::Workbench;

#[gpui::test]
fn keybindings_json_opens_in_the_modal_group_and_escape_closes_it(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-modal-group-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("a.txt");
    std::fs::write(&file, "hello").unwrap();
    let keybindings = dir.join("keybindings.json");
    let (workbench, cx) = cx.add_window_view(|window, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), keybindings.clone());
        workbench.open_file(file.clone(), true, window, cx);
        workbench
    });
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.openGlobalKeybindingsFile", vec![], window, cx)));
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        assert_eq!(workbench.editors.id, MODAL_GROUP);
        assert_eq!(workbench.editors.active().unwrap().document().path, keybindings);
        // The main part keeps its one group and no grid.
        assert!(!workbench.editors.has_several_groups());
        assert_eq!(workbench.editors.group_tabs(0).0.len(), 1);
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        assert!(!workbench.modal_group_open());
        assert_eq!(workbench.editors.id, 0);
        assert_eq!(workbench.editors.active().unwrap().document().path, file);
    });
}

/// editorActions.ts `groupsToClose` takes `getGroups`, which has the modal part's group, too. And once its search box is
/// gone, or has lost the focus, nothing draws the window again.
#[gpui::test]
fn close_all_editors_closes_the_modal_part_and_the_window_rests(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-modal-group-all-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("a.txt");
    std::fs::write(&file, "hello").unwrap();
    let (workbench, cx) = cx.add_window_view(|window, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), dir.join("keybindings.json"));
        workbench.open_file(file.clone(), true, window, cx);
        workbench
    });
    cx.update(|window, _| window.activate_window());
    let run = |command: &str, cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(command, vec![], window, cx)));
        cx.run_until_parked();
    };
    let drawn = Rc::new(Cell::new(0));
    let seen = drawn.clone();
    cx.update(|_, cx| cx.observe(&workbench, move |_, _| seen.set(seen.get() + 1)).detach());
    let blinks = |cx: &mut VisualTestContext| {
        // What a command starts may take longer than the command.
        cx.executor().advance_clock(Duration::from_secs(5));
        cx.run_until_parked();
        drawn.set(0);
        for _ in 0..4 {
            cx.executor().advance_clock(Duration::from_millis(500));
            cx.run_until_parked();
        }
        drawn.take()
    };
    run("workbench.action.openGlobalKeybindings", cx);
    assert!(workbench.read_with(cx, |workbench, _| workbench.modal_group_open()));
    assert_eq!(blinks(cx), 4, "the search box has the focus");
    cx.deactivate_window();
    assert_eq!(blinks(cx), 0, "another window is active");
    cx.update(|window, _| window.activate_window());
    workbench.update_in(cx, |workbench, window, cx| window.focus(&workbench.explorer.focus.clone(), cx));
    assert_eq!(blinks(cx), 0, "the search box has lost the focus");

    run("workbench.action.openGlobalKeybindings", cx);
    run("workbench.action.closeAllEditors", cx);
    workbench.read_with(cx, |workbench, _| {
        assert!(!workbench.modal_group_open());
        assert_eq!(workbench.editors.id, 0);
        assert!(workbench.editors.editors.is_empty());
    });
    assert_eq!(blinks(cx), 0, "the search box is gone");
}

#[gpui::test]
fn use_modal_off_opens_keybindings_json_in_the_active_group(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-modal-group-off-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let keybindings = dir.join("keybindings.json");
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        std::fs::write(dir.join("settings.json"), r#"{ "workbench.editor.useModal": "off" }"#).unwrap();
        let settings = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.clone(), None);
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), std::sync::Arc::new(std::sync::Mutex::new(settings)), HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), keybindings.clone());
        workbench
    });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.openGlobalKeybindingsFile", vec![], window, cx)));
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        assert_eq!(workbench.editors.id, 0);
        assert!(!workbench.modal_group_open());
    });

    // preferencesService.ts:392 and editorGroupFinder.ts: the preferences editors open as tabs of the active group.
    for command in ["workbench.action.openSettings2", "workbench.action.openGlobalKeybindings", "workbench.profiles.actions.manageProfiles", "workbench.trust.manage"] {
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(command, vec![], window, cx)));
        cx.run_until_parked();
    }
    workbench.read_with(cx, |workbench, _| {
        assert!(!workbench.modal_group_open());
        let paths: Vec<_> = workbench.editors.group_tabs(0).0.iter().map(|editor| editor.document().path.to_string_lossy().into_owned()).collect();
        assert_eq!(paths, [keybindings.to_string_lossy().as_ref(), "/settingseditor", "/keybindingseditor", "/profileseditor", "/workspacetrusteditor"]);
    });
    run(&workbench, "workbench.action.openSettings2", cx);
    let json = cx.debug_bounds("settings.switchToJSON").expect("Open Settings (JSON) appears with workbench.editor.useModal off");
    cx.simulate_click(json.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        assert_eq!(workbench.editors.active().unwrap().document().path, dir.join("settings.json"));
        assert_eq!(workbench.editors.id, 0);
        assert!(!workbench.modal_group_open());
    });
}

/// preferencesEditorInput.ts `SettingsEditor2Input` is not a working copy: Ctrl+S in the Settings editor saves
/// nothing and shows no error, instead of writing `vscode-settings:/settingseditor` to a provider that does not
/// exist (#850).
#[gpui::test]
fn saving_the_settings_editor_is_a_no_op(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.openSettings2", vec![], window, cx)));
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.files.save", vec![], window, cx)));
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        assert!(workbench.notifications.model.items.is_empty(), "saving the Settings editor shows no ENOPRO error");
    });
}

/// preferencesService.ts `openGlobalKeybindingSettings(true)` with `workbench.settings.openDefaultKeybindings`: the
/// default keybindings in the active group, keybindings.json in a group added to its right, not in the modal group.
#[gpui::test]
fn open_default_keybindings_opens_keybindings_json_beside_the_defaults(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-default-keybindings-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let keybindings = dir.join("keybindings.json");
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        std::fs::write(dir.join("settings.json"), r#"{ "workbench.settings.openDefaultKeybindings": true }"#).unwrap();
        let settings = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.clone(), None);
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), std::sync::Arc::new(std::sync::Mutex::new(settings)), HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), keybindings.clone());
        workbench
    });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.openGlobalKeybindingsFile", vec![], window, cx)));
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        assert!(!workbench.modal_group_open());
        assert_ne!(workbench.editors.id, 0);
        assert_eq!(workbench.editors.active().unwrap().document().path, keybindings);
        let (defaults, active) = workbench.editors.group_tabs(0);
        assert_eq!(defaults[active.unwrap()].document().path, Path::new("//defaultsettings/keybindings.json"));
    });
}

fn preferences_window<'a>(cx: &'a mut TestAppContext, name: &str) -> (gpui::Entity<Workbench>, &'a mut gpui::VisualTestContext, std::path::PathBuf) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-modal-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let settings = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.clone(), None);
    let keybindings = dir.join("keybindings.json");
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), std::sync::Arc::new(std::sync::Mutex::new(settings)), HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), keybindings);
        workbench
    });
    (workbench, cx, dir)
}

/// modalEditorPart.ts `createEditorActions(MenuId.ModalEditorEditorTitle)`: the menu's `navigation` items whose
/// `when` holds for the modal's editor sort with the preferences JSON actions by order, then title; its other groups
/// go to a `...`.
#[gpui::test]
fn the_modal_header_shows_the_modal_editor_title_menu(cx: &mut TestAppContext) {
    use crate::menus::{Entry, MenuAction, MenuId, MenuItem};
    let (workbench, cx, dir) = preferences_window(cx, "editor-title-menu");
    workbench.update(cx, |workbench, _| {
        for (id, group, when) in [("port.modal", "navigation", "resourceFilename == 'keybindings.json'"), ("port.hidden", "navigation", "resourceFilename == 'other.json'"), ("port.modalMore", "1_port", "true"), ("port.tie", "navigation", "true")] {
            let entry = Entry::Command { id: id.into(), precondition: None, toggled: None, alt: None };
            workbench.menus.push(MenuItem { menu: MenuId::ModalEditorEditorTitle, entry, title: id.into(), group: group.into(), order: 0., when: crate::contextkey::Expr::deserialize(when) });
        }
        let entry = Entry::Command { id: "port.inside".into(), precondition: None, toggled: None, alt: None };
        workbench.menus.push(MenuItem { menu: MenuId::Test, entry, title: "port.inside".into(), group: String::new(), order: 1., when: None });
        let entry = Entry::Submenu { submenu: MenuId::Test, toggled: None };
        workbench.menus.push(MenuItem { menu: MenuId::ModalEditorEditorTitle, entry, title: "port.submenu".into(), group: "navigation".into(), order: 2., when: None });
    });
    run(&workbench, "workbench.action.openGlobalKeybindingsFile", cx);
    let modal = cx.debug_bounds("modal-editor-action-port.modal").expect("port.modal is drawn");
    let open = cx.debug_bounds("workbench.action.openGlobalKeybindings").expect("Open Keyboard Shortcuts is drawn");
    assert!(modal.left() < open.left(), "order 0 before order 1");
    // modalEditorPart.css: `.actions-container { gap: 4px }`.
    let tie = cx.debug_bounds("modal-editor-action-port.tie").expect("port.tie is drawn");
    assert_eq!(tie.left() - modal.right(), px(4.));
    assert!(cx.debug_bounds("modal-editor-action-port.hidden").is_none());
    let more = cx.debug_bounds("modal-editor-more").expect("the overflow holds port.modalMore");
    cx.simulate_click(more.center(), gpui::Modifiers::default());
    let titles = workbench.read_with(cx, |workbench, _| {
        let menu = workbench.context_menu.as_ref().expect("the overflow menu shows");
        // dropdown.ts: `AnchorAlignment.LEFT` without an `anchorAlignmentProvider`.
        assert_eq!(menu.levels[0].origin.x, more.left());
        menu.levels[0].actions.iter().filter_map(|action| match action {
            MenuAction::Command { title, .. } => Some(title.clone()),
            _ => None,
        }).collect::<Vec<_>>()
    });
    assert_eq!(titles, ["port.modalMore"]);
    cx.simulate_keystrokes("escape");
    // menuEntryActionViewItem.ts `SubmenuEntryActionViewItem`: a submenu is a dropdown of its actions.
    let submenu = cx.debug_bounds("modal-editor-action-Test").expect("the submenu's dropdown");
    assert!(open.left() < submenu.left(), "order 2 after order 1");
    cx.simulate_click(submenu.center(), gpui::Modifiers::default());
    workbench.read_with(cx, |workbench, _| {
        let menu = workbench.context_menu.as_ref().expect("the dropdown opens the submenu");
        assert!(matches!(&menu.levels[0].actions[..], [MenuAction::Command { title, .. }] if title == "port.inside"));
    });

    cx.simulate_keystrokes("escape");
    run(&workbench, "workbench.action.openGlobalKeybindings", cx);
    let json = cx.debug_bounds("workbench.action.openGlobalKeybindingsFile").expect("Open Keyboard Shortcuts (JSON) is drawn");
    let tie = cx.debug_bounds("modal-editor-action-port.tie").expect("port.tie is drawn");
    assert!(json.left() < tie.left(), "both order 0: Open Keyboard Shortcuts (JSON) sorts before port.tie by title");
    std::fs::remove_dir_all(dir).unwrap();
}

/// editorCommands.ts (1.150.0): Maximize Modal Editor shows and runs while `editorPartModalCanMaximize`, true for
/// every modal editor the port has.
#[gpui::test]
fn the_modal_editor_can_maximize(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = preferences_window(cx, "can-maximize");
    run(&workbench, "workbench.action.openGlobalKeybindingsFile", cx);
    let when = crate::contextkey::Expr::deserialize("editorPartModal && editorPartModalCanMaximize").unwrap();
    assert!(workbench.update_in(cx, |workbench, window, _| when.evaluate(&workbench.key_context(window))));
    std::fs::remove_dir_all(dir).unwrap();
}

fn run(workbench: &gpui::Entity<Workbench>, command: &str, cx: &mut gpui::VisualTestContext) {
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(command, vec![], window, cx)));
    cx.run_until_parked();
}

/// preferencesService.ts opens settings.json in the modal group the Settings editor is in: closing the file shows the
/// Settings editor again with the focus, and the part closes with its last editor.
#[gpui::test]
fn settings_json_joins_the_settings_editor_in_the_modal_group(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = preferences_window(cx, "settings");
    run(&workbench, "workbench.action.openSettings2", cx);
    assert!(cx.debug_bounds("settings-sash").is_some());
    run(&workbench, "workbench.action.openSettingsJson", cx);
    workbench.read_with(cx, |workbench, _| assert_eq!(workbench.editors.active().unwrap().document().path, dir.join("settings.json")));
    assert!(cx.debug_bounds("settings-sash").is_none());

    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-w"));
    cx.run_until_parked();
    assert!(cx.debug_bounds("settings-sash").is_some(), "the Settings editor shows again");
    workbench.update_in(cx, |workbench, window, _| assert!(workbench.settings_editor.search_focus.is_focused(window)));

    run(&workbench, "workbench.action.closeModalEditor", cx);
    assert!(cx.debug_bounds("settings-sash").is_none());
    workbench.read_with(cx, |workbench, _| assert!(!workbench.modal_group_open() && !workbench.settings_editor.open));
}

/// preferences.contribution.ts `updatePreferencesEditorMenuItem(ForWorkspaceFolders)`: a folder's settings.json and the
/// workspace file get Open Settings (UI) in the modal's header and the editor title, opening the folder's and the
/// workspace's settings.
#[gpui::test]
fn workspace_settings_files_get_open_settings_ui(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-modal-workspace-settings-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for folder in ["a", "b"] {
        std::fs::create_dir_all(dir.join(folder).join(".vscode")).unwrap();
        std::fs::write(dir.join(folder).join(".vscode/settings.json"), "{}").unwrap();
    }
    let workspace_file = dir.join("w.code-workspace");
    std::fs::write(&workspace_file, r#"{ "folders": [{ "path": "a" }, { "path": "b" }] }"#).unwrap();
    let workspace = config::workspace::Workspace::from_file(workspace_file.clone());
    let settings = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), Some(workspace.clone()));
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        Workbench::new(theme, app_root.clone(), Some(workspace), Languages::new(&[]), std::sync::Arc::new(std::sync::Mutex::new(settings)), HostSync::new(std::sync::mpsc::channel().0), cx)
    });
    let open = |path: std::path::PathBuf, cx: &mut gpui::VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| workbench.open_preferences_file("file", path, window, cx));
        cx.run_until_parked();
    };

    open(dir.join("b/.vscode/settings.json"), cx);
    let folder_action = cx.debug_bounds("_workbench.action.openFolderSettings").expect("the folder settings get Open Settings (UI)");
    cx.simulate_click(folder_action.center(), gpui::Modifiers::default());
    workbench.read_with(cx, |workbench, _| {
        assert!(workbench.settings_editor.open);
        assert_eq!((workbench.settings_editor.target, workbench.settings_editor.folder.clone()), (config::service::Target::WorkspaceFolder, Some(dir.join("b"))));
    });

    open(workspace_file, cx);
    let workspace_action = cx.debug_bounds("workbench.action.openWorkspaceSettings").expect("the workspace file gets Open Settings (UI)");
    cx.simulate_click(workspace_action.center(), gpui::Modifiers::default());
    workbench.read_with(cx, |workbench, _| assert_eq!(workbench.settings_editor.target, config::service::Target::Workspace));

    run(&workbench, "workbench.action.closeModalEditor", cx);
    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(dir.join("a/.vscode/settings.json"), true, window, cx));
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| assert!(!workbench.modal_group_open()));
    assert!(cx.debug_bounds("_workbench.action.openFolderSettings").is_some(), "the editor title has Open Settings (UI) too");
    std::fs::remove_dir_all(dir).unwrap();
}

/// modalEditorPart.ts: the modal's overlay is in front of the main part, so a wheel over the Settings editor scrolls
/// its list, not the text editor of the main part's group below it.
#[gpui::test]
fn a_wheel_over_the_settings_modal_scrolls_the_settings_list(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = preferences_window(cx, "wheel");
    let file = dir.join("a.txt");
    std::fs::write(&file, (0..400).map(|line| format!("line {line}\n")).collect::<String>()).unwrap();
    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(file, true, window, cx));
    run(&workbench, "workbench.action.openSettings2", cx);
    let sash = cx.debug_bounds("settings-sash").expect("the Settings editor is drawn");
    let over_list = sash.center() + gpui::point(gpui::px(100.), gpui::px(0.));
    cx.simulate_event(gpui::ScrollEvent { position: over_list, delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-60.))), ..Default::default() });
    cx.run_until_parked();
    workbench.update(cx, |workbench, _| {
        assert_eq!(workbench.with_group(0, |workbench| workbench.editors.active().unwrap().scroll.top), 0.);
        let top = workbench.settings_editor.tree.logical_scroll_top();
        assert!(top.item_ix > 0 || top.offset_in_item > gpui::px(0.), "the settings list scrolled");
    });
    std::fs::remove_dir_all(dir).unwrap();
}

/// editorCommands.ts `MoveModalEditorToMainWindowAction`: the modal's editors join the main part's group, its active
/// editor active and focused there; the Settings editor draws in that group once settings.json closes.
#[gpui::test]
fn open_modal_editor_in_main_window_moves_its_editors_to_the_main_part(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = preferences_window(cx, "move-to-main");
    run(&workbench, "workbench.action.openSettings2", cx);
    run(&workbench, "workbench.action.toggleModalEditorMaximized", cx);
    let json = cx.debug_bounds("workbench.action.openSettingsJson").expect("Open Settings (JSON) appears in the maximized modal");
    cx.simulate_click(json.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    assert!(cx.debug_bounds("modal-editor").is_some());
    assert!(cx.debug_bounds("workbench.action.moveModalEditorToMain").is_some());
    run(&workbench, "workbench.action.moveModalEditorToMain", cx);
    workbench.update_in(cx, |workbench, window, _| {
        assert!(!workbench.modal_group_open());
        assert_eq!(workbench.editors.id, 0);
        let (editors, active) = workbench.editors.group_tabs(0);
        let paths: Vec<_> = editors.iter().map(|editor| editor.document().path.clone()).collect();
        assert_eq!(paths, [Path::new("/settingseditor").to_path_buf(), dir.join("settings.json")]);
        assert_eq!(active, Some(1));
        assert!(workbench.editor_focus.is_focused(window));
    });
    assert!(cx.debug_bounds("modal-editor").is_none());

    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-w"));
    cx.run_until_parked();
    assert!(cx.debug_bounds("settings-sash").is_some(), "the Settings editor draws in the main part");
    assert!(cx.debug_bounds("modal-editor").is_none());
    let json = cx.debug_bounds("settings.switchToJSON").expect("Open Settings (JSON) appears in the main editor title");
    cx.simulate_click(json.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        assert_eq!(workbench.editors.active().unwrap().document().path, dir.join("settings.json"));
        assert!(!workbench.modal_group_open());
    });
}

/// workspaceTrustEditorInput.ts is `RequiresModal` and has no `canMoveToEditorArea: false`: it joins the modal group,
/// and Open Modal Editor in Main Window moves it to the main part, where it draws and keeps the focus.
#[gpui::test]
fn the_workspace_trust_editor_moves_to_the_main_part(cx: &mut TestAppContext) {
    let (workbench, cx, _dir) = preferences_window(cx, "trust-to-main");
    run(&workbench, "workbench.action.openSettings2", cx);
    run(&workbench, super::super::workspace_trust_view::MANAGE_TRUST_COMMAND_ID, cx);
    assert!(cx.debug_bounds("workspace-trust-editor").is_some());
    assert!(cx.debug_bounds("workbench.action.moveModalEditorToMain").is_some());
    run(&workbench, "workbench.action.moveModalEditorToMain", cx);
    workbench.update_in(cx, |workbench, window, _| {
        assert!(!workbench.modal_group_open());
        let (editors, active) = workbench.editors.group_tabs(0);
        let paths: Vec<_> = editors.iter().map(|editor| editor.document().path.clone()).collect();
        assert_eq!(paths, [Path::new("/settingseditor").to_path_buf(), Path::new("/workspacetrusteditor").to_path_buf()]);
        assert_eq!(active, Some(1));
        assert!(workbench.workspace_trust_editor_focused(window));
    });
    assert!(cx.debug_bounds("modal-editor").is_none());
    assert!(cx.debug_bounds("workspace-trust-editor").is_some(), "the Workspace Trust editor draws in the main part");

    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-w"));
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| assert!(!workbench.trust_editor.open && workbench.settings_editor.open));
}

/// The Keyboard Shortcuts and Settings editors share the modal group: opening one keeps the other behind it.
#[gpui::test]
fn the_settings_editor_joins_the_keyboard_shortcuts_editor(cx: &mut TestAppContext) {
    let (workbench, cx, _dir) = preferences_window(cx, "keybindings");
    run(&workbench, "workbench.action.openGlobalKeybindings", cx);
    run(&workbench, "workbench.action.openSettings2", cx);
    assert!(cx.debug_bounds("settings-sash").is_some());
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-w"));
    cx.run_until_parked();
    assert!(cx.debug_bounds("settings-sash").is_none());
    workbench.update_in(cx, |workbench, window, _| {
        assert!(workbench.keybindings_editor.open && !workbench.settings_editor.open);
        assert!(workbench.keybindings_editor.search_focus.is_focused(window));
    });
}

/// editorGroupFinder.ts `doFindGroup` with `workbench.editor.useModal: all`: a file and a diff open in the modal part,
/// whose header shows the diff's Previous and Next Change (editor.contribution.ts `enableInModalMode`); a diff at an
/// explicit column stays in the grid.
#[gpui::test]
fn use_modal_all_opens_editors_in_the_modal_part_with_the_diff_change_actions(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = preferences_window(cx, "use-modal-all");
    std::fs::write(dir.join("a.txt"), "one\ntwo").unwrap();
    std::fs::write(dir.join("b.txt"), "one\nTWO").unwrap();
    let uri = |name: &str| serde_json::json!({ "scheme": "file", "path": dir.join(name).to_string_lossy() });
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.update_setting("workbench.editor.useModal", serde_json::json!("all"));
        workbench.open_file(dir.join("a.txt"), true, window, cx);
        assert_eq!(workbench.editors.id, MODAL_GROUP);
        drop(workbench.execute_command("_workbench.diff", vec![uri("a.txt"), uri("b.txt")], window, cx));
    });
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        assert_eq!(workbench.editors.id, MODAL_GROUP);
        assert!(workbench.editors.active_diff().is_some());
        assert!(workbench.editors.group_tabs(0).0.is_empty());
    });
    let previous = cx.debug_bounds("modal-editor-action-workbench.action.compareEditor.previousChange").expect("Previous Change is drawn");
    let next = cx.debug_bounds("modal-editor-action-workbench.action.compareEditor.nextChange").expect("Next Change is drawn");
    assert!(previous.left() < next.left(), "order 10 before order 11");
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.close_modal_group(window, cx);
        drop(workbench.execute_command("_workbench.diff", vec![uri("a.txt"), uri("b.txt"), serde_json::json!(null), serde_json::json!([0])], window, cx));
    });
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| assert_eq!(workbench.editors.id, 0));
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn use_modal_all_reveals_an_opened_editor_in_its_group_unless_an_index_is_given(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = preferences_window(cx, "use-modal-all-reveal");
    std::fs::write(dir.join("a.txt"), "a").unwrap();
    std::fs::write(dir.join("b.txt"), "b").unwrap();
    let a = serde_json::json!({ "scheme": "file", "path": dir.join("a.txt").to_string_lossy() });
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.open_file(dir.join("a.txt"), true, window, cx);
        workbench.update_setting("workbench.editor.useModal", serde_json::json!("all"));
        workbench.try_show_text_document(&a, &serde_json::json!({ "revealIfOpened": true, "index": 0 }), window, cx).unwrap();
        assert_eq!(workbench.editors.id, MODAL_GROUP, "an index skips the reveal");
        workbench.close_modal_group(window, cx);
        workbench.try_show_text_document(&a, &serde_json::json!({ "revealIfOpened": true }), window, cx).unwrap();
        assert_eq!(workbench.editors.id, 0, "revealIfOpened finds the group before the modal part");
        assert!(!workbench.modal_group_open());
        workbench.update_setting("workbench.editor.revealIfOpen", serde_json::json!(true));
        workbench.open_file(dir.join("b.txt"), true, window, cx);
        assert_eq!(workbench.editors.id, MODAL_GROUP, "an editor open nowhere goes to the modal part");
        workbench.open_file(dir.join("a.txt"), true, window, cx);
        assert_eq!(workbench.editors.id, 0, "workbench.editor.revealIfOpen reveals it in its group");
    });
    std::fs::remove_dir_all(dir).unwrap();
}

/// editorGroupFinder.ts `handleModalEditorPart`: the Welcome page opened over the Workspace Trust editor closes the
/// modal and opens in the main part, without breadcrumbs (its `walkThrough` resource has no file system provider).
#[gpui::test]
fn the_welcome_page_opened_over_a_modal_opens_in_the_main_part(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = preferences_window(cx, "welcome-over-modal");
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.trust.manage", vec![], window, cx)));
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| assert_eq!(workbench.editors.id, MODAL_GROUP));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.openWalkthrough", vec![], window, cx)));
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        assert!(!workbench.modal_group_open());
        assert_eq!(workbench.editors.active().unwrap().document().scheme, crate::workbench::welcome_page::WALKTHROUGH_SCHEME);
    });
    std::fs::remove_dir_all(dir).unwrap();
}
