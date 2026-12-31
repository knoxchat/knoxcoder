//! `UnsupportedSettingsRenderer` of workbench/contrib/preferences/browser/preferencesRenderers.ts: hint markers on the
//! settings of an open settings.json that are unknown or cannot apply in that file.

use std::ops::Range;
use std::path::Path;
use std::time::Duration;

use config::json::{NodeType, ParseOptions, Tree, parse_tree};
use config::model::{ConfigurationModel, is_override_key};
use config::registry::{APPLICATION_SCOPES, Registry, Scope};
use config::configuration::Overrides;
use config::service::{APPLY_ALL_PROFILES_SETTING, FOLDER_CONFIG_DIRS, Settings, Target};
use gpui::Context;
use serde_json::{Value, json};

use super::Workbench;
use crate::markers::{HINT, ReadOptions, UNNECESSARY, WARNING};

const OWNER: &str = "UnsupportedSettingsRenderer";
const UNTRUSTED_SETTING_MESSAGE: &str = "This setting can only be applied in a trusted workspace.";
/// The handle of the renderer's code action provider, below the snippet providers'.
pub(in crate::workbench) const UNSUPPORTED_SETTINGS_PROVIDER: u64 = u64::MAX - 5;
/// `renderingDelayer`.
const RENDER_DELAY: Duration = Duration::from_millis(200);
const PREVIEW_INDICATOR_DESCRIPTION: &str =
    "Preview setting: this setting controls a new feature that is still under refinement yet ready to use. Feedback is welcome.";
const EXPERIMENTAL_INDICATOR_DESCRIPTION: &str =
    "Experimental setting: this setting controls a new feature that is actively being developed and may be unstable. It is subject to change or removal.";

/// `ISetting` as `parse` reads it: the key, and its range from the key's quote to the value's end, 1-based with
/// UTF-16 columns.
pub(super) struct ParsedSetting {
    pub(super) key: String,
    pub(super) range: [usize; 4],
    /// `valueRange`'s start and end.
    pub(super) value_range: [usize; 4],
    /// The value's byte offsets in the text.
    pub(super) value_span: Range<usize>,
    pub(super) overrides: Vec<ParsedSetting>,
}

impl Workbench {
    /// `delayedRender` of every open settings file's renderer; files no longer open lose their markers (`dispose`).
    pub(crate) fn schedule_unsupported_settings_markers(&mut self, cx: &mut Context<Self>) {
        self.unsupported_settings_render = Some(cx.spawn(async move |workbench, cx| {
            cx.background_executor().timer(RENDER_DELAY).await;
            let _ = workbench.update(cx, |workbench, cx| workbench.render_unsupported_settings_markers(cx));
        }));
    }

    fn render_unsupported_settings_markers(&mut self, cx: &mut Context<Self>) {
        let settings = self.settings.lock().unwrap();
        let trusted = self.workspace_trust.is_trusted();
        let mut rendered = Vec::new();
        for editor in &self.editors.editors {
            let document = &editor.document();
            let Some((target, in_workspace_file)) = settings_file_target(&settings, &document.scheme, &document.path) else { continue };
            let text = document.lines.join("\n");
            let profile_file = profile_file(&settings, &document.path);
            let markers = unsupported_settings_markers(&text, target, in_workspace_file, trusted, &settings.registry, &settings.configuration.policy, &profile_file);
            rendered.push((document.uri_string(), document.uri(), markers));
        }
        drop(settings);
        let open: Vec<String> = rendered.iter().map(|(uri, ..)| uri.clone()).collect();
        let stale: Vec<String> = self
            .diagnostics
            .service
            .read(ReadOptions { owner: Some(OWNER), ..Default::default() })
            .iter()
            .map(|marker| marker.resource.clone())
            .filter(|resource| !open.contains(resource))
            .collect();
        for resource in stale {
            self.remove_workbench_markers(OWNER, &resource, cx);
        }
        for (_, uri, markers) in rendered {
            self.change_workbench_markers(OWNER, uri, &markers, cx);
        }
    }

    /// The renderer's code action provider, registered for the settings files it renders.
    pub(in crate::workbench) fn has_unsupported_settings_code_actions(&self, editor: &crate::editor::OpenEditor) -> bool {
        let document = editor.document();
        settings_file_target(&self.settings.lock().unwrap(), &document.scheme, &document.path).is_some()
    }

    /// `provideCodeActions`: Manage Workspace Trust for each untrusted setting marker touching `range`
    /// (`generateUntrustedSettingCodeActions`).
    pub(in crate::workbench) fn unsupported_settings_code_actions(&self, editor: &crate::editor::OpenEditor, range: &Value) -> Option<(u64, Value)> {
        if !self.has_unsupported_settings_code_actions(editor) {
            return None;
        }
        let position = |line: &Value, column: &Value| (line.as_u64().unwrap_or_default() as usize, column.as_u64().unwrap_or_default() as usize);
        let (start, end) = (position(&range["startLineNumber"], &range["startColumn"]), position(&range["endLineNumber"], &range["endColumn"]));
        let markers = self.diagnostics.service.read(ReadOptions { owner: Some(OWNER), resource: Some(&editor.document().uri_string()), ..Default::default() });
        let mut actions = Vec::new();
        let untrusted = crate::nls::localize_key(Some("vs/workbench/contrib/preferences/browser/preferencesRenderers#untrustedSetting"), UNTRUSTED_SETTING_MESSAGE);
        for marker in markers.iter().filter(|marker| marker.message == untrusted) {
            // `Range.areIntersectingOrTouching`.
            if (marker.end_line, marker.end_column) < start || end < (marker.start_line, marker.start_column) {
                continue;
            }
            let diagnostic = json!({
                "severity": WARNING,
                "startLineNumber": marker.start_line,
                "startColumn": marker.start_column,
                "endLineNumber": marker.end_line,
                "endColumn": marker.end_column,
                "message": untrusted,
            });
            actions.push(json!({
                "title": crate::nls::localize_key(Some("vs/workbench/contrib/preferences/browser/preferencesRenderers#manage workspace trust"), "Manage Workspace Trust"),
                "command": { "id": "workbench.trust.manage", "title": crate::nls::localize_key(Some("vs/workbench/contrib/preferences/browser/preferencesRenderers#manage workspace trust"), "Manage Workspace Trust") },
                "diagnostics": [diagnostic],
                "kind": "quickfix",
            }));
        }
        Some((UNSUPPORTED_SETTINGS_PROVIDER, json!({ "actions": actions })))
    }
}

/// The settings target of `path` and whether its settings sit under the workspace file's `settings` key; `None` for
/// any other file. A single folder's settings file is the workspace's, as `getEditableSettingsURI` has it.
pub(super) fn settings_file_target(settings: &Settings, scheme: &str, path: &Path) -> Option<(Target, bool)> {
    if scheme == config::service::layout::LAYOUT_SETTINGS_SCHEME {
        return config::service::layout::layout_id(&path.to_string_lossy()).map(|_| (Target::Layout, false));
    }
    let user_files = settings.user_files();
    if scheme == files::user_data::SCHEME {
        let user = path == user_files.settings || user_files.default_settings.as_deref() == Some(path);
        return user.then_some((Target::UserLocal, false));
    }
    let workspace = settings.workspace.as_ref().filter(|_| scheme == "file")?;
    if workspace.file.as_deref() == Some(path) {
        return Some((Target::Workspace, true));
    }
    let in_folder = workspace.folders.iter().any(|folder| FOLDER_CONFIG_DIRS.iter().any(|dir| folder.fs_path().join(dir).join("settings.json") == path));
    match (in_folder, workspace.file.is_some()) {
        (false, _) => None,
        (true, true) => Some((Target::WorkspaceFolder, false)),
        (true, false) => Some((Target::Workspace, false)),
    }
}

/// Which user settings file the markers are for, in a window whose profile keeps its own settings
/// (`handleLocalUserConfiguration`); `all_profiles` is `workbench.settings.applyToAllProfiles`.
pub enum ProfileFile {
    Shared,
    DefaultWhileOtherActive { all_profiles: Vec<String> },
    Profile { all_profiles: Vec<String> },
}

fn profile_file(settings: &Settings, path: &Path) -> ProfileFile {
    let user_files = settings.user_files();
    if user_files.default_settings.is_none() {
        return ProfileFile::Shared;
    }
    let all_profiles = settings.get_value(Some(APPLY_ALL_PROFILES_SETTING), &Overrides::default());
    let all_profiles = all_profiles.as_ref().and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
    match user_files.default_settings.as_deref() == Some(path) {
        true => ProfileFile::DefaultWhileOtherActive { all_profiles },
        false => ProfileFile::Profile { all_profiles },
    }
}

/// `generateMarkerData`; `policy` holds the values set by system policy. The port has no remote windows, so no
/// remote markers.
pub fn unsupported_settings_markers(text: &str, target: Target, in_workspace_file: bool, trusted: bool, registry: &Registry, policy: &ConfigurationModel, profile_file: &ProfileFile) -> Vec<Value> {
    let mut markers = Vec::new();
    for setting in parse_settings(text, in_workspace_file) {
        if is_override_key(&setting.key) {
            if target == Target::Layout {
                markers.push(hint(&setting.range, &crate::nls::localize_key(Some("vs/workbench/contrib/preferences/browser/preferencesRenderers#unsupportedLayoutLanguageOverrideSetting"), "This setting cannot be applied because a layout cannot define language specific values."), true));
                continue;
            }
            for setting in &setting.overrides {
                match registry.property(&setting.key) {
                    Some(property) if property.scope != Scope::LanguageOverridable => markers.push(hint(
                        &setting.range,
                        &crate::nls::localize_key(Some("vs/workbench/contrib/preferences/browser/preferencesRenderers#unsupportLanguageOverrideSetting"), "This setting cannot be applied because it is not registered as language override setting."),
                        true,
                    )),
                    Some(_) => {}
                    None => markers.push(unknown_configuration_marker(&setting.range)),
                }
            }
            continue;
        }
        if setting.key == "mcp" && in_workspace_file {
            continue;
        }
        let Some(property) = registry.property(&setting.key) else {
            markers.push(unknown_configuration_marker(&setting.range));
            continue;
        };
        if setting.key == exthost::stores::SETTING {
            markers.extend(store_problem_markers(text, setting.value_span.clone(), property.schema.get("default")));
        }
        let tags = property.schema["tags"].as_array();
        let has_tag = |tag: &str| tags.is_some_and(|tags| tags.iter().any(|value| value == tag));
        if has_tag("preview") {
            markers.push(hint(&setting.range, &crate::nls::localize_key(Some("vs/workbench/contrib/preferences/common/preferences#previewIndicatorDescription"), PREVIEW_INDICATOR_DESCRIPTION), false));
        } else if has_tag("experimental") {
            markers.push(hint(&setting.range, &crate::nls::localize_key(Some("vs/workbench/contrib/preferences/common/preferences#experimentalIndicatorDescription"), EXPERIMENTAL_INDICATOR_DESCRIPTION), false));
        }
        // `handlePolicyConfiguration`: a policy value hides the scope checks.
        if !property.schema["policy"].is_null() && policy.get_value(Some(&setting.key)).is_some() {
            markers.push(hint(&setting.range, &crate::nls::localize_key(Some("vs/workbench/contrib/preferences/browser/preferencesRenderers#unsupportedPolicySetting"), "This setting cannot be applied because it is configured in the system policy."), true));
            continue;
        }
        if target == Target::Layout && !registry.is_layout_overridable(&setting.key) {
            markers.push(hint(&setting.range, &crate::nls::localize_key(Some("vs/workbench/contrib/preferences/browser/preferencesRenderers#unsupportedLayoutSetting"), "This setting cannot be applied because a layout cannot define it."), true));
            continue;
        }
        let scope = property.scope;
        if target == Target::UserLocal {
            let applied_for_all = |all_profiles: &[String]| APPLICATION_SCOPES.contains(&scope) || all_profiles.contains(&setting.key);
            match profile_file {
                ProfileFile::DefaultWhileOtherActive { all_profiles } if !applied_for_all(all_profiles) => markers.push(hint(
                    &setting.range,
                    &crate::nls::localize_key(Some("vs/workbench/contrib/preferences/browser/preferencesRenderers#defaultProfileSettingWhileNonDefaultActive"), "This setting cannot be applied while a non-default profile is active. It will be applied when the default profile is active."),
                    true,
                )),
                ProfileFile::Profile { .. } if APPLICATION_SCOPES.contains(&scope) => {
                    markers.push(hint(&setting.range, &crate::nls::localize_key(Some("vs/workbench/contrib/preferences/browser/preferencesRenderers#unsupportedApplicationSetting"), "This setting has an application scope and can only be set in the settings file from the Default profile."), true));
                }
                ProfileFile::Profile { all_profiles } if applied_for_all(all_profiles) => markers.push(hint(
                    &setting.range,
                    &crate::nls::localize_args("vs/workbench/contrib/preferences/browser/preferencesRenderers#allProfileSettingWhileInNonDefaultProfileSetting", "This setting cannot be applied because it is configured to be applied in all profiles using setting {0}. Value from the default profile will be used instead.", &[APPLY_ALL_PROFILES_SETTING]),
                    true,
                )),
                _ => {}
            }
        }
        if matches!(target, Target::Workspace | Target::WorkspaceFolder) {
            if APPLICATION_SCOPES.contains(&scope) {
                markers.push(hint(&setting.range, &crate::nls::localize_key(Some("vs/workbench/contrib/preferences/browser/preferencesRenderers#unsupportedApplicationSetting"), "This setting has an application scope and can only be set in the settings file from the Default profile."), true));
            }
            if scope == Scope::Machine {
                markers.push(hint(&setting.range, &crate::nls::localize_key(Some("vs/workbench/contrib/preferences/browser/preferencesRenderers#unsupportedMachineSetting"), "This setting can only be applied in user settings in local window or in remote settings in remote window."), true));
            }
        }
        if target == Target::WorkspaceFolder && scope == Scope::Window {
            markers.push(hint(
                &setting.range,
                &crate::nls::localize_key(Some("vs/workbench/contrib/preferences/browser/preferencesRenderers#unsupportedWindowSetting"), "This setting cannot be applied in this workspace. It will be applied when you open the containing workspace folder directly."),
                true,
            ));
        }
        if matches!(target, Target::Workspace | Target::WorkspaceFolder) && !trusted && property.restricted {
            markers.push(json!({
                "severity": WARNING,
                "startLineNumber": setting.range[0],
                "startColumn": setting.range[1],
                "endLineNumber": setting.range[2],
                "endColumn": setting.range[3],
                "message": crate::nls::localize_key(Some("vs/workbench/contrib/preferences/browser/preferencesRenderers#untrustedSetting"), UNTRUSTED_SETTING_MESSAGE),
            }));
        }
    }
    markers
}

/// Port feature: a warning on each entry of `extensions.stores` that the stores leave out or turn off, with why. `product`
/// is the setting's default, which the entries merge with.
fn store_problem_markers(text: &str, value: Range<usize>, product: Option<&Value>) -> Vec<Value> {
    let source = &text[value.clone()];
    let options = ParseOptions { allow_trailing_comma: true, ..ParseOptions::default() };
    let Some(stores) = config::json::parse(source, &mut Vec::new(), options) else { return Vec::new() };
    let settings = exthost::stores::StoreSettings { product, user: Some(&stores), ..Default::default() };
    let (_, problems) = exthost::stores::Stores::from_settings(&settings, &crate::VERSION);
    let tree = parse_tree(source, &mut Vec::new(), options);
    let Some(root) = tree.root else { return Vec::new() };
    let entries = &tree.node(root).children;
    let marker = |problem: &exthost::stores::SettingProblem| {
        let entry = tree.node(*entries.get(problem.index)?);
        let (start_line, start_column) = position_at(text, value.start + entry.offset);
        let (end_line, end_column) = position_at(text, value.start + entry.offset + entry.length);
        Some(json!({ "severity": WARNING, "startLineNumber": start_line, "startColumn": start_column, "endLineNumber": end_line, "endColumn": end_column, "message": problem.message }))
    };
    problems.iter().filter_map(marker).collect()
}

fn unknown_configuration_marker(range: &[usize; 4]) -> Value {
    hint(range, &crate::nls::localize_key(Some("vs/workbench/contrib/preferences/browser/preferencesRenderers#unknown configuration setting"), "Unknown Configuration Setting"), true)
}

fn hint(range: &[usize; 4], message: &str, unnecessary: bool) -> Value {
    let mut marker = json!({
        "severity": HINT,
        "startLineNumber": range[0],
        "startColumn": range[1],
        "endLineNumber": range[2],
        "endColumn": range[3],
        "message": message,
    });
    if unnecessary {
        marker["tags"] = json!([UNNECESSARY]);
    }
    marker
}

/// `parse` of `SettingsEditorModel`, or of `WorkspaceConfigurationEditorModel` whose settings sit under `settings`:
/// the properties of the settings object with the overrides of their `[language]` keys. A property without a value
/// is dropped, as `onError` drops a setting whose value range is unset.
pub(super) fn parse_settings(text: &str, in_workspace_file: bool) -> Vec<ParsedSetting> {
    let tree = parse_tree(text, &mut Vec::new(), ParseOptions { allow_trailing_comma: true, ..ParseOptions::default() });
    let root = match in_workspace_file {
        true => tree.find(tree.root, &[config::json::Segment::Key("settings".into())]),
        false => tree.root,
    };
    let Some(root) = root.filter(|&root| tree.node(root).kind == NodeType::Object) else { return Vec::new() };
    let mut settings = properties(&tree, root, text);
    for setting in &mut settings {
        if !is_override_key(&setting.key) {
            continue;
        }
        let value = tree.find(Some(root), &[config::json::Segment::Key(setting.key.clone())]);
        if let Some(value) = value.filter(|&value| tree.node(value).kind == NodeType::Object) {
            setting.overrides = properties(&tree, value, text);
        }
    }
    settings
}

fn properties(tree: &Tree, object: usize, text: &str) -> Vec<ParsedSetting> {
    let mut settings = Vec::new();
    for &property in &tree.node(object).children {
        let property = tree.node(property);
        let (Some(&key), Some(&value)) = (property.children.first(), property.children.get(1)) else { continue };
        let (key, value) = (tree.node(key), tree.node(value));
        let Some(name) = key.value.as_str() else { continue };
        let (start_line, start_column) = position_at(text, key.offset);
        let (value_line, value_column) = position_at(text, value.offset);
        let (end_line, end_column) = position_at(text, value.offset + value.length);
        let (range, value_range) = ([start_line, start_column, end_line, end_column], [value_line, value_column, end_line, end_column]);
        settings.push(ParsedSetting { key: name.to_string(), range, value_range, value_span: value.offset..value.offset + value.length, overrides: Vec::new() });
    }
    settings
}

/// `getPositionAt`: the 1-based line and UTF-16 column of a byte offset in `text`, whose lines end with "\n".
fn position_at(text: &str, offset: usize) -> (usize, usize) {
    let before = &text[..offset];
    let line_start = before.rfind('\n').map_or(0, |index| index + 1);
    (before.matches('\n').count() + 1, before[line_start..].encode_utf16().count() + 1)
}

#[cfg(test)]
mod tests;
