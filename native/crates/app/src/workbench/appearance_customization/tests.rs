use std::path::Path;

use exthost::scan::scan_extension;
use gpui::{Entity, Keystroke, TestAppContext, VisualTestContext, point, px};
use serde_json::json;

use super::{AppearanceValue, FocusTarget, ITEM_ID, PRESET_COLORS, with_terminal_appearance_actions};
use crate::host_sync::HostSync;
use crate::languages::Languages;
use crate::menus::MenuAction;
use crate::theme::load_theme;
use crate::workbench::Workbench;
use crate::workbench::icon_select_box::IconTarget;
use crate::workbench::modal_editor_group::APPEARANCE_EDITOR_PATH;

fn command(id: &str) -> MenuAction {
    MenuAction::Command { id: id.into(), title: id.into(), enabled: true, checked: false, alt: None }
}

fn ids(actions: &[MenuAction]) -> Vec<(&str, &str)> {
    actions
        .iter()
        .map(|action| match action {
            MenuAction::Command { id, title, .. } => (id.as_str(), title.as_str()),
            MenuAction::Separator => ("---", "---"),
            MenuAction::Submenu { title, .. } => ("submenu", title.as_str()),
        })
        .collect()
}

/// terminalActions.test.ts: Edit Tab... replaces Change Color..., Change Icon... and Rename... in place (not a flyout).
#[test]
fn the_edit_tab_item_replaces_change_color_change_icon_and_rename_in_place() {
    let tab = with_terminal_appearance_actions(vec![
        command("workbench.action.terminal.changeColorActiveTab"),
        command("workbench.action.terminal.changeIconActiveTab"),
        command("workbench.action.terminal.renameActiveTab"),
        command("workbench.action.terminal.killActiveTab"),
    ]);
    assert_eq!(ids(&tab), [(ITEM_ID, "Edit Tab..."), ("workbench.action.terminal.killActiveTab", "workbench.action.terminal.killActiveTab")]);

    let editor = with_terminal_appearance_actions(vec![
        command("contributed"),
        MenuAction::Separator,
        command("workbench.action.terminal.changeColor"),
        command("workbench.action.terminal.changeIcon"),
        command("workbench.action.terminal.rename"),
    ]);
    assert_eq!(ids(&editor), [("contributed", "contributed"), ("---", "---"), (ITEM_ID, "Edit Tab...")]);
}

fn workbench<'a>(cx: &'a mut TestAppContext, name: &str) -> (Entity<Workbench>, &'a mut VisualTestContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-appearance-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None)));
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx));
    workbench.update_in(cx, |workbench, window, _| {
        workbench.auxiliary_windows.main_window = Some(window.window_handle());
        workbench.update_setting("workbench.appearanceCustomization.enabled", json!(true));
    });
    (workbench, cx)
}

fn editor_key(workbench: &mut Workbench, key: &'static str, window: &mut gpui::Window, cx: &mut gpui::Context<Workbench>) {
    let stroke = Keystroke::parse(key).unwrap();
    assert!(workbench.appearance_editor_key(&stroke, window, cx) || workbench.icon_select_box_key(&stroke, window, cx), "the editor takes {key}");
}

/// terminalActions.test.ts + appearanceCustomization.test.ts: Edit Tab... opens the shared modal Appearance editor
/// (alwaysModal, compact header, no maximize or move-to-editor-area); changes stage in the draft and apply on Save.
#[gpui::test]
fn edit_tab_opens_modal_appearance_editor_and_save_applies_staged_changes(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench(cx, "save");
    cx.update(|window, _| window.activate_window());
    let id = workbench.update_in(cx, |workbench, window, cx| {
        // Even with useModal: off, AppearanceEditorInput specifies alwaysModal: true.
        workbench.update_setting("workbench.editor.useModal", json!("off"));
        workbench.create_terminal(None, false, window, cx);
        let id = workbench.terminal_view.active_instance_id().expect("a terminal");
        workbench.terminal_view.instance_mut(id).unwrap().launch.icon = None;
        workbench.terminal_tab_right_click(id, point(px(400.), px(300.)), window, cx);
        let menu = workbench.context_menu.as_ref().expect("the context menu is open");
        let actions = ids(&menu.levels[0].actions);
        let edit_tab = actions.iter().position(|&(id, title)| id == ITEM_ID && title == "Edit Tab...").expect("Edit Tab... item");
        assert!(!actions.iter().any(|&(id, _)| id.contains("changeColor") || id.contains("changeIcon") || id.contains("rename")));

        // Running Edit Tab... closes the menu (no flyout) and opens the modal Appearance editor.
        workbench.run_context_menu_item(0, edit_tab, false, window, cx);
        assert!(workbench.context_menu.is_none());
        assert!(workbench.appearance_editor.open);
        assert!(workbench.modal_shows(APPEARANCE_EDITOR_PATH));
        assert!(!workbench.modal_can_maximize());
        assert!(!workbench.modal_can_move_to_editor_area());
        assert!(workbench.modal_compact_header());
        assert_eq!(workbench.appearance_editor.focused, FocusTarget::Name);

        // Stage name, color and icon in the draft; the terminal stays untouched until Save.
        workbench.edit_appearance_name(|input| input.insert(None, "Build"), cx);
        editor_key(workbench, "tab", window, cx);
        editor_key(workbench, "right", window, cx); // Yellow
        assert_eq!(workbench.appearance_editor.draft_color, AppearanceValue::Value("terminal.ansiBrightYellow".into()));
        editor_key(workbench, "down", window, cx); // lightbulb
        assert_eq!(workbench.appearance_editor.draft_icon, AppearanceValue::Value("lightbulb".into()));

        let before_save = workbench.terminal_view.instance(id).unwrap();
        assert_eq!(before_save.launch.color, None);
        assert_eq!(before_save.icon(), "terminal");
        assert_eq!(before_save.user_title, None);

        // Save commits all staged changes and closes the modal.
        workbench.save_appearance_editor(window, cx);
        id
    });
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        assert!(!workbench.appearance_editor.open);
        assert!(!workbench.modal_group_open());
        let instance = workbench.terminal_view.instance(id).unwrap();
        assert_eq!(instance.user_title.as_deref(), Some("Build"));
        assert_eq!(instance.launch.color.as_deref(), Some("terminal.ansiBrightYellow"));
        assert_eq!(instance.icon(), "lightbulb");
    });
}

/// appearanceCustomization.test.ts "shared editor discards canceled drafts": Escape or Cancel closes without saving.
#[gpui::test]
fn escape_and_cancel_discard_unsaved_draft_changes(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench(cx, "cancel");
    cx.update(|window, _| window.activate_window());
    let id = workbench.update_in(cx, |workbench, window, cx| {
        workbench.create_terminal(None, false, window, cx);
        let id = workbench.terminal_view.active_instance_id().expect("a terminal");
        workbench.terminal_view.instance_mut(id).unwrap().launch.icon = None;
        workbench.open_terminal_appearance_editor(vec![id], None, window, cx);
        workbench.edit_appearance_name(|input| input.insert(None, "Temporary"), cx);
        editor_key(workbench, "tab", window, cx); // Color(0) -> Red
        assert_eq!(workbench.appearance_editor.draft_color, AppearanceValue::Value("terminal.ansiBrightRed".into()));
        editor_key(workbench, "escape", window, cx);
        id
    });
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        assert!(!workbench.appearance_editor.open);
        let instance = workbench.terminal_view.instance(id).unwrap();
        assert_eq!(instance.user_title, None);
        assert_eq!(instance.launch.color, None);
        assert_eq!(instance.icon(), "terminal");
    });
}

/// appearanceCustomization.test.ts: embedded preset focus selects the draft, disclosures are separate tab stops,
/// Left on the first preset stays put, More Icons replaces icon presets without hidden keyboard stops, and the
/// embedded icon grid selects on focus while search results are only focused (and searches icon metadata).
#[gpui::test]
fn embedded_rows_more_icons_and_grid_selection_follows_focus(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench(cx, "embedded");
    cx.update(|window, _| window.activate_window());
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.create_terminal(None, false, window, cx);
        let id = workbench.terminal_view.active_instance_id().expect("a terminal");
        workbench.terminal_view.instance_mut(id).unwrap().launch.icon = None;
        workbench.open_terminal_appearance_editor(vec![id], None, window, cx);

        // Reset is disabled while both color and icon are default.
        assert!(!workbench.appearance_reset_enabled());

        // Tab to Color(0) selects Red; Left at index 0 stays put (does not close modal).
        editor_key(workbench, "tab", window, cx);
        assert_eq!(workbench.appearance_editor.focused, FocusTarget::Color(0));
        assert_eq!(workbench.appearance_editor.draft_color, AppearanceValue::Value("terminal.ansiBrightRed".into()));
        editor_key(workbench, "left", window, cx);
        assert!(workbench.appearance_editor.open);
        assert_eq!(workbench.appearance_editor.focused, FocusTarget::Color(0));
        assert!(workbench.appearance_reset_enabled());

        // Tab to Icon(0) selects github-alt; next Tab goes to More Icons disclosure (separate tab stop).
        editor_key(workbench, "tab", window, cx);
        assert_eq!(workbench.appearance_editor.focused, FocusTarget::Icon(0));
        assert_eq!(workbench.appearance_editor.draft_icon, AppearanceValue::Value("github-alt".into()));
        editor_key(workbench, "tab", window, cx);
        assert_eq!(workbench.appearance_editor.focused, FocusTarget::MoreIcons);

        // Enter on More Icons expands the icon search in place and keeps focus on More Icons; icon presets disappear from Tab order.
        editor_key(workbench, "enter", window, cx);
        assert!(workbench.appearance_editor.expanded_icons);
        assert_eq!(workbench.appearance_editor.focused, FocusTarget::MoreIcons);
        assert!(matches!(workbench.icon_select.picker.as_ref().map(|picker| &picker.target), Some(IconTarget::AppearanceEditor)));
        assert!(!workbench.appearance_tab_order().iter().any(|target| matches!(target, FocusTarget::Icon(_))));

        // Down from More Icons focuses the search input; filtering focuses the first match without changing the draft icon.
        editor_key(workbench, "down", window, cx);
        assert_eq!(workbench.appearance_editor.focused, FocusTarget::IconSearch);
        workbench.edit_icon_select_search(|input| input.insert(None, "rocket"), cx);
        assert_eq!(workbench.appearance_editor.draft_icon, AppearanceValue::Value("github-alt".into()), "search results are only focused");

        // Down into the grid selects the focused icon in the draft immediately.
        editor_key(workbench, "down", window, cx);
        assert!(workbench.icon_select.picker.as_ref().unwrap().grid_focused);
        assert_eq!(workbench.appearance_editor.draft_icon, AppearanceValue::Value("rocket".into()));

        // Reset to Default clears both color and icon in the draft and returns focus to Name.
        workbench.reset_appearance_editor_draft(window, cx);
        assert_eq!(workbench.appearance_editor.draft_color, AppearanceValue::Default);
        assert_eq!(workbench.appearance_editor.draft_icon, AppearanceValue::Default);
        assert_eq!(workbench.appearance_editor.focused, FocusTarget::Name);
        assert!(!workbench.appearance_reset_enabled());
    });
}

/// terminalActions.test.ts "saving the shared editor preserves untouched names and mixed appearance".
#[gpui::test]
fn saving_the_shared_editor_preserves_untouched_names_and_mixed_appearance(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench(cx, "mixed");
    cx.update(|window, _| window.activate_window());
    let (a, b) = workbench.update_in(cx, |workbench, window, cx| {
        workbench.create_terminal(None, false, window, cx);
        let a = workbench.terminal_view.active_instance_id().unwrap();
        workbench.create_terminal(None, false, window, cx);
        let b = workbench.terminal_view.active_instance_id().unwrap();
        let first = workbench.terminal_view.instance_mut(a).unwrap();
        first.user_title = Some("One".into());
        first.user_icon = Some("tools".into());
        first.launch.color = Some("terminal.ansiRed".into());
        let second = workbench.terminal_view.instance_mut(b).unwrap();
        second.user_title = Some("Two".into());
        second.user_icon = Some("debug".into());
        second.launch.color = Some("terminal.ansiBlue".into());

        // Open for both terminals: name, icon and color are mixed. Change only color to Yellow and save.
        workbench.open_terminal_appearance_editor(vec![a, b], None, window, cx);
        assert_eq!(workbench.appearance_editor.draft_icon, AppearanceValue::Mixed);
        assert_eq!(workbench.appearance_editor.draft_color, AppearanceValue::Mixed);
        editor_key(workbench, "tab", window, cx);
        editor_key(workbench, "right", window, cx); // Yellow
        workbench.save_appearance_editor(window, cx);
        (a, b)
    });
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, cx| {
        let first = workbench.terminal_view.instance(a).unwrap();
        let second = workbench.terminal_view.instance(b).unwrap();
        assert_eq!((first.icon(), first.launch.color.as_deref(), first.user_title.as_deref()), ("tools", Some("terminal.ansiBrightYellow"), Some("One")));
        assert_eq!((second.icon(), second.launch.color.as_deref(), second.user_title.as_deref()), ("debug", Some("terminal.ansiBrightYellow"), Some("Two")));

        // Reopen, reset appearance to default and edit name to empty -> resets both terminals' appearance and custom names.
        workbench.open_terminal_appearance_editor(vec![a, b], None, window, cx);
        workbench.reset_appearance_editor_draft(window, cx);
        workbench.edit_appearance_name(|input| input.insert(None, "x"), cx);
        workbench.edit_appearance_name(|input| {
            input.select_all();
            input.insert(None, "");
        }, cx);
        workbench.save_appearance_editor(window, cx);
    });
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        for id in [a, b] {
            let instance = workbench.terminal_view.instance(id).unwrap();
            assert_eq!((instance.user_icon.as_deref(), instance.launch.color.as_deref(), instance.user_title.as_deref()), (None, None, None));
        }
    });
}

/// terminalActions.test.ts: Change Color... and Change Icon... open the Appearance editor focused on their row when
/// enabled, and fall back to the quick pick / IconPicker when disabled.
#[gpui::test]
fn change_color_and_change_icon_commands_open_the_appearance_editor_on_their_row(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench(cx, "commands");
    cx.update(|window, _| window.activate_window());
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.create_terminal(None, false, window, cx);
        workbench.terminal_view.active_instance_mut().unwrap().launch.icon = None;

        workbench.execute_command("workbench.action.terminal.changeIconActiveTab", Vec::new(), window, cx);
        assert!(workbench.appearance_editor.open);
        assert_eq!(workbench.appearance_editor.focused, FocusTarget::Icon(0));
        assert!(workbench.appearance_editor.name.selected_range().is_empty(), "Change Icon leaves the name unselected");
        editor_key(workbench, "escape", window, cx);
    });
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, cx| {
        assert!(!workbench.appearance_editor.open);
        workbench.execute_command("workbench.action.terminal.changeColor", Vec::new(), window, cx);
        assert!(workbench.appearance_editor.open);
        assert_eq!(workbench.appearance_editor.focused, FocusTarget::Color(0));
        workbench.close_modal_editor(window, cx);
    });
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.update_setting("workbench.appearanceCustomization.enabled", json!(false));
        workbench.execute_command("workbench.action.terminal.changeIcon", Vec::new(), window, cx);
        assert!(!workbench.appearance_editor.open);
        assert!(matches!(workbench.icon_select.picker.as_ref().map(|picker| &picker.target), Some(IconTarget::Terminal(_))));
    });
}

/// terminalActions.test.ts: a terminal editor tab context menu replaces Change Color/Icon/Rename with Edit Tab... and
/// opens the Appearance editor for its clicked terminal; pointer click on More Icons focuses the search input.
#[gpui::test]
fn a_terminal_editor_tab_menu_opens_edit_tab_and_clicks_more_icons_and_save(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench(cx, "editor");
    cx.update(|window, _| window.activate_window());
    let id = workbench.update_in(cx, |workbench, window, cx| {
        workbench.execute_command("workbench.action.createTerminalEditorSameGroup", Vec::new(), window, cx);
        let id = workbench.active_terminal_editor().unwrap();
        workbench.terminal_view.instance_mut(id).unwrap().launch.icon = None;
        let index = workbench.editors.active_index().expect("the terminal editor");
        workbench.show_tab_context_menu(index, gpui::Bounds { origin: point(px(100.), px(40.)), size: gpui::Size::default() }, window, cx);
        let actions = ids(&workbench.context_menu.as_ref().unwrap().levels[0].actions);
        let edit_tab = actions.iter().position(|&(id, title)| id == ITEM_ID && title == "Edit Tab...").expect("Edit Tab...");
        assert!(!actions.iter().any(|&(id, _)| id.contains("changeColor") || id.contains("changeIcon") || id.contains("rename")));
        workbench.run_context_menu_item(0, edit_tab, false, window, cx);
        assert_eq!(workbench.appearance_editor.terminals, vec![id]);
        id
    });
    cx.run_until_parked();
    // The text canvas needs a definite height. An empty flex wrapper used to
    // show the preview icon while hiding the name and swallowing its clicks.
    let name = cx.debug_bounds("appearance-editor-name").expect("Name field shows");
    cx.simulate_click(name.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, _| {
        assert!(workbench.appearance_editor.name_focus.as_ref().unwrap().is_focused(window));
    });
    let more = cx.debug_bounds("appearance-more-icons").expect("More Icons button shows");
    cx.simulate_click(more.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, _| {
        assert!(workbench.appearance_editor.expanded_icons);
        assert!(workbench.appearance_search_focused(window), "a click on More Icons focuses the search");
    });
    let swatch = cx.debug_bounds("appearance-color-2").expect("Green swatch shows");
    cx.simulate_click(swatch.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    let save = cx.debug_bounds("appearance-editor-save").expect("Save button shows");
    cx.simulate_click(save.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        assert!(!workbench.appearance_editor.open);
        assert_eq!(workbench.terminal_view.instance(id).unwrap().launch.color.as_deref(), Some("terminal.ansiBrightGreen"));
    });
}

#[test]
fn localized_appearance_labels_keep_action_and_color_ids() {
    let _pack = crate::nls::test_pack::set(json!({
        "vs/workbench/contrib/terminal/browser/terminalActions": { "editTerminalTab": "Rediger fane..." },
        "vs/workbench/common/appearanceCustomization/appearanceValue": { "appearanceColor.gray": "Grå" }
    }));
    assert!(matches!(super::item(), MenuAction::Command { id, title, .. } if id == "appearanceCustomization.appearance" && title == "Rediger fane..."));
    assert_eq!(super::preset_color_label(6), "Grå");
    assert_eq!(PRESET_COLORS[6].0, "terminal.ansiBrightBlack");
    assert_eq!(super::preset_color_label(0), "Red");
}
