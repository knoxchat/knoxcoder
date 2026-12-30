//! The `Configuration` of platform/configuration/common/configurationModels.ts: the layers of one window and
//! the merged view `getValue` reads. The port has no remote or in-memory values, so those layers are empty and
//! left out; `to_data` still sends them as upstream's `toData` does.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Map, Value, json};

use crate::model::{Change, ConfigurationModel, add_to_value_tree, compare, get_configuration_value, merge_changes};

#[derive(Clone, Debug, Default)]
pub struct Configuration {
    pub defaults: ConfigurationModel,
    /// `ApplicationConfiguration`: the default profile's application settings in a profile with its own settings.
    pub application: ConfigurationModel,
    pub local_user: ConfigurationModel,
    pub workspace: ConfigurationModel,
    /// Each workspace folder and its `.vscode` settings; a folder window has one.
    pub folders: Vec<(PathBuf, ConfigurationModel)>,
    /// `_layoutConfiguration` (1.151.0): the settings of the named layout active in the window, over user, workspace
    /// and folder settings. A write to it goes through `compare_and_update_layout`.
    pub layout: ConfigurationModel,
    /// The values policies force (`PolicyConfiguration`), over every other layer.
    pub policy: ConfigurationModel,
    /// `WorkbenchState` is not EMPTY: a folder or a workspace file is open, so the workspace layer counts.
    pub has_workspace: bool,
    /// `_workspaceConsolidatedConfiguration`, `_foldersConsolidatedConfigurations` and `overrideConfigurations`:
    /// the merged model per folder and language. A write to a layer field must call `layers_changed`.
    pub(crate) consolidated: RefCell<HashMap<Option<usize>, Consolidated>>,
    /// `context_keys`, dropped with the merged models.
    pub(crate) context_keys: RefCell<Option<Arc<HashMap<String, Value>>>>,
    /// Precomputed `config.*` context keys for `defaults` when all override layers are empty.
    pub(crate) default_context_keys: Option<Arc<HashMap<String, Value>>>,
}

/// One merged tree per folder. Empty folders share the workspace entry, and the absence of
/// any contributing layer lets us read the defaults directly.
#[derive(Clone, Debug, Default)]
pub(crate) struct Consolidated {
    base: Option<ConfigurationModel>,
    policy: Map<String, Value>,
    // Index only identifiers with settings. Unknown languages never allocate or rescan overrides.
    languages: HashMap<String, Option<Box<Map<String, Value>>>>,
}

impl Consolidated {
    /// Apply policy last, even if a language replaced a section with a scalar or an array.
    fn apply_policy(base: &ConfigurationModel, sections: &mut Map<String, Value>, policy: &ConfigurationModel) {
        for key in &policy.keys {
            let root = key.split('.').next().unwrap();
            if !sections.contains_key(root) && let Some(value) = base.contents.get(root) {
                sections.insert(root.to_owned(), value.clone());
            }
            add_to_value_tree(sections, key, policy.get_value(Some(key)).expect("a model key has a value"), &mut |_| {});
        }
    }

    fn sections<'a>(&'a mut self, defaults: &'a ConfigurationModel, language: Option<&str>, policy: &ConfigurationModel) -> (&'a Map<String, Value>, &'a Map<String, Value>) {
        let base = self.base.as_ref().unwrap_or(defaults);
        let Some(language) = language else { return (&base.contents, &self.policy) };
        let Some(entry) = self.languages.get_mut(language) else { return (&base.contents, &self.policy) };
        let sections = entry.get_or_insert_with(|| {
            let contents = base.contents_for_override_identifier(language).expect("indexed language has an override");
            let mut sections = base.override_sections(contents);
            Self::apply_policy(base, &mut sections, policy);
            Box::new(sections)
        });
        (&base.contents, sections)
    }
}

/// `IConfigurationOverrides`: a file the value is read for, and a language.
#[derive(Clone, Debug, Default)]
pub struct Overrides<'a> {
    pub resource: Option<&'a Path>,
    pub override_identifier: Option<&'a str>,
}

/// `IConfigurationValue`: what each layer holds for one key, as `inspect` reports it.
#[derive(Clone, Debug, Default)]
pub struct Inspected {
    pub value: Option<Value>,
    pub default_value: Option<Value>,
    pub policy_value: Option<Value>,
    pub application: Layer,
    pub user_local: Layer,
    pub workspace: Layer,
    pub workspace_folder: Layer,
    /// `layoutValue`: a named layout has no language specific values.
    pub layout: Layer,
}

/// One layer's value for a key, and its value inside the `[language]` block asked for.
#[derive(Clone, Debug, Default)]
pub struct Layer {
    pub value: Option<Value>,
    pub override_value: Option<Value>,
}

impl Configuration {
    /// `getValue(section, overrides)`.
    pub fn get_value(&self, section: Option<&str>, overrides: &Overrides) -> Option<Value> {
        let folder = self.folder_for(overrides.resource).filter(|&i| !self.folders[i].1.keys.is_empty());
        if overrides.override_identifier.is_none() && folder.is_none() && self.empty_overrides() {
            return self.defaults.get_value(section);
        }
        let mut cache = self.consolidated.borrow_mut();
        let model = cache.entry(folder).or_insert_with(|| self.consolidated(folder));
        let (base, sections) = model.sections(&self.defaults, overrides.override_identifier, &self.policy);
        if let Some(path) = section {
            // Choose the section before descending. A missing child of a replacement must stay missing.
            let tree = if !sections.is_empty() && sections.contains_key(path.split('.').next().unwrap()) { sections } else { base };
            return get_configuration_value(tree, path).cloned();
        }
        let mut all = base.clone();
        all.extend(sections.clone());
        Some(Value::Object(all))
    }

    fn empty_overrides(&self) -> bool {
        self.application.keys.is_empty() && self.local_user.keys.is_empty() && self.workspace.keys.is_empty() && self.policy.keys.is_empty() && self.layout.keys.is_empty()
    }

    /// Drops the merged models after a layer changed.
    pub fn layers_changed(&mut self) {
        self.consolidated.get_mut().clear();
        *self.context_keys.get_mut() = None;
    }

    /// contextKeyService.ts `ConfigAwareContextValuesContainer`: `config.<setting>` is the setting's value, one key per
    /// value that is not an object. Kept until a layer changes, and shared: the workbench asks for them several times a
    /// frame, and they are thousands.
    pub fn context_keys(&self) -> Arc<HashMap<String, Value>> {
        let empty_overrides = self.empty_overrides();
        if empty_overrides && let Some(keys) = &self.default_context_keys {
            return keys.clone();
        }
        let mut cached = self.context_keys.borrow_mut();
        cached
            .get_or_insert_with(|| {
                let mut keys = HashMap::new();
                if empty_overrides {
                    insert_context_keys("config", &self.defaults.contents, &mut keys);
                } else {
                    let mut cache = self.consolidated.borrow_mut();
                    let model = cache.entry(None).or_insert_with(|| self.consolidated(None));
                    let base = model.base.as_ref().unwrap_or(&self.defaults);
                    for (key, value) in &base.contents {
                        if !model.policy.contains_key(key) {
                            insert_context_key("config", key, value, &mut keys);
                        }
                    }
                    insert_context_keys("config", &model.policy, &mut keys);
                }
                Arc::new(keys)
            })
            .clone()
    }

    /// `inspect(key, overrides)`, the layers MainThreadConfiguration and `updateValue` decide a write target from.
    pub fn inspect(&self, key: &str, overrides: &Overrides) -> Inspected {
        let layer = |model: Option<&ConfigurationModel>| {
            let Some(model) = model else { return Layer::default() };
            let override_value = overrides.override_identifier.and_then(|identifier| model.get_override_value(Some(key), identifier));
            let value = match overrides.override_identifier {
                Some(identifier) => model.override_for(identifier).get_value(Some(key)),
                None => model.get_value(Some(key)),
            };
            Layer { value, override_value }
        };
        Inspected {
            value: self.get_value(Some(key), overrides),
            default_value: layer(Some(&self.defaults)).value,
            policy_value: self.policy.get_value(Some(key)),
            application: layer((!self.application.keys.is_empty()).then_some(&self.application)),
            user_local: layer(Some(&self.local_user)),
            workspace: layer(self.has_workspace.then_some(&self.workspace)),
            workspace_folder: layer(self.folder_model_for(overrides.resource)),
            layout: layer(Some(&self.layout)),
        }
    }

    /// Borrow the two workspace layers of `inspect` without language overrides. An explicit null in
    /// the closest folder masks the workspace value, just like any other value.
    pub fn folder_or_workspace_value(&self, key: &str, resource: &Path) -> Option<&Value> {
        let folder = self.folder_model_for(Some(resource));
        let workspace = self.has_workspace.then_some(&self.workspace);
        [folder, workspace].into_iter().flatten().find_map(|model| get_configuration_value(&model.contents, key))
    }

    /// `getConsolidatedConfigurationModel`: defaults, then application, user, workspace, the folder the resource is in and
    /// the active named layout, then the `[language]` block, then the policy values. Upstream merges the layout into the
    /// workspace model and again over a folder's (`getLayoutConfigurationBelowMemory`): it wins over both, and the
    /// memory layer over it, which the port has not.
    fn consolidated(&self, folder: Option<usize>) -> Consolidated {
        let layers = [Some(&self.application), Some(&self.local_user), Some(&self.workspace), folder.map(|i| &self.folders[i].1), Some(&self.layout)];
        let mut layers = layers.into_iter().flatten().filter(|model| !model.keys.is_empty()).peekable();
        let base = layers.peek().is_some().then(|| self.defaults.merge_for_read(layers));
        let mut policy = Map::new();
        let model = base.as_ref().unwrap_or(&self.defaults);
        Consolidated::apply_policy(model, &mut policy, &self.policy);
        let languages = model.overrides.iter().filter(|o| !o.contents.is_empty()).flat_map(|o| &o.identifiers).map(|id| (id.clone(), None)).collect();
        Consolidated { base, policy, languages }
    }

    /// `getFolderConfigurationModelForResource`: the model of the folder closest to the resource.
    fn folder_model_for(&self, resource: Option<&Path>) -> Option<&ConfigurationModel> {
        self.folder_for(resource).map(|i| &self.folders[i].1)
    }

    fn folder_for(&self, resource: Option<&Path>) -> Option<usize> {
        let resource = resource?;
        // max_by_key takes the last tie. Reverse so equivalent paths use the first entry, as compare_and_update_folder does.
        self.folders.iter().enumerate().rev().filter(|(_, (folder, _))| resource.starts_with(folder)).max_by_key(|(_, (folder, _))| folder.components().count()).map(|(i, _)| i)
    }

    /// `compareAndUpdatePolicyConfiguration`.
    pub fn compare_and_update_policy(&mut self, policy: ConfigurationModel) -> Change {
        let change = compare(Some(&self.policy), Some(&policy));
        if !change.keys.is_empty() {
            self.policy = policy;
            self.layers_changed();
        }
        change
    }

    /// `compareAndUpdateApplicationConfiguration`. The change compares the raw files, so a model parsed with other
    /// scopes or exclusions from the same file is taken even when it reports no change.
    pub fn compare_and_update_application(&mut self, application: ConfigurationModel) -> Change {
        let change = compare(Some(&self.application), Some(&application));
        self.application = application;
        self.layers_changed();
        change
    }

    /// `compareAndUpdateLocalUserConfiguration`.
    pub fn compare_and_update_local_user(&mut self, user: ConfigurationModel) -> Change {
        let change = compare(Some(&self.local_user), Some(&user));
        self.local_user = user;
        self.layers_changed();
        change
    }

    /// `compareAndUpdateFolderConfiguration`; in a folder window (`single_folder`) the folder model is also the
    /// workspace model, as `onWorkspaceFolderConfigurationChanged` does for WorkbenchState.FOLDER.
    pub fn compare_and_update_folder(&mut self, folder: &Path, folder_model: ConfigurationModel, single_folder: bool) -> Change {
        let Some((_, current)) = self.folders.iter_mut().find(|(path, _)| path == folder) else { return Change::default() };
        let folder_change = compare(Some(current), Some(&folder_model));
        if !folder_change.keys.is_empty() {
            *current = folder_model.clone();
            self.layers_changed();
        }
        if !single_folder {
            return folder_change;
        }
        merge_changes(&[folder_change, self.compare_and_update_workspace(folder_model)])
    }

    /// `compareAndUpdateWorkspaceConfiguration`.
    pub fn compare_and_update_workspace(&mut self, workspace: ConfigurationModel) -> Change {
        let change = compare(Some(&self.workspace), Some(&workspace));
        if !change.keys.is_empty() {
            self.workspace = workspace;
            self.layers_changed();
        }
        change
    }

    /// `compareAndUpdateLayoutConfiguration`.
    pub fn compare_and_update_layout(&mut self, layout: ConfigurationModel) -> Change {
        let change = compare(Some(&self.layout), Some(&layout));
        if !change.keys.is_empty() {
            self.layout = layout;
            self.layers_changed();
        }
        change
    }

    /// `toData()`: the `IConfigurationData` `$initializeConfiguration` and `$acceptConfigurationChanged` carry.
    pub fn to_data(&self) -> Value {
        let empty = ConfigurationModel::default().to_json();
        let folders: Vec<Value> = self.folders.iter().map(|(folder, model)| json!([file_uri(folder), model.to_json()])).collect();
        json!({
            "defaults": self.defaults.to_json(),
            "policy": self.policy.to_json(),
            "application": self.application.to_json(),
            "userLocal": self.local_user.to_json_with_raw(),
            "userRemote": empty,
            "workspace": self.workspace.to_json(),
            "folders": folders,
            "layout": self.layout.to_json(),
        })
    }
}

/// The settings below `prefix` as `prefix.<section>.<key>` context keys, one per value that is not an object.
pub(crate) fn insert_context_keys(prefix: &str, sections: &serde_json::Map<String, Value>, context: &mut HashMap<String, Value>) {
    for (key, value) in sections {
        insert_context_key(prefix, key, value, context);
    }
}

fn insert_context_key(prefix: &str, key: &str, value: &Value, context: &mut HashMap<String, Value>) {
    let key = format!("{prefix}.{key}");
    match value {
        Value::Object(children) => insert_context_keys(&key, children, context),
        value => drop(context.insert(key, value.clone())),
    }
}
/// `UriComponents` of a `file:` URI, as the extension host revives it.
fn file_uri(path: &Path) -> Value {
    json!({ "$mid": 1, "scheme": "file", "authority": "", "path": path.to_string_lossy(), "query": "", "fragment": "" })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ParseFilter, parse_content};
    use crate::registry::Registry;

    fn model(data: Value) -> ConfigurationModel {
        parse_content(&data.to_string(), None, &ParseFilter::default()).model
    }

    #[test]
    fn consolidated_shares_the_folder_tree_across_languages() {
        let folder = PathBuf::from("folder");
        let file = folder.join("source");
        let user = parse_content(
            r#"{"editor.user":1,"hidden":true,"[rust]":{"editor.size":3,"editor.policy":1,"tree":[1],"extra":7}}"#,
            Some(&Registry::default()),
            &ParseFilter { exclude: vec!["hidden".into()], ..Default::default() },
        ).model;
        let mut config = Configuration {
            defaults: model(json!({"tree.child": true, "editor.size": 1, "other": 2, "[rust][js]": {"editor.size": 2}, "[empty]": {}})),
            application: model(json!({"app": 1})),
            local_user: user,
            workspace: model(json!({"level": "workspace"})),
            folders: vec![(folder, model(json!({"level": "folder", "folder": 1})))],
            layout: model(json!({"level": "layout"})),
            policy: model(json!({"editor.policy": 9, "forced": true})),
            ..Default::default()
        };
        let merged = config.defaults.merge(&[config.application.clone(), config.local_user.clone(), config.workspace.clone(), config.folders[0].1.clone(), config.layout.clone()]);
        for language in [None, Some("rust"), Some("js"), Some("empty"), Some("unregistered")] {
            let overrides = Overrides { resource: Some(&file), override_identifier: language };
            let mut reference = language.map_or_else(|| merged.clone(), |id| merged.override_for(id));
            for key in &config.policy.keys {
                reference.set_value(key, config.policy.get_value(Some(key)).unwrap());
            }
            assert_eq!(config.get_value(None, &overrides).unwrap().to_string(), Value::Object(reference.contents.clone()).to_string());
            for key in ["tree.child", "tree.0", "editor", "editor.size", "editor.policy", "level", "hidden", "extra", "other"] {
                assert_eq!(config.get_value(Some(key), &overrides), reference.get_value(Some(key)), "{language:?} {key}");
            }
        }
        {
            let cache = config.consolidated.borrow();
            assert_eq!(cache.len(), 1);
            let folder = &cache[&Some(0)];
            assert!(folder.base.as_ref().unwrap().keys.is_empty());
            assert_eq!(folder.languages.len(), 2);
            assert!(!folder.languages["rust"].as_ref().unwrap().contains_key("other"));
        }
        assert_eq!(config.context_keys()["config.editor.policy"], 9);
        config.compare_and_update_policy(model(json!({"editor.policy": 10})));
        assert!(config.consolidated.borrow().is_empty());
        assert_eq!(config.context_keys()["config.editor.policy"], 10);
        let rust = Overrides { resource: Some(&file), override_identifier: Some("rust") };
        assert_eq!(config.get_value(Some("editor.policy"), &rust), Some(json!(10)));
    }

    #[test]
    fn equivalent_folder_paths_read_the_same_layer_that_was_updated() {
        let folder = PathBuf::from("folder/nested");
        let file = folder.join("source");
        let mut config = Configuration {
            folders: vec![(PathBuf::from("folder/./nested"), model(json!({"level": "first"}))), (folder.clone(), model(json!({"level": "stale"})))],
            has_workspace: true,
            ..Default::default()
        };
        let overrides = Overrides { resource: Some(&file), override_identifier: None };
        config.compare_and_update_folder(&folder, model(json!({"level": "new"})), false);
        assert_eq!(config.get_value(Some("level"), &overrides), Some(json!("new")));
        assert_eq!(config.inspect("level", &overrides).workspace_folder.value, Some(json!("new")));
    }

    #[test]
    fn consolidated_indexes_only_nonempty_languages_and_builds_sections_on_demand() {
        let config = Configuration { defaults: model(json!({"k": 1, "[empty]": {}, "[rust][js]": {"k": 2}})), ..Default::default() };
        for id in ["other", "empty", "another", "other"] {
            assert_eq!(config.get_value(Some("k"), &Overrides { override_identifier: Some(id), ..Default::default() }), Some(json!(1)));
        }
        {
            let cache = config.consolidated.borrow();
            let languages = &cache[&None].languages;
            assert_eq!(languages.len(), 2);
            assert!(languages.values().all(Option::is_none));
        }
        assert_eq!(config.get_value(Some("k"), &Overrides { override_identifier: Some("rust"), ..Default::default() }), Some(json!(2)));
        let cache = config.consolidated.borrow();
        let languages = &cache[&None].languages;
        assert!(languages["rust"].is_some());
        assert!(languages["js"].is_none());
    }
}
