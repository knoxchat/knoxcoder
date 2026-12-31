// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! OpenRouter: PKCE without a registered client, scopes or refresh token; the code becomes an API key directly
//! (`core/auth/openrouterOAuth`, <https://openrouter.ai/docs/guides/overview/auth/oauth>).

use super::http::{data, error_message, filled, is_success, log_failure, looks_like_secret, send};
use super::{LOG, Provider, Session};
use crate::http::attribution::OPENROUTER_ATTRIBUTION;
use crate::http::{Http, Request};
use async_trait::async_trait;
use knox_types::CancellationToken;
use knox_types::protocol::oauth::{OAuthErrorKind, OpenRouterAccount};
use knox_util::crypto::sha256_hex;
use knox_util::{clock, js};
use reqwest::Method;
use serde_json::{Value, json};

/// KnoxChat has 8733.
const PORT: u16 = 8734;
const REDIRECT_URI: &str = "http://127.0.0.1:8734/callback";
const USER_AGENT: &str = "KnoxCoder";
/// The key's name in the user's list.
const KEY_LABEL: &str = "KnoxCoder";

/// The page with the settings of a key.
pub fn key_settings_url(key_hash: &str) -> String {
    format!("https://openrouter.ai/keys/{}", js::encode_uri_component(key_hash))
}

/// The page with the requests of a key.
pub fn key_logs_url(key_hash: &str) -> String {
    format!("https://openrouter.ai/logs?api_key_hash={}", js::encode_uri_component(key_hash))
}

pub struct OpenRouter {
    http: Http,
    api: String,
    port: u16,
}

impl Default for OpenRouter {
    fn default() -> Self {
        Self::at("https://openrouter.ai/api/v1", PORT)
    }
}

impl OpenRouter {
    pub(super) fn at(api: &str, port: u16) -> Self {
        Self { http: Http::new(None), api: api.into(), port }
    }

    fn request(&self, method: Method, path: &str, key: Option<&str>) -> Request {
        let request = Request { method, ..Request::get(format!("{}{path}", self.api)) }.header("User-Agent", USER_AGENT);
        let request = OPENROUTER_ATTRIBUTION.into_iter().fold(request, |request, (name, value)| request.header(name, value));
        match key {
            Some(key) => request.header("Authorization", format!("Bearer {key}")),
            None => request,
        }
    }

    /// What OpenRouter says about the key. It is only for show, so a failure does not matter.
    async fn key_info(&self, key: &str, cancel: &CancellationToken) -> Option<Value> {
        let (status, body) = send(&self.http, self.request(Method::GET, "/key", Some(key)), cancel).await.ok()?;
        if is_success(status) { data(&body) } else { None }
    }
}

/// Only `{"deleted": true}` says that a key is gone; an answer without a JSON object passes too.
fn is_deleted(body: &str) -> bool {
    match serde_json::from_str::<Value>(js::trim(body)) {
        Ok(Value::Object(answer)) => answer.get("deleted") == Some(&Value::Bool(true)),
        Ok(answer) => answer == Value::Bool(true),
        Err(_) => true,
    }
}

#[async_trait]
impl Provider for OpenRouter {
    type Account = OpenRouterAccount;
    const API_KEY_SECRET: &'static str = "openrouter_oauth_api_key";
    const REFRESH_TOKEN_SECRET: Option<&'static str> = None;
    const ACCOUNT_STATE: &'static str = "openrouter.oauth.account";
    const REQUIRES_STATE: bool = false;
    const KEEPS_OLD_KEYS: bool = true;

    fn port(&self) -> u16 {
        self.port
    }

    fn authorize_url(&self, challenge: &str, _state: &str) -> String {
        let (callback, challenge) = (js::encode_uri_component(REDIRECT_URI), js::encode_uri_component(challenge));
        format!("https://openrouter.ai/auth?callback_url={callback}&code_challenge={challenge}&code_challenge_method=S256&key_label={KEY_LABEL}")
    }

    async fn exchange(&self, code: &str, verifier: &str, cancel: &CancellationToken) -> Result<Session<OpenRouterAccount>, OAuthErrorKind> {
        let mut request = self.request(Method::POST, "/auth/keys", None).header("Content-Type", "application/json");
        request.body = Some(json!({ "code": code, "code_verifier": verifier, "code_challenge_method": "S256" }).to_string());
        let (status, body) = send(&self.http, request, cancel).await?;
        if !is_success(status) {
            log_failure("key exchange", status, &body);
            let message = error_message(&body).unwrap_or_else(|| if looks_like_secret(&body) { String::new() } else { body });
            let expired = status == 403 && message.to_lowercase().contains("expired");
            return Err(if expired { OAuthErrorKind::Expired } else { OAuthErrorKind::Exchange });
        }
        let api_key = data(&body).and_then(|data| filled(&data, "key")).ok_or(OAuthErrorKind::Exchange)?;
        let info = self.key_info(&api_key, cancel).await.unwrap_or_default();
        let label = filled(&info, "label").map(|label| js::trim(&label).to_string()).filter(|label| !looks_like_secret(label));
        Ok(Session {
            account: OpenRouterAccount {
                label: label.unwrap_or_else(|| KEY_LABEL.into()),
                creator_user_id: info.get("creator_user_id").and_then(Value::as_str).map(str::to_string),
                key_hash: Some(sha256_hex(&api_key)),
                connected_at: clock::now_ms() / 1000,
            },
            api_key,
            refresh_token: None,
        })
    }

    /// `DELETE /keys/{hash}` with the key itself. A 401, 403 or 404 means that the key may not delete, not that it is gone: it
    /// would stay in the user's list.
    async fn revoke(&self, api_key: Option<&str>, _refresh_token: Option<&str>, account: Option<&OpenRouterAccount>) -> bool {
        let Some(key) = api_key.map(js::trim).filter(|key| !key.is_empty()) else { return true };
        let known = account.and_then(|account| account.key_hash.as_deref()).map(js::trim).filter(|hash| !hash.is_empty());
        let hash = known.map_or_else(|| sha256_hex(key), str::to_string);
        let request = self.request(Method::DELETE, &format!("/keys/{}", js::encode_uri_component(&hash)), Some(key));
        match send(&self.http, request, &CancellationToken::new()).await {
            Ok((status, body)) if is_success(status) && is_deleted(&body) => true,
            Ok((status, body)) => {
                log_failure("openrouter delete-key", status, &body);
                false
            }
            Err(kind) => {
                LOG.warn(format!("openrouter delete-key failed: {kind:?}"));
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_to_a_deletion() {
        for (body, deleted) in
            [("", true), ("true", true), ("OK", true), (r#"{"deleted":true}"#, true), (r#"{"deleted":false}"#, false), ("{}", false), ("false", false)]
        {
            assert_eq!(is_deleted(body), deleted, "{body}");
        }
    }

    #[test]
    fn pages_of_a_key() {
        assert_eq!(REDIRECT_URI, format!("http://127.0.0.1:{PORT}/callback"));
        assert_eq!(key_settings_url("dead beef"), "https://openrouter.ai/keys/dead%20beef");
        assert_eq!(key_logs_url("deadbeef"), "https://openrouter.ai/logs?api_key_hash=deadbeef");
    }
}
