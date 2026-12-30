//! namedLayoutsService.test.ts against a window of the port: the parts, editor groups and pinned view containers are
//! the workbench's own, and "another window" writes the application storage the windows share.

use gpui::{TestAppContext, VisualTestContext};
use serde_json::{Value, json};

use super::super::layout::{Part, Position};
use super::super::output_view::OUTPUT_VIEW_ID;
use super::super::part_grid::PartsLayoutState;
use super::super::part_grid::tests::{Stores, open, stores};
use super::{ACTIVE_KEY, DEFAULT_STATE_KEY, ENABLED_SETTING, LAYOUT_PREFIX};
use crate::main_thread_quick_open::Owner;
use crate::quick_input::Event;
use crate::workbench::Workbench;

struct Window {
    workbench: gpui::Entity<Workbench>,
    stores: Stores,
    dir: std::path::PathBuf,
}

impl Drop for Window {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A folder window with named layouts enabled, the Output view as the panel's (the Terminal view would start a shell
/// the test scheduler cannot track), and `stored` in the application storage before it opens.
fn window<'a>(name: &str, stored: &[(&str, &str)], cx: &'a mut TestAppContext) -> (Window, &'a mut VisualTestContext) {
    let stores = stores();
    stores.workspace.lock().unwrap().set("workbench.panelpart.activepanelid", OUTPUT_VIEW_ID.to_string());
    for (key, value) in stored {
        let storage = if key.starts_with(LAYOUT_PREFIX) { &stores.profile } else { &stores.workspace };
        storage.lock().unwrap().set(key, (*value).to_owned());
    }
    let dir = std::env::temp_dir().join(format!("code-gpui-named-layouts-{name}-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("User")).unwrap();
    std::fs::write(dir.join("User/settings.json"), json!({ ENABLED_SETTING: true }).to_string()).unwrap();
    let settings = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None);
    let (workbench, cx) = open(Some(dir.clone()), &stores, cx);
    workbench.update(cx, |workbench, _| *workbench.settings.lock().unwrap() = settings);
    // The settings above arrive after the first frame restored the window: it restores again with them.
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.named_layouts = Default::default();
        workbench.restore_named_layout(window, cx);
    });
    (Window { workbench, stores, dir }, cx)
}

fn parts(window: &Window, cx: &mut VisualTestContext) -> PartsLayoutState {
    window.workbench.read_with(cx, |workbench, _| workbench.parts_layout_state()).unwrap()
}

/// `partsState(sideBarVisible, panelPosition)` of upstream's test, from what the window shows.
fn set_parts(window: &Window, side_bar_visible: bool, panel_position: Position, cx: &mut VisualTestContext) {
    let mut state = parts(window, cx);
    state.side_bar.visible = side_bar_visible;
    state.panel.visible = true;
    state.panel_position = panel_position;
    window.workbench.update_in(cx, |workbench, window, cx| workbench.apply_parts_layout_state(&state, window, cx));
}

fn editor_groups(window: &Window, cx: &mut VisualTestContext) -> Value {
    window.workbench.read_with(cx, |workbench, _| workbench.main_editor_groups_layout()).unwrap()
}

fn run(window: &Window, command: &str, cx: &mut VisualTestContext) {
    window.workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(command, Vec::new(), window, cx)));
    cx.run_until_parked();
}

fn names(window: &Window, cx: &mut VisualTestContext) -> Vec<String> {
    window.workbench.read_with(cx, |workbench, _| workbench.named_layouts().into_iter().map(|layout| layout.name).collect())
}

fn active(window: &Window, cx: &mut VisualTestContext) -> String {
    window.workbench.read_with(cx, |workbench, _| workbench.active_named_layout().name)
}

fn create(window: &Window, name: &str, cx: &mut VisualTestContext) -> String {
    window.workbench.update_in(cx, |workbench, window, cx| workbench.create_named_layout(name, window, cx)).unwrap().id
}

fn switch(window: &Window, id: &str, cx: &mut VisualTestContext) -> bool {
    window.workbench.update_in(cx, |workbench, window, cx| workbench.switch_named_layout(id, window, cx))
}

/// The stored value of a layout's part.
fn stored(window: &Window, id: &str, key: &str) -> Option<Value> {
    window.stores.profile.lock().unwrap().get(&format!("{LAYOUT_PREFIX}{id}.{key}")).map(|value| serde_json::from_str(value).unwrap_or_else(|_| json!(value)))
}

/// Stores a part as another window does.
fn store_from_other_window(window: &Window, id: &str, key: &str, value: &Value) {
    let value = value.as_str().map_or_else(|| value.to_string(), str::to_owned);
    window.stores.profile.lock().unwrap().set(&format!("{LAYOUT_PREFIX}{id}.{key}"), value);
}

fn part_json(state: &PartsLayoutState, part: Part) -> Value {
    state.part_json(part)
}

/// layoutSettingsFileSystemProvider.ts refresh: another window's write
/// reloads a clean file, but conflicts with a dirty model on save.
#[gpui::test]
fn layout_settings_json_follows_storage_and_detects_conflicting_saves(cx: &mut TestAppContext) {
    use config::service::layout::{LAYOUT_SETTINGS_SCHEME as SCHEME, layout_settings_path};
    use super::super::auto_save::SaveReason;
    let (window, cx) = window("layout-json", &[], cx);
    let id = create(&window, "Debug", cx);
    let path = std::path::PathBuf::from(layout_settings_path(&id));
    run(&window, super::super::preferences::OPEN_LAYOUT_SETTINGS, cx);
    let first = json!({ "workbench.statusBar.visible": false });
    store_from_other_window(&window, &id, "settings", &first);
    window.workbench.update(cx, |workbench, cx| {
        workbench.named_layouts_changed_elsewhere(cx);
        let editor = workbench.editors.model(SCHEME, &path).unwrap();
        assert_eq!(editor.document().lines.join("\n"), first.to_string());
        assert!(!editor.is_dirty());
        assert_eq!(workbench.setting("workbench.statusBar.visible"), false);
        workbench.update_model(SCHEME, &path, "{ /* local */ }", false, cx);
    });
    let second = json!({ "workbench.statusBar.visible": true });
    store_from_other_window(&window, &id, "settings", &second);
    window.workbench.update(cx, |workbench, cx| {
        workbench.named_layouts_changed_elsewhere(cx);
        drop(workbench.save_model(SCHEME.into(), path.clone(), SaveReason::Explicit, cx));
        let editor = workbench.editors.model(SCHEME, &path).unwrap();
        assert_eq!(editor.document().lines.join("\n"), "{ /* local */ }");
        assert!(editor.is_dirty());
        assert_eq!(stored(&window, &id, "settings"), Some(second.clone()));
        workbench.read_conflict_resolution_model(SCHEME, &path, cx).unwrap();
        let other = workbench.editors.model(super::super::save_conflict::CONFLICT_RESOLUTION_SCHEME, &path).unwrap();
        assert_eq!(other.document().lines.join("\n"), second.to_string());
        workbench.revert_text_file(SCHEME, &path, cx).unwrap();
        workbench.update_model(SCHEME, &path, "{}", false, cx);
        drop(workbench.save_model(SCHEME.into(), path.clone(), SaveReason::Explicit, cx));
        assert_eq!(stored(&window, &id, "settings"), Some(json!({})));
    });
}

#[gpui::test]
fn creating_a_layout_makes_it_the_active_layout_and_switching_saves_the_layout_that_was_active_and_applies_the_other_one_also_the_default_layout(cx: &mut TestAppContext) {
    let (window, cx) = window("create-switch", &[], cx);
    let default_parts = parts(&window, cx);
    let single_group = editor_groups(&window, cx);

    let debug = create(&window, "  Debug  ", cx);
    set_parts(&window, false, Position::Right, cx);
    run(&window, "workbench.action.editorLayoutThreeColumns", cx);
    let (debug_parts, debug_groups) = (parts(&window, cx), editor_groups(&window, cx));

    assert!(switch(&window, "default", cx));
    let on_default = (active(&window, cx), parts(&window, cx), editor_groups(&window, cx), window.stores.workspace.lock().unwrap().get(ACTIVE_KEY).map(str::to_owned));
    assert!(switch(&window, &debug, cx));
    let default_stored: Value = serde_json::from_str(window.stores.workspace.lock().unwrap().get(DEFAULT_STATE_KEY).unwrap()).unwrap();
    let on_debug = (active(&window, cx), parts(&window, cx), editor_groups(&window, cx));

    assert_eq!(names(&window, cx), ["Default", "Debug"]);
    assert_eq!(on_default, ("Default".to_owned(), default_parts.clone(), single_group.clone(), None));
    assert_eq!(on_debug, ("Debug".to_owned(), debug_parts.clone(), debug_groups.clone()));
    assert_eq!(default_stored, json!({ "sideBar": part_json(&default_parts, Part::SideBar), "panel": part_json(&default_parts, Part::Panel), "auxiliaryBar": part_json(&default_parts, Part::AuxiliaryBar), "editorGroups": single_group }));
    assert_eq!(debug_groups["groups"].as_array().unwrap().len(), 3);
    assert_eq!([stored(&window, &debug, "name"), stored(&window, &debug, "sideBar"), stored(&window, &debug, "panel"), stored(&window, &debug, "editorGroups")], [Some(json!("Debug")), Some(part_json(&debug_parts, Part::SideBar)), Some(part_json(&debug_parts, Part::Panel)), Some(debug_groups)]);
}

#[gpui::test]
fn saving_writes_only_the_values_that_this_window_changed_under_the_key_of_their_part_so_that_what_another_window_saves_into_the_same_layout_is_kept(cx: &mut TestAppContext) {
    let (window, cx) = window("save-changes", &[], cx);
    let debug = create(&window, "Debug", cx);
    let mut other_side_bar = stored(&window, &debug, "sideBar").unwrap();
    other_side_bar["size"] = json!(400);
    let mut other_panel = stored(&window, &debug, "panel").unwrap();
    other_panel["position"] = json!(Position::Right as i64);
    let other_editor_groups = json!({ "orientation": 1, "groups": [{ "size": 0.5 }, { "size": 0.5 }] });
    store_from_other_window(&window, &debug, "sideBar", &other_side_bar);
    store_from_other_window(&window, &debug, "panel", &other_panel);
    store_from_other_window(&window, &debug, "editorGroups", &other_editor_groups);

    window.workbench.update(cx, |workbench, cx| workbench.set_part_hidden(Part::SideBar, true, cx));
    assert!(window.workbench.update(cx, |workbench, _| workbench.save_named_layout()));

    other_side_bar["visible"] = json!(false);
    assert_eq!([stored(&window, &debug, "sideBar"), stored(&window, &debug, "panel"), stored(&window, &debug, "editorGroups")], [Some(other_side_bar), Some(other_panel), Some(other_editor_groups)]);
}

#[gpui::test]
fn the_window_saves_the_active_layout_as_it_closes_but_not_while_named_layouts_are_disabled_and_not_the_parts_that_zen_mode_hides(cx: &mut TestAppContext) {
    let (window, cx) = window("shutdown", &[], cx);
    let debug = create(&window, "Debug", cx);
    let created = stored(&window, &debug, "sideBar");
    window.workbench.update(cx, |workbench, cx| workbench.set_part_hidden(Part::SideBar, true, cx));
    let hidden = part_json(&parts(&window, cx), Part::SideBar);
    let set_enabled = |enabled: bool, cx: &mut VisualTestContext| window.workbench.update(cx, |workbench, _| workbench.update_setting(ENABLED_SETTING, json!(enabled)));
    let shutdown = |cx: &mut VisualTestContext| {
        window.workbench.update(cx, |workbench, _| workbench.save_named_layout_on_shutdown());
        stored(&window, &debug, "sideBar")
    };

    set_enabled(false, cx);
    let disabled = shutdown(cx);
    set_enabled(true, cx);
    run(&window, "workbench.action.toggleZenMode", cx);
    let closing_in_zen_mode = shutdown(cx);
    run(&window, "workbench.action.toggleZenMode", cx);
    let closing = shutdown(cx);

    assert_eq!([disabled, closing_in_zen_mode, closing], [created.clone(), created, Some(hidden)]);
}

#[gpui::test]
fn zen_mode_ends_before_the_window_switches_so_that_the_layout_that_was_active_saves_its_parts_as_they_show_outside_of_zen_mode(cx: &mut TestAppContext) {
    let (window, cx) = window("zen-switch", &[], cx);
    let debug = create(&window, "Debug", cx);
    set_parts(&window, false, Position::Right, cx);
    let debug_parts = parts(&window, cx);

    run(&window, "workbench.action.toggleZenMode", cx);
    switch(&window, "default", cx);
    switch(&window, &debug, cx);

    let zen_mode = window.workbench.read_with(cx, |workbench, _| workbench.zen_mode.active);
    assert_eq!((zen_mode, parts(&window, cx), stored(&window, &debug, "sideBar")), (false, debug_parts.clone(), Some(part_json(&debug_parts, Part::SideBar))));
}

#[gpui::test]
fn while_named_layouts_are_disabled_the_window_does_not_create_save_switch_rename_or_delete_layouts(cx: &mut TestAppContext) {
    let (window, cx) = window("disabled", &[], cx);
    let debug = create(&window, "Debug", cx);
    let created = stored(&window, &debug, "sideBar");
    set_parts(&window, false, Position::Left, cx);
    let shown = parts(&window, cx);

    window.workbench.update(cx, |workbench, _| workbench.update_setting(ENABLED_SETTING, json!(false)));
    let results = window.workbench.update_in(cx, |workbench, window, cx| {
        let created = workbench.create_named_layout("Other", window, cx);
        (created, workbench.save_named_layout(), workbench.switch_named_layout("default", window, cx), workbench.rename_named_layout(&debug, "Renamed", cx), workbench.delete_named_layout(&debug, window, cx))
    });

    assert_eq!(results, (None, false, false, false, false));
    assert_eq!((active(&window, cx), parts(&window, cx), names(&window, cx), stored(&window, &debug, "sideBar")), ("Debug".to_owned(), shown, vec!["Default".to_owned(), "Debug".to_owned()], created));
}

#[gpui::test]
fn deleting_the_active_layout_applies_the_default_layout_without_saving_the_deleted_one_and_a_layout_that_another_window_deletes_leaves_this_window_with_its_arrangement_as_its_default_layout(cx: &mut TestAppContext) {
    let (window, cx) = window("delete", &[], cx);
    let default_parts = parts(&window, cx);
    let scratch = create(&window, "Scratch", cx);
    set_parts(&window, false, Position::Right, cx);
    window.workbench.update_in(cx, |workbench, window, cx| workbench.delete_named_layout(&scratch, window, cx));
    let deleted = (active(&window, cx), names(&window, cx), parts(&window, cx), stored(&window, &scratch, "name"), stored(&window, &scratch, "sideBar"));

    let debug = create(&window, "Debug", cx);
    set_parts(&window, false, Position::Left, cx);
    let shown = parts(&window, cx);
    {
        let mut storage = window.stores.profile.lock().unwrap();
        let prefix = format!("{LAYOUT_PREFIX}{debug}.");
        let keys: Vec<String> = storage.items_with_prefix(&prefix).map(|(key, _)| key.to_owned()).collect();
        for key in keys {
            storage.delete(&key);
        }
    }
    let switched = switch(&window, &debug, cx);
    let renamed = window.workbench.update(cx, |workbench, cx| workbench.rename_named_layout(&debug, "Renamed", cx));
    let deleted_elsewhere = (active(&window, cx), names(&window, cx), parts(&window, cx), window.stores.workspace.lock().unwrap().get(DEFAULT_STATE_KEY).map(str::to_owned), switched, renamed);

    assert_eq!(deleted, ("Default".to_owned(), vec!["Default".to_owned()], default_parts, None, None));
    assert_eq!(deleted_elsewhere, ("Default".to_owned(), vec!["Default".to_owned()], shown, None, false, false));
}

#[gpui::test]
fn lists_the_default_layout_first_and_the_others_by_name_also_those_that_another_window_creates_and_ignores_what_is_stored_that_is_not_valid(cx: &mut TestAppContext) {
    let (window, cx) = window("list", &[], cx);
    let default_parts = parts(&window, cx);
    let zeta = create(&window, "Zeta", cx);
    let renamed = window.workbench.update(cx, |workbench, cx| workbench.rename_named_layout(&zeta, "Beta", cx));
    let mut other_panel = part_json(&default_parts, Part::Panel);
    other_panel["position"] = json!(Position::Right as i64);
    other_panel["visible"] = json!(true);
    store_from_other_window(&window, "alpha", "name", &json!("Alpha"));
    store_from_other_window(&window, "alpha", "sideBar", &json!({ "visible": true, "size": -300 }));
    store_from_other_window(&window, "alpha", "panel", &other_panel);
    store_from_other_window(&window, "alpha", "editorGroups", &json!({ "orientation": 0, "groups": [{ "groups": [{ "groups": [{}, {}] }] }] }));
    store_from_other_window(&window, "gamma", "name", &json!("Gamma"));
    store_from_other_window(&window, "gamma", "editorGroups", &json!(r#"{"orientation":0,"groups":[{"size":1e999},{"size":1}]}"#));
    store_from_other_window(&window, "orphan", "sideBar", &part_json(&default_parts, Part::SideBar));
    store_from_other_window(&window, "blank", "name", &json!("  "));
    store_from_other_window(&window, "default", "name", &json!("Other Default"));
    let layouts = names(&window, cx);
    let ids: Vec<String> = window.workbench.read_with(cx, |workbench, _| workbench.named_layouts().into_iter().map(|layout| layout.id).collect());
    let single_group = editor_groups(&window, cx);

    switch(&window, &ids[1], cx);
    switch(&window, &ids[3], cx);

    let mut expected = default_parts.clone();
    expected.panel.visible = true;
    expected.panel_position = Position::Right;
    let shown = parts(&window, cx);
    assert_eq!((renamed, layouts), (true, vec!["Default".to_owned(), "Alpha".to_owned(), "Beta".to_owned(), "Gamma".to_owned()]));
    assert_eq!((shown.side_bar, shown.panel.visible, shown.panel_position, editor_groups(&window, cx)), (expected.side_bar, true, Position::Right, single_group));
}

#[gpui::test]
fn restored_layout_hides_both_bars_until_the_window_returns_to_default(cx: &mut TestAppContext) {
    let name = format!("{LAYOUT_PREFIX}restored.name");
    let settings = format!("{LAYOUT_PREFIX}restored.settings");
    let hidden = r#"{"workbench.statusBar.visible":false,"workbench.activityBar.location":"hidden"}"#;
    let (window, cx) = window("restore-bars", &[(&name, "Debug"), (&settings, hidden), (ACTIVE_KEY, "restored")], cx);
    let bars = |cx: &mut VisualTestContext| window.workbench.read_with(cx, |workbench, _| (workbench.is_status_bar_visible(), workbench.is_part_visible(Part::ActivityBar)));
    assert_eq!(bars(cx), (false, false));
    assert!(switch(&window, "default", cx));
    assert_eq!(bars(cx), (true, true));
}

#[gpui::test]
fn a_window_that_starts_with_a_named_layout_active_applies_what_differs_from_it_as_it_is_stored(cx: &mut TestAppContext) {
    let side_bar = json!({ "visible": true, "size": 280, "viewContainerId": "workbench.view.search" }).to_string();
    let panel = json!({ "visible": true, "size": 320, "position": Position::Right as i64, "maximized": false }).to_string();
    let stored = [(format!("{LAYOUT_PREFIX}restored.name"), "Debug".to_owned()), (format!("{LAYOUT_PREFIX}restored.sideBar"), side_bar), (format!("{LAYOUT_PREFIX}restored.panel"), panel), (ACTIVE_KEY.to_owned(), "restored".to_owned())];
    let stored: Vec<(&str, &str)> = stored.iter().map(|(key, value)| (key.as_str(), value.as_str())).collect();
    let (window, cx) = window("restore", &stored, cx);

    let shown = parts(&window, cx);
    assert_eq!((active(&window, cx), shown.side_bar.size, shown.side_bar.view_container.as_deref(), shown.panel.size, shown.panel_position), ("Debug".to_owned(), 280., Some("workbench.view.search"), 320., Position::Right));
}

#[gpui::test]
fn the_pinned_view_containers_of_a_named_layout_are_the_windows_own_while_it_is_active_so_that_pinning_one_changes_only_the_layout_and_the_default_layout_shares_those_of_the_profile(cx: &mut TestAppContext) {
    let (window, cx) = window("pinned", &[], cx);
    let key = "workbench.activity.pinnedViewlets2";
    let profile_before = window.stores.profile.lock().unwrap().get(key).map(str::to_owned);
    let debug = create(&window, "Debug", cx);
    let own_while_active = window.stores.workspace.lock().unwrap().get(key).is_some();

    window.workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("show.toggleCompositePinned", vec![json!("workbench.view.search")], window, cx)));
    let saved = stored(&window, &debug, "sideBarPinnedViewContainers").unwrap();
    let search_pinned = saved.as_array().unwrap().iter().find(|item| item["id"] == "workbench.view.search").map(|item| item["pinned"].clone());
    let profile_after = window.stores.profile.lock().unwrap().get(key).map(str::to_owned);
    switch(&window, "default", cx);
    let own_on_default = window.stores.workspace.lock().unwrap().get(key).is_some();

    assert_eq!((own_while_active, search_pinned, profile_after, own_on_default), (true, Some(json!(false)), profile_before, false));
}

#[gpui::test]
fn new_layout_checks_the_name_as_typed_and_switch_layout_describes_the_active_layout(cx: &mut TestAppContext) {
    let (window, cx) = window("commands", &[], cx);
    create(&window, "Debug", cx);
    let event = |event: Event, cx: &mut VisualTestContext| {
        window.workbench.update_in(cx, |workbench, window, cx| {
            let id = workbench.quick_inputs.find_id(|owner| matches!(owner, Owner::LayoutName(_))).unwrap();
            if let Event::ChangeValue(value) = &event {
                workbench.quick_inputs.get_mut(id).unwrap().set_value(value.clone());
            }
            workbench.layout_name_event(id, event, window, cx);
        });
        window.workbench.read_with(cx, |workbench, _| workbench.quick_inputs.find_id(|owner| matches!(owner, Owner::LayoutName(_))).and_then(|id| workbench.quick_inputs.get(id).unwrap().validation_message.clone()))
    };

    run(&window, "workbench.action.newLayout", cx);
    let messages = [event(Event::ChangeValue("  ".into()), cx), event(Event::ChangeValue("debug".into()), cx), event(Event::ChangeValue("Review".into()), cx)];
    event(Event::Accept(false), cx);
    let created = (active(&window, cx), window.workbench.read_with(cx, |workbench, _| workbench.accessibility.status.clone().map(|(message, _)| message)));
    run(&window, "workbench.action.switchLayout", cx);
    let picker = window.workbench.read_with(cx, |workbench, _| {
        let input = workbench.quick_inputs.current().unwrap();
        let items: Vec<(String, Option<String>)> = input.items().iter().filter_map(|entry| match entry {
            crate::quick_input::Entry::Item(item) => Some((item.label.clone(), item.description.clone())),
            _ => None,
        }).collect();
        (input.placeholder.clone(), items)
    });

    assert_eq!(messages, [Some("Provide a name for the layout.".to_owned()), Some("A layout with the name debug already exists.".to_owned()), None]);
    assert_eq!(created, ("Review".to_owned(), Some("Created layout Review and switched to it.".to_owned())));
    let context = window.workbench.update_in(cx, |workbench, window, _| workbench.key_context(window));
    let review = window.workbench.read_with(cx, |workbench, _| workbench.active_named_layout().id);
    assert_eq!((context["activeNamedLayout"].clone(), context["hasNamedLayouts"].clone()), (json!(review), json!(true)));
    assert_eq!(picker, (Some("Select the layout to switch to".to_owned()), vec![("Default".to_owned(), None), ("Debug".to_owned(), None), ("Review".to_owned(), Some("Active".to_owned()))]));
}

/// The view containers of port/fixtures/extensions/activity-bar-containers' vscode-containers, registered with `on`.
fn set_containers_extension(window: &Window, on: bool, cx: &mut VisualTestContext) {
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../port/fixtures/extensions/activity-bar-containers");
    let extensions: Vec<_> = on.then(|| exthost::scan::scan_extension(&fixtures.join("vscode-containers"), false).unwrap()).into_iter().collect();
    window.workbench.update(cx, |workbench, cx| workbench.set_tree_views(&extensions, cx));
}

fn side_bar(window: &Window, cx: &mut VisualTestContext) -> Option<String> {
    parts(window, cx).side_bar.view_container
}

fn show(window: &Window, id: &'static str, cx: &mut VisualTestContext) {
    window.workbench.update(cx, |workbench, cx| workbench.show_view_container(id, cx));
}

fn save(window: &Window, cx: &mut VisualTestContext) {
    assert!(window.workbench.update(cx, |workbench, _| workbench.save_named_layout()));
}

#[gpui::test]
fn a_view_container_that_goes_away_while_its_layout_is_active_stays_in_the_layout_until_another_view_container_opens_in_its_part_and_shows_when_the_layout_next_applies(cx: &mut TestAppContext) {
    let containers = "workbench.view.extension.containersView";
    let (window, cx) = window("removed-container", &[], cx);
    set_containers_extension(&window, true, cx);
    let review = create(&window, "Review", cx);
    show(&window, containers, cx);
    save(&window, cx);
    let layout_side_bar = stored(&window, &review, "sideBar").unwrap();

    set_containers_extension(&window, false, cx);
    save(&window, cx);
    let kept = (side_bar(&window, cx), stored(&window, &review, "sideBar").unwrap());

    set_containers_extension(&window, true, cx);
    assert!(switch(&window, "default", cx));
    assert!(switch(&window, &review, cx));
    let shown_again = side_bar(&window, cx);

    set_containers_extension(&window, false, cx);
    show(&window, "workbench.view.search", cx);
    save(&window, cx);

    let mut replaced = layout_side_bar.clone();
    replaced["viewContainerId"] = json!("workbench.view.search");
    assert_eq!(layout_side_bar["viewContainerId"], json!(containers));
    assert_eq!(kept, (Some("workbench.view.explorer".to_owned()), layout_side_bar));
    assert_eq!(shown_again.as_deref(), Some(containers));
    assert_eq!(stored(&window, &review, "sideBar"), Some(replaced));
}

#[gpui::test]
fn a_view_container_that_the_user_opened_and_that_goes_away_before_the_layout_is_saved_replaces_the_view_container_of_the_layout_and_keeps_what_another_window_saved(cx: &mut TestAppContext) {
    let containers = "workbench.view.extension.containersView";
    let (window, cx) = window("opened-removed-container", &[], cx);
    set_containers_extension(&window, true, cx);
    let review = create(&window, "Review", cx);
    show(&window, containers, cx);
    let mut other_window = stored(&window, &review, "sideBar").unwrap();
    other_window["size"] = json!(400);
    store_from_other_window(&window, &review, "sideBar", &other_window);

    set_containers_extension(&window, false, cx);
    save(&window, cx);

    other_window["viewContainerId"] = json!(containers);
    assert_eq!(stored(&window, &review, "sideBar"), Some(other_window));
}

fn pinned_ids(value: &Value) -> Vec<(String, bool)> {
    value.as_array().unwrap().iter().map(|item| (item["id"].as_str().unwrap().to_owned(), item["pinned"] == true)).collect()
}

#[gpui::test]
fn a_layout_keeps_the_pinned_view_containers_that_the_window_does_not_have_in_their_place_and_the_bar_adding_a_view_container_that_is_registered_is_not_a_change_of_the_layout(cx: &mut TestAppContext) {
    let containers = "workbench.view.extension.containersView";
    let (window, cx) = window("kept-pinned", &[], cx);
    set_containers_extension(&window, true, cx);
    let profile = json!([
        { "id": "workbench.view.explorer", "pinned": true, "visible": true },
        { "id": containers, "pinned": true, "visible": true },
        { "id": "workbench.view.search", "pinned": true, "visible": true },
    ]);
    window.stores.profile.lock().unwrap().set("workbench.activity.pinnedViewlets2", profile.to_string());
    let review = create(&window, "Review", cx);

    set_containers_extension(&window, false, cx);
    window.workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("show.toggleCompositePinned", vec![json!("workbench.view.search")], window, cx)));
    save(&window, cx);
    let unpinned = pinned_ids(&stored(&window, &review, "sideBarPinnedViewContainers").unwrap());

    set_containers_extension(&window, true, cx);
    save(&window, cx);
    let readded = pinned_ids(&stored(&window, &review, "sideBarPinnedViewContainers").unwrap());

    let first_three: Vec<_> = unpinned.iter().take(3).cloned().collect();
    let expected = vec![("workbench.view.explorer".to_owned(), true), (containers.to_owned(), true), ("workbench.view.search".to_owned(), false)];
    assert_eq!(first_three, expected);
    assert_eq!(readded, unpinned);
}

#[gpui::test]
fn a_bar_that_stores_a_registered_view_container_only_after_the_window_learned_of_it_does_not_change_the_layout_either(cx: &mut TestAppContext) {
    let containers = "workbench.view.extension.containersView";
    let (window, cx) = window("readded-pinned", &[], cx);
    set_containers_extension(&window, true, cx);
    let profile = json!([
        { "id": "workbench.view.explorer", "pinned": true, "visible": true },
        { "id": "workbench.view.search", "pinned": true, "visible": true },
        { "id": containers, "pinned": false, "visible": true },
    ]);
    window.stores.profile.lock().unwrap().set("workbench.activity.pinnedViewlets2", profile.to_string());
    let review = create(&window, "Review", cx);
    let created = stored(&window, &review, "sideBarPinnedViewContainers").unwrap();

    set_containers_extension(&window, false, cx);
    set_containers_extension(&window, true, cx);
    save(&window, cx);

    assert_eq!(stored(&window, &review, "sideBarPinnedViewContainers"), Some(created.clone()));
    assert!(pinned_ids(&created).contains(&(containers.to_owned(), false)));
}

#[gpui::test]
fn a_view_container_that_goes_away_does_not_save_the_pinned_view_containers_of_its_bar_over_those_that_another_window_saved_into_the_layout(cx: &mut TestAppContext) {
    let containers = "workbench.view.extension.containersView";
    let (window, cx) = window("removed-pinned", &[], cx);
    set_containers_extension(&window, true, cx);
    let profile = json!([
        { "id": "workbench.view.explorer", "pinned": true, "visible": true },
        { "id": "workbench.view.search", "pinned": true, "visible": true },
        { "id": containers, "pinned": true, "visible": true },
    ]);
    window.stores.profile.lock().unwrap().set("workbench.activity.pinnedViewlets2", profile.to_string());
    let review = create(&window, "Review", cx);
    let other_window = json!([{ "id": "workbench.view.explorer", "pinned": true }, { "id": "workbench.view.search", "pinned": false }, { "id": containers, "pinned": true }]);
    store_from_other_window(&window, &review, "sideBarPinnedViewContainers", &other_window);

    set_containers_extension(&window, false, cx);
    window.workbench.update(cx, |workbench, _| workbench.save_named_layout_on_shutdown());

    assert_eq!(stored(&window, &review, "sideBarPinnedViewContainers"), Some(other_window));
}

/// namedLayouts.contribution.test.ts `toLabel`: a menu's groups, each entry as its label, ` (checked)` when checked
/// and ` >` for a submenu.
fn menu_labels(actions: &[crate::menus::MenuAction]) -> Vec<Vec<String>> {
    let mut groups = vec![Vec::new()];
    for action in actions {
        match action {
            crate::menus::MenuAction::Separator => groups.push(Vec::new()),
            crate::menus::MenuAction::Command { title, checked, .. } => groups.last_mut().unwrap().push(format!("{title}{}", if *checked { " (checked)" } else { "" })),
            crate::menus::MenuAction::Submenu { title, .. } => groups.last_mut().unwrap().push(format!("{title} >")),
        }
    }
    groups
}

fn named_layouts_menu(window: &Window, cx: &mut VisualTestContext) -> Vec<Vec<String>> {
    window.workbench.update_in(cx, |workbench, window, _| {
        let context = workbench.key_context(window);
        menu_labels(&workbench.named_layouts_menu_actions(&context))
    })
}

fn set_user_setting(window: &Window, key: &str, value: Value, cx: &mut VisualTestContext) {
    window.workbench.update(cx, |workbench, _| workbench.settings.lock().unwrap().update_value(key, Some(&value), config::service::Target::UserLocal, None, &[]).unwrap());
}

#[gpui::test]
fn while_named_layouts_are_enabled_the_layout_control_is_a_single_button_which_names_the_active_layout_once_the_window_restored(cx: &mut TestAppContext) {
    let (window, cx) = window("control", &[], cx);
    let debug = create(&window, "Debug", cx);
    let control = |cx: &mut VisualTestContext| window.workbench.read_with(cx, |workbench, _| (workbench.named_layouts_control(), workbench.layout_control_title()));
    let restored = control(cx);
    window.workbench.update(cx, |workbench, cx| workbench.rename_named_layout(&debug, "Review", cx));
    let renamed = control(cx);
    let before_restored = window.workbench.update(cx, |workbench, _| {
        let restored = std::mem::take(&mut workbench.named_layouts.baseline);
        let title = workbench.layout_control_title();
        workbench.named_layouts.baseline = restored;
        title
    });
    set_user_setting(&window, ENABLED_SETTING, json!(false), cx);
    let disabled = control(cx).0;

    assert_eq!((before_restored.as_str(), restored), ("Layout", (true, "Layout: Debug".to_owned())));
    assert_eq!(renamed, (true, "Layout: Review".to_owned()));
    assert!(!disabled);
}

#[gpui::test]
fn the_layouts_menu_lists_the_layouts_with_the_active_one_checked_what_the_window_shows_and_the_actions_that_apply_and_switches_to_a_layout_from_its_entry(cx: &mut TestAppContext) {
    let (window, cx) = window("menu", &[], cx);
    set_user_setting(&window, "workbench.experimental.modernUI", json!(true), cx);
    let debug = create(&window, "Debug", cx);
    let state = |cx: &mut VisualTestContext| window.workbench.read_with(cx, |workbench, _| [workbench.is_part_visible(Part::SideBar), workbench.is_part_visible(Part::AuxiliaryBar), workbench.is_part_visible(Part::Panel)]);
    let shown = state(cx);
    let check = |shown: bool| if shown { " (checked)" } else { "" };
    let shows = vec![format!("Primary Side Bar{}", check(shown[0])), format!("Secondary Side Bar{}", check(shown[1])), format!("Panel{}", check(shown[2])), "Layout Density >".to_owned()];
    let debug_active = named_layouts_menu(&window, cx);
    run(&window, "workbench.action.switchToLayout.default", cx);
    let default_active = named_layouts_menu(&window, cx);
    let shown_in_default = state(cx);
    window.workbench.update_in(cx, |workbench, window, cx| workbench.delete_named_layout(&debug, window, cx));
    let without_named_layouts = named_layouts_menu(&window, cx);
    let switch_to_deleted = window.workbench.read_with(cx, |workbench, _| workbench.commands.get(&format!("workbench.action.switchToLayout.{debug}")).is_some());
    set_user_setting(&window, "workbench.experimental.modernUI", json!(false), cx);
    let without_modern_ui = named_layouts_menu(&window, cx).remove(1);

    let manage = vec!["New Layout...".to_owned(), "Rename Layout...".to_owned(), "Customize Layout...".to_owned(), "Delete Layout...".to_owned()];
    assert_eq!(debug_active, vec![vec!["Default".to_owned(), "Debug (checked)".to_owned()], shows.clone(), manage.clone()]);
    assert_eq!(shown_in_default, shown, "the layouts look the same, so the checks of the menu do");
    assert_eq!(default_active, vec![vec!["Default (checked)".to_owned(), "Debug".to_owned()], shows.clone(), manage]);
    assert_eq!(without_named_layouts, vec![vec!["Default (checked)".to_owned()], shows.clone(), vec!["New Layout...".to_owned(), "Customize Layout...".to_owned()]]);
    assert!(!switch_to_deleted, "a deleted layout has no command");
    assert_eq!(without_modern_ui, shows[..3].to_vec());
}

#[gpui::test]
fn the_layouts_menu_shows_the_names_of_the_layouts_as_they_are_also_with_an_ampersand(cx: &mut TestAppContext) {
    let (window, cx) = window("ampersand", &[], cx);
    create(&window, "R&D", cx);
    create(&window, "RD", cx);
    let layouts = named_layouts_menu(&window, cx).remove(0);
    let shown: Vec<String> = layouts.iter().map(|label| crate::menus::mnemonic_menu_label(label)).collect();

    assert_eq!(shown, ["Default", "R&D", "RD (checked)"]);
}

#[gpui::test]
fn a_layout_name_cant_be_empty_contain_icon_syntax_or_be_the_name_of_another_layout(cx: &mut TestAppContext) {
    let (window, cx) = window("names", &[], cx);
    let debug = create(&window, "Debug", cx);
    let validate = |value: &str, renamed: bool, cx: &mut VisualTestContext| {
        window.workbench.read_with(cx, |workbench, _| {
            let renamed = renamed.then(|| workbench.named_layouts().into_iter().find(|layout| layout.id == debug).unwrap());
            workbench.layout_name_error(value, renamed.as_ref()).unwrap_or_else(|| "valid".to_owned())
        })
    };
    let icon = "A layout name can't contain icon syntax such as \\$(gear).";

    assert_eq!(validate("  ", false, cx), "Provide a name for the layout.");
    assert_eq!(validate("$(gear) Setup", false, cx), icon);
    assert_eq!(validate(" $(gear) ", false, cx), icon);
    assert_eq!(validate("\\$(gear) Setup", false, cx), "valid");
    assert_eq!(validate("$ (gear) and $5", false, cx), "valid");
    assert_eq!(validate("debug", false, cx), "A layout with the name debug already exists.");
    assert_eq!(validate(" Debug ", true, cx), "valid");
    assert_eq!(validate("R&D", false, cx), "valid");
}

/// modernUI.contribution.test.ts: while named layouts are enabled the layout control offers Layout Density, so the
/// Manage menu does only while the title bar does not show the layout control.
#[gpui::test]
fn the_manage_menu_offers_layout_density_while_the_layout_control_does_not(cx: &mut TestAppContext) {
    let (window, cx) = window("density", &[], cx);
    set_user_setting(&window, "workbench.experimental.modernUI", json!(true), cx);
    let manage_has_density = |cx: &mut VisualTestContext| {
        window.workbench.update_in(cx, |workbench, window, _| {
            let context = workbench.key_context(window);
            let title_bar = context["titleBarVisible"] == true;
            let labels = menu_labels(&crate::menus::menu_actions(&workbench.menus, crate::menus::MenuId::GlobalActivity, &context));
            (title_bar, labels.concat().contains(&"Layout Density >".to_owned()))
        })
    };
    let enabled = manage_has_density(cx);
    set_user_setting(&window, "workbench.layoutControl.enabled", json!(false), cx);
    let without_control = manage_has_density(cx).1;
    set_user_setting(&window, "workbench.layoutControl.enabled", json!(true), cx);
    set_user_setting(&window, ENABLED_SETTING, json!(false), cx);
    let disabled = manage_has_density(cx).1;

    assert_eq!(enabled, (true, false));
    assert!(without_control);
    assert!(disabled);
}
