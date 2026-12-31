// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The profiles of the user and the config of the selected one.
//!
//! The profile `local` is `~/.knoxcoder/config.yaml`; each YAML file in `~/.knoxcoder/assistants` is another one.

use super::file::{config_file, parse_config};
use super::load::{Complete, KnoxConfig, Source, load};
use super::unroll::from_environment;
use crate::walk::{Options, walk};
use anyhow::{Context, Result};
use knox_types::protocol::core::{ProfileDescription, ProfileList};
use knox_types::{ConfigResult, ConfigValidationError, Ide, IdeSettings, UiKnoxConfig};
use knox_util::i18n::t;
use knox_util::log::Logger;
use knox_util::{global_context, paths, uri};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tokio::sync::watch;

const LOG: Logger = Logger("ConfigHandler");
const LOCAL: &str = "local";
/// Workspace folders, joined, to the profile that was selected in them.
const SELECTED: &str = "lastSelectedProfileForWorkspace";

/// The result of loading a profile.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Loaded {
    /// None when it could not be loaded; `errors` say why.
    pub config: Option<Arc<KnoxConfig>>,
    pub errors: Vec<ConfigValidationError>,
}

struct Profile {
    /// `local` or the URI of its file.
    id: String,
    title: String,
    file: PathBuf,
    /// The last result, until the next reload.
    loaded: Option<Arc<Loaded>>,
}

impl Profile {
    fn local() -> Self {
        Self { id: LOCAL.into(), title: "Knox".into(), file: paths::config_yaml(), loaded: None }
    }

    fn assistant(uri: String) -> Self {
        let file = uri::to_path(&uri);
        let name = std::fs::read_to_string(&file).map_err(anyhow::Error::from).and_then(|text| parse_config(&text));
        let title = match name {
            Ok(config) => config["name"].as_str().unwrap_or_default().to_string(),
            Err(error) => {
                LOG.error(format_args!("{}{uri}: {error:#}", t("failedToParseAssistantFile")));
                uri::basename(&uri)
            }
        };
        Self { id: uri, title, file, loaded: None }
    }

    fn describe(&self) -> ProfileDescription {
        let uri = if self.id == LOCAL { uri::from_path(&self.file) } else { self.id.clone() };
        let errors = self.loaded.as_ref().map(|loaded| loaded.errors.clone());
        ProfileDescription { id: self.id.clone(), title: self.title.clone(), errors, uri: Some(uri) }
    }
}

#[derive(Default)]
struct State {
    /// None until they are read.
    profiles: Option<Vec<Profile>>,
    selected: Option<String>,
    /// None = ask the editor.
    ide_settings: Option<IdeSettings>,
}

impl State {
    fn current(&mut self) -> Option<&mut Profile> {
        let selected = self.selected.as_ref()?;
        self.profiles.as_mut()?.iter_mut().find(|profile| profile.id == *selected)
    }

    fn list(&self) -> ProfileList {
        let profiles = self.profiles.as_ref().map(|profiles| profiles.iter().map(Profile::describe).collect());
        ProfileList { profiles, selected_profile_id: self.selected.clone() }
    }
}

pub struct ConfigHandler {
    ide: Arc<dyn Ide>,
    complete: Arc<dyn Complete>,
    state: Mutex<State>,
    /// Held while a config is loaded, so that all who ask meanwhile get the same one.
    loading: tokio::sync::Mutex<()>,
    configs: watch::Sender<Arc<Loaded>>,
    profiles: watch::Sender<ProfileList>,
}

impl ConfigHandler {
    /// Call [`Self::reload_profiles`] next; until then there is no config.
    pub fn new(ide: Arc<dyn Ide>, complete: Arc<dyn Complete>) -> Self {
        let (configs, profiles) = (watch::Sender::default(), watch::Sender::default());
        Self { ide, complete, state: Mutex::default(), loading: tokio::sync::Mutex::default(), configs, profiles }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Changes whenever the config is loaded again or another profile is selected.
    pub fn configs(&self) -> watch::Receiver<Arc<Loaded>> {
        self.configs.subscribe()
    }

    /// Changes whenever the profiles are read again.
    pub fn profile_changes(&self) -> watch::Receiver<ProfileList> {
        self.profiles.subscribe()
    }

    pub fn profiles(&self) -> ProfileList {
        self.state().list()
    }

    /// Finds the profiles, selects the one that was used in this workspace, or the first, and loads its config.
    pub async fn reload_profiles(&self) -> Result<()> {
        let folder = uri::from_path(&paths::assistants());
        let files = walk(&*self.ide, &folder, Options::default()).await;
        let assistants = files.into_iter().filter(|file| is_yaml(file)).map(Profile::assistant);
        let profiles: Vec<Profile> = std::iter::once(Profile::local()).chain(assistants).collect();
        let saved = selected_profiles().get(&self.workspace().await?).and_then(Value::as_str).map(str::to_string);
        let selected = saved.filter(|id| profiles.iter().any(|profile| profile.id == *id)).unwrap_or_else(|| LOCAL.into());
        let list = {
            let mut state = self.state();
            let loaded = state.profiles.take().into_iter().flatten().find(|profile| profile.id == LOCAL).and_then(|profile| profile.loaded);
            let mut profiles = profiles;
            profiles[0].loaded = loaded;
            state.profiles = Some(profiles);
            ProfileList { selected_profile_id: Some(selected.clone()), ..state.list() }
        };
        self.profiles.send_replace(list);
        self.select_profile(Some(selected)).await
    }

    /// Uses another profile in this workspace, from now on.
    pub async fn select_profile(&self, id: Option<String>) -> Result<()> {
        self.state().selected = id.clone();
        self.configs.send_replace(self.load().await);
        let workspace = self.workspace().await?;
        let mut selected = selected_profiles();
        selected.insert(workspace, id.into());
        global_context::update(SELECTED, selected.into());
        Ok(())
    }

    async fn workspace(&self) -> Result<String> {
        Ok(self.ide.workspace_dirs().await?.join("&"))
    }

    /// The config of the selected profile, loaded when it is not yet.
    pub async fn load(&self) -> Arc<Loaded> {
        self.load_current(false).await
    }

    /// Reads the config of the selected profile again.
    pub async fn reload(&self) -> Arc<Loaded> {
        let loaded = self.load_current(true).await;
        if loaded.config.is_some() {
            let mut state = self.state();
            let selected = state.selected.clone();
            for profile in state.profiles.iter_mut().flatten().filter(|profile| Some(&profile.id) != selected.as_ref()) {
                profile.loaded = None;
            }
        }
        self.configs.send_replace(loaded.clone());
        loaded
    }

    /// Takes new settings of the editor and loads the config again.
    pub async fn set_ide_settings(&self, settings: IdeSettings) -> Arc<Loaded> {
        self.state().ide_settings = Some(settings);
        self.reload().await
    }

    async fn load_current(&self, again: bool) -> Arc<Loaded> {
        let _loading = self.loading.lock().await;
        let (id, file, ide_settings) = {
            let mut state = self.state();
            let ide_settings = state.ide_settings.clone();
            let Some(profile) = state.current() else { return Arc::default() };
            match profile.loaded.clone().filter(|_| !again) {
                Some(loaded) => return loaded,
                None => (profile.id.clone(), profile.file.clone(), ide_settings),
            }
        };
        let loaded = match self.read(&id, file, ide_settings).await {
            Ok((config, errors)) => Loaded { config: Some(Arc::new(config)), errors },
            Err(error) => Loaded { config: None, errors: vec![ConfigValidationError { fatal: true, message: format!("{error:#}") }] },
        };
        let loaded = Arc::new(loaded);
        if let Some(profile) = self.state().profiles.iter_mut().flatten().find(|profile| profile.id == id) {
            profile.loaded = Some(loaded.clone());
        }
        loaded
    }

    async fn read(&self, id: &str, file: PathBuf, ide_settings: Option<IdeSettings>) -> Result<(KnoxConfig, Vec<ConfigValidationError>)> {
        let ide_settings = match ide_settings {
            Some(settings) => settings,
            None => self.ide.ide_settings().await?,
        };
        let file = if id == LOCAL { config_file()? } else { file };
        let source = Source { ide: &*self.ide, ide_settings: &ide_settings, profile: id, file: &file, secrets: &from_environment, complete: &*self.complete };
        load(source).await
    }

    /// The config for the UI.
    pub async fn for_ui(&self) -> ConfigResult<UiKnoxConfig> {
        let loaded = self.load().await;
        let config = loaded.config.as_ref().map(|config| config.for_ui());
        ConfigResult { config_load_interrupted: config.is_none(), config, errors: Some(loaded.errors.clone()) }
    }

    /// The config, or why there is none.
    pub async fn config(&self) -> Result<Arc<KnoxConfig>> {
        let loaded = self.load().await;
        let why = || loaded.errors.first().map_or_else(|| t("failedToLoadConfig"), |error| error.message.clone());
        loaded.config.clone().with_context(why)
    }

    /// Opens the file of a profile, or of the selected one.
    pub async fn open_profile(&self, id: Option<&str>) -> Result<()> {
        let list = self.profiles();
        let id = id.filter(|id| !id.is_empty()).or(list.selected_profile_id.as_deref());
        let profile = list.profiles.iter().flatten().find(|profile| Some(profile.id.as_str()) == id);
        if id == Some(LOCAL) {
            config_file()?;
        }
        match profile.and_then(|profile| profile.uri.as_deref()) {
            Some(uri) => self.ide.open_file(uri).await,
            None => Ok(()),
        }
    }
}

fn selected_profiles() -> serde_json::Map<String, Value> {
    match global_context::get(SELECTED) {
        Some(Value::Object(selected)) => selected,
        _ => serde_json::Map::new(),
    }
}

fn is_yaml(file: &str) -> bool {
    file.ends_with(".yaml") || file.ends_with(".yml")
}

/// Whether a file is a profile of the user, so that saving it changes the profiles.
pub fn is_assistant_file(uri: &str) -> bool {
    is_yaml(uri) && uri::to_path(uri).starts_with(paths::assistants())
}
