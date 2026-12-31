// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Choosing, adding and removing models, and signing in to their providers (`gui/controller/models.ts`).

use std::collections::HashSet;
use std::sync::Arc;

use knox_types::protocol::core::{
    ConfigAddModel, ConfigDeleteModel, ConfigOpenProfile, ConfigRefreshProfiles, ConfigUpdateSelectedModel, UpdateReasoningEffortPrefs,
};
use knox_types::protocol::host::*;
use knox_types::protocol::oauth::{KnoxOAuthStatus, OpenRouterOAuthStatus};
use knox_types::protocol::turn::SetAgentMode;
use knox_types::{ModelDescription, ModelRole};
use knox_util::{hosts, js};

use super::{Controller, LOG};
use crate::chrome::OPEN_SETTINGS_COMMAND;
use crate::models::KnownModel;
use crate::models::add::{Preset, Provider, unique_title};
use crate::models::capabilities::effort_keys;
use crate::models::catalog::{apply_alias_prices, fallback_models, parse_models};
use crate::state::models::{AddModel, Catalog, CatalogModel, CatalogProvider, ModelsState, ROLES};
use crate::state::{ChatMode, Overlay, Route, SettingsTab, State};

#[derive(Default)]
pub(super) struct Work {
    /// Provider and id of the models that are being added, so that a double click adds one.
    connecting: HashSet<(String, String)>,
    /// The lists that were asked for because a configured model needs them.
    used_catalogs: HashSet<CatalogProvider>,
}

impl ModelsState {
    /// What the selected model can do. Tools stay as they were while nothing is known about the model.
    pub(super) fn refresh_capabilities(&mut self) {
        let Some(model) = self.selected_model() else { return };
        let known = self.capabilities(model);
        let (images, web_search, tools) = (known.images(), known.web_search(), known.tools());
        (self.images_supported, self.web_search_supported) = (images, web_search);
        self.tools_supported = tools.unwrap_or(self.tools_supported);
    }

    /// The efforts of the selected model and the one to use, if it has any.
    pub(super) fn refresh_effort(&mut self) -> Option<String> {
        let known = self.selected_model().map(|model| self.capabilities(model));
        let efforts = known.and_then(|known| known.efforts()).map_or_else(Vec::new, |efforts| efforts.allowed);
        let effort = known.and_then(|known| known.effort(&self.reasoning_effort_by_model, self.reasoning_effort.as_deref()));
        self.thinking_placeholder = known.is_some_and(|known| known.thinking_placeholder());
        self.reasoning_efforts = efforts;
        effort
    }

    /// Shows a model that was just added until the configuration comes back with it.
    fn remember(&mut self, model: ModelDescription) {
        if self.connected(&model.provider, &model.model).is_none() {
            let mut models = self.choices().to_vec();
            models.push(model);
            self.by_role.insert(ModelRole::Chat, models.clone());
            self.models = models;
        }
    }

    fn catalog_mut(&mut self, provider: CatalogProvider) -> &mut Catalog {
        match provider {
            CatalogProvider::KnoxChat => &mut self.knox_chat,
            CatalogProvider::OpenRouter => &mut self.open_router,
        }
    }
}

/// The first of every id.
fn unique(models: impl IntoIterator<Item = CatalogModel>) -> Vec<CatalogModel> {
    let mut seen = HashSet::new();
    models.into_iter().filter(|model| seen.insert(model.model.clone())).collect()
}

impl Controller {
    /// Switches between Agent and Edit. Not while a turn runs; Edit starts in a new session.
    pub async fn set_mode(self: &Arc<Self>, mode: ChatMode) {
        let (current, is_streaming, has_history) = self.store.read(|state| (state.chat.mode, state.chat.is_streaming, !state.chat.history.is_empty()));
        if current == mode || is_streaming {
            return;
        }
        if current == ChatMode::Edit {
            return self.exit_edit_mode(true).await;
        }
        self.store.update(|state| state.chat.mode = mode);
        if has_history {
            return self.new_session(false, true).await;
        }
        self.post_agent_mode();
    }

    /// The core works like the agent, or not, as this session does.
    pub(super) fn post_agent_mode(&self) {
        let (active, session_id) = self.store.read(|state| (state.chat.mode == ChatMode::Agent, state.chat.session_id.clone()));
        self.post(SetAgentMode { active, session_id: Some(session_id) });
    }

    /// Uses `title` for everything the session does. `None` leaves the choice to the configuration.
    pub fn select_model(&self, title: Option<&str>) {
        let (profile_id, efforts) = self.store.update(|state| {
            let models = &mut state.models;
            match title {
                Some(title) => {
                    models.selected_by_role.extend(ROLES.map(|role| (role, title.to_string())));
                    models.selected = Some(title.into());
                    models.refresh_capabilities();
                    models.reasoning_effort = models.refresh_effort();
                }
                None => models.selected_by_role.clear(),
            }
            let effort = models.reasoning_effort.clone().filter(|_| title.is_some());
            (state.settings.profile_id.clone().unwrap_or_default(), effort)
        });
        self.post(ConfigUpdateSelectedModel { profile_id, role: Some(ModelRole::Chat), title: title.map(Into::into) });
        if let Some(effort) = efforts {
            self.set_reasoning_effort(&effort);
        }
    }

    /// The next or the previous model of the picker.
    pub fn cycle_model(&self, forward: bool) {
        let next = self.store.read(|state| state.models.next(forward).map(|model| model.title.clone()).filter(|title| title != state.models.title()));
        if let Some(title) = next {
            self.select_model(Some(&title));
        }
    }

    pub fn delete_model(&self, title: &str) {
        self.post(ConfigDeleteModel { title: title.into() });
    }

    /// Sets the effort for the selected model and for models without one of their own.
    pub fn set_reasoning_effort(&self, effort: &str) {
        let by_model = self.store.update(|state| {
            let models = &mut state.models;
            let title = models.title().to_string();
            let keys = models.selected_model().map_or_else(|| if title.is_empty() { Vec::new() } else { vec![title] }, effort_keys);
            models.reasoning_effort_by_model.extend(keys.into_iter().map(|key| (key, effort.to_string())));
            models.reasoning_effort = Some(effort.into());
            models.reasoning_effort_by_model.clone()
        });
        self.post(UpdateReasoningEffortPrefs { last_effort: Some(effort.into()), by_model: Some(by_model) });
    }

    /// Opens a page in the place of the chat, or the chat again.
    pub fn show_page(&self, route: Route) {
        self.store.update(|state| state.navigate(route.path(), false));
    }

    /// Opens a panel above the composer, or closes it when it is open.
    pub fn toggle_overlay(&self, overlay: Option<Overlay>) {
        self.store.update(|state| state.toggle_overlay(overlay));
        if overlay == Some(Overlay::Models) {
            self.post(ConfigRefreshProfiles {});
        }
    }

    /// Asks for the lists that tell something about the configured models, once. Whoever has other models asks Knox and OpenRouter for nothing.
    pub(super) fn load_used_catalogs(self: &Arc<Self>) {
        let (knox, open_router) = self.store.read(|state| {
            let has = |is_of: fn(&ModelDescription) -> bool| state.models.models.iter().any(is_of);
            (has(hosts::is_of_knox) || has(hosts::is_named_as_in_lists), has(hosts::is_of_openrouter))
        });
        let is_new = |catalog| self.work().models.used_catalogs.insert(catalog);
        if knox && is_new(CatalogProvider::KnoxChat) {
            self.run(|this| async move { this.load_knox_chat_models().await });
        }
        if open_router && is_new(CatalogProvider::OpenRouter) {
            self.run(|this| async move { this.load_open_router_models().await });
        }
    }

    /// Until somebody asks for the list of Knox Chat, the one that is part of Knox has to do.
    pub(super) fn use_built_in_models(&self) {
        if self.store.read(|state| state.models.knox_chat.models.is_empty() && !state.models.knox_chat.loading) {
            let models = fallback_models();
            let known = models.iter().map(KnownModel::from).collect();
            self.set_catalog(CatalogProvider::KnoxChat, models, Some(known));
        }
    }

    pub(super) fn load_catalogs(self: &Arc<Self>) {
        self.run(|this| async move { this.load_knox_status().await });
        self.run(|this| async move { this.load_open_router_status().await });
        self.run(|this| async move { this.load_knox_chat_models().await });
        self.run(|this| async move { this.load_open_router_models().await });
    }

    /// Shows the form that adds a model, in the Settings.
    pub fn open_add_model(self: &Arc<Self>) {
        self.store.update(|state| {
            state.models.add = AddModel { provider: state.models.add.provider, role: Some(ModelRole::Chat), bulk: true, ..AddModel::default() };
        });
        self.set_settings_tab(SettingsTab::Models);
        if self.store.read(|state| state.locked_route) != Some(Route::Config) {
            self.command(OPEN_SETTINGS_COMMAND);
        }
    }

    /// Opens the file that has the models.
    pub fn open_profile(&self) {
        self.post(ConfigOpenProfile { profile_id: self.store.read(|state| state.settings.profile_id.clone()) });
    }

    pub fn close_add_model(&self) {
        self.store.update(|state| state.models.add = AddModel { provider: state.models.add.provider, ..AddModel::default() });
    }

    pub(super) fn apply_knox_status(self: &Arc<Self>, status: KnoxOAuthStatus) {
        let is_connected = status.account.is_some();
        self.store.update(|state| state.models.knox_oauth = Some(status));
        if is_connected {
            self.run(|this| async move { this.load_knox_chat_models().await });
        }
    }

    pub(super) fn apply_open_router_status(self: &Arc<Self>, status: OpenRouterOAuthStatus) {
        let is_connected = status.account.is_some();
        self.store.update(|state| state.models.open_router_oauth = Some(status));
        if is_connected {
            self.run(|this| async move { this.load_open_router_models().await });
        }
    }

    async fn load_knox_status(self: &Arc<Self>) {
        match self.ask(KnoxOAuthStatusGet {}).await {
            Ok(status) => self.apply_knox_status(status),
            Err(error) => LOG.debug(format!("No sign-in status: {error:#}")),
        }
    }

    async fn load_open_router_status(self: &Arc<Self>) {
        match self.ask(OpenRouterOAuthStatusGet {}).await {
            Ok(status) => self.apply_open_router_status(status),
            Err(error) => LOG.debug(format!("No OpenRouter sign-in status: {error:#}")),
        }
    }

    pub fn start_sign_in(&self, provider: CatalogProvider) {
        match provider {
            CatalogProvider::KnoxChat => self.post(KnoxOAuthStart {}),
            CatalogProvider::OpenRouter => self.post(OpenRouterOAuthStart {}),
        }
    }

    pub fn cancel_sign_in(&self, provider: CatalogProvider) {
        match provider {
            CatalogProvider::KnoxChat => self.post(KnoxOAuthCancel {}),
            CatalogProvider::OpenRouter => self.post(OpenRouterOAuthCancel {}),
        }
    }

    pub fn sign_out(&self, provider: CatalogProvider) {
        match provider {
            CatalogProvider::KnoxChat => self.post(KnoxOAuthSignOut {}),
            CatalogProvider::OpenRouter => self.post(OpenRouterOAuthSignOut {}),
        }
    }

    fn is_loading_catalog(&self, provider: CatalogProvider) {
        self.store.update(|state| state.models.catalog_mut(provider).loading = true);
    }

    fn set_catalog(&self, provider: CatalogProvider, models: Vec<CatalogModel>, known: Option<Vec<KnownModel>>) {
        self.store.update(|State { models: state, .. }| {
            let catalog = state.catalog_mut(provider);
            (catalog.models, catalog.loading) = (models, false);
            if let Some(known) = known {
                catalog.known = known;
            }
            if provider == CatalogProvider::OpenRouter && !state.open_router.models.is_empty() {
                let (models, selected) = (&state.open_router.models, &state.open_router_selected);
                if !models.iter().any(|model| Some(&model.model) == selected.as_ref()) {
                    state.open_router_selected = Some(models[0].model.clone());
                }
            }
            // KN-371: what the selected model can do may only be known now.
            state.refresh_capabilities();
        });
    }

    pub(super) async fn load_knox_chat_models(&self) {
        self.is_loading_catalog(CatalogProvider::KnoxChat);
        let raw = match self.ask(KnoxListModels {}).await {
            Ok(raw) => raw,
            Err(error) => {
                LOG.debug(format!("No model list: {error:#}"));
                Vec::new()
            }
        };
        let known: Vec<_> = raw.iter().filter_map(KnownModel::parse).collect();
        let known = if known.is_empty() { fallback_models().iter().map(KnownModel::from).collect() } else { known };
        self.set_catalog(CatalogProvider::KnoxChat, unique(parse_models(&raw).into_iter().chain(fallback_models())), Some(known));
    }

    pub(super) async fn load_open_router_models(&self) {
        self.is_loading_catalog(CatalogProvider::OpenRouter);
        match self.ask(OpenRouterListModels {}).await {
            Ok(mut raw) => {
                apply_alias_prices(&mut raw);
                let known: Vec<_> = raw.iter().filter_map(KnownModel::parse).collect();
                let models = unique(parse_models(&raw).into_iter().filter(|model| !model.model.is_empty()));
                self.set_catalog(CatalogProvider::OpenRouter, models, Some(known).filter(|known| !known.is_empty()));
            }
            Err(error) => {
                LOG.debug(format!("No OpenRouter model list: {error:#}"));
                self.set_catalog(CatalogProvider::OpenRouter, Vec::new(), None);
            }
        }
    }

    /// Adds a model with the values of the form and selects it.
    pub async fn add_model(self: &Arc<Self>, provider: &Provider, preset: &Preset) {
        let model = self.store.read(|state| provider.configure(preset, &state.models.add.draft));
        self.connect(model).await;
    }

    /// Adds a model of a catalog, or selects it when it is there already.
    pub async fn add_catalog_model(self: &Arc<Self>, provider: &Provider, entry: &CatalogModel) {
        let model = self.store.read(|state| provider.configure_catalog_model(entry, &state.models.add.draft));
        self.connect(model).await;
    }

    async fn connect(self: &Arc<Self>, mut model: ModelDescription) {
        if let Some(title) = self.store.read(|state| state.models.connected(&model.provider, &model.model).map(|model| model.title.clone())) {
            return self.select_model(Some(&title));
        }
        let key = (model.provider.clone(), model.model.clone());
        let has_id = !model.model.is_empty();
        if has_id && !self.work().models.connecting.insert(key.clone()) {
            return;
        }
        model.title = self.store.read(|state| unique_title(&state.models.models, &model.title, &model.provider));
        if has_id {
            self.store.update(|state| state.models.remember(model.clone()));
        }
        let title = match self.ask(ConfigAddModel { model: model.clone(), role: Some("chat".into()) }).await {
            Ok(title) if !js::trim(&title).is_empty() => js::trim(&title).to_string(),
            Ok(_) => model.title,
            // The picker still switches; the configuration that comes back decides.
            Err(error) => {
                LOG.warn(format!("The model could not be saved: {error:#}"));
                model.title
            }
        };
        self.work().models.connecting.remove(&key);
        self.select_model(Some(&title));
        self.close_add_model();
        self.store.update(|state| state.navigate("/", false));
    }
}
