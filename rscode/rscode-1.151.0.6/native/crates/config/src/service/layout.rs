//! The settings of named layouts (1.151.0, #352790): configurationService.ts `setLayoutSettings`,
//! `reloadLayoutConfiguration` and the `LAYOUT` target of `updateValue`, configurationEditing.ts's checks of it, and
//! configurationModels.ts `createLayoutConfigurationModel` and `parseLayoutSettings`. Upstream reads a layout's
//! settings as the file `vscode-layout-settings:/<id>/settings.json` that layoutSettingsFileSystemProvider.ts serves
//! from the application storage; the port reads and writes that storage through a `LayoutSettingsStore`.

use std::path::Path;
use std::sync::Arc;

use serde_json::{Map, Value};

use super::{Settings, formatting_options};
use crate::configuration::{Inspected, Overrides};
use crate::json::{self, ParseOptions, Segment};
use crate::json_edit::set_property;
use crate::model::{Change, ConfigurationModel};

/// network.ts `Schemas.vscodeLayoutSettings`.
pub const LAYOUT_SETTINGS_SCHEME: &str = "vscode-layout-settings";

/// layoutSettingsFileSystemProvider.ts `ILayoutSettingsStore`: the settings of each named layout, stored with it.
pub trait LayoutSettingsStore: Send + Sync {
    /// The content of the layout's settings, `None` when the layout does not exist.
    fn get_settings(&self, layout_id: &str) -> Option<String>;

    /// Changes the content of the layout's settings; an error when the layout does not exist.
    fn set_settings(&self, layout_id: &str, content: &str) -> Result<(), String>;
}

/// configuration.ts `ILayoutSettings`: the named layout whose settings apply to the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayoutSettings {
    pub id: String,
    pub name: String,
}

impl LayoutSettings {
    /// layoutSettingsFileSystemProvider.ts `getLayoutSettingsResource`.
    pub fn resource(&self) -> String {
        layout_settings_resource(&self.id)
    }
}

/// `getLayoutSettingsResource`: `vscode-layout-settings:/<id>/settings.json`.
pub fn layout_settings_resource(layout_id: &str) -> String {
    format!("{LAYOUT_SETTINGS_SCHEME}:{}", layout_settings_path(layout_id))
}

pub fn layout_settings_path(layout_id: &str) -> String {
    format!("/{layout_id}/settings.json")
}

/// layoutSettingsFileSystemProvider.ts toLayoutId. Only a single stored layout
/// owns a settings file. Never resolve a virtual path against the host file system.
pub fn layout_id(path: &str) -> Option<&str> {
    let id = path.strip_prefix('/')?.strip_suffix("/settings.json")?;
    (!id.is_empty() && !id.contains(['/', '\\']) && !matches!(id, "." | "..")).then_some(id)
}

/// configuration.ts `getValueWithoutLayout`: the value of the most specific scope but the layout, or the default.
pub fn value_without_layout(inspected: &Inspected) -> Option<Value> {
    [&inspected.workspace_folder.value, &inspected.workspace.value, &inspected.user_local.value, &inspected.application.value, &inspected.default_value].into_iter().find_map(Clone::clone)
}

/// layoutSettingsFileSystemProvider.ts ITrackedSettingsFile. Repeated reads
/// keep the same timestamp and consecutive edits in one millisecond still
/// have distinct modification times.
pub struct LayoutFile {
    pub content: String,
    pub ctime: u64,
    pub mtime: u64,
    reported: Option<u64>,
}

impl LayoutFile {
    pub fn stat(&self) -> (std::time::SystemTime, u64) {
        (std::time::UNIX_EPOCH + std::time::Duration::from_millis(self.mtime), self.content.len() as u64)
    }
}

impl Settings {
    /// Where layout settings are read from and written to: the application storage of the named layouts.
    pub fn set_layout_settings_store(&mut self, store: Arc<dyn LayoutSettingsStore>) {
        self.layout_store = Some(store);
    }

    /// Virtual JSONC files are bound to the layout in the URI, including
    /// when a different layout has become active since the editor opened.
    pub fn layout_file(&mut self, path: &str) -> Option<&LayoutFile> {
        self.tracked_layout_file(layout_id(path)?)
    }

    fn tracked_layout_file(&mut self, id: &str) -> Option<&LayoutFile> {
        let content = self.layout_store.as_ref()?.get_settings(id)?;
        let now = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
        let file = match self.layout_files.entry(id.to_owned()) {
            std::collections::hash_map::Entry::Vacant(entry) => {
                let time = now();
                entry.insert(LayoutFile { content, ctime: time, mtime: time, reported: Some(time) })
            }
            std::collections::hash_map::Entry::Occupied(entry) => {
                let file = entry.into_mut();
                if file.ctime == 0 || file.content != content {
                    file.content = content;
                    file.mtime = now().max(file.mtime + 1);
                    if file.ctime == 0 {
                        file.ctime = file.mtime;
                    }
                }
                file
            }
        };
        Some(file)
    }

    /// A watch may precede the layout's creation. A missing file has no
    /// reported modification time until its first Added event.
    pub fn watch_layout_file(&mut self, path: &str) {
        if self.layout_file(path).is_none() && let Some(id) = layout_id(path) {
            self.layout_files.entry(id.to_owned()).or_insert_with(|| LayoutFile { content: String::new(), ctime: 0, mtime: 0, reported: None });
        }
    }

    /// layoutSettingsFileSystemProvider.ts refresh. Reading a change before
    /// the storage event arrives must not consume the change notification.
    pub fn layout_file_changes(&mut self) -> Vec<(&'static str, String)> {
        let mut changes = Vec::new();
        let ids: Vec<_> = self.layout_files.keys().cloned().collect();
        for id in ids {
            let time = self.tracked_layout_file(&id).map(|file| file.mtime);
            let file = self.layout_files.get_mut(&id).expect("a tracked layout");
            if file.reported != time {
                let kind = match (file.reported, time) {
                    (None, _) => "created",
                    (_, None) => "deleted",
                    _ => "changed",
                };
                file.reported = time;
                if time.is_none() {
                    file.content = String::new();
                }
                changes.push((kind, layout_settings_path(&id)));
            }
        }
        changes
    }

    pub fn write_layout_file(&mut self, path: &str, content: &str) -> Result<(), String> {
        let id = layout_id(path).ok_or("The resource is a folder.")?;
        self.layout_file(path).ok_or("The layout does not exist.")?;
        self.layout_store.as_ref().ok_or("The layout does not exist.")?.set_settings(id, content)
    }

    /// `layoutSettings`: the named layout active in the window, `None` while no named layout is.
    pub fn layout_settings(&self) -> Option<&LayoutSettings> {
        self.layout.as_ref()
    }

    /// `setLayoutSettings`: the settings of the named layout that becomes active, read from the store, or none. Settings a
    /// named layout cannot define and language specific values are ignored. Upstream applies `lastKnownSettings` until it
    /// read the file; the port reads the store at once.
    pub fn set_layout_settings(&mut self, layout: Option<LayoutSettings>) -> Change {
        self.layout = layout;
        self.reload_layout_settings()
    }

    /// `reloadLayoutConfiguration`: another window, or the window itself, changed the stored settings.
    pub fn reload_layout_settings(&mut self) -> Change {
        let content = self.layout.as_ref().and_then(|layout| self.layout_store.as_ref()?.get_settings(&layout.id));
        let model = match content {
            Some(content) => self.layout_configuration_model(&parse_layout_settings(&content)),
            None => ConfigurationModel::default(),
        };
        self.configuration.compare_and_update_layout(model)
    }

    /// `getLayoutConfiguration`: the settings of the active named layout.
    pub fn layout_configuration(&self) -> Map<String, Value> {
        to_layout_settings(&self.configuration.layout)
    }

    /// `isActiveLayoutSetting`: a named layout is active and can define the setting.
    pub fn is_active_layout_setting(&self, key: &str) -> bool {
        self.layout.is_some() && self.registry.is_layout_overridable(key)
    }

    /// `createLayoutConfigurationModel`: the settings a named layout can define.
    fn layout_configuration_model(&self, settings: &Map<String, Value>) -> ConfigurationModel {
        let mut model = ConfigurationModel::default();
        for (key, value) in settings {
            if self.registry.is_layout_overridable(key) {
                model.set_value(key, value.clone());
            }
        }
        model
    }

    /// `updateValue(key, value, overrides, LAYOUT, { layoutSettingsResource })`: written into the settings of `layout_id`,
    /// the active layout when `None`. The port writes at once, so the layout of a write is the active one unless named.
    pub fn update_layout_value(&mut self, key: &str, value: Option<&Value>, layout_id: Option<&str>, override_identifiers: &[String]) -> Result<Change, String> {
        let error = |message: String| Err(message);
        if self.configuration.inspect(key, &Overrides::default()).policy_value.is_some() {
            return error(format!("Unable to write {key} because it is configured in system policy."));
        }
        if value.is_some() && !crate::model::is_override_key(key) && self.registry.property(key).is_none() {
            return error(format!("Unable to write to Layout Settings because {key} is not a registered configuration."));
        }
        let Some(active) = self.layout.clone() else {
            return error(format!("Unable to write {key} to Layout Settings because no named layout is active."));
        };
        if layout_id.is_some_and(|id| id != active.id) {
            return error(format!("Unable to write {key} to Layout Settings because the layout it was changed in is no longer active."));
        }
        if !override_identifiers.is_empty() {
            return error("Unable to write to Layout Settings because a layout cannot define language specific values.".into());
        }
        // Removing a setting that a layout cannot define cleans up the settings.
        if value.is_some() && !self.registry.is_layout_overridable(key) {
            return error(format!("Unable to write {key} to Layout Settings because a layout cannot define it."));
        }
        let store = self.layout_store.clone().ok_or_else(|| format!("Unable to write {key} to Layout Settings because no named layout is active."))?;
        let content = store.get_settings(&active.id).ok_or_else(|| format!("Unable to write {key} to Layout Settings because no named layout is active."))?;
        let content = if content.trim().is_empty() { "{}".to_owned() } else { content };
        validate_layout_content(&content)?;
        let options = formatting_options(&content, &self.configuration, Path::new(""));
        if let Some(edit) = set_property(&content, &[Segment::Key(key.to_owned())], value, &options).first() {
            let new_content = format!("{}{}{}", &content[..edit.offset], edit.content, &content[edit.offset + edit.length..]);
            store.set_settings(&active.id, &new_content).map_err(|message| format!("Error while writing to Layout Settings. {message}"))?;
        }
        Ok(self.reload_layout_settings())
    }

    /// The `deriveConfigurationTargets` and value rules of the active named layout for `updateValue(key, value)` without a
    /// target: `None` when the layout does not take the change. Resetting sets the default value in the layout, and the
    /// layout drops a value equal to the value without it.
    pub(super) fn update_layout_value_derived(&mut self, key: &str, value: Option<&Value>, inspected: &Inspected) -> Option<Result<Change, String>> {
        if !self.is_active_layout_setting(key) {
            return None;
        }
        let value = value.cloned().or_else(|| inspected.default_value.clone());
        let value = value.filter(|value| Some(value) != value_without_layout(inspected).as_ref());
        let layout = self.layout.as_ref().map(|layout| layout.id.clone());
        Some(self.update_layout_value(key, value.as_ref(), layout.as_deref(), &[]))
    }
}

/// configurationEditing.ts hasParseErrors, before saving a dirty layout file or editing a stored one.
pub fn validate_layout_content(content: &str) -> Result<(), String> {
    let mut errors = Vec::new();
    json::parse(content, &mut errors, ParseOptions { allow_trailing_comma: true, allow_empty_content: true, ..ParseOptions::default() });
    if !errors.is_empty() {
        return Err("Unable to write into layout settings. Please open the layout settings to correct errors/warnings in it and try again.".into());
    }
    Ok(())
}

/// configurationModels.ts `toLayoutSettings`: each key of the model and its value.
pub fn to_layout_settings(model: &ConfigurationModel) -> Map<String, Value> {
    model.keys.iter().filter_map(|key| Some((key.clone(), model.get_value(Some(key))?))).collect()
}

/// configurationModels.ts `parseLayoutSettings`: the settings in the content of a layout's settings file, `{}` when empty.
pub fn parse_layout_settings(content: &str) -> Map<String, Value> {
    let content = if content.is_empty() { "{}" } else { content };
    let parsed = crate::model::parse_content(content, None, &crate::model::ParseFilter::default());
    to_layout_settings(&parsed.model)
}
