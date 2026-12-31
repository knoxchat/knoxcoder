use config::model::ConfigurationModel;
use config::registry::Registry;
use config::service::Target;
use serde_json::{Value, json};

use super::{ProfileFile, unsupported_settings_markers};

fn registry() -> Registry {
    let package = json!({
        "contributes": {
            "configuration": {
                "properties": {
                    "test.application": { "type": "string", "scope": "application" },
                    "test.machine": { "type": "string", "scope": "machine" },
                    "test.window": { "type": "string", "scope": "window" },
                    "test.restricted": { "type": "string", "scope": "resource", "restricted": true },
                    "test.resource": { "type": "string", "scope": "resource" },
                    "test.overridable": { "type": "string", "scope": "language-overridable" },
                    "test.preview": { "type": "string", "scope": "resource", "tags": ["preview"] },
                    "test.experimental": { "type": "string", "scope": "resource", "tags": ["experimental"] },
                    "test.policy": { "type": "string", "scope": "application", "policy": { "name": "TestPolicy", "minimumVersion": "1.0" } }
                }
            }
        }
    });
    Registry::with_extensions(&[("test.ext", &package)])
}

fn summary(markers: &[Value]) -> Vec<(u64, u64, u64, u64, String, bool)> {
    markers
        .iter()
        .map(|marker| {
            let number = |key: &str| marker[key].as_u64().unwrap();
            let unnecessary = marker["tags"] == json!([1]);
            (number("startLineNumber"), number("startColumn"), number("endLineNumber"), number("endColumn"), marker["message"].as_str().unwrap().to_string(), unnecessary)
        })
        .collect()
}

#[test]
fn unknown_settings_get_a_faded_hint_over_the_key_and_value() {
    let text = "{\n\t\"editor.fontSize\": 14,\n\t\"nope.unknown\": { \"a\": 1 },\n\t\"\u{e9}\": true\n}";
    let markers = unsupported_settings_markers(text, Target::UserLocal, false, true, &registry(), &ConfigurationModel::default(), &ProfileFile::Shared);
    assert_eq!(
        summary(&markers),
        vec![
            (3, 2, 3, 28, "Unknown Configuration Setting".into(), true),
            (4, 2, 4, 11, "Unknown Configuration Setting".into(), true),
        ]
    );
    assert_eq!(markers[0]["severity"], 1, "MarkerSeverity.Hint");
}

#[test]
fn language_overrides_check_each_setting_inside() {
    let text = "{\n\t\"[plaintext]\": {\n\t\t\"test.overridable\": \"a\",\n\t\t\"test.window\": \"b\",\n\t\t\"nope\": 1\n\t}\n}";
    let markers = unsupported_settings_markers(text, Target::UserLocal, false, true, &registry(), &ConfigurationModel::default(), &ProfileFile::Shared);
    assert_eq!(
        summary(&markers),
        vec![
            (4, 3, 4, 21, "This setting cannot be applied because it is not registered as language override setting.".into(), true),
            (5, 3, 5, 12, "Unknown Configuration Setting".into(), true),
        ]
    );
}

#[test]
fn scopes_that_cannot_apply_in_the_target_are_marked() {
    let text = "{\"test.application\": \"\", \"test.machine\": \"\", \"test.window\": \"\", \"test.resource\": \"\"}";
    let messages = |target| summary(&unsupported_settings_markers(text, target, false, true, &registry(), &ConfigurationModel::default(), &ProfileFile::Shared)).into_iter().map(|marker| marker.4).collect::<Vec<_>>();
    assert_eq!(messages(Target::UserLocal), Vec::<String>::new());
    let application = "This setting has an application scope and can only be set in the settings file from the Default profile.";
    let machine = "This setting can only be applied in user settings in local window or in remote settings in remote window.";
    let window = "This setting cannot be applied in this workspace. It will be applied when you open the containing workspace folder directly.";
    assert_eq!(messages(Target::Workspace), vec![application, machine]);
    assert_eq!(messages(Target::WorkspaceFolder), vec![application, machine, window]);
}

#[test]
fn the_workspace_file_checks_its_settings_key_only() {
    let text = "{\"folders\": [], \"nope\": 1, \"settings\": {\"nope.too\": 1, \"mcp\": {}}}";
    let markers = summary(&unsupported_settings_markers(text, Target::Workspace, true, true, &registry(), &ConfigurationModel::default(), &ProfileFile::Shared));
    assert_eq!(markers, vec![(1, 41, 1, 54, "Unknown Configuration Setting".into(), true)]);
}

#[test]
fn a_key_without_a_value_is_not_a_setting() {
    let markers = unsupported_settings_markers("{\n\t\"nope\"\n}", Target::UserLocal, false, true, &registry(), &ConfigurationModel::default(), &ProfileFile::Shared);
    assert!(markers.is_empty());
}

#[test]
fn a_setting_set_by_policy_gets_only_the_policy_hint() {
    let text = "{\n\t\"test.policy\": \"a\"\n}";
    let policy = config::model::parse_content(r#"{ "test.policy": "b" }"#, None, &config::model::ParseFilter::default()).model;
    let markers = summary(&unsupported_settings_markers(text, Target::Workspace, false, true, &registry(), &policy, &ProfileFile::Shared));
    assert_eq!(markers, vec![(2, 2, 2, 20, "This setting cannot be applied because it is configured in the system policy.".into(), true)]);
    let without_policy = summary(&unsupported_settings_markers(text, Target::Workspace, false, true, &registry(), &ConfigurationModel::default(), &ProfileFile::Shared));
    assert_eq!(without_policy[0].4, "This setting has an application scope and can only be set in the settings file from the Default profile.");
}

#[test]
fn profile_settings_files_mark_what_the_other_profile_file_applies() {
    let text = "{\"test.application\": \"\", \"test.window\": \"\", \"test.resource\": \"\"}";
    let all_profiles = vec!["test.resource".to_owned()];
    let messages = |profile_file| summary(&unsupported_settings_markers(text, Target::UserLocal, false, true, &registry(), &ConfigurationModel::default(), &profile_file)).into_iter().map(|marker| marker.4).collect::<Vec<_>>();
    let application = "This setting has an application scope and can only be set in the settings file from the Default profile.";
    let applied = "This setting cannot be applied because it is configured to be applied in all profiles using setting workbench.settings.applyToAllProfiles. Value from the default profile will be used instead.";
    assert_eq!(messages(ProfileFile::Profile { all_profiles: all_profiles.clone() }), vec![application, applied]);
    let inactive = "This setting cannot be applied while a non-default profile is active. It will be applied when the default profile is active.";
    assert_eq!(messages(ProfileFile::DefaultWhileOtherActive { all_profiles }), vec![inactive]);
    assert!(messages(ProfileFile::Shared).is_empty());
}

#[test]
fn restricted_settings_in_an_untrusted_workspace_get_a_warning() {
    let text = "{\"test.restricted\": \"\", \"test.resource\": \"\"}";
    let markers = |target, trusted| summary(&unsupported_settings_markers(text, target, false, trusted, &registry(), &ConfigurationModel::default(), &ProfileFile::Shared));
    let untrusted = (1, 2, 1, 23, "This setting can only be applied in a trusted workspace.".to_owned(), false);
    assert_eq!(markers(Target::Workspace, false), vec![untrusted.clone()]);
    assert_eq!(markers(Target::WorkspaceFolder, false), vec![untrusted]);
    assert!(markers(Target::Workspace, true).is_empty());
    assert!(markers(Target::UserLocal, false).is_empty());
}

/// `provideCodeActions`: Manage Workspace Trust for the untrusted marker the range touches, nothing elsewhere.
#[gpui::test]
fn an_untrusted_setting_offers_to_manage_workspace_trust(cx: &mut gpui::TestAppContext) {
    let app_root = std::path::Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = crate::theme::load_theme(&[exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-untrusted-setting-{}", std::process::id()));
    std::fs::create_dir_all(dir.join(".vscode")).unwrap();
    std::fs::write(dir.join(".vscode/settings.json"), "{\n\t\"test.restricted\": \"\"\n}").unwrap();
    let workspace = config::workspace::Workspace::folder(dir.clone());
    let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(registry(), dir.join("User"), Some(workspace.clone()))));
    let (workbench, cx) = cx.add_window_view(|window, cx| {
        let mut workbench = super::Workbench::new(theme, app_root, Some(workspace), crate::languages::Languages::new(&[]), settings, crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx);
        let mut storage = storage::Storage::in_memory();
        let startup = crate::workspace_trust::Startup { enabled: true, workspace: None, empty_window_trusted: false, workspace_storage: &mut storage, user_data: std::path::Path::new("") };
        workbench.workspace_trust = crate::workspace_trust::WorkspaceTrust::new(std::sync::Arc::new(std::sync::Mutex::new(storage::Storage::in_memory())), startup);
        workbench.open_file(dir.join(".vscode/settings.json"), true, window, cx);
        workbench.render_unsupported_settings_markers(cx);
        workbench
    });
    let actions = |line: u64| {
        workbench.read_with(cx, |workbench, _| {
            let range = json!({ "startLineNumber": line, "startColumn": 5, "endLineNumber": line, "endColumn": 5 });
            workbench.unsupported_settings_code_actions(workbench.editors.active().unwrap(), &range).unwrap().1["actions"].clone()
        })
    };
    let on_setting = actions(2);
    assert_eq!((on_setting[0]["title"].as_str(), on_setting[0]["command"]["id"].as_str()), (Some("Manage Workspace Trust"), Some("workbench.trust.manage")));
    assert_eq!(on_setting[0]["diagnostics"][0]["startLineNumber"], 2);
    assert_eq!(actions(3), json!([]));
}

#[test]
fn an_ignored_extension_store_gets_a_warning_on_its_entry() {
    let text = "{\n\t\"extensions.stores\": [\n\t\t{ \"id\": \"a\", \"type\": \"vscode\", \"url\": \"https://a.example\" },\n\t\t{ \"id\": \"a\", \"type\": \"vscode\", \"url\": \"https://b.example\" },\n\t\t{ \"id\": \"b\", \"type\": \"vscode\", \"url\": \"https://c.example\", \"mirrors\": [] }\n\t]\n}";
    let markers = unsupported_settings_markers(text, Target::UserLocal, false, true, &Registry::core(), &ConfigurationModel::default(), &ProfileFile::Shared);
    assert_eq!(summary(&markers), vec![(4, 3, 4, 62, "The store 'a' is listed more than once; only the first entry is used.".into(), false)], "an unknown field is no warning");
    assert_eq!(markers[0]["severity"], 4, "MarkerSeverity.Warning");
}

#[test]
fn layout_settings_mark_other_keys_and_language_blocks_once() {
    let text = r#"{"workbench.statusBar.visible":false,"editor.fontSize":17,"[rust]":{"editor.tabSize":2}}"#;
    let markers = summary(&unsupported_settings_markers(text, Target::Layout, false, true, &registry(), &ConfigurationModel::default(), &ProfileFile::Shared));
    assert_eq!(markers.iter().map(|marker| marker.4.as_str()).collect::<Vec<_>>(), [
        "This setting cannot be applied because a layout cannot define it.",
        "This setting cannot be applied because a layout cannot define language specific values.",
    ]);
}
