// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Requests to the sign-in APIs and what their errors mean (`core/auth/*/http.ts`). Keys, codes and verifiers never get into the
//! log, also not inside a message of the server.

use super::LOG;
use crate::http::{Http, LlmError, LlmErrorKind, Request};
use knox_types::CancellationToken;
use knox_types::protocol::oauth::OAuthErrorKind;
use knox_util::js;
use serde_json::Value;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(30);
const MESSAGE_CHARS: usize = 200;

/// Status and body of the answer.
pub(super) async fn send(http: &Http, request: Request, cancel: &CancellationToken) -> Result<(u16, String), OAuthErrorKind> {
    let answer = async {
        let response = http.send(request, cancel).await.map_err(|error| kind_of(&error))?;
        let status = response.status().as_u16();
        Ok((status, response.text().await.map_err(|_| OAuthErrorKind::Offline)?))
    };
    tokio::time::timeout(TIMEOUT, answer).await.unwrap_or(Err(OAuthErrorKind::Timeout))
}

fn kind_of(error: &anyhow::Error) -> OAuthErrorKind {
    let message = error.to_string().to_lowercase();
    match error.downcast_ref::<LlmError>().map(|error| error.kind) {
        Some(LlmErrorKind::Cancelled) => OAuthErrorKind::Cancelled,
        Some(LlmErrorKind::Timeout) => OAuthErrorKind::Timeout,
        _ if ["tls", "certificate", "ssl"].iter().any(|word| message.contains(word)) => OAuthErrorKind::Tls,
        _ => OAuthErrorKind::Offline,
    }
}

pub(super) fn is_success(status: u16) -> bool {
    (200..300).contains(&status)
}

/// The JSON of a successful answer, without the `{"data": …}` that some of them have around it.
pub(super) fn data(body: &str) -> Option<Value> {
    let mut value: Value = serde_json::from_str(body).ok()?;
    match value.get_mut("data").map(Value::take) {
        Some(data) if !data.is_null() => Some(data),
        _ => Some(value),
    }
}

/// The text `name` of an answer, if there is anything in it.
pub(super) fn filled(data: &Value, name: &str) -> Option<String> {
    data.get(name)?.as_str().filter(|text| !js::trim(text).is_empty()).map(str::to_string)
}

pub(super) fn looks_like_secret(text: &str) -> bool {
    let text = text.to_lowercase();
    ["sk-", "code_verifier", "refresh_token", "access_token"].iter().any(|word| text.contains(word))
}

/// The message of an error answer, unless it may have a secret in it.
pub(super) fn error_message(body: &str) -> Option<String> {
    let body: Value = serde_json::from_str(body).ok()?;
    let candidates = [body.get("error_description"), body.get("message"), body.pointer("/error/message"), body.get("error")];
    let mut messages = candidates.into_iter().flatten().filter_map(Value::as_str).map(js::trim);
    let message = messages.find(|message| !message.is_empty() && !looks_like_secret(message))?;
    let short = js::truncate(message, MESSAGE_CHARS);
    Some(if short.len() < message.len() { format!("{short}…") } else { short.to_string() })
}

pub(super) fn log_failure(step: &str, status: u16, body: &str) {
    let message = error_message(body).map(|message| format!(": {message}")).unwrap_or_default();
    LOG.warn(format!("{step} failed ({status}){message}"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn answers_with_and_without_data() {
        assert_eq!(data(r#"{"data":{"key":"a"}}"#), Some(json!({"key": "a"})));
        assert_eq!(data(r#"{"key":"a","data":null}"#).and_then(|data| filled(&data, "key")).as_deref(), Some("a"));
        assert_eq!(data("<html>"), None);
        assert_eq!(filled(&json!({"key": "  "}), "key"), None);
    }

    #[test]
    fn messages_without_secrets() {
        let long = "x".repeat(250);
        for (body, expected) in [
            (json!({"error_description": " expired "}), Some("expired".to_string())),
            (json!({"error": {"message": "bad code"}}), Some("bad code".into())),
            (json!({"error": "invalid_grant"}), Some("invalid_grant".into())),
            (json!({"message": format!("key {}abc is wrong", "sk-"), "error": "denied"}), Some("denied".into())),
            (json!({"message": "Code_Verifier missing"}), None),
            (json!({"message": long}), Some(format!("{}…", "x".repeat(200)))),
            (json!([]), None),
        ] {
            assert_eq!(error_message(&body.to_string()), expected);
        }
        assert_eq!(error_message("no JSON"), None);
    }

    #[test]
    fn kinds_of_errors() {
        let error = |kind, message: &str| LlmError::new(kind, message).into();
        assert_eq!(kind_of(&error(LlmErrorKind::Connection, "reason: Connection refused")), OAuthErrorKind::Offline);
        assert_eq!(kind_of(&error(LlmErrorKind::Connection, "invalid peer certificate: UnknownIssuer")), OAuthErrorKind::Tls);
        assert_eq!(kind_of(&error(LlmErrorKind::Timeout, "Request timed out.")), OAuthErrorKind::Timeout);
        assert_eq!(kind_of(&LlmError::cancelled().into()), OAuthErrorKind::Cancelled);
    }
}
