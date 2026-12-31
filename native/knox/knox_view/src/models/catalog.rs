// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The catalogs of KnoxChat and OpenRouter in Settings > Models.

use knox_util::js;
use serde_json::Value;

use super::capabilities::{list, text};
use crate::state::models::{CatalogModel, Pricing};

/// The context length of a model without a limit.
pub const UNLIMITED: u64 = u64::MAX;
/// For a model that does not say.
const DEFAULT_CONTEXT: u64 = 180_000;

/// What KnoxChat offers when its list cannot be fetched.
pub fn fallback_models() -> Vec<CatalogModel> {
    vec![CatalogModel {
        title: "Knox MS".into(),
        description: Some("Knox Memory System Model (Unlimited Context)".into()),
        model: "knox/knox-ms".into(),
        context_length: UNLIMITED,
        category: Some("KnoxStudio".into()),
        max_tokens: Some(128_000),
        supports_tools: true,
        supports_reasoning: true,
        modalities: Some(["text", "image", "file"].map(String::from).to_vec()),
        supported_parameters: Some(["tools", "tool_choice", "reasoning", "reasoning_effort"].map(String::from).to_vec()),
        ..CatalogModel::default()
    }]
}

/// A price as the APIs write it: a number or its text.
fn price(raw: &Value) -> Option<f64> {
    let value = match raw {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) if !text.is_empty() => js::trim(text).parse().ok()?,
        _ => return None,
    };
    Some(value).filter(|value: &f64| value.is_finite() && *value >= 0.)
}

impl Pricing {
    /// Prices are per token, or per million `in_display_units`.
    pub fn parse(raw: &Value, in_display_units: bool) -> Option<Self> {
        let scale = |value: f64| if in_display_units { value / 1000. } else { value * 1000. };
        Some(Self { prompt_per_1k: scale(price(&raw["prompt"])?), completion_per_1k: scale(price(&raw["completion"])?) })
    }

    /// `$0.15/0.6`, per million tokens.
    pub fn badge(self) -> String {
        format!("${}/{}", format_usd(self.prompt_per_1k * 1000.), format_usd(self.completion_per_1k * 1000.))
    }

    pub fn tooltip(self) -> String {
        format!("${} / ${} per 1M tokens", format_usd(self.prompt_per_1k * 1000.), format_usd(self.completion_per_1k * 1000.))
    }
}

/// Two decimals, or four below a dollar, without zeros at the end.
fn format_usd(value: f64) -> String {
    if !value.is_finite() {
        return "0".into();
    }
    if (value - value.round()).abs() < 1e-9 {
        return js::number_to_string(value.round());
    }
    let text = js::to_fixed(value, if value.abs() >= 1. { 2 } else { 4 });
    text.trim_end_matches('0').trim_end_matches('.').into()
}

/// OpenRouter lists a model with its usual price, and a `~…-latest` alias of it with the price that it advertises. This
/// gives the model the lower one, as its web page shows it.
pub fn apply_alias_prices(models: &mut [Value]) {
    fn sum(pricing: &Value) -> f64 {
        price(&pricing["prompt"]).zip(price(&pricing["completion"])).map_or(f64::INFINITY, |(prompt, completion)| prompt + completion)
    }
    let aliases: Vec<_> = models.iter().filter_map(|model| Some((model["alias_target"]["slug"].as_str()?.to_string(), model["pricing"].clone()))).collect();
    for model in models.iter_mut().filter(|model| model.is_object()) {
        let floor = aliases.iter().filter(|(slug, _)| model["id"].as_str() == Some(slug)).map(|(_, pricing)| pricing).min_by(|a, b| sum(a).total_cmp(&sum(b)));
        if let Some(floor) = floor.filter(|floor| sum(floor) < sum(&model["pricing"])) {
            model["pricing"] = floor.clone();
        }
    }
}

fn positive(raw: &Value) -> Option<u64> {
    raw.as_f64().filter(|value| *value > 0.).map(|value| value as u64)
}

/// The length that its provider serves, else its own.
fn context_length(raw: &Value) -> Option<u64> {
    let own = if raw["context_length"].is_null() { &raw["contextLength"] } else { &raw["context_length"] };
    let served = &raw["top_provider"]["context_length"];
    if [own, served].iter().any(|length| length.as_f64() == Some(-1.)) {
        return Some(UNLIMITED);
    }
    positive(served).or_else(|| positive(own))
}

/// At most a quarter of the context.
fn max_tokens(raw: &Value) -> Option<u64> {
    let max = positive(&raw["top_provider"]["max_completion_tokens"]).or_else(|| positive(&raw["max_completion_tokens"]))?;
    Some(context_length(raw).filter(|length| *length != UNLIMITED).map_or(max, |length| max.min(length / 4)))
}

const DEVELOPERS: [(&str, &str); 20] = [
    ("openai", "OpenAI"),
    ("anthropic", "Anthropic"),
    ("google", "Google"),
    ("meta", "Meta"),
    ("meta-llama", "Meta"),
    ("qwen", "Qwen"),
    ("deepseek", "DeepSeek"),
    ("mistralai", "Mistral"),
    ("mistral", "Mistral"),
    ("xai", "xAI"),
    ("x-ai", "xAI"),
    ("cohere", "Cohere"),
    ("perplexity", "Perplexity"),
    ("moonshotai", "MoonshotAI"),
    ("minimax", "MiniMax"),
    ("stepfun", "StepFun"),
    ("nvidia", "NVIDIA"),
    ("xiaomi", "Xiaomi"),
    ("z-ai", "ChatGLM"),
    ("knox", "KnoxStudio"),
];

/// What the name or the tokenizer of a model gives away.
const FAMILIES: [(&str, &[&str], &str); 12] = [
    ("OpenAI", &["openai", "gpt"], "gpt"),
    ("Anthropic", &["claude", "anthropic"], "claude"),
    ("Meta", &["llama", "meta"], "llama"),
    ("Google", &["gemini", "palm", "google", "gemma"], ""),
    ("ChatGLM", &["glm"], "glm"),
    ("Qwen", &["qwen"], "qwen"),
    ("DeepSeek", &["deepseek"], "deepseek"),
    ("Mistral", &["mistral"], "mistral"),
    ("Cohere", &["cohere"], "cohere"),
    ("Perplexity", &["perplexity", "sonar"], ""),
    ("xAI", &["grok", "x-ai"], ""),
    ("KnoxStudio", &["knox"], ""),
];

const OTHER: &str = "Other";

/// The heading that a model is listed under.
fn category(id: &str, title: &str, developer: Option<&str>, tokenizer: &str) -> &'static str {
    let developer = developer.unwrap_or_default().to_lowercase();
    if let Some((_, name)) = DEVELOPERS.iter().find(|(key, _)| *key == developer) {
        return name;
    }
    let (name, tokenizer) = (format!("{id} {title}").to_lowercase(), tokenizer.to_lowercase());
    let matches = |(_, hints, token): &&(&str, &[&str], &str)| hints.iter().any(|hint| name.contains(hint)) || (!token.is_empty() && tokenizer.contains(token));
    FAMILIES.iter().find(matches).map_or(OTHER, |(name, ..)| name)
}

/// The models of an answer of `knoxchat/listModels` or `openrouter/listModels`, each once.
pub fn parse_models(raw: &[Value]) -> Vec<CatalogModel> {
    let mut models: Vec<CatalogModel> = Vec::new();
    for model in raw.iter().filter_map(parse_model) {
        if !models.iter().any(|known| known.model == model.model) {
            models.push(model);
        }
    }
    models
}

fn parse_model(raw: &Value) -> Option<CatalogModel> {
    let first = |keys: &[&str]| keys.iter().find_map(|key| text(&raw[key]));
    let id = first(&["id", "model", "name"])?;
    let title = first(&["name", "title", "id"])?;
    let supported_parameters = list(&raw["supported_parameters"]).or_else(|| list(&raw["supportedParameters"]));
    let takes = |names: &[&str]| supported_parameters.iter().flatten().any(|parameter| names.contains(&parameter.as_str()));
    let is_capable = |key: &str| raw["capabilities"][key] == Value::Bool(true);
    let architecture = &raw["architecture"];
    Some(CatalogModel {
        description: text(&raw["description"]).or_else(|| Some(format!("Model ID: {id}"))),
        context_length: context_length(raw).unwrap_or(DEFAULT_CONTEXT),
        category: Some(category(&id, &title, first(&["developer", "owned_by"]).as_deref(), architecture["tokenizer"].as_str().unwrap_or_default()).into()),
        max_tokens: max_tokens(raw).or_else(|| raw["max_tokens"].as_u64()).or_else(|| raw["completionOptions"]["maxTokens"].as_u64()),
        supports_tools: is_capable("tools") || takes(&["tools", "tool_choice"]),
        supports_reasoning: is_capable("reasoning") || takes(&["reasoning", "reasoning_effort", "include_reasoning"]),
        supports_web_search: is_capable("webSearch") || takes(&["web_search", "web_search_options"]) || price(&raw["pricing"]["web_search"]).is_some(),
        supports_image_output: is_capable("imageOutput") || list(&architecture["output_modalities"]).iter().flatten().any(|modality| modality == "image"),
        modalities: list(&architecture["input_modalities"]),
        pricing: Pricing::parse(&raw["pricing"], raw["pricing_in_display_units"] == Value::Bool(true)),
        supported_parameters,
        model: id,
        title,
    })
}

/// The models that match every word of `query`, under the name of their developer; what has none comes last.
pub fn grouped<'a>(models: &'a [CatalogModel], query: &str) -> Vec<(&'a str, Vec<&'a CatalogModel>)> {
    let mut groups: Vec<(&str, Vec<&CatalogModel>)> = Vec::new();
    for model in models.iter().filter(|model| model.matches(query)) {
        let category = model.category.as_deref().filter(|category| !category.is_empty()).unwrap_or(OTHER);
        match groups.iter_mut().find(|(name, _)| *name == category) {
            Some((_, models)) => models.push(model),
            None => groups.push((category, vec![model])),
        }
    }
    groups.sort_by(|(a, _), (b, _)| (*a == OTHER).cmp(&(*b == OTHER)).then_with(|| js::locale_compare(a, b)));
    groups
}

impl CatalogModel {
    fn matches(&self, query: &str) -> bool {
        let words = [Some(&self.title), Some(&self.model), self.category.as_ref(), self.description.as_ref()];
        let text = words.into_iter().flatten().chain(self.modalities.iter().flatten()).fold(String::new(), |text, word| text + word + " ").to_lowercase();
        query.to_lowercase().split_whitespace().all(|word| text.contains(word))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn prices() {
        let pricing = |prompt: &str, completion: &str, display| Pricing::parse(&json!({"prompt": prompt, "completion": completion}), display);
        let per_token = pricing("0.000003", "0.000015", false).unwrap();
        assert_eq!((per_token.badge().as_str(), per_token.tooltip().as_str()), ("$3/15", "$3 / $15 per 1M tokens"));
        assert_eq!(pricing("0.15", "0.6", true).unwrap().badge(), "$0.15/0.6");
        assert_eq!(pricing("-1", "1", false), None);
        assert_eq!([0.00125, 0.2475, 12.5, f64::NAN].map(format_usd), ["0.0013", "0.2475", "12.5", "0"]);
    }

    #[test]
    fn the_price_of_an_alias() {
        let mut raw = [
            json!({"id": "z-ai/glm-5.3-flash", "name": "Z.ai: GLM 5.3 Flash", "pricing": {"prompt": "0.00000015", "completion": "0.0000005"}}),
            json!({"id": "~z-ai/glm-flash-latest", "name": "Z.ai: GLM Flash Latest", "alias_target": {"slug": "z-ai/glm-5.3-flash"},
                "pricing": {"prompt": "0.00000002", "completion": "0.0000002475"}}),
            json!("damaged"),
        ];
        apply_alias_prices(&mut raw);
        let models = parse_models(&raw);
        assert_eq!((models.len(), models[0].pricing.unwrap().tooltip().as_str()), (2, "$0.02 / $0.2475 per 1M tokens"));
    }

    #[test]
    fn limits() {
        for (raw, context, max) in [
            (json!({"context_length": 200_000, "top_provider": {"context_length": 1_000_000}}), Some(1_000_000), None),
            (json!({"context_length": -1}), Some(UNLIMITED), None),
            (json!({}), None, None),
            (json!({"context_length": 1_000_000, "top_provider": {"max_completion_tokens": 128_000}}), Some(1_000_000), Some(128_000)),
            (json!({"context_length": 200_000, "max_completion_tokens": 64_000}), Some(200_000), Some(50_000)),
            (json!({"context_length": -1, "max_completion_tokens": 128_000}), Some(UNLIMITED), Some(128_000)),
        ] {
            assert_eq!((context_length(&raw), max_tokens(&raw)), (context, max), "{raw}");
        }
    }

    #[test]
    fn models_of_an_api() {
        let raw = [
            json!({"id": "x/one", "name": "One", "owned_by": "x-ai", "pricing": {"web_search": "0.01"}, "supported_parameters": ["tools", "reasoning"],
                "architecture": {"input_modalities": ["text", "image"], "output_modalities": ["image"]}}),
            json!({"id": "x/one", "name": "Again"}),
            json!({"name": "two", "description": "2", "max_tokens": 7, "capabilities": {"tools": true}}),
            json!({}),
        ];
        let models = parse_models(&raw);
        assert_eq!(models.len(), 2);
        let one = &models[0];
        assert_eq!((one.description.as_deref(), one.category.as_deref(), one.context_length), (Some("Model ID: x/one"), Some("xAI"), DEFAULT_CONTEXT));
        assert!(one.supports_tools && one.supports_reasoning && one.supports_web_search && one.supports_image_output);
        assert_eq!((models[1].model.as_str(), models[1].max_tokens, models[1].supports_tools, models[1].supports_reasoning), ("two", Some(7), true, false));
        for (id, title, expected) in [("openai/gpt-4o", "GPT-4o", "OpenAI"), ("knox/knox-ms", "Knox MS", "KnoxStudio"), ("a", "b", "Other")] {
            assert_eq!(category(id, title, None, ""), expected);
        }
    }

    #[test]
    fn groups() {
        let model = |title: &str, model: &str, category: &str| CatalogModel {
            title: title.into(),
            model: model.into(),
            category: Some(category.into()),
            ..Default::default()
        };
        let models = [
            model("Odd", "odd", "Other"),
            model("DeepSeek: DeepSeek V4.1 Flash", "deepseek/deepseek-v4.1-flash", "DeepSeek"),
            model("DeepSeek-V4.1-Flash", "knoxchat/flash", "KnoxStudio"),
            model("GPT-4o", "openai/gpt-4o", "OpenAI"),
        ];
        let names = |query: &str| grouped(&models, query).into_iter().map(|(category, models)| (category, models.len())).collect::<Vec<_>>();
        assert_eq!(names(""), [("DeepSeek", 1), ("KnoxStudio", 1), ("OpenAI", 1), ("Other", 1)]);
        assert_eq!(names("deepseek"), [("DeepSeek", 1), ("KnoxStudio", 1)]);
        assert_eq!((names("deepseek knox"), names("gpt"), names("zzz")), (vec![("KnoxStudio", 1)], vec![("OpenAI", 1)], vec![]));
    }
}
