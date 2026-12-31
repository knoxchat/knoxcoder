use serde_json::json;

use super::*;
use std::path::Path;
use std::sync::{Arc, Mutex};

use config::registry::Registry;
use config::service::Settings;
use exthost::scan::scan_extension;
use gpui::{TestAppContext, VisualTestContext};

use crate::host_sync::{HostMessage, HostSync};
use crate::languages::Languages;
use crate::theme::load_theme;

fn settings_editor_window(cx: &mut TestAppContext) -> (gpui::Entity<Workbench>, &mut VisualTestContext) {
    settings_editor_window_with_host(cx, std::sync::mpsc::channel().0)
}

fn settings_editor_window_with_host(cx: &mut TestAppContext, host: std::sync::mpsc::Sender<HostMessage>) -> (gpui::Entity<Workbench>, &mut VisualTestContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-settings-editor-{}-{}", std::process::id(), crate::test_name()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), None)));
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(host), cx);
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), dir.join("User/keybindings.json"));
        workbench
    });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.openSettings2", Vec::new(), window, cx)));
    cx.run_until_parked();
    (workbench, cx)
}

fn contribute_custom_settings_editor(workbench: &mut Workbench) {
    workbench.extensions.push(exthost::scan::ScannedExtension {
        id: "port.settings-test".into(),
        location: workbench.app_root.clone(),
        description: json!({ "contributes": { "customEditors": [
            { "viewType": "port.settings-test", "displayName": "Fixture JSON", "selector": [{ "filenamePattern": "settings.json" }], "priority": "default" }
        ] } }).into(),
    });
}

#[gpui::test]
fn switch_to_json_routes_a_late_custom_editor_to_its_original_group(cx: &mut TestAppContext) {
    let (sender, host) = std::sync::mpsc::channel();
    let (workbench, cx) = settings_editor_window_with_host(cx, sender);
    let (left, source) = workbench.update_in(cx, |w, window, cx| {
        w.close_modal_editor(window, cx);
        let left = w.editors.id;
        let source = w.add_group_beside(crate::editor_grid::Direction::Right);
        w.focus_group(source, window, cx);
        drop(w.execute_command("workbench.action.openSettings2", Vec::new(), window, cx));
        w.move_modal_editor_to_main(window, cx);
        contribute_custom_settings_editor(w);
        (left, source)
    });
    cx.run_until_parked();
    let action = cx.debug_bounds("settings.switchToJSON").expect("Open Settings (JSON) in the source group");
    cx.simulate_click(action.center(), gpui::Modifiers::default());
    let activation = host.try_iter().find(|message| message.method == "$activateByEvent" && message.args[0] == "onCustomEditor:port.settings-test").unwrap();
    activation.reply.unwrap().send(Ok(Value::Null)).unwrap();
    cx.run_until_parked();
    workbench.update_in(cx, |w, window, cx| {
        let has_json = |w: &Workbench, group| w.editors.group_tabs(group).0.iter().any(|tab| tab.document().scheme == files::user_data::SCHEME && tab.document().path.ends_with("settings.json"));
        assert!(!has_json(w, source), "wait for the registered resolver");
        w.add_group_beside(crate::editor_grid::Direction::Left);
        w.focus_group(left, window, cx);
        let args = [json!({"id": "port.settings-test"}), json!("port.settings-test"), json!({}), json!({})];
        drop(w.handle_custom_editors_request("$registerTextEditorProvider", &args, window, cx));
        assert!(has_json(w, source));
        assert!(!has_json(w, left));
        assert_eq!(w.editors.id, left, "the later focus change stands");
    });
}

#[gpui::test]
fn switch_to_json_activation_error_settles_the_pending_group_open(cx: &mut TestAppContext) {
    let (sender, host) = std::sync::mpsc::channel();
    let (workbench, cx) = settings_editor_window_with_host(cx, sender);
    let outcome = workbench.update_in(cx, |w, window, cx| {
        w.move_modal_editor_to_main(window, cx);
        contribute_custom_settings_editor(w);
        w.execute_command(super::super::preferences::SWITCH_TO_SETTINGS_JSON, Vec::new(), window, cx)
    });
    let crate::commands::Outcome::Pending(mut reply) = outcome else { panic!("pending custom group open") };
    let activation = host.try_iter().find(|message| message.method == "$activateByEvent" && message.args[0] == "onCustomEditor:port.settings-test").unwrap();
    let error = json!({"message": "fixture activation failed"});
    activation.reply.unwrap().send(Err(error.clone())).unwrap();
    cx.run_until_parked();
    assert_eq!(reply.try_recv().unwrap(), Some(Err(error)));
    workbench.update_in(cx, |w, window, cx| {
        let args = [json!({"id": "port.settings-test"}), json!("port.settings-test"), json!({}), json!({})];
        drop(w.handle_custom_editors_request("$registerTextEditorProvider", &args, window, cx));
        assert!(w.webview_panels.panels.iter().all(|panel| panel.view_type != "port.settings-test"));
    });
}

#[gpui::test]
fn switch_to_json_does_not_redirect_a_late_document_editor_from_a_locked_source(cx: &mut TestAppContext) {
    let (workbench, cx) = settings_editor_window(cx);
    let outcome = workbench.update_in(cx, |w, window, cx| {
        w.move_modal_editor_to_main(window, cx);
        contribute_custom_settings_editor(w);
        let tab = w.editors.active_tab().unwrap().model_id;
        let groups = w.groups_in_grid_order();
        let outcome = w.execute_command(super::super::preferences::SWITCH_TO_SETTINGS_JSON, Vec::new(), window, cx);
        w.editors.locked.insert(w.editors.id);
        let args = [json!({"id": "port.settings-test"}), json!("port.settings-test"), json!({}), json!({})];
        drop(w.handle_custom_editors_request("$registerCustomEditorProvider", &args, window, cx));
        assert_eq!(w.groups_in_grid_order(), groups);
        assert_eq!(w.editors.active_tab().unwrap().model_id, tab);
        assert!(w.webview_panels.panels.iter().all(|panel| panel.view_type != "port.settings-test"));
        outcome
    });
    let crate::commands::Outcome::Pending(mut reply) = outcome else { panic!("expected the delayed open's result") };
    let Some(Err(error)) = reply.try_recv().unwrap() else { panic!("expected refusal when the source group became locked") };
    assert_eq!(error["message"], "The source editor group is locked");
}

#[gpui::test]
fn oversized_settings_custom_editor_falls_back_in_place_with_use_modal_all(cx: &mut TestAppContext) {
    let (workbench, cx) = settings_editor_window(cx);
    let folder = std::env::temp_dir().join(format!("rscode-large-settings-{}", std::process::id()));
    let path = folder.join(".vscode/settings.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "{ \"editor.fontSize\": 16 }").unwrap();
    workbench.update_in(cx, |w, window, cx| {
        w.update_user_setting("workbench.editor.useModal", json!("all"));
        w.move_modal_editor_to_main(window, cx);
        drop(w.settings.lock().unwrap().set_workspace(config::workspace::Workspace::folder(folder.clone())));
        w.set_settings_target(Target::Workspace, None, cx);
        contribute_custom_settings_editor(w);
        std::sync::Arc::make_mut(&mut w.extensions.last_mut().unwrap().description)["contributes"]["customEditors"][0]["maxFileSize"] = json!(1);
        let source = w.editors.id;
        assert!(w.custom_editor_for("file", &path).is_some());
        drop(w.execute_command(super::super::preferences::SWITCH_TO_SETTINGS_JSON, Vec::new(), window, cx));
        assert_eq!(w.editors.id, source);
        assert!(w.editors.active().unwrap().document().is("file", &path));
        assert!(!w.modal_group_open());
    });
    std::fs::remove_dir_all(folder).unwrap();
}

#[gpui::test]
fn queued_settings_singleton_does_not_remove_the_later_focused_editor_group(cx: &mut TestAppContext) {
    let (workbench, cx) = settings_editor_window(cx);
    workbench.update_in(cx, |w, window, cx| {
        w.move_modal_editor_to_main(window, cx);
        let source = w.editors.id;
        w.update_user_setting("workbench.editor.closeEmptyGroups", json!(true));
        let other = w.add_group_beside(crate::editor_grid::Direction::Right);
        let target = w.settings.lock().unwrap().create_settings_if_not_exists(Target::UserLocal, None).unwrap().unwrap();
        let resource = crate::editor::uri_value(files::user_data::SCHEME, &target);
        let args = [json!({"id": "port.settings-test"}), json!("port.settings-test"), json!({}), json!({}), json!(false)];
        w.focus_group(other, window, cx);
        drop(w.handle_custom_editors_request("$registerCustomEditorProvider", &args, window, cx));
        drop(w.open_with_resolver(&resource, Some("port.settings-test"), json!({ "position": 1, "pinned": true }), window, cx));
        assert_eq!(w.editors.group_tabs(other).0.len(), 1);
        drop(w.handle_custom_editors_request("$unregisterEditorProvider", &[json!("port.settings-test")], window, cx));
        contribute_custom_settings_editor(w);
        w.focus_group(source, window, cx);
        drop(w.execute_command(super::super::preferences::SWITCH_TO_SETTINGS_JSON, Vec::new(), window, cx));
        w.focus_group(other, window, cx);
        drop(w.handle_custom_editors_request("$registerCustomEditorProvider", &args, window, cx));
        assert_eq!(w.editors.id, other);
        assert!(w.editors.group_tabs(other).0.is_empty());
        assert_eq!(w.editors.group_tabs(source).0.len(), 2);
    });
}

#[gpui::test]
fn split_settings_json_uses_the_file_not_the_settings_ui_with_a_custom_association(cx: &mut TestAppContext) {
    let (workbench, cx) = settings_editor_window(cx);
    workbench.update_in(cx, |w, window, cx| {
        w.move_modal_editor_to_main(window, cx);
        w.update_user_setting("workbench.settings.useSplitJSON", json!(true));
        contribute_custom_settings_editor(w);
        let old = w.editors.active_tab().unwrap().model_id;
        drop(w.execute_command(super::super::preferences::SWITCH_TO_SETTINGS_JSON, Vec::new(), window, cx));
        let json = w.editors.active_tab().unwrap();
        assert_ne!(json.model_id, old);
        assert_eq!(json.document().scheme, files::user_data::SCHEME);
        assert!(w.editors.side_by_sides.contains_key(&json.model_id));
        assert!(!w.editors.side_by_sides.contains_key(&old));
    });
}

/// terminalActions.ts `ConfigureTerminalSettings` forces the UI even with the JSON editor preference.
#[gpui::test]
fn configure_terminal_settings_opens_the_filtered_ui_with_the_json_preference(cx: &mut TestAppContext) {
    let (workbench, cx) = settings_editor_window(cx);
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.close_modal_editor(window, cx);
        workbench.update_user_setting("workbench.settings.editor", json!("json"));
        drop(workbench.execute_command("workbench.action.terminal.openSettings", Vec::new(), window, cx));
        assert!(workbench.settings_editor.open);
        assert_eq!(workbench.settings_editor.search.value, "@feature:terminal");
    });
}

/// listView.ts measures a dynamic row with `offsetHeight`: the next row starts a whole pixel count below.
#[gpui::test]
fn rows_advance_by_their_rounded_heights(cx: &mut TestAppContext) {
    let (_workbench, cx) = settings_editor_window(cx);
    let [first, second] = ["setting-item-1", "setting-item-2"].map(|name| cx.debug_bounds(name).unwrap());
    assert_eq!(second.origin.y - first.origin.y, first.size.height.round());
}

/// The search box is a code editor with simpleEditorOptions.ts's `cursorBlinking`: "solid" keeps its caret through the
/// off half of the blink, where a native input's caret hides.
#[gpui::test]
fn a_solid_cursor_blinking_keeps_the_search_caret(cx: &mut TestAppContext) {
    let (workbench, cx) = settings_editor_window(cx);
    let carets = workbench.update(cx, |workbench, _| {
        workbench.update_user_setting("editor.cursorBlinking", json!("solid"));
        let off_phase = std::time::Duration::from_millis(600);
        (workbench.input_caret_on(InputId::SettingsSearch, off_phase), workbench.input_caret_on(InputId::Find, off_phase))
    });
    assert_eq!(carets, (true, false));
}

#[gpui::test]
fn typed_at_opens_the_search_suggestions_and_enter_inserts_the_selected_one(cx: &mut TestAppContext) {
    let (workbench, cx) = settings_editor_window(cx);
    let search = |workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.settings_editor.search.value.clone());
    let suggest_open = |workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.settings_editor.suggest.is_some());
    cx.simulate_input("font ");
    assert!(!suggest_open(&workbench, cx));
    cx.simulate_input("@");
    assert_eq!(search(&workbench, cx), "font @");
    assert!(suggest_open(&workbench, cx));
    cx.simulate_keystrokes("down enter");
    assert_eq!(search(&workbench, cx), "font @feature:comments ");
    assert!(!suggest_open(&workbench, cx), "accepting does not reopen the widget");

    for char in ["@", "x", "y", "z"] {
        cx.simulate_input(char);
    }
    assert!(!suggest_open(&workbench, cx), "no suggestion matches the word");
    cx.simulate_keystrokes("backspace backspace backspace");
    assert!(!suggest_open(&workbench, cx), "deleting back to the trigger does not reopen it");
    cx.simulate_input(":");
    assert!(suggest_open(&workbench, cx));
    cx.simulate_keystrokes("escape");
    assert!(!suggest_open(&workbench, cx));
    assert_eq!(search(&workbench, cx), "font @feature:comments @:", "escape closes the widget before it clears the search");
}

/// settingsWidgets.ts rows use `setupDelayedHover`: Cmd+K Cmd+I on the focused row shows its hover focused, without
/// trapFocus, so Tab hides it and Escape leaves the focus nowhere. The command runs directly: modalEditorPart.ts
/// keeps its key from a modal editor unless `workbench.editor.useModal` is `all`.
#[gpui::test]
fn show_hover_on_a_focused_list_row_shows_its_delayed_hover(cx: &mut TestAppContext) {
    let (workbench, cx) = settings_editor_window(cx);
    cx.simulate_input("files.exclude");
    cx.executor().advance_clock(SEARCH_DELAY);
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, cx| {
        let index = workbench.settings_editor.model.settings.iter().position(|setting| setting.key == "files.exclude").expect("the setting");
        workbench.focus_list_widget(index, window, cx);
    });
    cx.run_until_parked();
    let state = |cx: &mut VisualTestContext| workbench.update_in(cx, |workbench, window, _| (workbench.hovers.shown_text().map(str::to_owned), workbench.workbench_hover_focus.is_focused(window)));
    let show_hover = |cx: &mut VisualTestContext| workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.showHover", Vec::new(), window, cx)));
    show_hover(cx);
    assert_eq!(state(cx), (Some("Exclude files matching `**/.git`".to_owned()), true));
    cx.simulate_keystrokes("tab");
    assert_eq!(state(cx), (None, false), "no trapFocus: Tab hides the hover");
    workbench.update_in(cx, |workbench, window, cx| window.focus(&workbench.settings_editor.list.focus.clone(), cx));
    show_hover(cx);
    cx.simulate_keystrokes("escape");
    assert_eq!(state(cx), (None, false));
    assert!(workbench.update_in(cx, |_, window, cx| window.focused(cx).is_none()), "no lastFocusedElementBeforeOpen without trapFocus");
}

/// selectBoxCustom.ts `onPointerUp` on an option of the open list: the click selects it, applies the value and closes
/// the list; the setting rows under the list do not take the mouse-down.
#[gpui::test]
fn clicking_an_enum_option_applies_it_and_closes_the_list(cx: &mut TestAppContext) {
    let (workbench, cx) = settings_editor_window(cx);
    cx.simulate_input("cursorStyle");
    cx.executor().advance_clock(SEARCH_DELAY);
    cx.run_until_parked();
    let select = cx.debug_bounds("setting-enum-editor.cursorStyle").expect("the select box");
    cx.simulate_click(select.center(), gpui::Modifiers::none());
    let block = cx.debug_bounds("setting-enum-option-block").expect("the open list's Block option");
    cx.simulate_click(block.center(), gpui::Modifiers::none());
    let (value, dropdown) = workbench.read_with(cx, |workbench, _| {
        let editor = &workbench.settings_editor;
        let index = editor.model.index_of("editor.cursorStyle").expect("the setting");
        (editor.inspections[index].value.clone(), editor.dropdown)
    });
    assert_eq!((value, dropdown), (json!("block"), None));
}

/// selectBoxCustom.ts `selectList.onMouseOver` focuses the option under the mouse; the open list covers the rows
/// below it, which do not take the hover.
#[gpui::test]
fn hovering_an_enum_option_highlights_it_and_not_the_rows_below(cx: &mut TestAppContext) {
    let (workbench, cx) = settings_editor_window(cx);
    cx.simulate_input("cursorStyle");
    cx.executor().advance_clock(SEARCH_DELAY);
    cx.run_until_parked();
    let select = cx.debug_bounds("setting-enum-editor.cursorStyle").expect("the select box");
    cx.simulate_click(select.center(), gpui::Modifiers::none());
    let last = cx.debug_bounds("setting-enum-option-underline-thin").expect("the open list's last option");
    cx.simulate_mouse_move(last.center(), None, gpui::Modifiers::none());
    let (dropdown, hovered, index) = workbench.read_with(cx, |workbench, _| {
        let editor = &workbench.settings_editor;
        (editor.dropdown, editor.hovered, editor.model.index_of("editor.cursorStyle").expect("the setting"))
    });
    assert_eq!(dropdown, Some(5), "the hovered option is the highlighted one");
    assert!(hovered.is_none_or(|hovered| hovered == index), "no row under the list is hovered, got {hovered:?}");
}

/// settingsTree.ts `selectBox.setEnabled(!hasPolicyValue)`: Focus Setting Control and Space leave a policy setting's
/// select closed; the policy indicator's hover action "View policy settings" puts `@hasPolicy` before the query.
#[gpui::test]
fn a_policy_setting_disables_its_select_and_its_hover_applies_the_policy_filter(cx: &mut TestAppContext) {
    let (workbench, cx) = settings_editor_window(cx);
    workbench.update(cx, |workbench, cx| {
        let before = workbench.model_creation_options();
        let change = workbench.settings.lock().unwrap().set_policy_values([("UpdateMode".to_string(), json!("none"))].into());
        workbench.configuration_changed(&change, before, cx);
    });
    cx.simulate_input("update.mode");
    cx.executor().advance_clock(SEARCH_DELAY);
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, cx| {
        let editor = &workbench.settings_editor;
        let index = editor.model.settings.iter().position(|setting| setting.key == "update.mode").expect("the setting");
        let row = editor.rows.iter().position(|row| matches!(row, Row::Setting(setting, _) if *setting == index));
        workbench.focus_settings_tree(row, window, cx);
        workbench.focus_setting_control(window, cx);
        let space = gpui::KeyDownEvent { keystroke: gpui::Keystroke::parse("space").unwrap(), is_held: false, prefer_character_input: false };
        workbench.setting_control_key(&space, window, cx);
    });
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.settings_editor.dropdown), None, "a disabled select stays closed");
    let indicator = cx.debug_bounds("setting-policy-update.mode").expect("the policy indicator");
    cx.simulate_mouse_move(indicator.center(), None, gpui::Modifiers::none());
    cx.executor().advance_clock(Duration::from_millis(1500));
    cx.run_until_parked();
    let shown = workbench.read_with(cx, |workbench, _| workbench.hovers.shown_text().map(str::to_owned));
    assert_eq!(shown.as_deref(), Some("This setting is managed by your organization and its actual value cannot be changed."));
    let action = cx.debug_bounds("hover-policy-action").expect("the hover's action");
    cx.simulate_mouse_move(action.center(), None, gpui::Modifiers::none());
    cx.simulate_click(action.center(), gpui::Modifiers::none());
    cx.executor().advance_clock(SEARCH_DELAY);
    cx.run_until_parked();
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.settings_editor.search.value.clone()), "@hasPolicy update.mode");
}

#[test]
fn filter_toggles_add_and_remove_their_word() {
    assert_eq!(apply_filter_action("", "modifiedSettingsSearch"), "@modified");
    assert_eq!(apply_filter_action("editor", "modifiedSettingsSearch"), "editor @modified");
    assert_eq!(apply_filter_action("editor @modified", "modifiedSettingsSearch"), "editor");
    assert_eq!(apply_filter_action("editor ", "extSettingsSearch"), "editor @ext:");
}

#[test]
fn stable_preview_and_experimental_exclude_each_other() {
    assert_eq!(apply_filter_action("font @tag:preview", "stableSettingsSearch"), "font @stable");
    assert_eq!(apply_filter_action("@stable", "experimentalSettingsSearch"), "@tag:experimental");
}

#[test]
fn filter_menu_checks_the_toggles_in_the_query() {
    let checked: Vec<String> = filter_menu_actions("@modified @tag:advanced")
        .into_iter()
        .filter_map(|action| match action {
            MenuAction::Command { id, checked: true, .. } => Some(id),
            _ => None,
        })
        .collect();
    assert_eq!(checked, ["modifiedSettingsSearch", "advancedSettingsSearch"]);
}

#[test]
fn typed_values_are_validated_by_the_schema_before_they_parse() {
    let integer = json!({ "type": "integer", "minimum": 1 });
    assert_eq!(parse_typed_value(&integer, ValueType::Integer, " 12 "), Ok(json!(12)));
    assert_eq!(parse_typed_value(&integer, ValueType::Integer, "1.5"), Err("Value must be an integer.".to_string()));
    assert_eq!(parse_typed_value(&integer, ValueType::Integer, "0"), Err("Value must be greater than or equal to 1.".to_string()));
    assert_eq!(parse_typed_value(&json!({ "type": "number" }), ValueType::Number, "1.5"), Ok(json!(1.5)));
    assert_eq!(parse_typed_value(&json!({ "type": ["number", "null"] }), ValueType::NullableNumber, ""), Ok(json!(null)));
    assert_eq!(parse_typed_value(&json!({ "type": "string" }), ValueType::String, " a "), Ok(json!(" a ")));
    assert_eq!(parse_typed_value(&json!({ "type": "string", "maxLength": 1 }), ValueType::String, "ab"), Err("Value must be 1 or fewer characters long.".to_string()));
}

#[test]
fn setting_as_json_indents_by_two_spaces() {
    assert_eq!(setting_as_json("editor.fontSize", &json!(14)), "\"editor.fontSize\": 14");
    assert_eq!(setting_as_json("files.exclude", &json!({ "**/.git": true })), "\"files.exclude\": {\n  \"**/.git\": true\n}");
}

#[gpui::test]
fn dragging_the_toc_sash_resizes_the_toc_and_stores_its_width(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, point, px};
    let (workbench, cx) = settings_editor_window(cx);
    let stored = |workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext| {
        workbench.read_with(cx, |workbench, _| workbench.profile_storage.lock().unwrap().get(SPLIT_VIEW_WIDTH_KEY).map(|raw| raw.to_string()))
    };
    let toc_width = |workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.settings_editor.split.as_ref().unwrap().sizes()[0]);
    assert_eq!(toc_width(&workbench, cx), TOC_RESET_WIDTH);
    assert_eq!(stored(&workbench, cx), None);

    let sash = cx.debug_bounds("settings-sash").unwrap().center();
    cx.simulate_mouse_down(sash, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(sash + point(px(60.), px(0.)), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(sash + point(px(60.), px(0.)), MouseButton::Left, Modifiers::none());
    assert_eq!(toc_width(&workbench, cx), TOC_RESET_WIDTH + 60.);
    assert_eq!(stored(&workbench, cx).as_deref(), Some("260"));

    let sash = cx.debug_bounds("settings-sash").unwrap().center();
    cx.simulate_event(MouseDownEvent { button: MouseButton::Left, position: sash, modifiers: Modifiers::none(), click_count: 2, first_mouse: false });
    cx.simulate_event(MouseUpEvent { button: MouseButton::Left, position: sash, modifiers: Modifiers::none(), click_count: 2 });
    assert_eq!(toc_width(&workbench, cx), TOC_RESET_WIDTH, "a double click resets the TOC width");
    assert_eq!(stored(&workbench, cx).as_deref(), Some("200"));

    workbench.update_in(cx, |workbench, window, cx| {
        workbench.profile_storage.lock().unwrap().set(SPLIT_VIEW_WIDTH_KEY, "150".to_string());
        drop(workbench.execute_command("workbench.action.closeModalEditor", Vec::new(), window, cx));
    });
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, cx| {
        drop(workbench.execute_command("workbench.action.openSettings2", Vec::new(), window, cx));
    });
    cx.run_until_parked();
    assert_eq!(toc_width(&workbench, cx), 150., "reopening starts at the stored width");
}

/// Clicking a text setting's input box focuses the box directly without the parent row's mouse-down stealing focus
/// back to the settings tree (rscode#495).
#[gpui::test]
fn clicking_a_text_setting_input_focuses_it_and_writes_typed_text(cx: &mut TestAppContext) {
    let (workbench, cx) = settings_editor_window(cx);
    cx.simulate_input("editor.fontFamily");
    cx.executor().advance_clock(SEARCH_DELAY);
    cx.run_until_parked();

    let input = cx.debug_bounds("setting-text-editor.fontFamily").expect("the fontFamily text input");
    cx.simulate_click(input.center(), gpui::Modifiers::none());
    let editing_and_focused = workbench.update_in(cx, |workbench, window, _| {
        (workbench.settings_editor.value.is_some(), workbench.settings_editor.value_focus.is_focused(window))
    });
    assert_eq!(editing_and_focused, (true, true), "clicking the text box enters edit mode and keeps focus");

    cx.simulate_input("JetBrains Mono");
    cx.executor().advance_clock(SLOW_UPDATE_DELAY);
    cx.run_until_parked();
    let written = workbench.read_with(cx, |workbench, _| workbench.settings.lock().unwrap().get_value(Some("editor.fontFamily"), &Default::default()));
    assert_eq!(written, Some(json!("JetBrains Mono")));

    // Clicking inside the already-active text box keeps it focused instead of bouncing focus back to the tree.
    cx.simulate_click(input.center(), gpui::Modifiers::none());
    assert!(workbench.update_in(cx, |workbench, window, _| workbench.settings_editor.value_focus.is_focused(window)));
}

#[test]
fn translated_filter_preserves_query_and_copied_setting_json() {
    let _pack = crate::nls::test_pack::set(serde_json::json!({
        "vs/workbench/contrib/preferences/browser/settingsSearchMenu": { "modifiedSettingsSearch": "Zmienione" }
    }));
    let actions = super::filter_menu_actions("@modified");
    let crate::menus::MenuAction::Command { id, title, checked, .. } = &actions[0] else { panic!() };
    assert_eq!(title, "Zmienione");
    assert!(*checked);
    assert_eq!(super::apply_filter_action("font", id), "font @modified");
    assert_eq!(super::setting_as_json("editor.fontFamily", &serde_json::json!("Modified")), r#""editor.fontFamily": "Modified""#);
}

#[test]
fn translated_layout_scope_preserves_the_language_name() {
    let _pack = crate::nls::test_pack::set(json!({
        "vs/workbench/contrib/preferences/browser/settingsEditorSettingIndicators": { "layout": "Układ" }
    }));
    assert_eq!(scope_label("layout"), "Układ");
    assert_eq!(scope_label("layout:Rust"), "Rust > Układ");
    assert_eq!(scope_label("workspace"), "Workspace");
}

/// The settings of named layouts in a map, as the application storage holds them.
#[derive(Default)]
struct LayoutStore(Mutex<std::collections::HashMap<String, String>>);

impl config::service::layout::LayoutSettingsStore for LayoutStore {
    fn get_settings(&self, layout_id: &str) -> Option<String> {
        Some(self.0.lock().unwrap().get(layout_id).cloned().unwrap_or_else(|| "{}".into()))
    }

    fn set_settings(&self, layout_id: &str, content: &str) -> Result<(), String> {
        self.0.lock().unwrap().insert(layout_id.into(), content.into());
        Ok(())
    }
}

fn set_active_layout(workbench: &gpui::Entity<Workbench>, layout: Option<&str>, cx: &mut VisualTestContext) {
    workbench.update(cx, |workbench, cx| {
        let layout = layout.map(|name| config::service::layout::LayoutSettings { id: name.to_lowercase(), name: name.into() });
        drop(workbench.settings.lock().unwrap().set_layout_settings(layout));
        workbench.settings_editor_configuration_changed(cx);
    });
}

/// settingsEditor2.test.ts and settingsTreeModels.test.ts of #352790: the Layout tab shows while a named layout is
/// active, lists the settings a layout can define, writes a value equal to the default into the layout, labels the
/// layout's value of another tab's setting as Layout, and gives way to the User tab once no layout is active.
#[gpui::test]
fn the_layout_tab_shows_and_writes_the_settings_of_the_active_named_layout(cx: &mut TestAppContext) {
    let (workbench, cx) = settings_editor_window(cx);
    let store = Arc::new(LayoutStore::default());
    workbench.update(cx, |workbench, _| workbench.settings.lock().unwrap().set_layout_settings_store(store.clone()));
    let tab = |workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| (workbench.active_layout_settings_id(), workbench.settings_editor.target));
    let without_layout = tab(&workbench, cx);
    set_active_layout(&workbench, Some("Debug"), cx);
    workbench.update(cx, |workbench, cx| workbench.set_settings_target(Target::Layout, None, cx));
    let overridable = workbench.read_with(cx, |workbench, _| {
        let editor = &workbench.settings_editor;
        let model = &editor.model;
        assert_eq!(editor.category.as_deref(), Some(editor.toc[0].id.as_str()));
        assert_eq!(editor.toc[0].label, "Workbench");
        assert!(editor.rows.iter().any(|row| matches!(row, Row::Setting(index, _) if model.settings[*index].key == "workbench.statusBar.visible")));
        let mut keys: Vec<String> = model.settings.iter().filter(|setting| crate::settings_editor::matches_scope(setting, Target::Layout)).map(|setting| setting.key.clone()).collect();
        keys.sort();
        keys
    });
    workbench.update(cx, |workbench, cx| {
        let index = workbench.settings_editor.model.index_of("workbench.statusBar.visible").expect("the setting");
        workbench.write_setting(index, Some(json!(true)), false, cx);
    });
    let written: serde_json::Value = serde_json::from_str(&store.0.lock().unwrap()["debug"]).unwrap();
    let in_user_tab = workbench.update(cx, |workbench, cx| {
        workbench.set_settings_target(Target::UserLocal, None, cx);
        let editor = &workbench.settings_editor;
        let index = editor.model.index_of("workbench.statusBar.visible").expect("the setting");
        editor.inspections[index].overridden_scopes.clone()
    });
    workbench.update(cx, |workbench, cx| workbench.set_settings_target(Target::Layout, None, cx));
    set_active_layout(&workbench, None, cx);
    let after_layout = tab(&workbench, cx);

    assert_eq!(without_layout, (None, Target::UserLocal));
    assert_eq!(
        overridable,
        [
            "breadcrumbs.enabled",
            "terminal.integrated.defaultLocation",
            "window.customTitleBarVisibility",
            "window.density.layout",
            "workbench.activityBar.location",
            "workbench.editor.editorActionsLocation",
            "workbench.editor.showTabs",
            "workbench.sideBar.location",
            "workbench.statusBar.visible",
        ]
    );
    assert_eq!(written, json!({ "workbench.statusBar.visible": true }), "a layout keeps a value equal to the default");
    assert_eq!(in_user_tab.iter().map(|scope| scope_label(scope)).collect::<Vec<_>>(), ["Layout"]);
    assert_eq!(after_layout, (None, Target::UserLocal));
}

/// preferencesService.ts openLayoutSettings and layoutSettingsFileSystemProvider.ts.
/// Saving an open document after a switch still addresses its original layout.
#[gpui::test]
fn layout_settings_json_saves_and_reverts_the_original_resource(cx: &mut TestAppContext) {
    use config::service::layout::LAYOUT_SETTINGS_SCHEME as SCHEME;
    let (workbench, cx) = settings_editor_window(cx);
    let store = Arc::new(LayoutStore::default());
    workbench.update(cx, |workbench, _| workbench.settings.lock().unwrap().set_layout_settings_store(store.clone()));
    set_active_layout(&workbench, Some("Debug"), cx);
    let path = Path::new("/debug/settings.json");
    let content = "{\n  // keep me\n  \"workbench.statusBar.visible\": false,\n  \"editor.fontSize\": 83,\n}";
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.set_settings_target(Target::Layout, None, cx);
        drop(workbench.execute_command(super::super::preferences::OPEN_LAYOUT_SETTINGS, vec![json!({"revealSetting":{"key":"workbench.statusBar.visible","edit":true}})], window, cx));
        let editor = workbench.editors.model(SCHEME, path).unwrap();
        assert_eq!(editor.document().language_id, "jsonc");
        assert!(editor.document().lines.join("\n").contains("workbench.statusBar.visible"));
        workbench.update_model(SCHEME, path, content, false, cx);
        drop(workbench.save_model(SCHEME.into(), path.into(), super::super::auto_save::SaveReason::Explicit, cx));
        assert_eq!(workbench.setting("workbench.statusBar.visible"), false);
        assert_ne!(workbench.setting("editor.fontSize"), 83);
        assert_eq!(store.0.lock().unwrap()["debug"], content);
        workbench.update_model(SCHEME, path, "{}", false, cx);
        workbench.revert_text_file(SCHEME, path, cx).unwrap();
        assert_eq!(workbench.editors.model(SCHEME, path).unwrap().document().lines.join("\n"), content);
    });
    set_active_layout(&workbench, Some("Review"), cx);
    workbench.update(cx, |workbench, cx| {
        workbench.update_model(SCHEME, path, "{}", false, cx);
        drop(workbench.save_model(SCHEME.into(), path.into(), super::super::auto_save::SaveReason::Explicit, cx));
        assert!(!workbench.editors.model(SCHEME, path).unwrap().is_dirty());
        let layouts = store.0.lock().unwrap();
        assert_eq!(layouts["debug"], "{}");
        assert!(!layouts.contains_key("review"));
    });

    let group = workbench.update_in(cx, |workbench, window, cx| {
        workbench.close_modal_editor(window, cx);
        let group = workbench.add_group_beside(crate::editor_grid::Direction::Right);
        workbench.focus_group(group, window, cx);
        drop(workbench.execute_command("workbench.action.openSettings2", Vec::new(), window, cx));
        workbench.move_modal_editor_to_main(window, cx);
        assert_eq!(workbench.groups_in_grid_order().get(1), Some(&group));
        assert_eq!(workbench.editors.id, group);
        workbench.set_settings_target(Target::Layout, None, cx);
        group
    });
    cx.run_until_parked();
    let action = cx.debug_bounds("settings.switchToJSON").expect("Open Settings (JSON) in the second group");
    cx.simulate_click(action.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        assert_eq!(workbench.editors.id, group);
        assert!(workbench.editors.active().unwrap().document().is(SCHEME, Path::new("/review/settings.json")));
        assert!(!workbench.modal_group_open());
    });
}

/// settingsEditor2.ts `switchToSettingsFile` passes the query without its filters: the setting it names is revealed.
#[gpui::test]
fn switch_to_json_reveals_the_searched_setting(cx: &mut TestAppContext) {
    let (workbench, cx) = settings_editor_window(cx);
    let store = Arc::new(LayoutStore::default());
    store.0.lock().unwrap().insert("debug".into(), "{\n  \"editor.fontSize\": 83\n}".into());
    workbench.update(cx, |workbench, _| workbench.settings.lock().unwrap().set_layout_settings_store(store));
    set_active_layout(&workbench, Some("Debug"), cx);
    let revealed = [Target::UserLocal, Target::Layout].map(|target| workbench.update_in(cx, |workbench, window, cx| {
        workbench.update_user_setting("editor.fontSize", json!(16));
        drop(workbench.execute_command("workbench.action.openSettings2", Vec::new(), window, cx));
        workbench.set_settings_target(target, None, cx);
        workbench.set_settings_search("@modified editor.fontSize".into(), window, cx);
        drop(workbench.execute_command(super::super::preferences::SWITCH_TO_SETTINGS_JSON, Vec::new(), window, cx));
        let editor = workbench.editors.active().unwrap();
        let document = editor.document();
        (document.scheme.clone(), document.lines[editor.selection().head.line].trim_start().to_owned())
    }));
    assert_eq!(revealed, [
        (files::user_data::SCHEME.to_owned(), "\"editor.fontSize\": 16".to_owned()),
        (config::service::layout::LAYOUT_SETTINGS_SCHEME.to_owned(), "\"editor.fontSize\": 83".to_owned()),
    ]);
}

#[gpui::test]
fn layout_settings_ui_saves_valid_pending_json_before_editing_and_preserves_invalid_text(cx: &mut TestAppContext) {
    use config::service::layout::LAYOUT_SETTINGS_SCHEME as SCHEME;
    let (workbench, cx) = settings_editor_window(cx);
    let store = Arc::new(LayoutStore::default());
    workbench.update(cx, |workbench, _| workbench.settings.lock().unwrap().set_layout_settings_store(store.clone()));
    set_active_layout(&workbench, Some("Debug"), cx);
    let path = Path::new("/debug/settings.json");
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.set_settings_target(Target::Layout, None, cx);
        drop(workbench.execute_command(super::super::preferences::OPEN_LAYOUT_SETTINGS, Vec::new(), window, cx));
        let index = workbench.settings_editor.model.index_of("workbench.statusBar.visible").unwrap();
        workbench.update_model(SCHEME, path, "{ invalid }", false, cx);
        workbench.write_setting(index, Some(json!(false)), false, cx);
        assert!(workbench.editors.model(SCHEME, path).unwrap().is_dirty());
        assert!(!store.0.lock().unwrap().contains_key("debug"));
        workbench.update_model(SCHEME, path, r#"{"breadcrumbs.enabled":false}"#, false, cx);
        workbench.write_setting(index, Some(json!(false)), false, cx);
    });
    cx.run_until_parked();
    let written: serde_json::Value = serde_json::from_str(&store.0.lock().unwrap()["debug"]).unwrap();
    assert_eq!(written, json!({ "workbench.statusBar.visible": false, "breadcrumbs.enabled": false }));
}

/// configurationEditing.test.ts: an error action opens the layout whose file
/// needs repair even if another layout is active when the user clicks it.
#[gpui::test]
fn layout_settings_error_action_follows_the_original_layout(cx: &mut TestAppContext) {
    let (workbench, cx) = settings_editor_window(cx);
    let store = Arc::new(LayoutStore::default());
    store.0.lock().unwrap().insert("debug".into(), "{ invalid }".into());
    workbench.update(cx, |workbench, _| workbench.settings.lock().unwrap().set_layout_settings_store(store.clone()));
    set_active_layout(&workbench, Some("Debug"), cx);
    let key = workbench.update(cx, |workbench, cx| {
        workbench.set_settings_target(Target::Layout, None, cx);
        let index = workbench.settings_editor.model.index_of("workbench.statusBar.visible").unwrap();
        workbench.write_setting(index, Some(json!(false)), false, cx);
        let notification = &workbench.notifications.model.items[0];
        assert_eq!(notification.primary[0].label, "Open Settings");
        notification.key
    });
    set_active_layout(&workbench, Some("Review"), cx);
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.run_notification_action(key, 0, window, cx);
        let editor = workbench.editors.model("vscode-layout-settings", Path::new("/debug/settings.json")).unwrap();
        assert_eq!(editor.document().lines.join("\n"), "{ invalid }");
        assert!(workbench.editors.model("vscode-layout-settings", Path::new("/review/settings.json")).is_none());
    });
}

/// preferencesService.ts `switchToNamedLayoutFirst`: no named layout active, no layout settings to open.
#[gpui::test]
fn opening_layout_settings_without_a_layout_follows_the_language_pack(cx: &mut TestAppContext) {
    let (workbench, cx) = settings_editor_window(cx);
    let _pack = crate::nls::test_pack::set(json!({
        "vs/workbench/services/preferences/browser/preferencesService": { "switchToNamedLayoutFirst": "Wechsle zuerst zu einem benannten Layout, um Layout-Einstellungen zu ändern." },
    }));
    workbench.update_in(cx, |workbench, window, cx| {
        drop(workbench.execute_command(super::super::preferences::OPEN_LAYOUT_SETTINGS, Vec::new(), window, cx));
    });
    let messages: Vec<String> = workbench.read_with(cx, |workbench, _| workbench.notifications.model.items.iter().map(|item| item.message.raw.clone()).collect());
    assert_eq!(messages, ["Wechsle zuerst zu einem benannten Layout, um Layout-Einstellungen zu ändern."]);
}

/// preferencesRenderers.ts `layoutNotActive`: a value edited in another layout's settings file is refused.
#[gpui::test]
fn editing_a_setting_of_an_inactive_layout_follows_the_language_pack(cx: &mut TestAppContext) {
    use config::service::layout::LAYOUT_SETTINGS_SCHEME as SCHEME;
    let (workbench, cx) = settings_editor_window(cx);
    let store = Arc::new(LayoutStore::default());
    workbench.update(cx, |workbench, _| workbench.settings.lock().unwrap().set_layout_settings_store(store.clone()));
    set_active_layout(&workbench, Some("Debug"), cx);
    let path = Path::new("/debug/settings.json");
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.set_settings_target(Target::Layout, None, cx);
        drop(workbench.execute_command(super::super::preferences::OPEN_LAYOUT_SETTINGS, vec![json!({"revealSetting":{"key":"workbench.statusBar.visible","edit":true}})], window, cx));
    });
    workbench.update_in(cx, |workbench, window, cx| {
        let model = workbench.editors.model(SCHEME, path).unwrap().model_id;
        // `settings_at_line` takes the 1-based line of the parsed range.
        let line = workbench.editors.model(SCHEME, path).unwrap().document().lines.iter().position(|line| line.contains("workbench.statusBar.visible")).unwrap() + 1;
        workbench.show_edit_setting_menu(model, line, gpui::Point::default(), window, cx);
    });
    set_active_layout(&workbench, Some("Review"), cx);
    let _pack = crate::nls::test_pack::set(json!({
        "vs/workbench/contrib/preferences/browser/preferencesRenderers": { "layoutNotActive": "Das Layout dieser Einstellungsdatei ist nicht aktiv. Wechsle zum Layout, um hier Einstellungen zu ändern." },
    }));
    workbench.update_in(cx, |workbench, window, cx| {
        let index = workbench.editors.editors.iter().position(|editor| editor.document().path == path).expect("the debug settings stay open");
        workbench.editors.activate(index);
        assert_eq!(workbench.editors.active().map(|editor| editor.document().path.clone()), Some(path.to_path_buf()));
        drop(workbench.execute_command("editSetting.value.0", Vec::new(), window, cx));
    });
    let messages: Vec<String> = workbench.read_with(cx, |workbench, _| workbench.notifications.model.items.iter().map(|item| item.message.raw.clone()).collect());
    assert!(messages.contains(&"Das Layout dieser Einstellungsdatei ist nicht aktiv. Wechsle zum Layout, um hier Einstellungen zu ändern.".to_owned()), "{messages:?}");
}
