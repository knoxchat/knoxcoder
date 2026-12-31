// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which model answers, where and with which key (`core/jev/config.ts`, `core/jev/models.ts`).

use crate::http::attribution::is_openrouter_api_url;
use crate::http::hosts::is_knox_url;
use crate::oauth::session::SessionKeys;
use knox_types::{JevConfig, ModelDescription};
use knox_util::js;
use std::time::Duration;
use url::Url;

/// Only these two serve Jev. A `baseUrl` of another host is ignored, so that a leftover one cannot leak a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    KnoxChat,
    OpenRouter,
}

/// The name of Jev in settings, whichever version a provider has.
pub const JEV: &str = "jev";
/// Google's decision model, which only OpenRouter has.
pub const GEMINI_DECISION: &str = "google/gemini-decision-1";
/// The models for a settings list.
pub const DECISION_MODELS: [&str; 2] = [JEV, GEMINI_DECISION];

const KNOX_JEV: &str = "jev-1.13.0";
const OPENROUTER_JEV: &str = "typesafe/jev-1.14";

impl Provider {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::KnoxChat => "knoxchat",
            Self::OpenRouter => "openrouter",
        }
    }

    pub(super) fn origin(self) -> &'static str {
        match self {
            Self::KnoxChat => "https://api.knoxos.com",
            Self::OpenRouter => "https://openrouter.ai/api",
        }
    }

    fn of_url(url: &str) -> Option<Self> {
        if Url::parse(url).is_ok_and(|url| is_openrouter_api_url(&url)) { Some(Self::OpenRouter) } else { is_knox_url(url).then_some(Self::KnoxChat) }
    }

    fn of_model(model: &ModelDescription) -> Option<Self> {
        match model.provider.to_lowercase().as_str() {
            "knoxchat" => Some(Self::KnoxChat),
            "openrouter" => Some(Self::OpenRouter),
            _ => Self::of_url(model.api_base.as_deref()?),
        }
    }

    /// `mapJevModel`: the configured model by the name this provider knows.
    pub(super) fn model(self, id: &str) -> String {
        if is_gemini(id) {
            return GEMINI_DECISION.into();
        }
        let bare = id.strip_prefix('~').unwrap_or(id).strip_prefix("typesafe/");
        match (self, id) {
            (Self::KnoxChat, "" | JEV) => KNOX_JEV,
            (Self::KnoxChat, _) => match bare {
                Some("") => KNOX_JEV,
                Some(bare) => bare,
                None => id,
            },
            (Self::OpenRouter, "" | JEV) => OPENROUTER_JEV,
            (Self::OpenRouter, "jev-latest") => "~typesafe/jev-latest",
            (Self::OpenRouter, _) if bare.is_none() && id.starts_with("jev-") => {
                if re!(r"^jev-1\.13(\.|$)").is_match(id) {
                    "typesafe/jev-1.13"
                } else {
                    OPENROUTER_JEV
                }
            }
            (Self::OpenRouter, _) => id,
        }
        .into()
    }
}

/// `isGeminiDecisionModel`. It takes images only at the top level of the state.
pub fn is_gemini(model: &str) -> bool {
    let id = js::trim(model).to_lowercase();
    matches!(id.as_str(), GEMINI_DECISION | "gemini-decision-1" | "gemini-decision" | "google/gemini-decision") || id.ends_with("/gemini-decision-1")
}

/// Jev as the config has it. Off unless it is turned on.
#[derive(Clone, Debug, PartialEq)]
pub struct Runtime {
    pub enabled: bool,
    pub model: String,
    pub provider: Provider,
    pub timeout: Duration,
    /// A failure falls back to the heuristics; otherwise it is an error.
    pub fail_open: bool,
    pub(super) key: Option<String>,
}

impl Runtime {
    pub(super) fn can_ask(&self) -> bool {
        self.enabled && self.key.is_some()
    }
}

/// The `jev:` block and what the chat models add to it.
#[derive(Clone, Debug, Default)]
pub(super) struct Settings {
    config: JevConfig,
    /// The provider of the chat model, with the keys of its models. It counts also while it has no key, because asking the
    /// other one would silently bill it.
    chat: Option<(Provider, Vec<String>)>,
}

fn text(value: Option<&String>) -> Option<&str> {
    value.map(|value| js::trim(value)).filter(|value| !value.is_empty())
}

impl Settings {
    /// `chat_models`: the selected model first, then the others of the chat role, then the rest.
    pub(super) fn new(config: Option<&JevConfig>, chat_models: &[&ModelDescription]) -> Self {
        let provider = chat_models.iter().find_map(|model| Provider::of_model(model));
        let keys = |provider| {
            let models = chat_models.iter().filter(|model| Provider::of_model(model) == Some(provider));
            models.map(|model| text(model.api_key.as_ref()).unwrap_or_default().to_string()).collect()
        };
        Self { config: config.cloned().unwrap_or_default(), chat: provider.map(|provider| (provider, keys(provider))) }
    }

    /// Resolved for every use, because a sign-in may come after the config was read.
    pub(super) fn runtime(&self, session: &SessionKeys) -> Runtime {
        let config = &self.config;
        let live = |provider: Provider| session.resolve(provider.name(), None);
        let of_chat =
            self.chat.as_ref().and_then(|(provider, keys)| keys.iter().find_map(|key| if key.is_empty() { live(*provider) } else { Some(key.clone()) }));
        let key = text(config.api_key.as_ref()).map(str::to_string).or(of_chat);
        let is_openrouter_key = |key: &String| key.to_lowercase().starts_with("sk-or-");
        let asked = text(config.model.as_ref()).unwrap_or_default();

        let (provider, key) = if is_gemini(asked) {
            (Provider::OpenRouter, key.filter(is_openrouter_key).or_else(|| live(Provider::OpenRouter)))
        } else {
            let provider = if key.as_ref().is_some_and(is_openrouter_key) {
                Provider::OpenRouter
            } else {
                let of_base = || Provider::of_url(text(config.base_url.as_ref())?);
                let of_session = || [Provider::KnoxChat, Provider::OpenRouter].into_iter().find(|provider| live(*provider).is_some());
                self.chat.as_ref().map(|(provider, _)| *provider).or_else(of_base).or_else(of_session).unwrap_or(Provider::KnoxChat)
            };
            (provider, key.or_else(|| live(provider)))
        };
        Runtime {
            enabled: config.enabled == Some(true),
            model: provider.model(asked),
            provider,
            timeout: Duration::from_millis(config.timeout_ms.map_or(8_000, |ms| ms.clamp(50, 30_000))),
            fail_open: config.fail_open != Some(false),
            key,
        }
    }
}
