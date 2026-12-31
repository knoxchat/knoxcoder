// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `POST {origin}/v1/systemone`: the request, its retries and what its errors mean.

use super::answer::Answers;
use super::config::{Provider, Runtime};
use super::questions::Questions;
use super::{LOG, error, one_line};
use crate::http::attribution::OPENROUTER_ATTRIBUTION;
use crate::http::{Http, LlmError, LlmErrorKind, Request, root_cause};
use crate::model::{jitter, retry_after};
use anyhow::Result;
use knox_types::CancellationToken;
use knox_util::js;
use reqwest::header::HeaderMap;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::Instant;

const ATTEMPTS: u32 = 3;
/// With less time than this another attempt has no chance.
const SHORTEST_ATTEMPT: Duration = Duration::from_millis(50);
const LONGEST_RETRY_AFTER: Duration = Duration::from_secs(5);

pub(super) async fn ask(
    http: &Http,
    origin: Option<&str>,
    runtime: &Runtime,
    state: &Value,
    questions: Questions,
    limit: Duration,
    cancel: &CancellationToken,
) -> Result<Answers> {
    let Some(key) = &runtime.key else {
        return Err(error(LlmErrorKind::Response, "Jev API key is not set (add a knoxchat or openrouter model key, or jev.apiKey)"));
    };
    let url = format!("{}/v1/systemone", origin.unwrap_or(runtime.provider.origin()));
    let body = js::stringify(&json!({ "state": state, "questions": questions, "model": runtime.model }))?;
    let request = || {
        let request = Request::post(url.as_str(), body.clone()).header("Authorization", format!("Bearer {key}")).header("Content-Type", "application/json");
        match runtime.provider {
            Provider::KnoxChat => request.header("User-Agent", "KnoxStudio"),
            Provider::OpenRouter => {
                OPENROUTER_ATTRIBUTION.into_iter().fold(request.header("User-Agent", "KnoxCoder"), |request, (name, value)| request.header(name, value))
            }
        }
    };
    let deadline = Instant::now() + limit;
    let attempts = async {
        let mut attempt = 0;
        loop {
            let (failure, wait) = match attempt_once(http, request(), runtime, cancel).await {
                Ok(answers) => return Ok(answers),
                Err(Failure::Final(failure)) => return Err(failure),
                Err(Failure::Passing(failure, wait)) => (failure, wait.filter(|wait| *wait <= LONGEST_RETRY_AFTER)),
            };
            attempt += 1;
            let left = deadline.saturating_duration_since(Instant::now());
            if attempt == ATTEMPTS || left < SHORTEST_ATTEMPT {
                return Err(failure);
            }
            let wait = wait.unwrap_or_else(|| Duration::from_millis(250 << (attempt - 1)).mul_f64(1.0 - 0.25 * jitter()));
            tokio::time::sleep(wait.min(left - SHORTEST_ATTEMPT)).await;
        }
    };
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(LlmError::cancelled().into()),
        result = tokio::time::timeout_at(deadline, attempts) => {
            result.unwrap_or_else(|_| Err(error(LlmErrorKind::Timeout, format!("Jev exceeded {}ms budget", limit.as_millis()))))
        }
    }
}

enum Failure {
    Final(anyhow::Error),
    /// Another attempt may succeed, after the time the server asks for.
    Passing(anyhow::Error, Option<Duration>),
}

async fn attempt_once(http: &Http, request: Request, runtime: &Runtime, cancel: &CancellationToken) -> Result<Answers, Failure> {
    let response = http.send(request, cancel).await.map_err(|failure| Failure::Passing(failure, None))?;
    let (status, headers) = (response.status().as_u16(), response.headers().clone());
    let body = response.text().await.map_err(|failure| Failure::Final(error(LlmErrorKind::Connection, root_cause(&failure))))?;
    if (200..300).contains(&status) {
        let answers = Answers::parse(&body).map_err(Failure::Final)?;
        LOG.debug(format!("systemOne model={} answers={}", runtime.model, answers.0.len()));
        return Ok(answers);
    }
    let failure = LlmError::status(status, describe(status, &body, runtime), &HeaderMap::new()).into();
    Err(if matches!(status, 408 | 429 | 500..=599) { Failure::Passing(failure, retry_after(&headers)) } else { Failure::Final(failure) })
}

fn describe(status: u16, body: &str, runtime: &Runtime) -> String {
    let (openrouter, model) = (runtime.provider == Provider::OpenRouter, &runtime.model);
    let hint = match status {
        401 if openrouter => "invalid or missing OpenRouter API key".into(),
        401 => "invalid or missing Knox API key".into(),
        402 if openrouter => "insufficient OpenRouter credits".into(),
        402 => "insufficient Knox credits".into(),
        403 if openrouter => format!("this OpenRouter key cannot call {model} (check https://openrouter.ai/keys)"),
        403 => {
            let models = if model.contains("jev") { "jev-*" } else { model };
            format!("this key's model allowlist does not include {models} (allow it on https://knoxos.com/keys)")
        }
        404 => "no judgments channel is available".into(),
        429 => "rate limited".into(),
        529 => "upstream overloaded".into(),
        _ => String::new(),
    };
    let body = one_line(body);
    let detail = match (hint.is_empty(), js::truncate(&body, 180)) {
        (true, "") => "request failed".into(),
        (true, snippet) => snippet.into(),
        (false, "") => hint,
        (false, snippet) => format!("{hint}. {snippet}"),
    };
    format!("Jev HTTP {status}: {detail}")
}
