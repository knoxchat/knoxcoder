// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Starting a view, the configuration and its profiles (`gui/controller/config.ts`).

use std::sync::Arc;

use indexmap::IndexMap;
use knox_types::protocol::core::*;
use knox_types::protocol::host::SetGuiLanguage;
use knox_types::{AgentProfile, ConfigValidationError, ModelRole, ReasoningEffortPrefs, ToolSetting, UiKnoxConfig};
use knox_util::i18n::Language;
use serde_json::{Map, Value};

use super::{Controller, LOG};
use crate::host::Scope;
use crate::input::commands::{with_builtin_commands, with_default_providers};
use crate::persist::{self, Draft, LastActive, keys};
use crate::settings::{profile_config, profile_defaults, rules};
use crate::state::chat::PermissionReason;
use crate::state::models::ROLES;
use crate::state::settings::{JevModel, ToolbarPosition};
use crate::state::{Route, SettingsTab, State};

#[derive(Default)]
pub(super) struct Work {
    /// The ids of the profiles, once they are known.
    profiles: Option<Vec<String>>,
    /// The one that the core heard of last, and whose preferences are loaded.
    reported_profile: Option<Option<String>>,
    /// The mode that a session starts in was applied; the user may have changed it since.
    permission_applied: bool,
}

/// What the user chose here goes before what is on disk. The second value: the disk has nothing yet, so write it.
fn merge_efforts(
    disk: ReasoningEffortPrefs,
    local: (Option<String>, IndexMap<String, String>),
    model: &str,
) -> (Option<String>, IndexMap<String, String>, bool) {
    let is_new = disk.by_model.is_empty() && disk.last_effort.is_none() && (!local.1.is_empty() || local.0.is_some());
    let mut by_model = disk.by_model;
    by_model.extend(local.1);
    let last = by_model.get(model).cloned().or(local.0).or(disk.last_effort);
    (last, by_model, is_new)
}

impl State {
    /// The configuration as the core loaded it. `applies_permission`: the mode for a new session counts too.
    pub(super) fn apply_config(&mut self, config: UiKnoxConfig, errors: Vec<ConfigValidationError>, applies_permission: bool) {
        let UiKnoxConfig { ui, experimental, mut models_by_role, mut selected_model_by_role, tools, models, .. } = config;
        let (ui, experimental) = (ui.unwrap_or_default(), experimental.unwrap_or_default());

        let chosen = [ModelRole::Chat, ModelRole::Edit, ModelRole::Apply].into_iter().find_map(|role| selected_model_by_role.swap_remove(&role).flatten());
        let first = models.first().map(|model| model.title.clone());
        let selected = chosen.map(|model| model.title).or(first).or_else(|| self.models.selected.clone()).filter(|title| !title.is_empty());
        self.models.by_role =
            ROLES.into_iter().map(|role| (role, models_by_role.swap_remove(&role).filter(|own| !own.is_empty()).unwrap_or_else(|| models.clone()))).collect();
        self.models.selected_by_role = selected.iter().flat_map(|title| ROLES.map(|role| (role, title.clone()))).collect();
        self.models.models = models;
        self.models.selected = selected;
        self.models.refresh_capabilities();
        self.models.reasoning_effort = self.models.refresh_effort().or(self.models.reasoning_effort.take());

        for tool in &tools {
            self.tools.settings.entry(tool.name().into()).or_insert(ToolSetting::AllowedWithoutPermission);
        }
        self.tools.tools = tools;

        let settings = &mut self.settings;
        settings.slash_commands = with_builtin_commands(&config.slash_commands);
        settings.rules = rules(&config.rules.unwrap_or_default());
        settings.context_providers = with_default_providers(&config.context_providers);
        settings.default_context =
            experimental.default_context.unwrap_or_default().into_iter().map(|provider| provider.name).filter(|name| !name.is_empty()).collect();
        settings.show_session_tabs = ui.show_session_tabs == Some(true);
        settings.font_size = ui.font_size.unwrap_or(settings.font_size);
        settings.code_wrap = ui.code_wrap == Some(true);
        settings.toolbar_position = if ui.code_block_toolbar_position.as_deref() == Some("bottom") { ToolbarPosition::Bottom } else { ToolbarPosition::Top };
        settings.show_chat_scrollbar = ui.show_chat_scrollbar == Some(true);
        settings.auto_name_sessions = config.disable_session_titles != Some(true);
        settings.render_markdown = ui.display_raw_markdown != Some(true);
        let profile = experimental.agent_profile_setting.or(experimental.agent_profile);
        let defaults = profile_defaults(profile.unwrap_or(AgentProfile::Default));
        settings.agent_profile = profile.unwrap_or(settings.agent_profile);
        settings.agent_max_steps = experimental.agent_max_steps.unwrap_or(defaults.max_steps);
        settings.agent_doom_loop_threshold = experimental.agent_doom_loop_threshold.unwrap_or(defaults.doom_loop_threshold);
        settings.agent_view_subdirectory_max_files = experimental.agent_view_subdirectory_max_files.unwrap_or(settings.agent_view_subdirectory_max_files);
        let jev = experimental.jev.unwrap_or_default();
        settings.jev_enabled = jev.enabled == Some(true);
        settings.jev_model = JevModel::from_configured(&jev.model.unwrap_or_default());
        settings.prompt_path = experimental.prompt_path.unwrap_or_else(|| std::mem::take(&mut settings.prompt_path));
        settings.policy.update(experimental.agent_policy.as_ref());
        settings.errors = errors;

        self.sessions.tabs = self.sessions.pruned_tabs(&self.chat.session_id);
        if let Some(permission) = experimental.session_permission.filter(|_| applies_permission) {
            self.chat.permission_mode = permission.mode;
            self.chat.permission_reason = Some(match permission.reason.as_str() {
                "saved" => PermissionReason::Saved,
                "setting" => PermissionReason::Setting,
                _ => PermissionReason::Default,
            });
        }
    }
}

impl Controller {
    /// Loads what the view shows. Whatever fails is missing until it is asked for again.
    pub(super) async fn setup(self: &Arc<Self>) {
        if self.store.read(|state| state.locked_route) == Some(Route::CheckpointGraph) {
            let session_id = self.host.chat_session().unwrap_or_default();
            self.store.update(|state| state.checkpoints.chat_session_id = session_id);
        }
        self.reload_config().await;
        match self.ask(ConfigListProfiles {}).await {
            Ok(profiles) => self.apply_profiles(profiles),
            Err(error) => LOG.debug(format!("No profiles: {error:#}")),
        }
        if self.store.read(State::is_dedicated) {
            self.setup_page().await;
        } else {
            self.setup_chat().await;
        }
        self.run(|this| async move { this.load_knox_chat_models().await });
        self.store.update(|state| state.setup_complete = true);
    }

    async fn setup_page(self: &Arc<Self>) {
        self.post_language();
        let route = self.store.read(|state| state.route);
        if matches!(route, Route::Memory | Route::CheckpointGraph) {
            self.run(|this| async move { this.load_memory_mode().await });
            self.run(|this| async move { this.load_recipe_settings().await });
        }
        self.opened_route().await;
    }

    async fn setup_chat(self: &Arc<Self>) {
        self.resolve_workspace().await;
        self.refresh_sessions().await;
        let workspace = |key: &str| self.host.stored(Scope::Workspace, key);
        let last = LastActive::from_storage(workspace(keys::LAST_ACTIVE_SESSION).as_deref());
        let directory = self.workspace();
        let session = self.store.read(|state| persist::startup_session(&directory, last.as_ref(), &state.sessions.list).map(String::from));
        if let Some(id) = session {
            let overlay = self.store.read(|state| state.overlay);
            self.load_session(&id, true).await;
            // What a crash kept from the session file.
            let draft = Draft::from_storage(workspace(keys::DRAFT_SESSION).as_deref());
            self.store.update(|state| {
                if let Some(draft) = draft.filter(|draft| draft.session_id == state.chat.session_id && !draft.history.is_empty()) {
                    state.chat.history.set(draft.history);
                    if !draft.title.is_empty() {
                        state.chat.title = draft.title;
                    }
                }
                state.overlay = overlay;
            });
        }
        self.post_language();
        self.announce_session();
        self.post_agent_mode();
        self.run(|this| async move { this.refresh_git(false).await });
        self.run(|this| async move { this.refresh_jobs().await });
        self.run(|this| async move { this.load_memory_mode().await });
        self.run(|this| async move { this.load_recipe_settings().await });
        self.run(|this| async move { this.load_efforts().await });
        self.run(|this| async move { this.load_org_board().await });
        self.run(|this| async move { this.poll_git().await });
    }

    pub(super) async fn reload_config(self: &Arc<Self>) {
        match self.ask(ConfigGetSerializedProfileInfo {}).await {
            Ok(profile) => self.apply_config(profile),
            Err(error) => LOG.warn(format!("The configuration could not be loaded: {error:#}")),
        }
    }

    pub(super) fn apply_config(self: &Arc<Self>, profile: SerializedProfile) {
        let result = profile.result;
        let errors = result.as_ref().and_then(|result| result.errors.clone()).unwrap_or_default();
        // A broken configuration leaves the last one, and says why.
        let Some(config) = result.and_then(|result| result.config) else {
            self.store.update_if(|state| errors != std::mem::replace(&mut state.settings.errors, errors.clone()));
            return self.select_profile(profile.profile_id);
        };
        let has_permission = config.experimental.as_ref().is_some_and(|experimental| experimental.session_permission.is_some());
        let is_saved = persist::saved_permission(self.host.stored(Scope::Workspace, keys::WORKSPACE_PERMISSION).as_deref()).is_some();
        let applies = has_permission && !is_saved && !std::mem::replace(&mut self.work().config.permission_applied, true);
        self.store.update(|state| state.apply_config(config, errors, applies));
        self.select_profile(profile.profile_id);
    }

    pub(super) fn apply_profiles(self: &Arc<Self>, list: ProfileList) {
        self.work().config.profiles = Some(list.profiles.unwrap_or_default().into_iter().map(|profile| profile.id).collect());
        self.select_profile(list.selected_profile_id);
    }

    /// Uses the profile `id`, or the first one when there is none with this id. Its marked commands come with it.
    fn select_profile(self: &Arc<Self>, id: Option<String>) {
        let known = self.work().config.profiles.clone();
        let Some(id) = known.map(|profiles| persist::resolve_profile(&profiles, id.as_deref()).map(String::from)) else {
            // Until the list is known, the id only says whose models are shown.
            return self.store.update_if(|state| id.is_some() && id != std::mem::replace(&mut state.settings.profile_id, id.clone()));
        };
        if self.store.read(|state| state.settings.profile_id == id) && self.work().config.reported_profile == Some(id.clone()) {
            return;
        }
        self.work().config.reported_profile = Some(id.clone());
        let preferences = id.as_deref().map(|id| self.load_preferences(id));
        self.store.update(|state| {
            state.settings.profile_id = id.clone();
            if let Some(preferences) = preferences {
                (state.settings.bookmarked_commands, state.settings.recent_commands) = (preferences.bookmarked, preferences.recent);
            }
        });
        self.post(DidChangeSelectedProfile { id });
    }

    /// Switches the UI's language, in every view.
    pub fn set_language(&self, language: Language) {
        self.store.update(|state| state.language = language);
        self.host.store(Scope::Profile, keys::LANGUAGE, Some(language.code()));
        self.post_language();
    }

    fn post_language(&self) {
        let language = self.store.read(|state| state.language);
        self.post(SetGuiLanguage { language: language.code().into() });
    }

    /// Writes settings to the configuration that all profiles share.
    pub fn update_shared_config(&self, values: Map<String, Value>) {
        self.post(ConfigUpdateSharedConfig { values });
    }

    pub fn set_agent_profile(&self, profile: AgentProfile) {
        self.store.update(|state| {
            state.settings.agent_profile = profile;
            if profile != AgentProfile::Auto {
                state.settings.agent_doom_loop_threshold = profile_defaults(profile).doom_loop_threshold;
            }
        });
        self.update_shared_config(profile_config(profile));
    }

    pub(super) async fn load_memory_mode(&self) {
        match self.ask(BrainGetConfig {}).await {
            Ok(config) => {
                let mode = config.get("config").unwrap_or(&config).get("memory_mode").and_then(Value::as_str);
                if let Some(mode) = mode {
                    self.store.update(|state| state.memory.mode = mode.into());
                }
            }
            Err(error) => LOG.debug(format!("No memory mode: {error:#}")),
        }
    }

    async fn load_efforts(&self) {
        let prefs = match self.ask(GetReasoningEffortPrefs {}).await {
            Ok(prefs) => prefs,
            Err(error) => return LOG.debug(format!("No reasoning efforts: {error:#}")),
        };
        let write = self.store.update(|state| {
            let models = &mut state.models;
            let local = (models.reasoning_effort.clone(), std::mem::take(&mut models.reasoning_effort_by_model));
            let (last, by_model, is_new) = merge_efforts(prefs, local, models.title());
            (models.reasoning_effort, models.reasoning_effort_by_model) = (last, by_model);
            is_new
                .then(|| UpdateReasoningEffortPrefs { last_effort: models.reasoning_effort.clone(), by_model: Some(models.reasoning_effort_by_model.clone()) })
        });
        if let Some(prefs) = write {
            self.post(prefs);
        }
    }

    pub fn set_settings_tab(self: &Arc<Self>, tab: SettingsTab) {
        self.store.update(|state| state.settings.tab = tab);
        match tab {
            SettingsTab::Models => {
                self.post(ConfigRefreshProfiles {});
                if self.store.read(State::is_dedicated) {
                    self.load_catalogs();
                }
            }
            SettingsTab::Department => _ = self.run(|this| async move { this.load_org_settings().await }),
            _ => {}
        }
    }
}
