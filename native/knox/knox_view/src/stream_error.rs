// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the chat says when a stream fails.

use knox_util::js;

use crate::state::State;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ErrorKind {
    RateLimit,
    Quota,
    NotFound,
    Unauthorized,
    Overloaded,
    /// Nothing listens at the address of the model.
    Refused,
    TimedOut,
    #[default]
    Generic,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct StreamError {
    pub message: String,
    pub status_code: Option<u16>,
    pub kind: ErrorKind,
    pub provider: Option<String>,
    pub model: Option<String>,
    /// All the tokens the session used.
    pub tokens: u64,
    /// In US dollars; `None` = the price is not known.
    pub cost: Option<f64>,
}

impl StreamError {
    /// Reads the message of a failed request, like `HTTP 429 rate limited` or `401 invalid key`.
    pub fn new(message: &str) -> Self {
        let mut words = message.split(' ');
        let status = words.next().filter(|word| *word != "HTTP").or_else(|| words.next()).filter(|status| message.len() > status.len());
        let status_code = status.and_then(|status| status.parse().ok()).filter(|code| (100..600).contains(code));
        let lower = message.to_lowercase();
        let kind = if status_code == Some(429) || re!(r"\brate.?limit|too many requests\b").is_match(&lower) {
            ErrorKind::RateLimit
        } else if status_code == Some(402) || re!(r"\binsufficient (?:quota|credit)|payment required\b").is_match(&lower) {
            ErrorKind::Quota
        } else if status_code == Some(404) || re!(r"model.{0,20}not found").is_match(&lower) {
            ErrorKind::NotFound
        } else if matches!(status_code, Some(401 | 403)) || lower.contains("invalid api key") || lower.contains("unauthorized") {
            ErrorKind::Unauthorized
        } else if status_code == Some(503) || lower.contains("overloaded") || lower.contains("malformed") {
            ErrorKind::Overloaded
        } else if lower.contains("connection refused") {
            ErrorKind::Refused
        } else if lower.contains("request timed out") {
            ErrorKind::TimedOut
        } else {
            ErrorKind::Generic
        };
        Self { message: message.into(), status_code, kind, ..Self::default() }
    }

    /// With the chat's model and what the session has cost.
    pub fn in_chat(message: &str, state: &State) -> Self {
        let models = &state.models;
        let model = models.models.iter().find(|model| model.title == models.title());
        let id = model.map_or(models.title(), |model| &model.model);
        let (mut prompt, mut completion) = (0, 0);
        for usage in state.chat.history.iter().flat_map(|item| &item.prompt_logs).filter_map(|log| log.usage.as_ref()) {
            prompt += usage.prompt_tokens.unwrap_or(0);
            completion += usage.completion_tokens.unwrap_or(0);
        }
        let mut catalogs = [&models.knox_chat, &models.open_router].into_iter();
        let pricing = catalogs.find_map(|catalog| catalog.models.iter().find(|entry| entry.model == id)?.pricing);
        Self {
            provider: model.map(|model| model.provider.clone()),
            model: Some(id.to_string()).filter(|id| !id.is_empty()),
            tokens: prompt + completion,
            cost: pricing.map(|pricing| prompt as f64 / 1000. * pricing.prompt_per_1k + completion as f64 / 1000. * pricing.completion_per_1k),
            ..Self::new(message)
        }
    }

    /// What the user can do about it. Rate limits and quotas have a hint for each provider.
    pub fn hint_key(&self) -> Option<&'static str> {
        let provider = self.provider.as_deref().unwrap_or_default().to_lowercase().replace([' ', '_', '-'], "");
        Some(match (self.kind, provider.as_str()) {
            (ErrorKind::RateLimit, "knoxchat" | "knoxstudio") => "errorRateLimitHintKnoxChat",
            (ErrorKind::RateLimit, "openai") => "errorRateLimitHintOpenAI",
            (ErrorKind::RateLimit, "anthropic") => "errorRateLimitHintAnthropic",
            (ErrorKind::RateLimit, "openrouter") => "errorRateLimitHintOpenRouter",
            (ErrorKind::RateLimit, _) => "errorRateLimitHint",
            (ErrorKind::Quota, "knoxchat" | "knoxstudio") => "errorQuotaHintKnoxChat",
            (ErrorKind::Quota, "openai") => "errorQuotaHintOpenAI",
            (ErrorKind::Quota, "anthropic") => "errorQuotaHintAnthropic",
            (ErrorKind::Quota, "openrouter") => "errorQuotaHintOpenRouter",
            (ErrorKind::Quota, _) => "errorQuotaHint",
            (ErrorKind::Unauthorized, _) => "invalidApiKey",
            (ErrorKind::NotFound, _) => "modelNotFound",
            (ErrorKind::Overloaded, _) => "serverOverloaded",
            (ErrorKind::Refused, _) => "errorRefusedHint",
            (ErrorKind::TimedOut, _) => "errorTimedOutHint",
            (ErrorKind::Generic, _) => return None,
        })
    }

    /// What the session has cost, in dollars.
    pub fn cost_label(&self) -> String {
        format_cost(self.cost)
    }

    /// The text of the button that copies the error, for a report.
    pub fn diagnostic(&self) -> String {
        let kind = match self.kind {
            ErrorKind::RateLimit => "rate-limit",
            ErrorKind::Quota => "quota",
            ErrorKind::NotFound => "not-found",
            ErrorKind::Unauthorized => "unauthorized",
            ErrorKind::Overloaded => "overloaded",
            ErrorKind::Refused => "refused",
            ErrorKind::TimedOut => "timeout",
            ErrorKind::Generic => "generic",
        };
        let mut lines = vec![format!("knox error kind={kind}")];
        lines.extend(self.status_code.map(|code| format!("status={code}")));
        lines.extend(self.provider.as_ref().map(|provider| format!("provider={provider}")));
        lines.extend(self.model.as_ref().map(|model| format!("model={model}")));
        lines.push(format!("costSoFar={} tokens={}", format_cost(self.cost), self.tokens));
        if !self.message.is_empty() {
            lines.push(format!("message={}", self.message));
        }
        lines.join("\n")
    }
}

fn format_cost(cost: Option<f64>) -> String {
    match cost {
        None => "unknown".into(),
        Some(cost) => format!("${}", js::to_fixed(cost, if cost > 0. && cost < 0.01 { 4 } else { 2 })),
    }
}

#[cfg(test)]
mod tests {
    use knox_types::{ChatRole, ModelDescription, PromptLog};
    use serde_json::json;

    use super::*;
    use crate::state::HistoryItem;
    use crate::state::models::{CatalogModel, Pricing};

    #[test]
    fn kinds_and_hints() {
        for (message, provider, code, kind, hint) in [
            ("HTTP 429 rate limited", "OpenAI", Some(429), ErrorKind::RateLimit, Some("errorRateLimitHintOpenAI")),
            ("HTTP 429", "openrouter", Some(429), ErrorKind::RateLimit, Some("errorRateLimitHintOpenRouter")),
            ("rate limit", "", None, ErrorKind::RateLimit, Some("errorRateLimitHint")),
            ("HTTP 402 payment required", "knoxchat", Some(402), ErrorKind::Quota, Some("errorQuotaHintKnoxChat")),
            ("Insufficient credit", "Anthropic", None, ErrorKind::Quota, Some("errorQuotaHintAnthropic")),
            ("401 invalid key", "x", Some(401), ErrorKind::Unauthorized, Some("invalidApiKey")),
            ("model foo not found", "x", None, ErrorKind::NotFound, Some("modelNotFound")),
            ("overloaded by provider", "x", None, ErrorKind::Overloaded, Some("serverOverloaded")),
            ("request to http://127.0.0.1:1234/v1 failed, reason: Connection refused (os error 111)", "x", None, ErrorKind::Refused, Some("errorRefusedHint")),
            ("Request timed out.", "x", None, ErrorKind::TimedOut, Some("errorTimedOutHint")),
            ("500", "x", None, ErrorKind::Generic, None),
            ("", "x", None, ErrorKind::Generic, None),
        ] {
            let error = StreamError { provider: Some(provider.into()), ..StreamError::new(message) };
            assert_eq!((error.status_code, error.kind, error.hint_key()), (code, kind, hint), "{message}");
        }
        assert!(StreamError::new("HTTP 402 payment required").diagnostic().contains("kind=quota"));
    }

    #[test]
    fn the_cost_of_the_session() {
        let mut state = State::default();
        let log: PromptLog = serde_json::from_value(
            json!({"modelTitle": "gpt", "completionOptions": {"model": "gpt-4o"}, "prompt": "", "completion": "", "usage": {"promptTokens": 1000, "completionTokens": 500}}),
        )
        .unwrap();
        state.chat.history = vec![HistoryItem { prompt_logs: vec![log], ..HistoryItem::new(ChatRole::Assistant, "ok") }].into();
        state.models.models = vec![ModelDescription { title: "gpt".into(), provider: "openai".into(), model: "gpt-4o".into(), ..Default::default() }];
        state.models.selected = Some("gpt".into());
        assert!(StreamError::in_chat("HTTP 429", &state).diagnostic().contains("costSoFar=unknown tokens=1500"));
        state.models.open_router.models =
            vec![CatalogModel { model: "gpt-4o".into(), pricing: Some(Pricing { prompt_per_1k: 0.005, completion_per_1k: 0.015 }), ..Default::default() }];
        let error = StreamError::in_chat("HTTP 429 slow down", &state);
        assert_eq!(
            error.diagnostic(),
            "knox error kind=rate-limit\nstatus=429\nprovider=openai\nmodel=gpt-4o\ncostSoFar=$0.01 tokens=1500\nmessage=HTTP 429 slow down"
        );
        assert_eq!([None, Some(0.), Some(0.001), Some(2.5)].map(format_cost), ["unknown", "$0.00", "$0.0010", "$2.50"]);
    }
}
