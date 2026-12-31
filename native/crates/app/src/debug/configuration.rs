//! Debuggers contributed by extensions (debugger.ts `Debugger` and its `merge`), the launch configurations of
//! launch.json (debugConfigurationManager.ts `Launch`), and the `${command:...}` and `${input:...}` references
//! configurationResolver.ts resolves interactively (workbench/configuration_resolver.rs).

use serde_json::Value;

use exthost::scan::ScannedExtension;

pub use config::debuggers::Debugger;

/// `config::debuggers::debuggers` over the scanned extensions; an untyped contribution is an error message of its
/// extension (debugAdapterManager.ts `debuggersExtPoint.setHandler`).
pub fn debuggers(extensions: &[ScannedExtension]) -> Vec<Debugger> {
    for extension in extensions {
        if extension.description["contributes"]["debuggers"].as_array().into_iter().flatten().any(|debugger| !debugger["type"].as_str().is_some_and(|kind| !kind.is_empty())) {
            crate::perf::extension_point_message(&extension.id, crate::notifications::Severity::Error, crate::nls::localize_key(Some("vs/workbench/contrib/debug/browser/debugAdapterManager#debugNoType"), "Debugger 'type' can not be omitted and must be of type 'string'.").into_owned());
        }
    }
    let described: Vec<(&str, &Value)> = extensions.iter().map(|extension| (extension.id.as_str(), &*extension.description)).collect();
    config::debuggers::debuggers(&described)
}

/// A launch.json of a folder: its `configurations` and `compounds`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Launch {
    pub configurations: Vec<Value>,
    pub compounds: Vec<Value>,
    pub inputs: Vec<Value>,
}

impl Launch {
    /// debugConfigurationManager.ts `getConfigurationNames(true)` counts hidden configurations,
    /// but ignores compounds. The debug context only needs to know whether the first name exists.
    pub fn has_configuration(workspace: &config::workspace::Workspace, configuration: &config::configuration::Configuration) -> bool {
        workspace.folders.iter().filter_map(|folder| folder.local_path()).any(|folder| {
            configuration
                .folder_or_workspace_value("launch", folder)
                .and_then(|launch| launch["configurations"].as_array())
                .is_some_and(|configs| configs.iter().any(|config| config["name"].is_string()))
        })
    }

    /// The `launch` section as `Launch.getConfig` reads it; anything malformed counts as missing.
    pub fn from_section(section: Option<&Value>) -> Launch {
        let list = |key: &str| section.and_then(|section| section[key].as_array()).cloned().unwrap_or_default();
        let named = |value: &Value| value["name"].is_string();
        Launch { configurations: list("configurations").into_iter().filter(named).collect(), compounds: list("compounds").into_iter().filter(named).collect(), inputs: list("inputs") }
    }

    /// `getConfiguration(name)`: the first configuration with that name, with platform-specific overrides merged
    /// (`debugUtils.ts` `getEffectiveConfigForPlatform`).
    pub fn configuration(&self, name: &str) -> Option<Value> {
        self.configurations.iter().find(|configuration| configuration["name"] == name).map(|configuration| effective_config_for_platform(configuration, current_platform_key()))
    }

    pub fn compound(&self, name: &str) -> Option<&Value> {
        self.compounds.iter().find(|compound| compound["name"] == name)
    }

    /// `getConfigurationNames`: configurations not `presentation.hidden`, sorted as debugUtils.ts `getVisibleAndSorted`,
    /// then the compounds.
    pub fn configuration_names(&self) -> Vec<String> {
        let platform = current_platform_key();
        let mut visible: Vec<(String, Value)> = self
            .configurations
            .iter()
            .map(|config| effective_config_for_platform(config, platform))
            .chain(self.compounds.iter().cloned())
            .filter(|config| config["presentation"]["hidden"] != true)
            .filter_map(|config| Some((config["name"].as_str()?.to_owned(), config["presentation"].clone())))
            .collect();
        visible.sort_by(|(_, first), (_, second)| compare_presentation(first, second));
        visible.into_iter().map(|(name, _)| name).collect()
    }
}

/// The platform key in `launch.json` (`debugUtils.ts` `getPlatformSpecificConfig`).
pub fn current_platform_key() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "windows"
    }
    #[cfg(target_os = "macos")]
    {
        "osx"
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        "linux"
    }
}

/// debugUtils.ts `getEffectiveConfigForPlatform`: overlays the platform-specific block (`linux`, `osx`, `windows`)
/// onto the base configuration and shallow-merges `presentation` when the platform block sets one.
pub fn effective_config_for_platform(config: &Value, platform_key: &str) -> Value {
    let Some(platform) = config.get(platform_key).and_then(Value::as_object) else {
        return config.clone();
    };
    let mut merged = config.as_object().cloned().unwrap_or_default();
    let base_presentation = merged.get("presentation").and_then(Value::as_object).cloned();
    for (key, value) in platform {
        merged.insert(key.clone(), value.clone());
    }
    if let Some(platform_presentation) = platform.get("presentation").and_then(Value::as_object) {
        let mut presentation = base_presentation.unwrap_or_default();
        for (key, value) in platform_presentation {
            presentation.insert(key.clone(), value.clone());
        }
        merged.insert("presentation".into(), Value::Object(presentation));
    }
    Value::Object(merged)
}

/// debugUtils.ts `getVisibleAndSorted` comparison: entries with a presentation first, then by group and order.
pub fn compare_presentation(first: &Value, second: &Value) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (first.is_object(), second.is_object()) {
        (false, false) => return Ordering::Equal,
        (false, true) => return Ordering::Greater,
        (true, false) => return Ordering::Less,
        _ => {}
    }
    match (first["group"].as_str(), second["group"].as_str()) {
        (None, Some(_)) => return Ordering::Greater,
        (Some(_), None) => return Ordering::Less,
        (Some(a), Some(b)) if a != b => return a.cmp(b),
        _ => {}
    }
    match (first["order"].as_f64(), second["order"].as_f64()) {
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(a), Some(b)) => a.partial_cmp(&b).unwrap_or(Ordering::Equal),
        (None, None) => Ordering::Equal,
    }
}

/// A `${command:...}` or `${input:...}` the configuration holds, in the order they appear.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Interactive {
    Command(String),
    Input(String),
}

impl Interactive {
    pub fn variable(&self) -> String {
        match self {
            Interactive::Command(name) => format!("${{command:{name}}}"),
            Interactive::Input(name) => format!("${{input:{name}}}"),
        }
    }
}

/// configurationResolver.ts `findVariables`: every interactive variable in the configuration's strings, once.
pub fn interactive_variables(config: &Value) -> Vec<Interactive> {
    let mut found = Vec::new();
    collect_variables(config, &mut found);
    found
}

fn collect_variables(value: &Value, found: &mut Vec<Interactive>) {
    match value {
        Value::String(text) => {
            let mut rest = text.as_str();
            while let Some(start) = rest.find("${") {
                let Some(end) = rest[start..].find('}') else { break };
                let inner = &rest[start + 2..start + end];
                let variable = match inner.split_once(':') {
                    Some(("command", name)) => Some(Interactive::Command(name.to_owned())),
                    Some(("input", name)) => Some(Interactive::Input(name.to_owned())),
                    _ => None,
                };
                if let Some(variable) = variable.filter(|variable| !found.contains(variable)) {
                    found.push(variable);
                }
                rest = &rest[start + end + 1..];
            }
        }
        Value::Array(items) => items.iter().for_each(|item| collect_variables(item, found)),
        Value::Object(members) => members.values().for_each(|member| collect_variables(member, found)),
        _ => {}
    }
}

/// Replaces each resolved variable in every string; a string that is exactly one variable takes the value as it
/// is (a command may answer a non-string, which the resolver refuses before this).
pub fn replace_variables(value: &mut Value, resolved: &[(String, String)]) {
    match value {
        Value::String(text) => {
            for (variable, replacement) in resolved {
                if text.contains(variable.as_str()) {
                    *text = text.replace(variable.as_str(), replacement);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|item| replace_variables(item, resolved)),
        Value::Object(members) => members.values_mut().for_each(|member| replace_variables(member, resolved)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn interactive_variables_are_found_once_in_order() {
        let config = json!({ "program": "${workspaceFolder}/${input:file}", "args": ["${command:pickProcess}", "${input:file}"], "env": { "A": "${env:HOME}" } });
        assert_eq!(interactive_variables(&config), vec![Interactive::Input("file".into()), Interactive::Command("pickProcess".into())]);
    }

    #[test]
    fn replaced_variables_reach_nested_strings() {
        let mut config = json!({ "program": "${input:file}.js", "args": ["--pid=${command:pick}"] });
        replace_variables(&mut config, &[("${input:file}".into(), "main".into()), ("${command:pick}".into(), "42".into())]);
        assert_eq!(config, json!({ "program": "main.js", "args": ["--pid=42"] }));
    }

    #[test]
    fn debuggers_merge_by_type_and_keep_the_built_in_values() {
        let extension = |id: &str, builtin: bool, debuggers: Value| ScannedExtension {
            id: id.into(),
            location: std::path::PathBuf::from("/x"),
            description: json!({ "isBuiltin": builtin, "contributes": { "debuggers": debuggers } }).into(),
        };
        let extensions = vec![
            extension("a.main", true, json!([{ "type": "node", "label": "Node.js", "languages": ["javascript"] }])),
            extension("b.extra", false, json!([{ "type": "node", "label": "Other", "variables": { "PickProcess": "extension.pickNodeProcess" } }])),
        ];
        let found = debuggers(&extensions);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].label(), "Node.js");
        assert!(found[0].interested_in_language("javascript"));
        assert_eq!(found[0].contribution["variables"]["PickProcess"], "extension.pickNodeProcess");
        assert_eq!(found[0].extension_id, "b.extra");
        debuggers(&[extension("c.untyped", false, json!([{ "label": "No Type" }]))]);
        assert_eq!(crate::perf::messages("c.untyped"), [(crate::notifications::Severity::Error, "Debugger 'type' can not be omitted and must be of type 'string'.".to_owned())]);
    }

    #[test]
    fn launch_availability_matches_inspecting_the_workspace_layers() {
        use config::configuration::{Configuration, Overrides};
        use config::workspace::{Workspace, WorkspaceFolder};

        let nested = std::path::Path::new("root/nested");
        let workspace = Workspace::folder(nested.into());
        let named = json!({ "configurations": [{ "name": "workspace" }] });
        for (section, expected) in [
            (None, true),
            (Some(Value::Null), false),
            (Some(json!({ "configurations": "invalid" })), false),
            (Some(json!({ "configurations": [null, {}, { "name": 1 }], "compounds": [{ "name": "both" }] })), false),
            (Some(json!({ "configurations": [false, { "name": "", "presentation": { "hidden": true } }] })), true),
        ] {
            let mut config = Configuration::default();
            config.has_workspace = true;
            config.workspace.set_value("launch", named.clone());
            config.folders.push(("root".into(), Default::default()));
            config.folders[0].1.set_value("launch", named.clone());
            config.folders.push((nested.into(), Default::default()));
            if let Some(section) = section {
                config.folders[1].1.set_value("launch", section);
            }
            let inspected = config.inspect("launch", &Overrides { resource: Some(nested), override_identifier: None });
            let launch = Launch::from_section(inspected.workspace_folder.value.or(inspected.workspace.value).as_ref());
            assert_eq!(!launch.configurations.is_empty(), expected);
            assert_eq!(Launch::has_configuration(&workspace, &config), expected);
        }

        let mut config = Configuration::default();
        config.local_user.set_value("launch", named.clone());
        config.workspace.set_value("launch", named);
        assert!(!Launch::has_configuration(&workspace, &config));
        config.has_workspace = true;
        let mut mixed = Workspace::folder_uri(config::uri::Uri::parse("test:/remote").unwrap());
        assert!(!Launch::has_configuration(&mixed, &config));
        mixed.folders.push(WorkspaceFolder::file(nested.into(), "nested".into()));
        assert!(Launch::has_configuration(&mixed, &config));
    }

    #[test]
    fn configuration_names_put_presentation_groups_first() {
        let launch = Launch::from_section(Some(&json!({
            "configurations": [{ "name": "plain" }, { "name": "b", "presentation": { "group": "2" } }, { "name": "a", "presentation": { "group": "1", "order": 2 } }, { "name": "hidden", "presentation": { "hidden": true } }],
            "compounds": [{ "name": "both", "configurations": ["a", "b"] }],
        })));
        assert_eq!(launch.configuration_names(), vec!["a", "b", "plain", "both"]);
        assert!(launch.configuration("missing").is_none());
    }

    #[test]
    fn effective_config_for_platform_merges_os_overrides_and_presentation() {
        let base = json!({
            "name": "Launch",
            "type": "coreclr",
            "request": "launch",
            "program": "default.dll",
            "presentation": { "group": "build", "order": 2 },
            "linux": {
                "preLaunchTask": "build-linux",
                "program": "linux.dll",
                "presentation": { "order": 1 }
            },
            "windows": {
                "preLaunchTask": "build-win"
            }
        });
        let linux = effective_config_for_platform(&base, "linux");
        assert_eq!(linux["preLaunchTask"], "build-linux");
        assert_eq!(linux["program"], "linux.dll");
        assert_eq!(linux["presentation"], json!({ "group": "build", "order": 1 }));

        let osx = effective_config_for_platform(&base, "osx");
        assert_eq!(osx["preLaunchTask"], Value::Null);
        assert_eq!(osx["program"], "default.dll");
        assert_eq!(osx["presentation"], json!({ "group": "build", "order": 2 }));
    }

    #[test]
    fn launch_configuration_and_names_apply_current_platform_section() {
        let platform = current_platform_key();
        let mut visible = json!({ "name": "visible" });
        visible[platform] = json!({ "preLaunchTask": "build-os", "presentation": { "group": "1", "order": 1 } });
        let mut hidden = json!({ "name": "hidden-on-os" });
        hidden[platform] = json!({ "presentation": { "hidden": true } });
        let launch = Launch::from_section(Some(&json!({
            "configurations": [visible, hidden, { "name": "other" }]
        })));
        let resolved = launch.configuration("visible").unwrap();
        assert_eq!(resolved["preLaunchTask"], "build-os");
        assert_eq!(launch.configuration_names(), vec!["visible", "other"]);
    }
}
