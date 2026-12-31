// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The shape of `config.yaml` and of the blocks it uses, and changes to the file.

use super::model::provider_name;
use crate::schema::{Field, Format, Issue, Schema, array, integer, number, optional, record, required, string};
use crate::yaml;
use anyhow::{Context, Result, anyhow};
use knox_types::{ModelDescription, ModelRole, RequestOptions};
use knox_util::i18n::t;
use knox_util::log::Logger;
use knox_util::{js, paths, private, schema};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::LazyLock;

const LOG: Logger = Logger("Config");

pub const MODEL_ROLES: &[&str] = &["chat", "edit", "apply", "summarize", "viewRead", "realTimeSearch"];
const CAPABILITIES: &[&str] = &["tool_use", "image_input", "image_output", "reasoning", "web_search"];

fn request_options() -> Schema {
    let certificate = Schema::Object(vec![required("cert", string()), required("key", string()), optional("passphrase", string())]);
    Schema::Object(vec![
        optional("timeout", number()),
        optional("verifySsl", Schema::Boolean),
        optional("caBundlePath", Schema::Union(vec![string(), array(string())])),
        optional("proxy", string()),
        optional("headers", record(string())),
        optional("extraBodyProperties", record(Schema::Any)),
        optional("noProxy", array(string())),
        optional("clientCertificate", certificate),
    ])
}

fn model() -> Vec<Field> {
    let options = ["contextLength", "maxTokens", "temperature", "topP", "topK"].map(|name| optional(name, number()));
    let options = options.into_iter().chain([optional("stop", array(string())), optional("n", number())]).collect();
    let capability = Schema::Union(CAPABILITIES.iter().map(|name| Schema::OneOf(std::slice::from_ref(name))).collect());
    vec![
        required("name", string()),
        required("model", string()),
        optional("apiKey", string()),
        optional("apiBase", string()),
        optional("roles", array(Schema::OneOf(MODEL_ROLES))),
        optional("capabilities", array(capability)),
        optional("defaultCompletionOptions", Schema::Object(options)),
        optional("requestOptions", request_options()),
        optional("promptTemplates", Schema::Object(vec![optional("apply", string()), optional("edit", string())])),
        optional("env", record(Schema::Union(vec![string(), Schema::Boolean, number()]))),
        required("provider", string()),
    ]
}

fn context() -> Vec<Field> {
    vec![required("provider", string()), optional("params", Schema::Any)]
}

fn prompt() -> Vec<Field> {
    vec![required("name", string()), optional("description", string()), required("prompt", string())]
}

fn data() -> Vec<Field> {
    vec![
        required("name", string()),
        required("destination", string()),
        optional("level", Schema::Union(vec![Schema::OneOf(&["all"]), Schema::OneOf(&["noCode"])])),
        optional("events", array(string())),
        optional("requestOptions", request_options()),
        optional("apiKey", string()),
    ]
}

/// `agent:`, the settings of the agent loop.
fn agent() -> Schema {
    let verify =
        vec![optional("mode", Schema::OneOf(&["diagnostics", "command", "off"])), optional("command", string()), optional("maxIterations", integer(1, 20))];
    Schema::Object(vec![
        optional("profile", Schema::OneOf(&["default", "systems", "rust", "auto"])),
        optional("maxSteps", integer(0, 1000)),
        optional("doomLoopThreshold", integer(0, 20)),
        optional("verify", Schema::Object(verify)),
        optional("jobs", Schema::Object(vec![optional("logDir", string()), optional("awaitTimeoutMs", integer(1000, 3_600_000))])),
    ])
}

/// `jev:`, the harness judgments.
fn jev() -> Schema {
    Schema::Object(vec![
        optional("enabled", Schema::Boolean),
        optional("model", Schema::String { min: Some(1), max: Some(128), format: None }),
        optional("apiKey", Schema::String { min: None, max: Some(512), format: None }),
        optional("timeoutMs", integer(50, 30_000)),
        optional("failOpen", Schema::Boolean),
        optional("baseUrl", Schema::String { min: None, max: None, format: Some(Format::Url) }),
    ])
}

/// A block, or a reference to one in the registry with inputs and fields to replace.
fn block_or_use(block: Vec<Field>) -> Schema {
    let part = block.iter().cloned().map(|field| Field { optional: true, ..field }).collect();
    let reference = vec![required("uses", string()), optional("with", record(string())), optional("override", Schema::Object(part))];
    Schema::Union(vec![Schema::Object(block), Schema::Object(reference)])
}

fn head() -> Vec<Field> {
    vec![required("name", string()), required("version", string()), optional("schema", string())]
}

fn with_head(sections: Vec<Field>) -> Schema {
    Schema::Object(head().into_iter().chain(sections).chain([optional("agent", agent()), optional("jev", jev())]).collect())
}

/// `config.yaml` as people write it.
pub(super) static CONFIG: LazyLock<Schema> = LazyLock::new(|| {
    let rule = Schema::Union(vec![string(), Schema::Object(vec![required("uses", string()), optional("with", record(string()))])]);
    with_head(vec![
        optional("models", array(block_or_use(model()))),
        optional("context", array(block_or_use(context()))),
        optional("data", array(block_or_use(data()))),
        optional("rules", array(rule)),
        optional("prompts", array(block_or_use(prompt()))),
    ])
});

/// `config.yaml` with every block in place.
pub(super) static UNROLLED: LazyLock<Schema> = LazyLock::new(|| {
    with_head(vec![
        optional("models", array(Schema::Object(model()))),
        optional("context", array(Schema::Object(context()))),
        optional("data", array(Schema::Object(data()))),
        optional("rules", array(string())),
        optional("prompts", array(Schema::Object(prompt()))),
    ])
});

/// A file of the registry: one block.
pub(super) static BLOCK: LazyLock<Schema> = LazyLock::new(|| {
    let one = |name, item| Schema::Object(vec![required(name, Schema::Array { item: Box::new(item), length: Some(1) })]);
    let sections = vec![
        one("models", Schema::Object(model())),
        one("context", Schema::Object(context())),
        one("data", Schema::Object(data())),
        one("rules", string()),
        one("prompts", Schema::Object(prompt())),
    ];
    Schema::Both(Box::new(Schema::Object(head())), Box::new(Schema::Union(sections)))
});

/// Reads `config.yaml` as people write it, before blocks and secrets are filled in.
pub fn parse_config(text: &str) -> Result<Value> {
    let parse = || {
        let describe = |issue: &Issue| format!("{}: {}", issue.path_text(), issue.message);
        CONFIG.parse(&yaml::parse(text)?).map_err(|issues| anyhow!(issues.0.iter().map(describe).collect::<String>()))
    };
    parse().map_err(|error: anyhow::Error| anyhow!("Failed to parse assistant:\n{error}"))
}

pub(super) fn parse_unrolled(text: &str) -> Result<Value> {
    Ok(UNROLLED.parse(&yaml::parse(text)?)?)
}

pub(super) fn parse_block(text: &str) -> Result<Value> {
    let parse = || anyhow::Ok(BLOCK.parse(&yaml::parse(text)?)?);
    parse().map_err(|error| anyhow!("Failed to parse block: {error}"))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DataLevel {
    #[default]
    All,
    /// Without prompts, completions and paths.
    NoCode,
}

/// Where events about the use of Knox are sent (`data:`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataDestination {
    pub name: String,
    pub destination: String,
    #[serde(default)]
    pub level: DataLevel,
    /// Every event when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_options: Option<RequestOptions>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
}

/// A context provider with its options (`context:`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContextEntry {
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

/// The `config.yaml` of a new installation.
pub fn default_config() -> Value {
    let context = ["file", "diff", "problems", "repo-map", "terminal", "memory", "recipe"].map(|provider| json!({ "provider": provider }));
    json!({ "name": "Knox", "version": "1.0.0", "schema": "v1", "models": [], "context": context })
}

/// `~/.knoxcoder/config.yaml`, which is made when it is missing.
pub fn config_file() -> Result<PathBuf> {
    let file = paths::config_yaml();
    if !file.exists() {
        private::write(&file, yaml::stringify(&default_config())).with_context(|| format!("Could not write {}", file.display()))?;
    }
    Ok(file)
}

/// Changes `config.yaml`. Writing it drops comments and formatting, so the file a person wrote is kept once.
pub fn edit(change: impl FnOnce(&mut Map<String, Value>) -> Result<()>) -> Result<()> {
    let file = config_file()?;
    match yaml::parse(&fs::read_to_string(&file)?)? {
        Value::Object(mut config) => {
            change(&mut config)?;
            schema::backup_once(&file, "pre-edit");
            private::write(&file, yaml::stringify(&config.into()))?;
        }
        _ => LOG.warn(t("configYamlNotValidObject")),
    }
    Ok(())
}

fn entries<'c>(config: &'c mut Map<String, Value>, section: &str) -> Result<&'c mut Vec<Value>> {
    let entries = config.entry(section).or_insert(Value::Null);
    if entries.is_null() {
        *entries = json!([]);
    }
    entries.as_array_mut().with_context(|| format!("{section} in config.yaml is not a list"))
}

/// Adds a model of the catalog and returns the name it has in the file. A model that is there already keeps its name.
pub fn add_model(model: &ModelDescription) -> Result<String> {
    let mut name = model.title.clone();
    edit(|config| {
        let models = entries(config, "models")?;
        if let Some(existing) = existing_model_name(models, &model.provider, &model.model) {
            name = existing;
            return Ok(());
        }
        let names: Vec<&str> = models.iter().filter_map(|model| model["name"].as_str()).collect();
        name = unique_model_name(&names, &model.title, &model.provider);
        models.push(to_yaml(model, &name));
        Ok(())
    })?;
    Ok(name)
}

fn to_yaml(model: &ModelDescription, name: &str) -> Value {
    let mut yaml = json!({ "name": name, "provider": model.provider, "model": model.model });
    if let Some(base) = &model.api_base {
        yaml["apiBase"] = json!(base);
    }
    if let Some(key) = model.api_key.as_ref().filter(|key| !key.is_empty()) {
        yaml["apiKey"] = json!(key);
    }
    let mut options = json!(model.completion_options.clone().unwrap_or_default());
    if let Some(length) = model.context_length {
        options["contextLength"] = length.into();
    }
    if options.as_object().is_some_and(|options| !options.is_empty()) {
        yaml["defaultCompletionOptions"] = options;
    }
    let can = model.capabilities.clone().unwrap_or_default();
    let flags = [can.tools, can.upload_image, can.image_output, can.reasoning, can.web_search];
    let capabilities: Vec<&str> = CAPABILITIES.iter().zip(flags).filter(|(_, flag)| *flag == Some(true)).map(|(name, _)| *name).collect();
    if !capabilities.is_empty() {
        yaml["capabilities"] = json!(capabilities);
    }
    let roles = model.roles.as_deref().filter(|roles| !roles.is_empty()).unwrap_or(&ModelRole::ALL);
    yaml["roles"] = json!(roles);
    yaml
}

pub fn delete_model(name: &str) -> Result<()> {
    edit(|config| {
        if let Some(Value::Array(models)) = config.get_mut("models") {
            models.retain(|model| model["name"] != name);
        }
        Ok(())
    })
}

/// Adds a prompt, or replaces the one with its name.
pub fn add_prompt(name: &str, description: &str, prompt: &str) -> Result<()> {
    edit(|config| {
        let prompts = entries(config, "prompts")?;
        let new = json!({ "name": name, "description": description, "prompt": prompt });
        match prompts.iter_mut().find(|prompt| prompt["name"] == name) {
            Some(prompt) => *prompt = new,
            None => prompts.push(new),
        }
        Ok(())
    })
}

/// Model names must be unique. The name of the provider in front reads better than ` (1)` behind.
pub fn unique_model_name(existing: &[&str], title: &str, provider: &str) -> String {
    let names: HashSet<&str> = existing.iter().copied().collect();
    if !names.contains(title) {
        return title.into();
    }
    let provider = provider_name(provider);
    let named = if provider.is_empty() { title.to_string() } else { format!("{provider} · {title}") };
    if !names.contains(named.as_str()) {
        return named;
    }
    (1..).map(|number| format!("{named} ({number})")).find(|name| !names.contains(name.as_str())).unwrap_or(named)
}

/// The name in the file of a model that is connected already.
pub fn existing_model_name(models: &[Value], provider: &str, model: &str) -> Option<String> {
    if provider.is_empty() || model.is_empty() {
        return None;
    }
    let mut matching = models.iter().filter(|entry| entry["provider"] == provider && entry["model"] == model);
    matching.find_map(|entry| entry["name"].as_str().filter(|name| !js::trim(name).is_empty()).map(str::to_string))
}
