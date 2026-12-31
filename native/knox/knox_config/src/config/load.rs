// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Makes the settings of a profile from its file and all that lies over it.
//!
//! From low to high: settings of the editor, `config.yaml`, the settings form ([`super::shared`]). The system prompt is `rules:` and
//! then the instruction files of the project ([`crate::rules`]).

use super::file::{ContextEntry, DataDestination, parse_config};
use super::model::{context_warning, describe};
use super::unroll::{Secrets, fill_secrets, unroll};
use super::{shared, unroll};
use crate::agent_profile::{WorkspaceKind, from_ide_settings, resolve};
use crate::rules::consent::ProjectRules;
use crate::{prompts, rules};
use anyhow::{Context, Result};
use async_trait::async_trait;
use indexmap::IndexMap;
use knox_types::{
    AgentProfile, ConfigValidationError, ExperimentalConfig, Ide, IdeSettings, ModelDescription, ModelRole, SlashCommandDescription, UiKnoxConfig,
};
use knox_util::i18n::t;
use knox_util::{global_context, js, schema};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use std::path::Path;

/// The settings of a profile, complete.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KnoxConfig {
    /// What the UI sees, too, except for the key in `experimental.jev`; see [`Self::for_ui`].
    pub settings: UiKnoxConfig,
    /// `context:`.
    pub context: Vec<ContextEntry>,
    /// `data:`.
    pub data: Vec<DataDestination>,
    pub workspace: Option<WorkspaceKind>,
    /// What the files of the project want to allow. Only what the user agreed to is in the policy.
    pub project_rules: Vec<ProjectRules>,
}

/// The part of loading that needs models, tools and context providers, which are in the crates above this one.
#[async_trait]
pub trait Complete: Send + Sync {
    /// Changes the settings before a model is selected: replaces [`super::model::AUTODETECT`] models by those the provider lists,
    /// drops models of unknown providers, sets capabilities, tools, context providers, the Jev settings of the main model, and adds the
    /// built-in commands with [`KnoxConfig::add_commands`]. It must not ask the [`super::ConfigHandler`] for a config, which waits for it.
    async fn complete(&self, config: &mut KnoxConfig, errors: &mut Vec<ConfigValidationError>);
}

impl KnoxConfig {
    /// Adds commands. One of the user with the same name wins.
    pub fn add_commands(&mut self, commands: impl IntoIterator<Item = SlashCommandDescription>) {
        let own = &mut self.settings.slash_commands;
        for command in commands {
            if !own.iter().any(|other| other.name == command.name) {
                own.push(command);
            }
        }
    }

    pub fn experimental(&mut self) -> &mut ExperimentalConfig {
        self.settings.experimental.get_or_insert_default()
    }

    /// The model with this title, or the first one.
    pub fn model(&self, title: Option<&str>) -> Result<&ModelDescription> {
        let models = &self.settings.models;
        models.iter().find(|model| Some(model.title.as_str()) == title).or(models.first()).with_context(|| t("modelNotFound"))
    }

    /// The settings without the key of Jev.
    pub fn for_ui(&self) -> UiKnoxConfig {
        let mut settings = self.settings.clone();
        if let Some(jev) = settings.experimental.as_mut().and_then(|experimental| experimental.jev.as_mut()) {
            jev.api_key = None;
        }
        settings
    }
}

/// What to load, and with what.
pub(super) struct Source<'a> {
    pub ide: &'a dyn Ide,
    pub ide_settings: &'a IdeSettings,
    pub profile: &'a str,
    pub file: &'a Path,
    pub secrets: Secrets<'a>,
    pub complete: &'a dyn Complete,
}

fn warning(message: String) -> ConfigValidationError {
    ConfigValidationError { fatal: false, message }
}

/// The settings, and what is wrong with them but does not keep them from working.
pub(super) async fn load(source: Source<'_>) -> Result<(KnoxConfig, Vec<ConfigValidationError>)> {
    let Source { ide, ide_settings, profile, file, secrets, complete } = source;
    let text = std::fs::read(file).with_context(|| format!("Could not read {}", file.display()))?;
    let text = String::from_utf8_lossy(&text);
    let written = parse_config(&text)?;
    let yaml = unroll(&written, &unroll::registry(), secrets)?;

    let rules: Option<Vec<String>> = field(&yaml, "rules");
    let own_prompt = rules.as_ref().map(|rules| rules.join("\n"));
    let models: Vec<ModelDescription> = yaml["models"].as_array().into_iter().flatten().map(|model| describe(model, own_prompt.as_deref())).collect();
    let mut errors: Vec<ConfigValidationError> = models.iter().filter_map(context_warning).map(warning).collect();
    let mut config = KnoxConfig {
        settings: UiKnoxConfig {
            models,
            system_message: own_prompt,
            rules,
            slash_commands: commands(ide, &yaml, &mut errors).await,
            experimental: Some(experimental(ide_settings, &written, secrets)?),
            ..UiKnoxConfig::default()
        },
        context: field(&yaml, "context").unwrap_or_default(),
        data: field(&yaml, "data").unwrap_or_default(),
        workspace: WorkspaceKind::of_workspace(ide).await,
        project_rules: Vec::new(),
    };
    add_instructions(ide, &mut config, &mut errors).await;
    shared::apply(shared::get(), &mut config.settings);

    let workspace = config.workspace;
    let experimental = config.experimental();
    let setting = experimental.agent_profile;
    experimental.agent_profile_setting = Some(setting.unwrap_or(AgentProfile::Default));
    experimental.agent_profile = Some(resolve(setting, workspace.into()));
    let is_own = |command: &String| {
        !js::trim(command).is_empty() && !(ide_settings.is_workspace_verify_command && Some(command) == ide_settings.agent_verify_command.as_ref())
    };
    if let Some(command) = experimental.agent_verify_command.clone().filter(is_own) {
        experimental.agent_policy_from_rules.get_or_insert_default().verify_command = Some(js::trim(&command).into());
    }
    complete.complete(&mut config, &mut errors).await;

    errors.extend(schema::config_schema_problem(&text).map(warning));
    select_model(&mut config.settings, profile);
    let mut counts: IndexMap<&str, usize> = IndexMap::new();
    for tool in &config.settings.tools {
        *counts.entry(&tool.function.name).or_default() += 1;
    }
    errors.extend(counts.into_iter().filter(|(_, count)| *count > 1).map(|(name, count)| {
        warning(format!("Detected duplicate tools ({count}) with the name \"{name}\". This will cause permission conflicts and usage may be unpredictable."))
    }));
    Ok((config, errors))
}

/// A field that the schema has checked.
fn field<T: DeserializeOwned>(value: &Value, name: &str) -> Option<T> {
    serde_json::from_value(value.get(name)?.clone()).ok()
}

/// The commands of prompt files and `prompts:`.
async fn commands(ide: &dyn Ide, yaml: &Value, errors: &mut Vec<ConfigValidationError>) -> Vec<SlashCommandDescription> {
    let files = prompts::find(ide).await.unwrap_or_else(|error| {
        errors.push(warning(format!("Error loading local prompt files: {error:#}")));
        Vec::new()
    });
    let mut commands = Vec::new();
    for file in files {
        match file.to_command() {
            Ok(command) => commands.extend(command),
            Err(error) => errors.push(warning(format!("Failed to convert prompt file {} to slash command: {error:#}", file.file))),
        }
    }
    commands.extend(yaml["prompts"].as_array().into_iter().flatten().map(|prompt| SlashCommandDescription {
        name: field(prompt, "name").unwrap_or_default(),
        description: field(prompt, "description").unwrap_or_default(),
        prompt: field(prompt, "prompt"),
        params: None,
    }));
    commands
}

/// The settings of the editor, and `agent:` and `jev:` over them.
fn experimental(ide_settings: &IdeSettings, written: &Value, secrets: Secrets) -> Result<ExperimentalConfig> {
    fn set<T: DeserializeOwned>(target: &mut Option<T>, value: &Value) {
        if !value.is_null() {
            *target = serde_json::from_value(value.clone()).ok();
        }
    }
    let mut settings = from_ide_settings(ide_settings);
    let agent = &written["agent"];
    set(&mut settings.agent_profile, &agent["profile"]);
    set(&mut settings.agent_max_steps, &agent["maxSteps"]);
    set(&mut settings.agent_doom_loop_threshold, &agent["doomLoopThreshold"]);
    set(&mut settings.agent_verify_mode, &agent["verify"]["mode"]);
    set(&mut settings.agent_verify_command, &agent["verify"]["command"]);
    set(&mut settings.agent_verify_max_iterations, &agent["verify"]["maxIterations"]);
    set(&mut settings.agent_jobs_await_timeout_ms, &agent["jobs"]["awaitTimeoutMs"]);
    if let Some(folder) = agent["jobs"]["logDir"].as_str().map(js::trim).filter(|folder| !folder.is_empty()) {
        settings.agent_jobs_log_dir = Some(folder.into());
    }
    set(&mut settings.jev, &written["jev"]);
    if let Some(key) = settings.jev.as_mut().and_then(|jev| jev.api_key.as_mut()) {
        *key = fill_secrets(key, secrets)?;
    }
    Ok(settings)
}

async fn add_instructions(ide: &dyn Ide, config: &mut KnoxConfig, errors: &mut Vec<ConfigValidationError>) {
    let instructions = match rules::load(ide).await {
        Ok(instructions) => instructions,
        Err(error) => return errors.push(warning(format!("Failed to load system prompt dot file: {error:#}"))),
    };
    if let Some(prompt) = instructions.system_prompt {
        let own = config.settings.system_message.take().filter(|own| !own.is_empty());
        config.settings.system_message = Some(own.map_or(prompt.clone(), |own| format!("{own}\n\n{prompt}")));
    }
    errors.extend(instructions.warnings.iter().map(|text| warning(format!("Instructions: {text}"))));
    config.project_rules = instructions.project_rules;
    let policy = instructions.policy;
    let has_rules = [&policy.paths, &policy.commands].iter().any(|rules| rules.as_ref().is_some_and(|rules| !rules.is_empty()));
    if has_rules || policy.project_paths.is_some() || policy.project_commands.is_some() {
        config.experimental().agent_policy_from_rules = Some(policy);
    }
}

/// Selects the model a person chose for the profile, or the first. One model does everything, so the choice of any role counts, and it
/// is saved for all of them.
fn select_model(settings: &mut UiKnoxConfig, profile: &str) {
    const KEY: &str = "selectedModelsByProfileId";
    /// Whose choice counts first.
    const PREFERRED: [&str; 6] = ["chat", "edit", "apply", "viewRead", "realTimeSearch", "summarize"];
    let mut profiles = global_context::get(KEY).and_then(|saved| if let Value::Object(saved) = saved { Some(saved) } else { None }).unwrap_or_default();
    let saved = profiles.get(profile).cloned().unwrap_or_default();
    let title_of = |role: &str| saved.get(role).and_then(Value::as_str).filter(|title| !title.is_empty());
    let find = |title| settings.models.iter().find(|model| model.title == title);
    let selected = PREFERRED.iter().filter_map(|role| title_of(role)).find_map(find).or(settings.models.first()).cloned();

    let title = selected.as_ref().map(|model| model.title.clone());
    let choice: Map<String, Value> = PREFERRED.iter().map(|role| (role.to_string(), title.clone().into())).collect();
    if choice.iter().any(|(role, title)| saved.get(role).unwrap_or(&Value::Null) != title) {
        let in_order = ModelRole::ALL.iter().filter_map(|role| serde_json::to_value(role).ok()?.as_str().map(|role| (role.to_string(), title.clone().into())));
        profiles.insert(profile.into(), Value::Object(in_order.collect()));
        global_context::update(KEY, profiles.into());
    }
    settings.models_by_role = ModelRole::ALL.into_iter().map(|role| (role, settings.models.clone())).collect();
    settings.selected_model_by_role = ModelRole::ALL.into_iter().map(|role| (role, selected.clone())).collect();
}
