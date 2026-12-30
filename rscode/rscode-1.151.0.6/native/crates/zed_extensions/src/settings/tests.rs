use serde_json::json;

use super::{BinarySettings, initialization_options, language_settings, lsp_settings, workspace_configuration};
use crate::test_support::TestHost;

fn host(settings: serde_json::Value) -> TestHost {
    TestHost { settings: settings.as_object().unwrap().iter().map(|(key, value)| (key.clone(), value.clone())).collect(), ..TestHost::default() }
}

#[test]
fn language_settings_are_the_editor_settings_of_the_language() {
    let host = host(json!({ "[toml]editor.insertSpaces": false, "[toml]editor.tabSize": 2, "editor.wordWrapColumn": 100 }));
    assert_eq!(language_settings(&host, Some("toml"), None), json!({ "hard_tabs": true, "preferred_line_length": 100, "tab_size": 2 }));
    assert_eq!(language_settings(&host, None, None), json!({ "hard_tabs": false, "preferred_line_length": 100, "tab_size": 4 }));
}

#[test]
fn lsp_settings_leave_defaults_out() {
    let defaults = host(json!({ "taplo.binary.arguments": [], "taplo.binary.env": {}, "taplo.binary.path": "", "taplo.initializationOptions": {}, "taplo.settings": {} }));
    assert_eq!(lsp_settings(&defaults, "taplo", None), json!({ "binary": null, "initialization_options": null, "settings": null }));
    let set = host(json!({ "taplo.binary.arguments": ["lsp", "stdio"], "taplo.binary.env": { "RUST_LOG": "debug" }, "taplo.settings": { "formatter": { "alignEntries": true } } }));
    assert_eq!(
        lsp_settings(&set, "taplo", None),
        json!({ "binary": { "arguments": ["lsp", "stdio"], "env": { "RUST_LOG": "debug" }, "path": null }, "initialization_options": null, "settings": { "formatter": { "alignEntries": true } } })
    );
    assert_eq!(BinarySettings::read(&host(json!({ "taplo.binary.path": "/bin/taplo" })), "taplo", None), BinarySettings { path: Some("/bin/taplo".into()), ..BinarySettings::default() });
}

#[test]
fn initialization_options_take_additions_then_the_user_s_options_over_them() {
    let own = json!({ "list": [1], "nested": { "extension": true, "user": false } });
    let additional = vec![json!({ "list": [2, 1], "nested": { "added": true } })];
    let user = json!({ "list": [9], "nested": { "user": true } });
    assert_eq!(initialization_options(Some(own.clone()), additional.clone(), json!(null)), Some(json!({ "list": [1, 2], "nested": { "added": true, "extension": true, "user": false } })));
    assert_eq!(initialization_options(Some(own), additional, user.clone()), Some(json!({ "list": [9], "nested": { "added": true, "extension": true, "user": true } })));
    assert_eq!(initialization_options(None, Vec::new(), json!(null)), None);
    assert_eq!(initialization_options(None, vec![json!({ "a": 1 })], user), Some(json!({ "a": 1, "list": [9], "nested": { "user": true } })));
}

#[test]
fn workspace_configuration_is_the_extension_s_with_the_additions() {
    assert_eq!(workspace_configuration(None, Vec::new()), json!({}));
    assert_eq!(workspace_configuration(Some(json!({ "a": { "b": [1] } })), vec![json!({ "a": { "b": [2], "c": 3 } })]), json!({ "a": { "b": [1, 2], "c": 3 } }));
}
