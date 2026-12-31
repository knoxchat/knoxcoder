// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Adding a model: the providers, what each asks for, and the configuration that comes out.

use indexmap::IndexMap;
use knox_types::protocol::oauth::OAuthErrorKind;
use knox_types::{CompletionOptions, ModelCapability, ModelDescription, ModelRole};
use knox_util::js;

use super::catalog::UNLIMITED;
use super::names::provider_name;
use crate::state::models::{CatalogModel, CatalogProvider};

/// A setting of the form.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Field {
    ApiKey,
    ApiBase,
    ContextLength,
    Temperature,
    TopP,
    TopK,
    PresencePenalty,
    FrequencyPenalty,
}

/// The range of a number; a missing end is open.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Range {
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
}

impl Field {
    pub fn label_key(self) -> &'static str {
        match self {
            Self::ApiKey => "apiKeyLabel",
            Self::ApiBase => "apiBase",
            Self::ContextLength => "contextLength",
            Self::Temperature => "temperature",
            Self::TopP => "topP",
            Self::TopK => "topK",
            Self::PresencePenalty => "presencePenalty",
            Self::FrequencyPenalty => "frequencyPenalty",
        }
    }

    pub fn placeholder_key(self) -> Option<&'static str> {
        match self {
            Self::ApiKey => Some("enterApiKey"),
            Self::ApiBase => Some("apiBase"),
            _ => None,
        }
    }

    pub fn is_secret(self) -> bool {
        self == Self::ApiKey
    }

    /// `None` = a text.
    pub fn range(self) -> Option<Range> {
        match self {
            Self::ApiKey | Self::ApiBase => None,
            Self::ContextLength => Some(Range { min: None, max: None, step: None }),
            Self::TopK => Some(Range { min: Some(0.), max: None, step: Some(1.) }),
            _ => Some(Range { min: Some(0.), max: Some(1.), step: Some(0.01) }),
        }
    }
}

const OPTIONS: [Field; 6] = [Field::ContextLength, Field::Temperature, Field::TopP, Field::TopK, Field::PresencePenalty, Field::FrequencyPenalty];

/// A model that a provider suggests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Preset {
    pub title: &'static str,
    pub description: &'static str,
    /// The title in the configuration.
    pub model_title: &'static str,
    pub model: &'static str,
    pub context_length: Option<u64>,
    pub system_message: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Provider {
    pub id: &'static str,
    pub title: &'static str,
    /// The heading of its models in the list by model.
    pub group_title: &'static str,
    pub description_key: &'static str,
    pub long_description_key: &'static str,
    pub api_key_url: &'static str,
    /// A file of the logos.
    pub logo: &'static str,
    /// Its page in the documentation.
    pub docs_page: &'static str,
    /// Models come from its catalog, after a sign-in or with a key.
    pub catalog: Option<CatalogProvider>,
    pub default_api_base: Option<&'static str>,
    pub default_context_length: Option<u64>,
    context_length: u64,
    pub presets: &'static [Preset],
}

const EXPERT: Option<&str> = Some("You are an expert software developer. You give helpful and concise responses.");

const fn catalog_preset(title: &'static str, description: &'static str) -> Preset {
    Preset { title, description, model_title: title, model: "openai/gpt-6-luna", context_length: Some(1_050_000), system_message: None }
}

const fn preset(title: &'static str, model: &'static str, context_length: u64, system_message: Option<&'static str>, description: &'static str) -> Preset {
    Preset { title, description, model_title: title, model, context_length: Some(context_length), system_message }
}

pub const PROVIDERS: [Provider; 4] = [
    Provider {
        id: "knoxchat",
        title: "KnoxStudio",
        group_title: "KnoxStudio",
        description_key: "accessModelsDescription",
        long_description_key: "knoxchatLongDescription",
        api_key_url: "https://knoxos.com/keys",
        logo: "knoxchat.png",
        docs_page: "knoxchat",
        catalog: Some(CatalogProvider::KnoxChat),
        default_api_base: Some("https://api.knoxos.com/v1/"),
        default_context_length: None,
        context_length: 128_000,
        presets: &[catalog_preset("KnoxStudio", "Models from KnoxStudio")],
    },
    Provider {
        id: "openrouter",
        title: "OpenRouter",
        group_title: "OpenRouter",
        description_key: "openrouterDescription",
        long_description_key: "openrouterLongDescription",
        api_key_url: "https://openrouter.ai/keys",
        logo: "openrouter.svg",
        docs_page: "openrouter",
        catalog: Some(CatalogProvider::OpenRouter),
        default_api_base: Some("https://openrouter.ai/api/v1/"),
        default_context_length: None,
        context_length: 128_000,
        presets: &[catalog_preset("OpenRouter", "Models from OpenRouter")],
    },
    Provider {
        id: "openai",
        title: "OpenAI",
        group_title: "Open AI",
        description_key: "openaiDescription",
        long_description_key: "openaiLongDescription",
        api_key_url: "https://platform.openai.com/account/api-keys",
        logo: "openai.svg",
        docs_page: "openai",
        catalog: None,
        default_api_base: None,
        default_context_length: None,
        context_length: 128_000,
        presets: &[
            preset("GPT-6.1 Sol", "gpt-6.1-sol", 1_050_000, EXPERT, "OpenAI's most capable model, with a 1M-token context window and image input."),
            preset("GPT-6 Luna", "gpt-6-luna", 1_050_000, EXPERT, "A fast, low-cost model with a 1M-token context window and image input."),
            Preset {
                title: "Autodetect",
                description: "Automatically populate the model list by calling the /models endpoint of the server",
                model_title: "OpenAI",
                model: AUTODETECT,
                context_length: None,
                system_message: None,
            },
        ],
    },
    Provider {
        id: "anthropic",
        title: "Anthropic",
        group_title: "Anthropic",
        description_key: "anthropicDescription",
        long_description_key: "anthropicLongDescription",
        api_key_url: "https://console.anthropic.com/account/keys",
        logo: "anthropic.svg",
        docs_page: "anthropicllm",
        catalog: None,
        default_api_base: None,
        default_context_length: Some(100_000),
        context_length: 1_000_000,
        presets: &[
            preset(
                "Claude Sonnet 5.5",
                "claude-sonnet-5-5",
                1_000_000,
                None,
                "Anthropic's balanced model for coding and agents, with a 1M-token context window.",
            ),
            preset("Claude Opus 5.5", "claude-opus-5-5", 1_000_000, None, "Anthropic's most capable model, with a 1M-token context window."),
            preset("Claude Haiku 5.5", "claude-haiku-5-5", 1_000_000, None, "The fastest Claude model: a compact model for near-instant responsiveness."),
        ],
    },
];

const AUTODETECT: &str = "AUTODETECT";

pub fn provider(id: &str) -> Option<&'static Provider> {
    PROVIDERS.iter().find(|provider| provider.id == id)
}

impl CatalogProvider {
    pub fn id(self) -> &'static str {
        match self {
            Self::KnoxChat => "knoxchat",
            Self::OpenRouter => "openrouter",
        }
    }
}

impl Provider {
    /// What the form must have.
    pub fn required(&self) -> &'static [Field] {
        if self.catalog.is_some() { &[] } else { &[Field::ApiKey] }
    }

    /// What the form offers under Advanced.
    pub fn optional(&self) -> impl Iterator<Item = Field> {
        let has_catalog = self.catalog.is_some();
        has_catalog.then_some(Field::ApiKey).into_iter().chain(OPTIONS).chain(has_catalog.then_some(Field::ApiBase))
    }

    /// What a field shows before the user types.
    pub fn default_value(&self, field: Field) -> Option<String> {
        match field {
            Field::ApiBase => self.default_api_base.map(Into::into),
            Field::ContextLength => self.default_context_length.map(|length| length.to_string()),
            _ => None,
        }
    }

    /// The form can connect: signed in, or with a key.
    pub fn is_ready(&self, draft: &IndexMap<Field, String>, is_signed_in: bool) -> bool {
        (self.catalog.is_some() && is_signed_in) || draft.get(&Field::ApiKey).is_some_and(|key| !js::trim(key).is_empty())
    }

    /// The models it suggests in the list by model.
    pub fn suggestions(&self) -> impl Iterator<Item = &'static Preset> {
        self.presets.iter().filter(|preset| self.catalog.is_none() && preset.model != AUTODETECT)
    }

    /// The configuration of a suggested model with what the user filled in.
    pub fn configure(&self, preset: &Preset, draft: &IndexMap<Field, String>) -> ModelDescription {
        let model = ModelDescription {
            title: preset.model_title.into(),
            model: preset.model.into(),
            context_length: preset.context_length.or(Some(self.context_length)),
            system_message: preset.system_message.map(Into::into),
            ..ModelDescription::default()
        };
        self.fill_in(model, draft)
    }

    pub fn configure_catalog_model(&self, entry: &CatalogModel, draft: &IndexMap<Field, String>) -> ModelDescription {
        let yes = |is_supported: bool| is_supported.then_some(true);
        let model = ModelDescription {
            title: entry.title.clone(),
            model: entry.model.clone(),
            context_length: Some(entry.context_length).filter(|length| *length != UNLIMITED),
            supported_parameters: entry.supported_parameters.clone(),
            capabilities: Some(ModelCapability {
                tools: yes(entry.supports_tools),
                reasoning: yes(entry.supports_reasoning),
                web_search: yes(entry.supports_web_search),
                ..ModelCapability::default()
            }),
            ..ModelDescription::default()
        };
        self.fill_in(model, draft)
    }

    fn fill_in(&self, mut model: ModelDescription, draft: &IndexMap<Field, String>) -> ModelDescription {
        model.provider = self.id.into();
        // One model does everything, so the choice in the composer is the only one there is.
        model.roles = Some(ModelRole::ALL.to_vec());
        for (field, value) in draft {
            let value = js::trim(value);
            if value.is_empty() {
                continue;
            }
            let number = value.parse::<f64>().ok().filter(|number| number.is_finite());
            let mut options = model.completion_options.take().unwrap_or_default();
            match field {
                Field::ApiKey => model.api_key = Some(value.into()),
                Field::ApiBase => model.api_base = Some(value.into()),
                Field::ContextLength => model.context_length = number.map(|number| number as u64).or(model.context_length),
                Field::Temperature => options.temperature = number,
                Field::TopP => options.top_p = number,
                Field::TopK => options.top_k = number,
                Field::PresencePenalty => options.presence_penalty = number,
                Field::FrequencyPenalty => options.frequency_penalty = number,
            }
            model.completion_options = Some(options).filter(|options| *options != CompletionOptions::default());
        }
        model
    }
}

/// A title that no other model has, the way the core picks it for the YAML file, so that the new model can be selected.
pub fn unique_title(existing: &[ModelDescription], title: &str, provider: &str) -> String {
    let is_free = |title: &str| !existing.iter().any(|model| model.title == title);
    if is_free(title) {
        return title.into();
    }
    let named = match provider_name(provider) {
        "" => title.to_string(),
        provider => format!("{provider} · {title}"),
    };
    if is_free(&named) {
        return named;
    }
    (1..).map(|n| format!("{named} ({n})")).find(|title| is_free(title)).unwrap_or(named)
}

/// Why a sign-in failed.
pub fn oauth_error_key(error: OAuthErrorKind, provider: CatalogProvider) -> &'static str {
    use OAuthErrorKind as E;
    match (error, provider) {
        (E::PortInUse | E::BindFailed, CatalogProvider::OpenRouter) => "oauthErrorOpenRouterPortInUse",
        (E::Offline, CatalogProvider::OpenRouter) => "oauthErrorOpenRouterOffline",
        (E::Tls, CatalogProvider::OpenRouter) => "oauthErrorOpenRouterTls",
        (E::Exchange, CatalogProvider::OpenRouter) => "oauthErrorOpenRouterExchange",
        (E::PortInUse | E::BindFailed, _) => "oauthErrorPortInUse",
        (E::Offline, _) => "oauthErrorOffline",
        (E::Tls, _) => "oauthErrorTls",
        (E::Exchange, _) => "oauthErrorExchange",
        // Cancelling shows nothing: see `OAuthStatus::visible_error`.
        (E::Denied | E::Cancelled, _) => "oauthErrorDenied",
        (E::StateMismatch, _) => "oauthErrorStateMismatch",
        (E::Timeout, _) => "oauthErrorTimeout",
        (E::Expired, _) => "oauthErrorExpired",
        (E::OpenBrowser, _) => "oauthErrorOpenBrowser",
    }
}

/// Where the user sees and revokes the key that OpenRouter made for Knox.
pub fn open_router_key_url(key_hash: &str) -> String {
    format!("https://openrouter.ai/keys/{}", js::encode_uri_component(key_hash))
}

/// The name of a reasoning effort. `None` = show the effort as it is.
pub fn effort_label_key(effort: &str) -> Option<&'static str> {
    Some(match effort.to_lowercase().as_str() {
        "none" => "reasoningEffortLevelNone",
        "minimal" => "reasoningEffortLevelMinimal",
        "low" => "reasoningEffortLevelLow",
        "medium" => "reasoningEffortLevelMedium",
        "high" => "reasoningEffortLevelHigh",
        "xhigh" | "x-high" => "reasoningEffortLevelXHigh",
        "max" => "reasoningEffortLevelMax",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use knox_util::i18n::Language;

    use super::*;
    use crate::TEXTS;

    fn draft(fields: &[(Field, &str)]) -> IndexMap<Field, String> {
        fields.iter().map(|(field, value)| (*field, value.to_string())).collect()
    }

    #[test]
    fn providers() {
        assert_eq!(PROVIDERS.map(|provider| provider.id), ["knoxchat", "openrouter", "openai", "anthropic"]);
        let suggested: Vec<_> = PROVIDERS.iter().flat_map(|provider| provider.suggestions().map(|preset| (provider.group_title, preset.model))).collect();
        let expected = [
            ("Open AI", "gpt-6.1-sol"),
            ("Open AI", "gpt-6-luna"),
            ("Anthropic", "claude-sonnet-5-5"),
            ("Anthropic", "claude-opus-5-5"),
            ("Anthropic", "claude-haiku-5-5"),
        ];
        assert_eq!(suggested, expected);
        for (id, draft, is_signed_in, expected) in [
            ("knoxchat", draft(&[]), false, false),
            ("knoxchat", draft(&[]), true, true),
            ("openrouter", draft(&[(Field::ApiKey, "sk-or-test")]), false, true),
            ("openai", draft(&[]), true, false),
            ("openai", draft(&[(Field::ApiKey, "sk-test")]), false, true),
        ] {
            assert_eq!(provider(id).unwrap().is_ready(&draft, is_signed_in), expected, "{id}");
        }
        for provider in PROVIDERS {
            for key in [provider.description_key, provider.long_description_key].into_iter().chain(provider.optional().map(Field::label_key)) {
                assert_ne!(TEXTS.translate(Language::English, key, &[]), key);
            }
        }
    }

    #[test]
    fn configurations() {
        let knox = provider("knoxchat").unwrap();
        let model = knox.configure(&knox.presets[0], &draft(&[(Field::ApiKey, "sk-test"), (Field::Temperature, "0.4"), (Field::TopP, ""), (Field::TopK, "x")]));
        assert_eq!((model.provider.as_str(), model.title.as_str(), model.api_key.as_deref()), ("knoxchat", "KnoxStudio", Some("sk-test")));
        assert_eq!(model.roles.as_deref(), Some(&ModelRole::ALL[..]));
        assert_eq!(model.completion_options, Some(CompletionOptions { temperature: Some(0.4), ..Default::default() }));
        let entry = &crate::models::catalog::fallback_models()[0];
        let model = knox.configure_catalog_model(entry, &draft(&[]));
        let capabilities = ModelCapability { tools: Some(true), reasoning: Some(true), ..Default::default() };
        assert_eq!((model.context_length, model.capabilities, model.completion_options), (None, Some(capabilities), None));
        let openai = provider("openai").unwrap();
        assert_eq!(openai.configure(&openai.presets[2], &draft(&[])).context_length, Some(128_000));
    }

    #[test]
    fn titles_are_unique() {
        let models = |titles: &[&str]| titles.iter().map(|title| ModelDescription { title: title.to_string(), ..Default::default() }).collect::<Vec<_>>();
        let haiku = "Anthropic: Claude Haiku 5.5";
        for (existing, expected) in [
            (vec![], "Anthropic: Claude Haiku 5.5"),
            (vec![haiku], "KnoxStudio · Anthropic: Claude Haiku 5.5"),
            (vec![haiku, "KnoxStudio · Anthropic: Claude Haiku 5.5"], "KnoxStudio · Anthropic: Claude Haiku 5.5 (1)"),
        ] {
            assert_eq!(unique_title(&models(&existing), haiku, "knoxchat"), expected);
        }
    }

    #[test]
    fn sign_in_errors() {
        use OAuthErrorKind as E;
        for (error, provider, expected) in [
            (E::Denied, CatalogProvider::KnoxChat, "oauthErrorDenied"),
            (E::BindFailed, CatalogProvider::KnoxChat, "oauthErrorPortInUse"),
            (E::Expired, CatalogProvider::KnoxChat, "oauthErrorExpired"),
            (E::PortInUse, CatalogProvider::OpenRouter, "oauthErrorOpenRouterPortInUse"),
            (E::BindFailed, CatalogProvider::OpenRouter, "oauthErrorOpenRouterPortInUse"),
            (E::Offline, CatalogProvider::OpenRouter, "oauthErrorOpenRouterOffline"),
            (E::Tls, CatalogProvider::OpenRouter, "oauthErrorOpenRouterTls"),
            (E::Exchange, CatalogProvider::OpenRouter, "oauthErrorOpenRouterExchange"),
            (E::Denied, CatalogProvider::OpenRouter, "oauthErrorDenied"),
        ] {
            assert_eq!(oauth_error_key(error, provider), expected);
        }
        assert_eq!((effort_label_key("high"), effort_label_key("odd")), (Some("reasoningEffortLevelHigh"), None));
        assert_eq!(open_router_key_url("a/b"), "https://openrouter.ai/keys/a%2Fb");
    }
}
