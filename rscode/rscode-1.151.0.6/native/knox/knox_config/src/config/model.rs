// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Models as `config.yaml` lists them. `knox_llm` makes the ones that answer.

use knox_types::{CompletionOptions, ModelCapability, ModelDescription, ModelRole};
use knox_util::js;
use serde::de::DeserializeOwned;
use serde_json::Value;

/// A model with this id stands for every model its provider lists.
pub const AUTODETECT: &str = "AUTODETECT";

/// How a provider is called in the UI.
pub fn provider_name(provider: &str) -> &str {
    match js::trim(provider) {
        "knoxchat" => "KnoxStudio",
        "openrouter" => "OpenRouter",
        "openai" => "OpenAI",
        "anthropic" => "Anthropic",
        other => other,
    }
}

/// The model of an entry in `models:`. The entry has the right shape already.
pub(super) fn describe(entry: &Value, system_message: Option<&str>) -> ModelDescription {
    fn field<T: DeserializeOwned>(value: &Value, name: &str) -> Option<T> {
        serde_json::from_value(value.get(name)?.clone()).ok()
    }
    let options = &entry["defaultCompletionOptions"];
    // A YAML number may have a fraction or an exponent.
    let count = |name: &str| options[name].as_f64().map(|value| value as u64);
    let capabilities: Vec<&str> = entry["capabilities"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    // `false` would hide what the provider says about the model, so only what is listed is set.
    let can = |name: &str| capabilities.contains(&name).then_some(true);
    let model: String = field(entry, "model").unwrap_or_default();
    ModelDescription {
        title: field(entry, "name").unwrap_or_default(),
        provider: field(entry, "provider").unwrap_or_default(),
        api_key: field(entry, "apiKey"),
        api_base: field(entry, "apiBase"),
        context_length: count("contextLength"),
        completion_options: Some(CompletionOptions {
            model: Some(model.clone()),
            max_tokens: count("maxTokens"),
            temperature: field(options, "temperature"),
            top_p: field(options, "topP"),
            top_k: field(options, "topK"),
            stop: field(options, "stop"),
            ..CompletionOptions::default()
        }),
        model,
        system_message: system_message.map(str::to_string),
        request_options: field(entry, "requestOptions"),
        prompt_templates: field(entry, "promptTemplates"),
        capabilities: Some(ModelCapability {
            tools: can("tool_use"),
            upload_image: can("image_input"),
            image_output: can("image_output"),
            reasoning: can("reasoning"),
            web_search: can("web_search"),
        }),
        // One model does everything, whatever `roles:` says.
        roles: Some(ModelRole::ALL.to_vec()),
        env: field(entry, "env"),
        ..ModelDescription::default()
    }
}

/// A warning when the answer may take nearly the whole context.
pub(super) fn context_warning(model: &ModelDescription) -> Option<String> {
    let context = model.context_length.filter(|length| *length > 0)?;
    let answer = model.completion_options.as_ref()?.max_tokens.filter(|tokens| *tokens > 0)?;
    let left = context as i64 - answer as i64;
    (left < 1000).then(|| {
        format!(
            "Model \"{}\" has a contextLength of {context} and a maxTokens of {answer}. This leaves only {left} tokens for input context and will likely result in your inputs being truncated.",
            model.title
        )
    })
}
