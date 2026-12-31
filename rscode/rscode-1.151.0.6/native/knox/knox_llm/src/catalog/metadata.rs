// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! One entry of a `/v1/models` list (`KnoxChatModelMetadata`), kept as the server sent it because the model picker shows it.

use super::pricing::ModelPricing;
use crate::constants::UNLIMITED_CONTEXT;
use crate::http::truthy;
use knox_types::{ModelCapability, ModelDescription};
use knox_util::js;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ModelMetadata(pub Value);

/// JavaScript's `Number(value)`, `None` for NaN and infinity.
pub(crate) fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Null => Some(0.0),
        Value::Bool(value) => Some(f64::from(u8::from(*value))),
        Value::Number(number) => number.as_f64(),
        Value::String(text) if js::trim(text).is_empty() => Some(0.0),
        Value::String(text) => js::trim(text).parse().ok().filter(|number: &f64| number.is_finite()),
        Value::Array(_) | Value::Object(_) => None,
    }
}

fn strings(value: &Value) -> Option<Vec<&str>> {
    Some(value.as_array()?.iter().filter_map(Value::as_str).collect())
}

fn owned(list: Option<Vec<&str>>) -> Option<Vec<String>> {
    Some(list?.into_iter().map(str::to_string).collect())
}

/// A limit in tokens; zero and nonsense are no limit at all.
fn limit(value: &Value) -> Option<u64> {
    value.as_f64().filter(|number| *number > 0.0).map(|number| number as u64)
}

impl ModelMetadata {
    pub fn id(&self) -> &str {
        self.0["id"].as_str().unwrap_or_default()
    }

    pub fn root(&self) -> Option<&str> {
        self.0["root"].as_str()
    }

    pub fn is(&self, model: &str) -> bool {
        self.0["id"].as_str() == Some(model) || self.root() == Some(model)
    }

    /// The context in tokens, [`UNLIMITED_CONTEXT`] where the list says -1.
    pub fn context_length(&self) -> Option<u64> {
        let (top, own) = (&self.0["top_provider"]["context_length"], &self.0["context_length"]);
        if [top, own].iter().any(|value| value.as_f64() == Some(-1.0)) {
            return Some(UNLIMITED_CONTEXT);
        }
        limit(top).or_else(|| limit(own))
    }

    pub fn max_completion_tokens(&self) -> Option<u64> {
        limit(&self.0["top_provider"]["max_completion_tokens"]).or_else(|| limit(&self.0["max_completion_tokens"]))
    }

    /// The model's limit for an answer, but no more than a quarter of the context.
    pub fn recommended_max_tokens(&self) -> Option<u64> {
        let quarter = self.context_length().filter(|length| *length != UNLIMITED_CONTEXT).map_or(u64::MAX, |length| length / 4);
        Some(self.max_completion_tokens()?.min(quarter))
    }

    pub fn supported_parameters(&self) -> Option<Vec<&str>> {
        strings(&self.0["supported_parameters"])
    }

    pub fn supports(&self, parameter: &str) -> bool {
        self.supports_any(&[parameter])
    }

    pub fn supports_any(&self, parameters: &[&str]) -> bool {
        self.supported_parameters().is_some_and(|supported| supported.iter().any(|name| parameters.contains(name)))
    }

    pub fn supports_tools(&self) -> bool {
        self.supports_any(&["tools", "tool_choice"])
    }

    pub fn supports_reasoning(&self) -> bool {
        self.supports_any(&["reasoning", "reasoning_effort", "include_reasoning"])
    }

    /// Some models of Knox advertise web search by its price only.
    pub fn supports_web_search(&self) -> bool {
        self.supports_any(&["web_search", "web_search_options"]) || self.price("web_search").is_some()
    }

    fn modalities(&self, direction: &str) -> Option<Vec<&str>> {
        strings(&self.0["architecture"][direction])
    }

    pub fn supports_image_input(&self) -> bool {
        self.modalities("input_modalities").is_some_and(|list| list.contains(&"image"))
    }

    pub fn supports_image_output(&self) -> bool {
        self.modalities("output_modalities").is_some_and(|list| list.contains(&"image"))
    }

    pub fn capabilities(&self) -> ModelCapability {
        ModelCapability {
            upload_image: Some(self.supports_image_input()),
            tools: Some(self.supports_tools()),
            reasoning: Some(self.supports_reasoning()),
            web_search: Some(self.supports_web_search()),
            image_output: Some(self.supports_image_output()),
        }
    }

    /// A price as the list gives it: USD for a token, or for a million tokens with `pricing_in_display_units`.
    pub(super) fn price(&self, name: &str) -> Option<f64> {
        let raw = &self.0["pricing"][name];
        if raw.is_null() || raw.as_str() == Some("") {
            return None;
        }
        number(raw).filter(|price| *price >= 0.0)
    }

    pub fn pricing(&self) -> Option<ModelPricing> {
        let per_million = truthy(&self.0["pricing_in_display_units"]);
        let tokens = |name| self.price(name).map(|price| if per_million { price / 1000.0 } else { price * 1000.0 });
        Some(ModelPricing {
            prompt_per_1k: tokens("prompt")?,
            completion_per_1k: tokens("completion")?,
            image: self.price("image"),
            cache_read_per_1k: tokens("input_cache_read"),
            cache_write_per_1k: tokens("input_cache_write"),
            web_search: self.price("web_search"),
        })
    }

    /// Writes limits, capabilities, parameters and modalities into a configured model.
    pub fn enrich(&self, model: &mut ModelDescription) {
        if let Some(length) = self.context_length() {
            model.context_length = Some(length);
        }
        if let Some(max_tokens) = self.recommended_max_tokens() {
            model.completion_options.get_or_insert_default().max_tokens = Some(max_tokens);
        }
        model.capabilities = Some(self.capabilities());
        let fields = [
            (&mut model.supported_parameters, self.supported_parameters()),
            (&mut model.input_modalities, self.modalities("input_modalities")),
            (&mut model.output_modalities, self.modalities("output_modalities")),
        ];
        for (field, value) in fields {
            if value.is_some() {
                *field = owned(value);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn model(fields: Value) -> ModelMetadata {
        let mut entry = json!({
            "id": "openai/gpt-test",
            "supported_parameters": ["tools", "reasoning_effort"],
            "pricing": {"prompt": "0.000001", "completion": "0.000002", "web_search": "10.00"},
            "pricing_in_display_units": false,
        });
        entry.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
        ModelMetadata(entry)
    }

    #[test]
    fn a_configured_model_takes_its_limits_and_capabilities_from_the_list() {
        let entry = model(json!({
            "supported_parameters": ["tools", "tool_choice", "reasoning_effort"],
            "architecture": {"input_modalities": ["text", "image"], "output_modalities": ["text"]},
            "context_length": 200_000,
            "top_provider": {"max_completion_tokens": 64_000},
        }));
        let mut description = ModelDescription { context_length: Some(5), ..Default::default() };
        entry.enrich(&mut description);
        let capabilities = description.capabilities.unwrap();
        assert_eq!((capabilities.tools, capabilities.reasoning, capabilities.upload_image), (Some(true), Some(true), Some(true)));
        assert_eq!((capabilities.web_search, capabilities.image_output), (Some(true), Some(false)));
        assert_eq!((description.context_length, description.completion_options.unwrap().max_tokens), (Some(200_000), Some(50_000)));
        assert_eq!(description.input_modalities.unwrap(), ["text", "image"]);
        let pricing = entry.pricing().unwrap();
        assert!((pricing.prompt_per_1k - 0.001).abs() < 1e-12);
        assert_eq!(pricing.web_search, Some(10.0));
    }

    #[test]
    fn limits_of_a_list() {
        let limits = |fields| {
            let model = model(fields);
            (model.context_length(), model.recommended_max_tokens())
        };
        assert_eq!(limits(json!({"context_length": -1, "max_completion_tokens": 9000})), (Some(UNLIMITED_CONTEXT), Some(9000)));
        assert_eq!(limits(json!({"context_length": 8000, "top_provider": {"context_length": 4000, "max_completion_tokens": null}})), (Some(4000), None));
        assert_eq!(limits(json!({"context_length": 0, "max_completion_tokens": 0})), (None, None));
    }

    #[test]
    fn prices_may_be_for_a_million_tokens() {
        let entry = model(json!({"pricing": {"prompt": "10.00", "completion": "50.00"}, "pricing_in_display_units": true}));
        let pricing = entry.pricing().unwrap();
        assert!((pricing.prompt_per_1k - 0.01).abs() < 1e-12 && (pricing.completion_per_1k - 0.05).abs() < 1e-12);
        assert_eq!(model(json!({"pricing": {"prompt": "-1", "completion": "1"}})).pricing(), None);
        assert_eq!(model(json!({"pricing": {"prompt": "1"}})).pricing(), None);
    }
}
