// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The config: the last step of loading it, which needs models and tools (`config/yaml/{loadYaml,models}.ts`), and what the UI asks about it
//! (`core/core/config.ts`, `wireConfigUpdates` and `loadSkillsIfChanged` in `startup.ts`).

use crate::Core;
use anyhow::Result;
use async_trait::async_trait;
use knox_agent::commands;
use knox_agent::context::providers;
use knox_config::config::model::AUTODETECT;
use knox_config::config::{Complete, KnoxConfig, Loaded, file, shared};
use knox_config::fetch::Guarded;
use knox_config::permissions::attach_session_permission;
use knox_config::policy::network;
use knox_config::prompts;
use knox_config::skills::{Skills, Sources};
use knox_llm::http::Http;
use knox_llm::{Jev, Models};
use knox_shell::jobs::{JobsOptions, ShellJobs};
use knox_tools::registry::{Offer, basic_tools};
use knox_types::protocol::core::{
    ConfigAddModel, ConfigAddPrompt, ConfigDeleteModel, ConfigGetSerializedProfileInfo, ConfigIdeSettingsUpdate, ConfigListProfiles, ConfigNewPromptFile,
    ConfigOpenProfile, ConfigRefreshProfiles, ConfigReload, ConfigUpdateSelectedModel, ConfigUpdateSharedConfig, DidChangeSelectedProfile,
    GetReasoningEffortPrefs, SerializedProfile, UpdateReasoningEffortPrefs,
};
use knox_types::protocol::events::UiEvent;
use knox_types::{AgentProfile, CompletionOptions, ConfigResult, ConfigValidationError, Ide, Llm, ModelDescription, ModelRole, UiKnoxConfig};
use knox_util::i18n::t;
use knox_util::log::Logger;
use knox_util::{global_context, hosts, paths};
use std::sync::Arc;
use tokio::sync::watch;
use tokio::task::spawn_blocking;

const LOG: Logger = Logger("Config");

/// Adds to a config what the crates above `knox_config` know: models, tools, context providers and commands.
pub struct Completion {
    pub ide: Arc<dyn Ide>,
    pub models: Models,
    pub jev: Jev,
    /// The background commands of the window, which take their settings from the config.
    pub jobs: ShellJobs,
    pub added: providers::Added,
}

impl Completion {
    /// The models of one entry: itself, or all that its provider lists.
    async fn models_of(&self, entry: ModelDescription, unique_id: &str) -> Result<Vec<ModelDescription>> {
        let model = self.models.from_description(entry.clone(), unique_id)?;
        if entry.model != AUTODETECT {
            return Ok(vec![entry]);
        }
        let names = model.list_models().await.unwrap_or_else(|error| {
            LOG.warn(format_args!("{}: {error:#}", t("errorWhileListingModels")));
            Vec::new()
        });
        let named = |name: String| {
            let options = CompletionOptions { model: Some(name.clone()), ..entry.completion_options.clone().unwrap_or_default() };
            ModelDescription { model: name.clone(), title: name, completion_options: Some(options), ..entry.clone() }
        };
        Ok(names.into_iter().filter(|name| name != AUTODETECT).map(named).collect())
    }
}

#[async_trait]
impl Complete for Completion {
    async fn complete(&self, config: &mut KnoxConfig, errors: &mut Vec<ConfigValidationError>) {
        let unique_id = self.ide.unique_id().await.unwrap_or_default();
        let mut models = Vec::new();
        for entry in std::mem::take(&mut config.settings.models) {
            let ModelDescription { title, model, provider, .. } = entry.clone();
            match self.models_of(entry, &unique_id).await {
                Ok(found) => models.extend(found),
                Err(error) => {
                    let message = format!("Failed to load model:\nName: {title}\nModel: {model}\nProvider: {provider}\n{error}");
                    errors.push(ConfigValidationError { fatal: false, message });
                }
            }
        }
        self.models.catalogs.enrich(&mut models).await;
        if models.iter().any(hosts::is_named_as_in_lists) {
            let catalogs = self.models.catalogs.clone();
            tokio::spawn(async move { tokio::join!(catalogs.knox.models(), catalogs.openrouter.models()) });
        }
        config.settings.models = models;
        providers::add_to_config(config, errors);
        config.settings.context_providers.extend(providers::descriptions(&self.added.all()));

        let is_systems = config.experimental().agent_profile == Some(AgentProfile::Systems) || config.workspace.is_some_and(|kind| kind.is_systems());
        config.settings.tools = Offer::new(is_systems, false, &*self.ide).await.select(basic_tools());

        let experimental = config.experimental();
        let options = JobsOptions { log_dir: experimental.agent_jobs_log_dir.clone(), await_timeout_ms: experimental.agent_jobs_await_timeout_ms };
        // The time limit of a tool is asked for without its context, and comes from the jobs of the process.
        ShellJobs::global().configure(options.clone());
        self.jobs.configure(options);
        let jev = experimental.jev.clone();
        self.jev.configure(jev.as_ref(), &config.settings.models.iter().collect::<Vec<_>>());
        commands::add_to_config(config);
    }
}

/// Reports a change that the UI does not wait for.
fn warn_on_error<T>(what: &str, result: Result<T>) {
    if let Err(error) = result {
        LOG.warn(format_args!("{what}: {error:#}"));
    }
}

pub(crate) fn serve(core: &Arc<Core>) {
    core.on(|core, request: ConfigAddModel| async move {
        let title = file::add_model(&request.model)?;
        if let Some(profile) = core.config.profiles().selected_profile_id.filter(|_| !title.is_empty()) {
            // Before the reload, which otherwise goes on with the model that was selected before.
            global_context::update_selected_model(&profile, ModelRole::Chat, Some(&title));
        }
        core.config.reload().await;
        Ok(title)
    });
    core.on(|core, request: ConfigDeleteModel| async move {
        file::delete_model(&request.title)?;
        core.config.reload().await;
        Ok(())
    });
    core.on(|core, request: ConfigAddPrompt| async move {
        file::add_prompt(&request.name, &request.description, &request.prompt)?;
        core.config.reload().await;
        Ok(())
    });
    core.on(|core, _: ConfigNewPromptFile| async move {
        let loaded = core.config.load().await;
        let folder = loaded.config.as_ref().and_then(|config| config.settings.experimental.as_ref()?.prompt_path.clone());
        prompts::create(&*core.ide, folder.as_deref()).await?;
        core.config.reload().await;
        Ok(())
    });
    core.on(|core, request: ConfigOpenProfile| async move { core.config.open_profile(request.profile_id.as_deref()).await });
    core.on(|core, _: ConfigReload| async move {
        core.config.reload().await;
        Ok(core.config_for_ui().await)
    });
    core.on(|core, request: ConfigIdeSettingsUpdate| async move {
        core.config.set_ide_settings(request.settings).await;
        Ok(())
    });
    core.on(|core, _: ConfigListProfiles| async move { Ok(core.config.profiles()) });
    core.on(|core, _: ConfigRefreshProfiles| async move { core.config.reload_profiles().await });
    core.on(|core, request: ConfigUpdateSharedConfig| async move {
        let values = shared::update(&request.values);
        core.config.reload().await;
        Ok(values)
    });
    core.on(|core, request: ConfigUpdateSelectedModel| async move {
        let ConfigUpdateSelectedModel { profile_id, role, title } = request;
        let selected = global_context::update_selected_model(&profile_id, role.unwrap_or(ModelRole::Chat), title.as_deref());
        core.config.reload().await;
        let of_role = |role: ModelRole| Some((role, selected.get(serde_json::to_value(role).ok()?.as_str()?)?.as_str().map(Into::into)));
        Ok(ModelRole::ALL.into_iter().filter_map(of_role).collect())
    });
    core.on(|_, _: GetReasoningEffortPrefs| async move { Ok(global_context::reasoning_effort_prefs()) });
    core.on(|_, request: UpdateReasoningEffortPrefs| async move {
        Ok(global_context::update_reasoning_effort_prefs(request.last_effort, request.by_model.unwrap_or_default()))
    });
    core.on(|core, _: ConfigGetSerializedProfileInfo| async move { Ok(core.profile_for_ui().await) });
    core.on(|core, request: DidChangeSelectedProfile| async move {
        core.config.select_profile(request.id).await?;
        core.config.reload().await;
        Ok(())
    });
}

/// Tells the UI, the brain and the skills about each config that is loaded, and the UI about the profiles.
pub(crate) fn watch(core: &Arc<Core>) {
    /// Calls `heard` with each new value, for as long as the core lives.
    fn each<T: Clone + Send + Sync + 'static, F: Future<Output = ()> + Send>(
        core: &Arc<Core>,
        mut values: watch::Receiver<T>,
        heard: impl Fn(Arc<Core>, T) -> F + Send + 'static,
    ) {
        let weak = Arc::downgrade(core);
        core.spawn(async move {
            while values.changed().await.is_ok() {
                let value = values.borrow_and_update().clone();
                let Some(core) = weak.upgrade() else { return };
                heard(core, value).await;
            }
        });
    }
    each(core, core.config.configs(), |core, loaded| async move { core.config_changed(&loaded).await });
    each(core, core.config.profile_changes(), |core, profiles| async move { core.messenger.send(UiEvent::ProfilesChanged(profiles)) });
}

impl Core {
    async fn config_for_ui(&self) -> ConfigResult<UiKnoxConfig> {
        let mut result = self.config.for_ui().await;
        if let Some(config) = &mut result.config {
            attach_session_permission(config, &*self.ide).await;
        }
        result
    }

    async fn profile_for_ui(&self) -> SerializedProfile {
        SerializedProfile { result: Some(self.config_for_ui().await), profile_id: self.config.profiles().selected_profile_id }
    }

    async fn config_changed(&self, loaded: &Loaded) {
        self.messenger.send(UiEvent::ConfigUpdate(Box::new(self.profile_for_ui().await)));
        let Some(config) = &loaded.config else { return };
        self.memory.use_models(&config.settings.models);
        if let Some(Some(chat)) = config.settings.selected_model_by_role.get(&ModelRole::Chat) {
            match self.model_of(config, Some(&chat.title)).await {
                Ok(llm) => self.memory.use_model(llm),
                Err(error) => LOG.warn(format_args!("The memory has no model: {error:#}")),
            }
        }
        warn_on_error("Failed to reload skills on config change", self.load_skills().await);
    }

    /// Loads the skills when they come from other places than those that are loaded.
    async fn load_skills(&self) -> Result<()> {
        let sources = Sources::new(&self.ide.workspace_dirs().await?, None);
        let mut loaded = self.skills_from.lock().await;
        if loaded.as_ref() == Some(&sources) {
            return Ok(());
        }
        let from = sources.clone();
        let mut skills = spawn_blocking(paths::carried(move || Skills::load(&from))).await?;
        if sources.config.urls.as_ref().is_some_and(|urls| !urls.is_empty()) {
            let policy = network::resolve(&self.ide.ide_settings().await?);
            skills.add_remote(&sources, &Guarded { http: &Http::default(), policy }).await;
        }
        LOG.info(format_args!("Loaded {} skill(s)", skills.all().len()));
        self.tools.skills.set(skills);
        *loaded = Some(sources);
        Ok(())
    }
}
