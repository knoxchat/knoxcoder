// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! OpenAI and what is compatible with it: KnoxChat, OpenRouter, servers of local models (`llms/OpenAI.ts`, `KnoxChat.ts`,
//! `OpenRouter.ts`, `pkg/openai-adapters/apis/OpenAI.ts`).

use super::body::{Body, apply_cache_breakpoints, chat_body, from_chunk, from_response, needs_cache_breakpoints, usage};
use super::{Chunks, Inner, Prepared, Provider, Reported, bare, read_json};
use crate::catalog::{ModelMetadata, listed};
use crate::constants::UNLIMITED_CONTEXT;
use crate::http::sse::{self, Reading};
use crate::http::{LlmError, LlmErrorKind, Request, is_cancelled, truthy};
use anyhow::{Context, Result, anyhow};
use futures::StreamExt;
use futures::stream::{iter, once};
use knox_types::{CancellationToken, ChatMessage, CompletionOptions};
use knox_util::js;
use reqwest::Response;
use reqwest::header::HeaderMap;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};
use std::time::Duration;

/// Old models without a chat endpoint.
const COMPLETION_MODELS: [&str; 10] =
    ["text-davinci-002", "text-davinci-003", "code-davinci-002", "text-ada-001", "text-babbage-001", "text-curie-001", "davinci", "curie", "babbage", "ada"];

/// Models that take chats only, also where legacy completions are asked for.
const CHAT_ONLY_MODELS: [&str; 3] = ["gpt-6.1-sol", "gpt-6-luna", "gpt-6-sol"];

/// Fields of a body that go out only when `supported_parameters` of the model has them. The last three are for Knox-MS.
const PARAMETERS: [&str; 29] = [
    "max_tokens",
    "max_completion_tokens",
    "temperature",
    "top_p",
    "top_k",
    "frequency_penalty",
    "presence_penalty",
    "repetition_penalty",
    "min_p",
    "stop",
    "tools",
    "tool_choice",
    "response_format",
    "seed",
    "logprobs",
    "top_logprobs",
    "logit_bias",
    "reasoning",
    "reasoning_effort",
    "include_reasoning",
    "structured_outputs",
    "verbosity",
    "web_search",
    "web_search_options",
    "prediction",
    "parallel_tool_calls",
    "session_id",
    "memory_mode",
    "project_id",
];

/// The OpenAI SDK waited this long for the start of an answer, and tried this often again.
const HEADERS_LIMIT: Duration = Duration::from_secs(600);
const RETRIES: u32 = 2;

/// `isOpenAIReasoningSeriesModel`: o1, o3, o4 and their variants, not `openai/gpt-…`.
fn is_o_series(model: &str) -> bool {
    re!(r"(?i)^(?:o1|o3|o4)(?:-|$)").is_match(bare(model))
}

impl Inner {
    fn api_host(&self) -> Option<String> {
        self.url("").ok()?.host_str().map(str::to_string)
    }

    fn key(&self) -> Option<&str> {
        self.description.api_key.as_deref()
    }

    /// Headers of the own way (`_getHeaders`). The SDK's way sends no `api-key`, which is for Azure.
    fn with_own_headers(&self, request: Request) -> Request {
        let request = self.with_sdk_headers(request);
        match self.key() {
            Some(key) => request.header("api-key", key),
            None => request,
        }
    }

    fn with_sdk_headers(&self, request: Request) -> Request {
        let request = request.header("Content-Type", "application/json");
        match self.key() {
            Some(key) => request.header("Authorization", format!("Bearer {key}")),
            None => request,
        }
    }

    pub(super) async fn openai_models(&self) -> Result<Vec<String>> {
        let request = self.with_own_headers(Request::get(self.url("models")?));
        let answer: Value = self.fetch(request, &CancellationToken::new()).await?.json().await.context("The list of models cannot be read")?;
        let models = answer["data"].as_array().ok_or_else(|| anyhow!("The server sent no list of models."))?;
        Ok(models.iter().filter_map(|model| model["id"].as_str().map(str::to_string)).collect())
    }

    /// The entry of `model` in the list of its server. OpenAI's own list says nothing about its models.
    async fn live_metadata(&self, model: &str) -> Option<Arc<ModelMetadata>> {
        let host = self.api_host()?;
        if self.provider == Provider::OpenAi && host == "api.openai.com" {
            return None;
        }
        let url = self.url("models").ok()?;
        let fetch = async {
            let response = self.fetch(self.with_own_headers(Request::get(url.as_str())), &CancellationToken::new()).await?;
            let models = listed(response.json().await?);
            self.shared.catalogs.seed_from_host(&self.description.provider, self.description.api_base.as_deref(), &models);
            Ok(models)
        };
        let models = self.shared.catalogs.of_host(url.as_str(), self.key(), fetch).await;
        models.iter().find(|entry| entry.is(model)).cloned()
    }

    /// Takes the limits of the model from the live list: where the config sets none, and always for Knox and OpenRouter,
    /// because a config may have kept old ones.
    pub(super) async fn use_live_limits(
        &self,
        mut options: CompletionOptions,
        cancel: &CancellationToken,
    ) -> Result<(CompletionOptions, Option<Arc<ModelMetadata>>)> {
        let metadata = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(LlmError::cancelled().into()),
            metadata = self.live_metadata(self.model_of(&options)) => metadata,
        };
        let Some(entry) = &metadata else { return Ok((options, None)) };
        let base = self.description.api_base.as_deref().unwrap_or_default();
        let prefers_live =
            self.provider != Provider::OpenAi || crate::http::hosts::is_knox_url(base) || self.api_host().is_some_and(|host| host.contains("openrouter.ai"));
        if let Some(length) = entry.context_length().filter(|_| prefers_live || !self.configured.context_length) {
            self.context_length.store(length, Ordering::Relaxed);
        }
        let quarter = Some(self.context_length.load(Ordering::Relaxed)).filter(|length| *length != UNLIMITED_CONTEXT).map(|length| length / 4);
        let limit = |tokens: u64| quarter.map_or(tokens, |quarter| tokens.min(quarter));
        if let Some(max) = entry.max_completion_tokens().filter(|_| prefers_live || !self.configured.max_tokens) {
            options.max_tokens = Some(limit(max));
        } else if !self.configured.max_tokens {
            options.max_tokens = options.max_tokens.map(limit);
        }
        Ok((options, metadata))
    }

    /// `finalizeChatBody`: the body with what the model and its server know.
    pub(super) fn finalize(&self, mut body: Body, metadata: Option<&ModelMetadata>) -> Body {
        let model = body.get("model").and_then(Value::as_str).unwrap_or_default().to_string();
        let supported = metadata.and_then(ModelMetadata::supported_parameters).filter(|supported| !supported.is_empty());
        let supports = |name: &str| supported.as_ref().is_some_and(|supported| supported.contains(&name));

        let max_stop_words = match self.description.max_stop_words {
            Some(max) => max as usize,
            None if self.api_host().as_deref() == Some("api.openai.com") => 4,
            None => usize::MAX,
        };
        if let Some(Value::Array(stop)) = body.get_mut("stop") {
            stop.truncate(max_stop_words);
        }
        let new_limit_only = supports("max_completion_tokens") && !supports("max_tokens");
        if (new_limit_only || is_o_series(&model))
            && let Some(max_tokens) = body.shift_remove("max_tokens")
        {
            body.insert("max_completion_tokens".into(), max_tokens);
        }
        if is_o_series(&model) {
            // They take no system message.
            for message in body.get_mut("messages").and_then(Value::as_array_mut).into_iter().flatten() {
                if message["role"] == "system" {
                    message["role"] = "user".into();
                }
            }
            let o1_without_stream = supported.is_some() && !supports("stream") && bare(&model).starts_with("o1");
            if model == "o1" || o1_without_stream {
                body.insert("stream".into(), false.into());
            }
        }
        if body.contains_key("prediction") {
            // Only the list tells which models take a prediction.
            if supports("prediction") {
                for name in ["presence_penalty", "frequency_penalty"] {
                    if body.get(name).is_some_and(truthy) {
                        body.shift_remove(name);
                    }
                }
                body.shift_remove("max_completion_tokens");
            } else {
                body.shift_remove("prediction");
            }
        }
        if body.contains_key("tools") {
            // Reads may run side by side (P2.1). Writes still run one after another.
            body.insert("parallel_tool_calls".into(), true.into());
        }
        let include_reasoning = supports("include_reasoning") && body.contains_key("reasoning_effort");
        if let (Some(supported), Some(metadata)) = (&supported, metadata) {
            keep_supported(&mut body, supported, metadata.supports_web_search());
        }
        if include_reasoning {
            body.insert("include_reasoning".into(), true.into());
        }
        body.extend(self.knox_ms());
        body
    }

    /// `knox_ms`, by which Knox-MS finds the memory of a session. Only KnoxChat knows it, and only some models take it.
    fn knox_ms(&self) -> Option<(String, Value)> {
        if self.provider != Provider::KnoxChat {
            return None;
        }
        let model = self.description.model.as_str();
        let entry = self.shared.catalogs.knox.find(model);
        let configured = self.description.supported_parameters.as_deref().unwrap_or_default();
        let supports = |name: &str| match entry.as_ref().and_then(|entry| entry.supported_parameters()) {
            Some(supported) => supported.contains(&name),
            None => configured.iter().any(|supported| supported == name),
        };
        let is_knox_ms = model == "knox/knox-ms";
        if !is_knox_ms && !supports("session_id") && !supports("memory_mode") {
            return None;
        }
        let mut fields = Body::new();
        if is_knox_ms || supports("session_id") {
            fields.insert("session_id".into(), session_id(chrono::Local::now().date_naive()).into());
        }
        if is_knox_ms || supports("include_reasoning") || supports("reasoning") {
            fields.insert("include_reasoning".into(), true.into());
        }
        if is_knox_ms || supports("verbosity") {
            fields.insert("verbosity".into(), "verbose".into());
        }
        (!fields.is_empty()).then(|| ("knox_ms".into(), fields.into()))
    }

    /// A chat the way the OpenAI SDK sends it.
    pub(super) async fn openai_chat(&self, messages: Vec<ChatMessage>, prepared: &Prepared, cancel: CancellationToken, report: Reported) -> Result<Chunks> {
        let mut body = self.finalize(chat_body(messages, &prepared.options)?, prepared.metadata.as_deref());
        if self.provider == Provider::OpenRouter
            && needs_cache_breakpoints(self.model_of(&prepared.options))
            && let Some(Value::Array(messages)) = body.get_mut("messages")
        {
            apply_cache_breakpoints(messages);
        }
        let streams = prepared.options.stream != Some(false);
        body.insert("stream".into(), streams.into());
        if streams {
            // The last chunk then has the usage, which the context meter and compaction prefer to an estimate.
            body.insert("stream_options".into(), json!({"include_usage": true}));
        }
        let request = Request {
            keep_localhost: self.http.options().is_none(),
            ..self.with_sdk_headers(Request::post(self.url("chat/completions")?, js::stringify(&body)?)).header("Accept", "application/json")
        };
        let response = self.send_with_retries(&request, &cancel).await?;
        let take_report = move |answer: &Value| {
            let mut report = report.lock().unwrap_or_else(PoisonError::into_inner);
            report.usage = usage(&answer["usage"]).or(report.usage.take());
            if report.citations.is_none()
                && let Some(citations) = answer["citations"].as_array()
            {
                report.citations = Some(citations.iter().map(|citation| citation.as_str().map_or_else(|| citation.to_string(), str::to_string)).collect());
            }
        };
        if !streams {
            let answer = read_json(response, &cancel).await?;
            take_report(&answer);
            return Ok(iter([from_response(&answer)]).boxed());
        }
        // A cancelled chat ends without an error and keeps what has arrived.
        let events = sse::stream(response, Reading::Events, cancel).take_while(|event| std::future::ready(!event.as_ref().is_err_and(is_cancelled)));
        Ok(events
            .filter_map(move |event| {
                let message = event.map(|event| {
                    take_report(&event);
                    from_chunk(&event)
                });
                std::future::ready(message.transpose())
            })
            .boxed())
    }

    async fn send_with_retries(&self, request: &Request, cancel: &CancellationToken) -> Result<Response> {
        let mut attempt = 0;
        loop {
            let sent = tokio::time::timeout(HEADERS_LIMIT, self.http.send(request.clone(), cancel)).await;
            let (error, wait) = match sent.unwrap_or_else(|_| Err(LlmError::new(LlmErrorKind::Timeout, "Request timed out.").into())) {
                Ok(response) if response.status().is_success() => return Ok(response),
                Ok(response) => {
                    let (status, headers) = (response.status().as_u16(), response.headers().clone());
                    let retries = should_retry(status, &headers);
                    let text = tokio::select! {
                        () = cancel.cancelled() => return Err(LlmError::cancelled().into()),
                        text = response.text() => text.unwrap_or_default(),
                    };
                    (status_error(status, &headers, &text).into(), retries.then(|| retry_after(&headers)))
                }
                Err(error) => {
                    let wait = match error.downcast_ref::<LlmError>().map(|error| error.kind) {
                        Some(LlmErrorKind::Connection | LlmErrorKind::Timeout) => Some(None),
                        _ => None,
                    };
                    (error, wait)
                }
            };
            let Some(wait) = wait.filter(|_| attempt < RETRIES) else { return Err(error) };
            tokio::select! {
                () = cancel.cancelled() => return Err(LlmError::cancelled().into()),
                () = tokio::time::sleep(wait.unwrap_or_else(|| backoff(attempt, jitter()))) => {}
            }
            attempt += 1;
        }
    }

    /// One prompt the own way, as a chat or for the legacy endpoint.
    pub(super) async fn openai_completion(&self, prompt: &str, prepared: &Prepared, cancel: CancellationToken) -> Result<Chunks> {
        let options = &prepared.options;
        let model = self.model_of(options);
        let wants_legacy = COMPLETION_MODELS.contains(&model) || self.legacy_completions() == Some(true) || options.raw == Some(true);
        let is_legacy = wants_legacy && !CHAT_ONLY_MODELS.contains(&model) && self.supports_completions();
        let messages = if is_legacy { Vec::new() } else { vec![ChatMessage::user(prompt)] };
        let mut body = self.finalize(chat_body(messages, options)?, prepared.metadata.as_deref());
        if is_legacy {
            body.shift_remove("messages");
            body.insert("prompt".into(), prompt.into());
            body.insert("stream".into(), true.into());
        }
        let streams = body.get("stream") != Some(&Value::Bool(false));
        let url = self.url(if is_legacy { "completions" } else { "chat/completions" })?;
        let response = self.fetch(self.with_own_headers(Request::post(url, js::stringify(&body)?)), &cancel).await?;
        if !streams {
            let answer = read_json(response, &cancel).await?;
            return Ok(once(std::future::ready(from_response(&answer))).boxed());
        }
        let read = move |event: Value| {
            if !is_legacy {
                return from_chunk(&event);
            }
            let text = event["choices"][0]["text"].as_str().filter(|text| !text.is_empty() && event["finish_reason"] != "eos")?;
            Some(ChatMessage::assistant(text))
        };
        Ok(sse::stream(response, Reading::Lines, cancel).filter_map(move |event| std::future::ready(event.map(&read).transpose())).boxed())
    }
}

/// `applySupportedModelParameters`.
fn keep_supported(body: &mut Body, supported: &[&str], supports_web_search: bool) {
    // A model may advertise web search by its price only.
    let keeps = |name: &str| supported.contains(&name) || (supports_web_search && (name == "web_search" || name == "web_search_options"));
    body.retain(|name, _| !PARAMETERS.contains(&name.as_str()) || keeps(name));
    // The name the model lists.
    if body.contains_key("web_search") {
        match (supported.contains(&"web_search"), supported.contains(&"web_search_options")) {
            (false, true) => drop(body.shift_remove("web_search")),
            (true, false) => drop(body.shift_remove("web_search_options")),
            _ => {}
        }
    }
    if !body.contains_key("tools") {
        body.shift_remove("tool_choice");
        body.shift_remove("parallel_tool_calls");
    }
}

/// The same for all requests of a day.
fn session_id(date: chrono::NaiveDate) -> String {
    format!("knoxchat-vscode-{}", date.format("%Y%m%d"))
}

fn status_error(status: u16, headers: &HeaderMap, text: &str) -> LlmError {
    let body: Option<Value> = serde_json::from_str(text).ok();
    let error = body.as_ref().map(|body| body.get("error").filter(|error| truthy(error)).unwrap_or(body));
    let message = sse::api_error_message(Some(status), error, body.is_none().then_some(text));
    LlmError { code: error.and_then(sse::error_code), ..LlmError::status(status, message, headers) }
}

fn should_retry(status: u16, headers: &HeaderMap) -> bool {
    match headers.get("x-should-retry").and_then(|value| value.to_str().ok()) {
        Some("true") => true,
        Some("false") => false,
        _ => matches!(status, 408 | 409 | 429) || status >= 500,
    }
}

/// The wait the server asks for, when it is a reasonable one.
pub(crate) fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let header = |name: &str| headers.get(name).and_then(|value| value.to_str().ok()).map(str::trim);
    let ms = header("retry-after-ms").and_then(|value| value.parse::<f64>().ok()).or_else(|| {
        let value = header("retry-after")?;
        let date = || Some((chrono::DateTime::parse_from_rfc2822(value).ok()?.timestamp_millis() - knox_util::clock::now_ms()) as f64);
        value.parse::<f64>().ok().map(|seconds| seconds * 1000.0).or_else(date)
    })?;
    (0.0..60_000.0).contains(&ms).then(|| Duration::from_secs_f64(ms / 1000.0))
}

/// Half a second, doubled for each attempt, up to 8 s, and up to a quarter less at random.
fn backoff(attempt: u32, jitter: f64) -> Duration {
    Duration::from_secs_f64((0.5 * f64::from(1 << attempt.min(4))).min(8.0) * (1.0 - 0.25 * jitter))
}

/// `Math.random()`, good enough to keep clients apart.
pub(crate) fn jitter() -> f64 {
    let random = knox_util::crypto::uuid();
    u32::from_str_radix(random.get(..8).unwrap_or_default(), 16).map_or(0.5, |value| f64::from(value) / f64::from(u32::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_old_reasoning_models() {
        for model in ["o1", "openai/o3-mini", "O4"] {
            assert!(is_o_series(model), "{model}");
        }
        for model in ["openai/gpt-6-luna", "o10", "omni", ""] {
            assert!(!is_o_series(model), "{model}");
        }
    }

    #[test]
    fn waits_between_attempts() {
        let headers = |name: &'static str, value: &str| HeaderMap::from_iter([(name.parse().unwrap(), value.parse().unwrap())]);
        assert_eq!(retry_after(&headers("retry-after-ms", "1500")), Some(Duration::from_millis(1500)));
        assert_eq!(retry_after(&headers("retry-after", "2")), Some(Duration::from_secs(2)));
        assert_eq!((retry_after(&headers("retry-after", "120")), retry_after(&headers("retry-after", "soon"))), (None, None));
        knox_util::clock::set_for_test(Some(784_111_777_000));
        assert_eq!(retry_after(&headers("retry-after", "Sun, 06 Nov 1994 08:49:47 GMT")), Some(Duration::from_secs(10)));
        knox_util::clock::set_for_test(None);
        assert_eq!([0, 1, 9].map(|attempt| backoff(attempt, 0.0)), [500, 1000, 8000].map(Duration::from_millis));
        assert_eq!(backoff(0, 1.0), Duration::from_millis(375));
        assert!((0.0..=1.0).contains(&jitter()));
        assert!(should_retry(503, &HeaderMap::new()) && !should_retry(400, &HeaderMap::new()));
        assert!(should_retry(400, &headers("x-should-retry", "true")) && !should_retry(503, &headers("x-should-retry", "false")));
    }

    #[test]
    fn the_session_of_a_day() {
        assert_eq!(session_id(chrono::NaiveDate::from_ymd_opt(2026, 3, 7).unwrap()), "knoxchat-vscode-20260307");
    }
}
