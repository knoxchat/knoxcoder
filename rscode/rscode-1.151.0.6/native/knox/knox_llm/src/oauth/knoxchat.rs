// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! KnoxChat: an OAuth 2 code flow whose token is used once, to make an API key (`core/auth/knoxOAuth`).
//!
//! Client id, redirect address and scopes are registered in the KnoxOS backend (`backend/src/services/oauth2.rs`,
//! `KNOXCHAT_*`), so they must stay the same here and there.

use super::http::{data, filled, is_success, log_failure, send};
use super::{LOG, Provider, Session};
use crate::http::{Http, Request};
use async_trait::async_trait;
use knox_types::CancellationToken;
use knox_types::protocol::oauth::{KnoxAccount, OAuthErrorKind};
use knox_util::{clock, js};
use reqwest::Method;
use serde_json::{Value, json};

const CLIENT_ID: &str = "knoxchat";
const SCOPES: &str = "user:read user:email tokens:read tokens:write usage:read";
const PORT: u16 = 8733;
const REDIRECT_URI: &str = "http://127.0.0.1:8733/callback";
const USER_AGENT: &str = "KnoxStudio";
/// The key's name in the user's list. A key with this name is replaced by the next sign-in.
const KEY_NAME: &str = "KnoxStudio";

pub struct KnoxChat {
    http: Http,
    authorize_url: String,
    api: String,
    port: u16,
}

impl KnoxChat {
    /// The environment variables `KNOX_OAUTH_AUTHORIZE_URL` and `KNOX_OAUTH_API_BASE` win. Without them a development build
    /// (`local`) uses the KnoxOS website and backend of this machine.
    pub fn from_env(local: bool) -> Self {
        Self::configured(local, |name| std::env::var(name).ok())
    }

    fn configured(local: bool, var: impl Fn(&str) -> Option<String>) -> Self {
        let [authorize_url, api] = if local {
            ["http://localhost:3001/oauth2/authorize", "http://localhost:4000"]
        } else {
            ["https://knoxos.com/oauth2/authorize", "https://api.knoxos.com"]
        };
        let or_env = |name: &str, default: &str| {
            let set = var(name).map(|value| js::trim(&value).to_string());
            set.filter(|value| !value.is_empty()).unwrap_or_else(|| default.to_string())
        };
        Self::at(&or_env("KNOX_OAUTH_AUTHORIZE_URL", authorize_url), &or_env("KNOX_OAUTH_API_BASE", api), PORT)
    }

    pub(super) fn at(authorize_url: &str, api: &str, port: u16) -> Self {
        Self { http: Http::new(None), authorize_url: authorize_url.into(), api: api.trim_end_matches('/').into(), port }
    }

    fn request(&self, method: Method, path: &str, bearer: Option<&str>, body: Option<&Value>) -> Request {
        let mut request = Request { method, ..Request::get(format!("{}{path}", self.api)) }.header("User-Agent", USER_AGENT);
        if let Some(bearer) = bearer {
            request = request.header("Authorization", format!("Bearer {bearer}"));
        }
        if let Some(body) = body {
            request = request.header("Content-Type", "application/json");
            request.body = Some(body.to_string());
        }
        request
    }

    async fn fetch(&self, step: &str, request: Request, cancel: &CancellationToken) -> Result<Value, OAuthErrorKind> {
        let (status, body) = send(&self.http, request, cancel).await?;
        if !is_success(status) {
            log_failure(step, status, &body);
            return Err(OAuthErrorKind::Exchange);
        }
        data(&body).ok_or(OAuthErrorKind::Exchange)
    }

    /// Whether the answer has one of the statuses that mean the thing is gone.
    async fn delete(&self, step: &str, request: Request, gone: &[u16]) -> bool {
        match send(&self.http, request, &CancellationToken::new()).await {
            Ok((status, _)) if is_success(status) || gone.contains(&status) => true,
            Ok((status, _)) => {
                LOG.warn(format!("{step} failed ({status})"));
                false
            }
            Err(kind) => {
                LOG.warn(format!("{step} failed: {kind:?}"));
                false
            }
        }
    }
}

#[async_trait]
impl Provider for KnoxChat {
    type Account = KnoxAccount;
    const API_KEY_SECRET: &'static str = "knoxchat_oauth_api_key";
    const REFRESH_TOKEN_SECRET: Option<&'static str> = Some("knoxchat_oauth_refresh");
    const ACCOUNT_STATE: &'static str = "knoxchat.oauth.account";
    const REQUIRES_STATE: bool = true;
    const KEEPS_OLD_KEYS: bool = false;

    fn port(&self) -> u16 {
        self.port
    }

    fn authorize_url(&self, challenge: &str, state: &str) -> String {
        let endpoint = &self.authorize_url;
        let separator = match endpoint.find('?') {
            None => "?",
            Some(_) if endpoint.ends_with(['?', '&']) => "",
            Some(_) => "&",
        };
        format!(
            "{endpoint}{separator}response_type=code&client_id={CLIENT_ID}&redirect_uri={}&scope={}&state={}&code_challenge={}&code_challenge_method=S256",
            js::encode_uri_component(REDIRECT_URI),
            js::encode_uri_component(SCOPES),
            js::encode_uri_component(state),
            js::encode_uri_component(challenge),
        )
    }

    async fn exchange(&self, code: &str, verifier: &str, cancel: &CancellationToken) -> Result<Session<KnoxAccount>, OAuthErrorKind> {
        let body = json!({
            "grant_type": "authorization_code",
            "code": code,
            "redirect_uri": REDIRECT_URI,
            "client_id": CLIENT_ID,
            "code_verifier": verifier,
        });
        let tokens = self.fetch("token exchange", self.request(Method::POST, "/api/oauth2/token", None, Some(&body)), cancel).await?;
        let access_token = filled(&tokens, "access_token").ok_or(OAuthErrorKind::Exchange)?;

        let user = self.fetch("userinfo", self.request(Method::GET, "/api/oauth2/userinfo", Some(&access_token), None), cancel).await?;
        let user_id = filled(&user, "sub").and_then(|sub| re!(r"^\s*([+-]?\d+)").captures(&sub)?[1].parse().ok()).ok_or(OAuthErrorKind::Exchange)?;

        let body = json!({ "name": KEY_NAME, "expired_time": -1, "remain_quota": 0, "unlimited_quota": true });
        let minted = self.fetch("mint API key", self.request(Method::POST, "/api/oauth2/tokens", Some(&access_token), Some(&body)), cancel).await?;
        let token_id = minted.get("id").and_then(Value::as_i64).ok_or(OAuthErrorKind::Exchange)?;
        Ok(Session {
            account: KnoxAccount {
                user_id,
                username: user.get("username").and_then(Value::as_str).unwrap_or_default().into(),
                token_id,
                connected_at: clock::now_ms() / 1000,
            },
            api_key: filled(&minted, "key").ok_or(OAuthErrorKind::Exchange)?,
            refresh_token: filled(&tokens, "refresh_token").map(|token| js::trim(&token).to_string()),
        })
    }

    async fn revoke(&self, api_key: Option<&str>, refresh_token: Option<&str>, _account: Option<&KnoxAccount>) -> bool {
        let [api_key, refresh_token] = [api_key, refresh_token].map(|secret| secret.map(js::trim).filter(|secret| !secret.is_empty()));
        let key_gone = match api_key {
            Some(key) => self.delete("self-revoke", self.request(Method::DELETE, "/api/token/self", Some(key), None), &[401, 404]).await,
            None => true,
        };
        let refresh_gone = match refresh_token {
            Some(token) => {
                let body = json!({ "token": token, "token_type_hint": "refresh_token", "client_id": CLIENT_ID });
                self.delete("refresh revoke", self.request(Method::POST, "/api/oauth2/revoke", None, Some(&body)), &[]).await
            }
            None => true,
        };
        key_gone && refresh_gone
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let addresses = |local, authorize_url: &str, api: &str| {
            let provider = KnoxChat::configured(local, |name| {
                Some(match name {
                    "KNOX_OAUTH_AUTHORIZE_URL" => authorize_url.to_string(),
                    "KNOX_OAUTH_API_BASE" => api.to_string(),
                    _ => return None,
                })
            });
            (provider.authorize_url, provider.api, provider.port)
        };
        let of = |authorize_url: &str, api: &str| (authorize_url.to_string(), api.to_string(), 8733);
        assert_eq!(addresses(false, "", " "), of("https://knoxos.com/oauth2/authorize", "https://api.knoxos.com"));
        assert_eq!(addresses(true, "", ""), of("http://localhost:3001/oauth2/authorize", "http://localhost:4000"));
        assert_eq!(addresses(true, " https://a.test/auth ", "https://b.test//"), of("https://a.test/auth", "https://b.test"));
        assert_eq!(REDIRECT_URI, format!("http://127.0.0.1:{PORT}/callback"));
    }
}
