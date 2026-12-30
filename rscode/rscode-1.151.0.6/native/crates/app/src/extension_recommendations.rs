//! Workspace extension recommendations: workspaceExtensionsConfig.ts reads `extensions.json` of each folder and the
//! workspace file's `extensions` key, workspaceRecommendations.ts validates the ids, and
//! extensionIgnoredRecommendationsService.ts drops the unwanted and globally ignored ones.
//! Port decision: a folder's `extensions.json` is read from `.vscode/` and `.rscode/`, `.rscode/` winning per key.

use crate::nls::localize_key;
use std::path::Path;

use config::json::{self, ParseOptions};
use config::service::FOLDER_CONFIG_DIRS;
use serde_json::Value;

/// extensionIgnoredRecommendationsService.ts `ignoredRecommendationsStorageKey` (profile storage).
pub const IGNORED_RECOMMENDATIONS_KEY: &str = "extensionsAssistant/ignored_recommendations";
/// extensionRecommendationNotificationService.ts `donotShowWorkspaceRecommendationsStorageKey` (workspace storage).
pub const DONOT_SHOW_WORKSPACE_RECOMMENDATIONS_KEY: &str = "extensionsAssistant/workspaceRecommendationsIgnore";

/// `IExtensionsConfigContent`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ExtensionsConfig {
    pub recommendations: Option<Vec<String>>,
    pub unwanted_recommendations: Option<Vec<String>>,
}

/// `resolveWorkspaceFolderExtensionConfig`: `<folder>/.vscode/extensions.json`, then `.rscode/extensions.json` per key.
pub fn read_folder_config(folder: &Path) -> ExtensionsConfig {
    let mut config = ExtensionsConfig::default();
    for dir in FOLDER_CONFIG_DIRS {
        let Some(value) = read_json(&folder.join(dir).join("extensions.json")) else { continue };
        let read = config_from(&value);
        if read.recommendations.is_some() {
            config.recommendations = read.recommendations;
        }
        if read.unwanted_recommendations.is_some() {
            config.unwanted_recommendations = read.unwanted_recommendations;
        }
    }
    config
}

/// `resolveWorkspaceExtensionConfig`: the `.code-workspace` file's `extensions` object.
pub fn read_workspace_file_config(file: &Path) -> Option<ExtensionsConfig> {
    read_json(file)?.get("extensions").map(config_from)
}

pub(crate) fn read_json(path: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(path).ok()?;
    json::parse(&text, &mut Vec::new(), ParseOptions { allow_trailing_comma: true, allow_empty_content: true, ..ParseOptions::default() })
}

/// `parseExtensionConfig`: only string entries of the two arrays count.
fn config_from(value: &Value) -> ExtensionsConfig {
    let strings = |key: &str| value.get(key).and_then(Value::as_array).map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect());
    ExtensionsConfig { recommendations: strings("recommendations"), unwanted_recommendations: strings("unwantedRecommendations") }
}

/// What `WorkspaceRecommendations.fetch` keeps: valid recommendations, the unwanted ids, and the warning for bad ids.
#[derive(Debug, Default, PartialEq)]
pub struct WorkspaceRecommendations {
    pub recommendations: Vec<String>,
    pub unwanted: Vec<String>,
    pub warning: Option<String>,
}

pub fn workspace_recommendations(configs: &[ExtensionsConfig]) -> WorkspaceRecommendations {
    let pattern = regex::Regex::new(r"^(?:[a-zA-Z0-9][a-zA-Z0-9-]*\.[a-zA-Z0-9][a-zA-Z0-9-]*|(?i:zed)\.[a-zA-Z0-9_-]+)$").expect("EXTENSION_IDENTIFIER_PATTERN with a Zed id's `_`");
    let mut invalid: Vec<&str> = Vec::new();
    for id in configs.iter().flat_map(|config| config.recommendations.iter().flatten()) {
        if !pattern.is_match(id) && !invalid.contains(&id.as_str()) {
            invalid.push(id);
        }
    }
    let mut result = WorkspaceRecommendations::default();
    for config in configs {
        result.unwanted.extend(config.unwanted_recommendations.iter().flatten().filter(|id| !invalid.contains(&id.as_str())).map(|id| id.to_lowercase()));
        result.recommendations.extend(config.recommendations.iter().flatten().filter(|id| !invalid.contains(&id.as_str())).cloned());
    }
    if !invalid.is_empty() {
        let message: String = invalid.iter().map(|id| format!("{id} (bad format) Expected: <provider>.<name>\n")).collect();
        result.warning = Some(format!("The {} extension(s) below, in workspace recommendations have issues:\n{message}", invalid.len()));
    }
    result
}

/// `ExtensionRecommendationsService.getWorkspaceRecommendations`: distinct lowercase ids that are neither unwanted
/// by the workspace nor ignored globally.
pub fn allowed_recommendations(workspace: &WorkspaceRecommendations, globally_ignored: &[String]) -> Vec<String> {
    let mut result: Vec<String> = Vec::new();
    for id in &workspace.recommendations {
        let id = id.to_lowercase();
        if !result.contains(&id) && !workspace.unwanted.contains(&id) && !globally_ignored.contains(&id) {
            result.push(id);
        }
    }
    result
}

/// The globally ignored ids as stored (a JSON array of ids).
pub fn parse_ignored(stored: Option<&str>) -> Vec<String> {
    stored.and_then(|text| serde_json::from_str::<Vec<String>>(text).ok()).unwrap_or_default().iter().map(|id| id.to_lowercase()).collect()
}

/// extensionRecommendationNotificationService.ts `promptRecommendationsNotification`: the message names the one
/// extension and its publisher, else up to two publishers.
pub fn prompt_message(extensions: &[(String, String)]) -> String {
    let what = match extensions {
        [(name, publisher)] => crate::nls::localize_args("vs/workbench/contrib/extensions/browser/extensionRecommendationNotificationService#extensionFromPublisher", "'{0}' extension from {1}", &[name, publisher]),
        _ => {
            let mut publishers: Vec<&str> = Vec::new();
            for (_, publisher) in extensions {
                if !publishers.contains(&publisher.as_str()) {
                    publishers.push(publisher);
                }
            }
            match publishers.as_slice() {
                [one] => crate::nls::localize_args("vs/workbench/contrib/extensions/browser/extensionRecommendationNotificationService#extensionsFromPublisher", "extensions from {0}", &[one]),
                [first, second] => crate::nls::localize_args("vs/workbench/contrib/extensions/browser/extensionRecommendationNotificationService#extensionsFromPublishers", "extensions from {0} and {1}", &[first, second]),
                [first, second, ..] => crate::nls::localize_args("vs/workbench/contrib/extensions/browser/extensionRecommendationNotificationService#extensionsFromMultiplePublishers", "extensions from {0}, {1} and others", &[first, second]),
                [] => String::new(),
            }
        }
    };
    crate::nls::localize_args("vs/workbench/contrib/extensions/browser/extensionRecommendationNotificationService#recommended", "Do you want to install the recommended {0} for {1}?", &[&what, &localize_key(Some("vs/workbench/contrib/extensions/browser/extensionRecommendationNotificationService#this repository"), "this repository")])
}

/// RSCode product tips are scoped to a reviewed endpoint. A user store with the same id
/// or a different protocol must never inherit them, even when it shadows a store name.
pub fn product_recommendations(distribution: &Value, sources: &Value, stores: &exthost::stores::Stores) -> Vec<(String, String)> {
    let mut tips = Vec::new();
    for source in sources.as_array().into_iter().flatten() {
        let Some(key) = source["id"].as_str() else { continue };
        let Some(store) = stores.find(key) else { continue };
        if !store.enabled || store.id != key || store.origin != exthost::stores::Origin::Product || source["url"] != store.url || source["type"] != store.kind.as_str() || source["publicKey"].as_str() != store.public_key.as_deref() {
            continue;
        }
        for (id, rule) in distribution[key].as_object().into_iter().flatten() {
            if rule["mode"] == "recommended" {
                tips.push((key.to_owned(), id.clone()));
            }
        }
    }
    tips
}

/// Record the offer once per profile so closing the toast also dismisses it across restarts.
pub fn pending_product_tip(profile: &storage::Storage, source: &str, id: &str) -> Option<String> {
    let key = format!("extensionsAssistant/productRecommendations/{source}/{id}");
    (profile.get(&key).is_none() && !parse_ignored(profile.get(IGNORED_RECOMMENDATIONS_KEY)).iter().any(|ignored| ignored.eq_ignore_ascii_case(id))).then_some(key)
}

#[cfg(test)]
mod tests;
