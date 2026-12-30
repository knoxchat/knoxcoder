//! The layout settings cases (1.151.0, #352790) of configurationModels.test.ts, configurationService.test.ts,
//! configurationEditing.test.ts and configurationExtensionPoint.test.ts. Left out: the memory layer cases (the port
//! has no memory layer), the write that waits while another layout becomes active (the port writes at once; a write
//! naming another layout is the case that stays), and the Open Settings error action (tested in settings_editor_view).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::layout::{LayoutSettings, LayoutSettingsStore, layout_settings_resource};
use super::{Settings, Target};
use crate::configuration::{Configuration, Overrides};
use crate::model::{ConfigurationModel, parse_content, ParseFilter};
use crate::registry::{CollectorMessage, Registry};
use crate::workspace::Workspace;

const LAYOUT_SETTING: &str = "configurationLayoutTest.layoutSetting";
const OTHER_SETTING: &str = "configurationLayoutTest.otherSetting";

#[derive(Default)]
struct Store(Mutex<HashMap<String, String>>);

impl LayoutSettingsStore for Store {
    fn get_settings(&self, layout_id: &str) -> Option<String> {
        self.0.lock().unwrap().get(layout_id).cloned()
    }

    fn set_settings(&self, layout_id: &str, content: &str) -> Result<(), String> {
        let mut layouts = self.0.lock().unwrap();
        let settings = layouts.get_mut(layout_id).ok_or_else(|| "The layout does not exist.".to_owned())?;
        *settings = content.to_owned();
        Ok(())
    }
}

struct Fixture {
    root: PathBuf,
    settings: Settings,
    store: Arc<Store>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn fixture(name: &str) -> Fixture {
    let root = std::env::temp_dir().join(format!("config-layout-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("folder")).unwrap();
    let mut registry = Registry::core();
    let properties = json!({
        LAYOUT_SETTING: { "type": "string", "default": "isSet", "layoutOverridable": true },
        OTHER_SETTING: { "type": "string", "default": "isSet" },
    });
    // A core node: only core settings keep `layoutOverridable`.
    registry.register_core_properties(&properties);
    registry.finish();
    let mut settings = Settings::load(registry, root.join("User"), Some(Workspace::folder(root.join("folder"))));
    let store = Arc::new(Store::default());
    settings.set_layout_settings_store(store.clone());
    Fixture { root, settings, store }
}

impl Fixture {
    fn add_layout(&self, id: &str, content: &str) {
        self.store.0.lock().unwrap().insert(id.to_owned(), content.to_owned());
    }

    fn activate(&mut self, id: Option<&str>) {
        let layout = id.map(|id| LayoutSettings { id: id.to_owned(), name: id.to_owned() });
        self.settings.set_layout_settings(layout);
    }

    fn value(&self, key: &str) -> Value {
        self.settings.get_value(Some(key), &Overrides::default()).unwrap_or(Value::Null)
    }

    fn stored(&self, id: &str) -> Value {
        let content = self.store.get_settings(id).unwrap();
        crate::json::parse(&content, &mut Vec::new(), crate::json::ParseOptions::default()).unwrap()
    }
}

fn model(value: Value) -> ConfigurationModel {
    parse_content(&value.to_string(), None, &ParseFilter::default()).model
}

#[test]
fn the_layout_configuration_takes_precedence_over_user_and_workspace_configuration_and_survives_to_data() {
    let mut configuration = Configuration { defaults: model(json!({ "a": 1, "b": 1 })), local_user: model(json!({ "a": 2, "b": 2 })), ..Configuration::default() };
    configuration.compare_and_update_workspace(model(json!({ "a": 3 })));
    let change = configuration.compare_and_update_layout(model(json!({ "a": 4 })));
    let value = |key: &str| configuration.get_value(Some(key), &Overrides::default());
    assert_eq!(change.keys, ["a"]);
    assert_eq!((value("a"), value("b")), (Some(json!(4)), Some(json!(2))));
    assert_eq!(configuration.inspect("a", &Overrides::default()).layout.value, Some(json!(4)));
    assert_eq!(configuration.to_data()["layout"]["contents"], json!({ "a": 4 }));
}

#[test]
fn the_layout_configuration_takes_precedence_over_folder_configuration() {
    let folder = PathBuf::from("/folder1");
    let mut configuration = Configuration { defaults: model(json!({ "a": 1 })), folders: vec![(folder.clone(), ConfigurationModel::default())], has_workspace: true, ..Configuration::default() };
    // In a single folder workspace, the folder settings are also the workspace settings.
    configuration.compare_and_update_folder(&folder, model(json!({ "a": 2 })), true);
    configuration.compare_and_update_layout(model(json!({ "a": 3 })));
    let resource = folder.join("file.txt");
    let for_resource = Overrides { resource: Some(&resource), override_identifier: None };
    assert_eq!(configuration.get_value(Some("a"), &Overrides::default()), Some(json!(3)));
    assert_eq!(configuration.get_value(Some("a"), &for_resource), Some(json!(3)));
    assert_eq!(configuration.inspect("a", &for_resource).value, Some(json!(3)));
}

#[test]
fn the_settings_of_the_active_named_layout_take_precedence_over_user_and_workspace_settings_and_settings_a_layout_cannot_define_are_ignored() {
    let mut fixture = fixture("precedence");
    fixture.settings.update_value(LAYOUT_SETTING, Some(&json!("userValue")), Target::User, None, &[]).unwrap();
    fixture.settings.update_value(LAYOUT_SETTING, Some(&json!("workspaceValue")), Target::Workspace, None, &[]).unwrap();
    fixture.add_layout("debug", &json!({ LAYOUT_SETTING: "layoutValue", OTHER_SETTING: "layoutValue" }).to_string());
    let change = fixture.settings.set_layout_settings(Some(LayoutSettings { id: "debug".into(), name: "Debug".into() }));
    assert_eq!(change.keys, [LAYOUT_SETTING]);
    assert_eq!(fixture.settings.layout_configuration(), json!({ LAYOUT_SETTING: "layoutValue" }).as_object().unwrap().clone());
    assert_eq!((fixture.value(LAYOUT_SETTING), fixture.value(OTHER_SETTING)), (json!("layoutValue"), json!("isSet")));
    assert_eq!(fixture.settings.layout_settings().map(LayoutSettings::resource), Some("vscode-layout-settings:/debug/settings.json".to_owned()));
    assert_eq!(layout_settings_resource("debug"), "vscode-layout-settings:/debug/settings.json");
}

#[test]
fn changes_without_a_scope_of_a_setting_a_layout_can_define_are_written_to_the_active_layout_and_a_value_equal_to_the_value_without_the_layout_removes_it() {
    let mut fixture = fixture("derived");
    fixture.settings.update_value(LAYOUT_SETTING, Some(&json!("userValue")), Target::User, None, &[]).unwrap();
    fixture.add_layout("debug", "{}");
    fixture.activate(Some("debug"));

    fixture.settings.update_value_derived(LAYOUT_SETTING, Some(&json!("layoutValue"))).unwrap();
    assert_eq!((fixture.stored("debug"), fixture.value(LAYOUT_SETTING)), (json!({ LAYOUT_SETTING: "layoutValue" }), json!("layoutValue")));
    fixture.settings.update_value_derived(LAYOUT_SETTING, None).unwrap();
    assert_eq!(Value::Object(fixture.settings.layout_configuration()), json!({ LAYOUT_SETTING: "isSet" }));
    fixture.settings.update_value_derived(LAYOUT_SETTING, Some(&json!("userValue"))).unwrap();
    assert_eq!(Value::Object(fixture.settings.layout_configuration()), json!({}));
    assert_eq!(fixture.settings.configuration.inspect(LAYOUT_SETTING, &Overrides::default()).user_local.value, Some(json!("userValue")));
    // A setting a layout cannot define still goes to the user settings.
    fixture.settings.update_value_derived(OTHER_SETTING, Some(&json!("userValue"))).unwrap();
    assert_eq!(fixture.settings.configuration.inspect(OTHER_SETTING, &Overrides::default()).user_local.value, Some(json!("userValue")));
}

#[test]
fn layout_settings_cannot_be_changed_while_no_named_layout_is_active() {
    let mut fixture = fixture("none-active");
    let error = fixture.settings.update_value(LAYOUT_SETTING, Some(&json!("layoutValue")), Target::Layout, None, &[]).unwrap_err();
    assert_eq!(error, format!("Unable to write {LAYOUT_SETTING} to Layout Settings because no named layout is active."));
    assert!(fixture.settings.layout_configuration().is_empty());
}

#[test]
fn a_change_of_the_settings_of_a_layout_is_not_written_to_another_layout_that_became_active() {
    let mut fixture = fixture("other-active");
    fixture.add_layout("debug", "{}");
    fixture.add_layout("focus", "{}");
    fixture.activate(Some("focus"));
    let error = fixture.settings.update_layout_value(LAYOUT_SETTING, Some(&json!("value")), Some("debug"), &[]).unwrap_err();
    assert_eq!(error, format!("Unable to write {LAYOUT_SETTING} to Layout Settings because the layout it was changed in is no longer active."));
    assert_eq!((fixture.stored("debug"), fixture.stored("focus")), (json!({}), json!({})));
}

#[test]
fn a_layout_cannot_define_language_values_nor_settings_it_cannot_override_and_an_invalid_file_is_not_written() {
    let mut fixture = fixture("invalid");
    fixture.add_layout("debug", "{}");
    fixture.activate(Some("debug"));
    let write = |settings: &mut Settings, key: &str, languages: &[String]| settings.update_value(key, Some(&json!("value")), Target::Layout, None, languages).unwrap_err();
    assert_eq!(write(&mut fixture.settings, OTHER_SETTING, &[]), format!("Unable to write {OTHER_SETTING} to Layout Settings because a layout cannot define it."));
    assert_eq!(write(&mut fixture.settings, LAYOUT_SETTING, &["json".to_owned()]), "Unable to write to Layout Settings because a layout cannot define language specific values.");
    // Removing a setting a layout cannot define cleans it up.
    fixture.add_layout("debug", &json!({ OTHER_SETTING: "value" }).to_string());
    fixture.settings.update_value(OTHER_SETTING, None, Target::Layout, None, &[]).unwrap();
    assert_eq!(fixture.stored("debug"), json!({}));
    fixture.add_layout("debug", ",,,,,,,,,,,,,,");
    assert_eq!(write(&mut fixture.settings, LAYOUT_SETTING, &[]), "Unable to write into layout settings. Please open the layout settings to correct errors/warnings in it and try again.");
}

#[test]
fn another_layout_or_none_replaces_the_settings_and_a_registry_change_reads_them_again() {
    let mut fixture = fixture("switch");
    fixture.add_layout("debug", &json!({ LAYOUT_SETTING: "debugValue" }).to_string());
    fixture.add_layout("focus", &json!({ LAYOUT_SETTING: "focusValue" }).to_string());
    fixture.activate(Some("debug"));
    assert_eq!(fixture.value(LAYOUT_SETTING), json!("debugValue"));
    fixture.activate(Some("focus"));
    assert_eq!(fixture.value(LAYOUT_SETTING), json!("focusValue"));
    // Another window changed the stored settings.
    fixture.add_layout("focus", &json!({ LAYOUT_SETTING: "changed" }).to_string());
    assert_eq!(fixture.settings.reload_layout_settings().keys, [LAYOUT_SETTING]);
    assert_eq!(fixture.value(LAYOUT_SETTING), json!("changed"));
    fixture.activate(None);
    assert_eq!(fixture.value(LAYOUT_SETTING), json!("isSet"));
    assert!(fixture.settings.layout_settings().is_none());
}

#[test]
fn an_extension_cannot_let_named_layouts_define_its_settings() {
    let mut registry = Registry::core();
    let description = json!({ "contributes": { "configuration": { "properties": { "layoutOverridableTest.setting": { "type": "boolean", "default": true, "layoutOverridable": true } } } } });
    registry.register_configuration("test.layoutOverridable", &description);
    registry.finish();
    assert!(registry.property("layoutOverridableTest.setting").is_some());
    assert!(registry.property("layoutOverridableTest.setting").unwrap().schema.get("layoutOverridable").is_none());
    assert!(!registry.is_layout_overridable("layoutOverridableTest.setting"));
    let errors: Vec<&String> = registry.messages.iter().filter_map(|(_, message)| match message {
        CollectorMessage::Error(message) => Some(message),
        _ => None,
    }).collect();
    assert_eq!(errors, ["Extension 'test.layoutOverridable' CANNOT use the 'layoutOverridable' property on configuration 'layoutOverridableTest.setting'."]);
}

#[test]
fn layout_file_changes_follow_watches_and_keep_the_same_time_until_content_changes() {
    let mut fixture = fixture("file-events");
    let path = "/debug/settings.json";
    fixture.settings.watch_layout_file(path);
    assert!(fixture.settings.layout_file_changes().is_empty());
    fixture.add_layout("debug", "{}");
    assert_eq!(fixture.settings.layout_file_changes(), [("created", path.into())]);
    let first = fixture.settings.layout_file(path).unwrap().mtime;
    assert!(first > 0);
    fixture.settings.write_layout_file(path, "{}").unwrap();
    assert!(fixture.settings.layout_file_changes().is_empty());
    assert_eq!(fixture.settings.layout_file(path).unwrap().mtime, first);
    fixture.settings.write_layout_file(path, "{ }").unwrap();
    assert!(fixture.settings.layout_file(path).unwrap().mtime > first);
    assert_eq!(fixture.settings.layout_file_changes(), [("changed", path.into())]);
    fixture.store.0.lock().unwrap().remove("debug");
    assert_eq!(fixture.settings.layout_file_changes(), [("deleted", path.into())]);
    assert!(fixture.settings.layout_file_changes().is_empty());
    for invalid in ["/settings.json", "/../settings.json", "/a/b/settings.json", "/a\\b/settings.json"] {
        assert!(super::layout::layout_id(invalid).is_none());
    }
}
