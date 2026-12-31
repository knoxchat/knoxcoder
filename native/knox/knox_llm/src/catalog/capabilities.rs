// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a model can do: the live list first, then the config, then its name (`core/llm/autodetect.ts`, `toolSupport.ts`).

use super::{Catalogs, ModelMetadata};
use knox_types::{ModelCapability, ModelDescription};

const PROVIDERS_WITH_IMAGES: [&str; 4] = ["openai", "anthropic", "knoxchat", "openrouter"];

const MODELS_WITH_IMAGES: [&str; 10] = ["gemini", "gpt-6", "opus-4", "opus-5", "sonnet-4", "sonnet-5", "sonnet", "opus", "haiku", "pixtral"];

/// Names whose API takes tools (<https://platform.openai.com/docs/guides/function-calling#models-supporting-function-calling>).
const CLAUDE: [&str; 4] = ["claude-fable", "claude-sonnet", "claude-opus", "claude-haiku"];
const OPENAI_WITH_TOOLS: [&str; 3] = ["gpt-5", "gemini", "o3"];

impl Catalogs {
    fn answer(&self, model: &ModelDescription, live: fn(&ModelMetadata) -> bool, configured: fn(&ModelCapability) -> Option<bool>) -> Option<bool> {
        self.entry(&model.provider, &model.model).map(|entry| live(&entry)).or_else(|| model.capabilities.as_ref().and_then(configured))
    }

    pub fn supports_tools(&self, model: &ModelDescription) -> bool {
        self.answer(model, ModelMetadata::supports_tools, |capabilities| capabilities.tools).unwrap_or_else(|| {
            let name = model.model.to_lowercase();
            let starts_with = |prefixes: &[&str]| prefixes.iter().any(|prefix| name.starts_with(prefix));
            match model.provider.as_str() {
                "anthropic" => starts_with(&CLAUDE),
                "openai" => starts_with(&CLAUDE) || starts_with(&OPENAI_WITH_TOOLS),
                // A model these lists do not know yet most likely does.
                "knoxchat" | "openrouter" => true,
                _ => false,
            }
        })
    }

    pub fn supports_images(&self, model: &ModelDescription) -> bool {
        self.answer(model, ModelMetadata::supports_image_input, |capabilities| capabilities.upload_image).unwrap_or_else(|| {
            let name = model.model.to_lowercase();
            PROVIDERS_WITH_IMAGES.contains(&model.provider.as_str()) && MODELS_WITH_IMAGES.iter().any(|part| name.contains(part) || model.title.contains(part))
        })
    }

    pub fn supports_reasoning(&self, model: &ModelDescription) -> bool {
        self.answer(model, ModelMetadata::supports_reasoning, |capabilities| capabilities.reasoning).unwrap_or(false)
    }

    /// `modelSupportsWebSearchCapability`: whether the provider itself can search the web.
    pub fn supports_web_search(&self, model: &ModelDescription) -> bool {
        self.answer(model, ModelMetadata::supports_web_search, |capabilities| capabilities.web_search).unwrap_or(false)
    }
}

/// `llmCanGenerateInParallel`.
pub fn can_generate_in_parallel(provider: &str, model: &str) -> bool {
    match provider {
        "openai" => model.contains("gpt"),
        _ => ["anthropic", "knoxchat", "openrouter"].contains(&provider),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_util::testing::GlobalDir;
    use serde_json::json;

    fn model(provider: &str, model: &str) -> ModelDescription {
        ModelDescription { provider: provider.into(), model: model.into(), title: provider.into(), ..Default::default() }
    }

    #[test]
    fn names_tell_what_no_list_knows() {
        let _dir = GlobalDir::new();
        let catalogs = Catalogs::default();
        for (provider, name, images, tools) in [
            ("openai", "gpt-6-luna", true, false),
            ("openai", "gpt-5.1", false, true),
            ("openai", "o3-mini", false, true),
            ("openai", "llama3", false, false),
            ("openai", "deepseek-coder", false, false),
            ("anthropic", "claude-haiku-4.5", true, true),
            ("openrouter", "openai/gpt-6-luna", true, true),
            ("test", "claude-haiku-4.5", false, false),
        ] {
            let model = model(provider, name);
            assert_eq!((catalogs.supports_images(&model), catalogs.supports_tools(&model)), (images, tools), "{provider} {name}");
            assert!(!catalogs.supports_reasoning(&model) && !catalogs.supports_web_search(&model));
        }
    }

    #[test]
    fn the_config_overrides_the_name_and_the_list_the_config() {
        let _dir = GlobalDir::new();
        let catalogs = Catalogs::default();
        let capabilities = ModelCapability { upload_image: Some(true), tools: Some(false), web_search: Some(true), ..Default::default() };
        let mut configured = ModelDescription { capabilities: Some(capabilities), ..model("openai", "my-local-vlm") };
        assert!(catalogs.supports_images(&configured) && !catalogs.supports_tools(&configured) && catalogs.supports_web_search(&configured));

        // Each provider has its own list.
        let id = "anthropic/claude-sonnet-4.6";
        catalogs.openrouter.seed(vec![ModelMetadata(json!({"id": id, "supported_parameters": ["tools", "tool_choice"]}))]);
        catalogs.knox.seed(vec![ModelMetadata(json!({"id": id, "supported_parameters": ["temperature"]}))]);
        (configured.provider, configured.model) = ("openrouter".into(), id.into());
        assert!(catalogs.supports_tools(&configured) && !catalogs.supports_images(&configured));
        configured.provider = "knoxchat".into();
        assert!(!catalogs.supports_tools(&configured));
    }

    #[test]
    fn parallel_generation() {
        assert!(can_generate_in_parallel("openrouter", "openai/gpt-6-luna") && can_generate_in_parallel("openai", "gpt-6-sol"));
        assert!(!can_generate_in_parallel("openai", "llama3") && !can_generate_in_parallel("mock", "gpt"));
    }
}
