// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Whole sign-ins against a local server, with a browser that agrees at once.

use super::session::SessionKeys;
use super::*;
use crate::testing::{Received, Reply, Server};
use anyhow::bail;
use futures::FutureExt;
use knox_util::testing::Patience;
use serde_json::json;
use std::collections::BTreeMap;
use url::Url;

#[derive(Default)]
struct Memory(Mutex<BTreeMap<String, Value>>);

impl Memory {
    fn lock(&self) -> MutexGuard<'_, BTreeMap<String, Value>> {
        self.0.lock().unwrap()
    }
}

#[async_trait]
impl SecretStore for Memory {
    async fn get(&self, key: &str) -> Result<Option<String>> {
        Ok(self.lock().get(key).map(|value| value.as_str().unwrap().to_string()))
    }
    async fn set(&self, key: &str, value: &str) -> Result<()> {
        self.lock().insert(key.into(), value.into());
        Ok(())
    }
    async fn delete(&self, key: &str) -> Result<()> {
        self.lock().remove(key);
        Ok(())
    }
}

#[async_trait]
impl StateStore for Memory {
    async fn get(&self, key: &str) -> Result<Option<Value>> {
        Ok(self.lock().get(key).cloned())
    }
    async fn set(&self, key: &str, value: Value) -> Result<()> {
        self.lock().insert(key.into(), value);
        Ok(())
    }
    async fn delete(&self, key: &str) -> Result<()> {
        self.lock().remove(key);
        Ok(())
    }
}

/// What the app was told, in order.
type Events = Arc<Mutex<Vec<String>>>;

struct App {
    secrets: Arc<Memory>,
    state: Arc<Memory>,
    events: Events,
    opened: Arc<Mutex<Vec<Url>>>,
}

impl App {
    fn new() -> Self {
        Self { secrets: Arc::default(), state: Arc::default(), events: Events::default(), opened: Arc::default() }
    }

    /// `answer` is the query of the callback, where `{state}` stands for the one of the request. Without it the user does nothing.
    fn host<A: Serialize + 'static>(&self, port: u16, answer: Option<&str>) -> Host<A> {
        let [status, changed, left] = std::array::from_fn(|_| self.events.clone());
        let (opened, answer) = (self.opened.clone(), answer.map(str::to_string));
        Host {
            secrets: self.secrets.clone(),
            state: self.state.clone(),
            open_browser: Box::new(move |url| {
                let url = Url::parse(&url).unwrap();
                let state = url.query_pairs().find(|(name, _)| name == "state").map(|(_, value)| value.into_owned()).unwrap_or_default();
                opened.lock().unwrap().push(url);
                if let Some(answer) = &answer {
                    let callback = format!("http://127.0.0.1:{port}/callback?{}", answer.replace("{state}", &state));
                    tokio::spawn(
                        async move { crate::http::Http::new(None).send(crate::http::Request::get(callback), &CancellationToken::new()).await.unwrap() },
                    );
                }
                async { Ok(()) }.boxed()
            }),
            callback_page: Box::new(|| CallbackPage { lang: "en".into(), title: "KnoxCoder".into(), body: "close".into() }),
            status_changed: Box::new(move |shown| {
                let error = shown.error.map(|error| format!(" {}", json!(error))).unwrap_or_default();
                let account = if shown.account.is_some() { " with account" } else { "" };
                status.lock().unwrap().push(format!("{}{error}{account}", json!(shown.state)).replace('"', ""));
            }),
            key_changed: Box::new(move || changed.lock().unwrap().push("key changed".into())),
            key_not_revoked: Box::new(move |account| left.lock().unwrap().push(format!("key left {}", json!(account)))),
        }
    }

    fn events(&self) -> Vec<String> {
        std::mem::take(&mut *self.events.lock().unwrap())
    }
}

async fn free_port() -> u16 {
    loopback::bind(0).await.unwrap().local_addr().unwrap().port()
}

fn fake(prefix: &str, rest: &str) -> String {
    format!("{prefix}-{rest}")
}

const SIGNED_IN: [&str; 5] = ["opening_browser", "waiting_for_consent", "exchanging", "success with account", "key changed"];

#[tokio::test]
async fn knoxchat_from_the_browser_to_the_key_and_back() {
    let key = fake("sk", "knox");
    let minted = key.clone();
    let server = Server::start(move |request| match (request.method.as_str(), request.path.as_str()) {
        ("POST", "/api/oauth2/token") => Reply::json(json!({ "data": { "access_token": "access", "refresh_token": " refresh " } })),
        ("GET", "/api/oauth2/userinfo") => Reply::json(json!({ "sub": "42", "username": "ada" })),
        ("POST", "/api/oauth2/tokens") => Reply::json(json!({ "data": { "id": 7, "key": minted } })),
        ("DELETE", "/api/token/self") => Reply::status(404, ""),
        ("POST", "/api/oauth2/revoke") => Reply::status(500, ""),
        _ => Reply::status(400, ""),
    })
    .await;
    let (app, keys, port) = (App::new(), SessionKeys::default(), free_port().await);
    let provider = || KnoxChat::at("https://web.invalid/oauth2/authorize?from=app", &server.url("/"), port);
    let sign_in = SignIn::new(provider(), keys.knoxchat.clone(), app.host(port, Some("code=the+code&state={state}")));
    sign_in.start().await;
    assert_eq!(app.events(), SIGNED_IN);

    let opened = app.opened.lock().unwrap()[0].clone();
    let query: Vec<(String, String)> = opened.query_pairs().into_owned().collect();
    let names: Vec<&str> = query.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["from", "response_type", "client_id", "redirect_uri", "scope", "state", "code_challenge", "code_challenge_method"]);
    assert!(opened.as_str().contains(
        "?from=app&response_type=code&client_id=knoxchat&redirect_uri=http%3A%2F%2F127.0.0.1%3A8733%2Fcallback&scope=user%3Aread%20user%3Aemail%20tokens%3Aread%20tokens%3Awrite%20usage%3Aread&state="
    ));
    assert_eq!((query[5].1.len(), query[6].1.len(), query[7].1.as_str()), (43, 43, "S256"));

    let requests = server.all();
    let verifier = requests[0].json()["code_verifier"].as_str().unwrap().to_string();
    assert_eq!(
        requests[0].body,
        format!(
            r#"{{"grant_type":"authorization_code","code":"the code","redirect_uri":"http://127.0.0.1:8733/callback","client_id":"knoxchat","code_verifier":"{verifier}"}}"#
        )
    );
    assert_eq!(requests[2].body, r#"{"name":"KnoxStudio","expired_time":-1,"remain_quota":0,"unlimited_quota":true}"#);
    let bearers: Vec<Option<&str>> = requests.iter().map(|request| request.header("authorization")).collect();
    assert_eq!(bearers, [None, Some("Bearer access"), Some("Bearer access")]);
    assert!(requests.iter().all(|request| request.headers("user-agent") == ["KnoxStudio"]));

    assert_eq!(keys.resolve("knoxchat", None).as_deref(), Some(key.as_str()));
    assert_eq!(json!(*app.secrets.lock()), json!({ "knoxchat_oauth_api_key": key, "knoxchat_oauth_refresh": "refresh" }));
    let account = app.state.lock()["knoxchat.oauth.account"].clone();
    assert_eq!((&account["userId"], &account["username"], &account["tokenId"]), (&json!(42), &json!("ada"), &json!(7)));
    assert!(!account.to_string().contains(&key));

    // The next start of the app.
    let keys = SessionKeys::default();
    let sign_in = SignIn::new(provider(), keys.knoxchat.clone(), app.host(port, None));
    sign_in.restore().await;
    assert_eq!(app.events(), ["idle with account", "key changed"]);
    assert_eq!((keys.knoxchat.get(), json!(sign_in.status().account)), (Some(key.clone()), account.clone()));

    sign_in.sign_out().await;
    assert_eq!(app.events(), ["idle".to_string(), "key changed".into(), format!("key left {account}")], "the refresh token was not revoked");
    assert!(app.secrets.lock().is_empty() && app.state.lock().is_empty() && keys.knoxchat.get().is_none());
    let requests = server.all();
    assert_eq!(requests[3].header("authorization"), Some(format!("Bearer {key}").as_str()));
    assert_eq!(requests[4].body, r#"{"token":"refresh","token_type_hint":"refresh_token","client_id":"knoxchat"}"#);
    sign_in.sign_out().await;
    assert_eq!((app.events().len(), server.count()), (2, 5), "nothing to revoke");
}

#[tokio::test]
async fn openrouter_replaces_its_key() {
    let count = Mutex::new(0);
    let server = Server::start(move |request: &Received| match (request.method.as_str(), request.path.as_str()) {
        ("POST", "/auth/keys") => {
            *count.lock().unwrap() += 1;
            Reply::json(json!({ "key": fake("sk-or", &count.lock().unwrap().to_string()) }))
        }
        // The second label looks like a key.
        ("GET", "/key") => {
            let label = if request.header("authorization").unwrap().ends_with('1') { " Mine ".to_string() } else { fake("sk-or", "v1") };
            Reply::json(json!({ "data": { "label": label, "creator_user_id": "user_1" } }))
        }
        ("DELETE", path) if path.ends_with(&knox_util::crypto::sha256_hex(fake("sk-or", "1"))) => Reply::json(json!({ "deleted": true })),
        _ => Reply::status(403, r#"{"error":{"message":"not allowed"}}"#),
    })
    .await;
    let (app, keys, port) = (App::new(), SessionKeys::default(), free_port().await);
    let sign_in = SignIn::new(OpenRouter::at(&server.url(""), port), keys.openrouter.clone(), app.host(port, Some("code=c")));
    sign_in.start().await;
    assert_eq!(app.events(), SIGNED_IN);
    assert_eq!(sign_in.status().account.unwrap().label, "Mine");
    let opened = app.opened.lock().unwrap()[0].to_string();
    assert!(opened.starts_with("https://openrouter.ai/auth?callback_url=http%3A%2F%2F127.0.0.1%3A8734%2Fcallback&code_challenge="));
    assert!(opened.ends_with("&code_challenge_method=S256&key_label=KnoxCoder"));
    let request = &server.all()[0];
    assert_eq!(
        request.body,
        format!(r#"{{"code":"c","code_verifier":"{}","code_challenge_method":"S256"}}"#, request.json()["code_verifier"].as_str().unwrap())
    );
    assert_eq!((request.headers("user-agent"), request.headers("x-title")), (vec!["KnoxCoder"], vec!["KnoxCoder"]));

    sign_in.start().await;
    app.events();
    let account = sign_in.status().account.unwrap();
    assert_eq!((account.label.as_str(), account.creator_user_id.as_deref()), ("KnoxCoder", Some("user_1")));
    let deleted = server.last();
    assert_eq!(deleted.path, format!("/keys/{}", knox_util::crypto::sha256_hex(fake("sk-or", "1"))));
    assert_eq!(deleted.header("authorization"), Some(format!("Bearer {}", fake("sk-or", "1")).as_str()));
    assert_eq!(keys.openrouter.get(), Some(fake("sk-or", "2")));
    assert_eq!(app.secrets.lock()["openrouter_oauth_api_key"], fake("sk-or", "2"));

    sign_in.sign_out().await;
    assert_eq!(app.events(), ["idle".to_string(), "key changed".into(), format!("key left {}", json!(account))]);
    assert_eq!((app.secrets.lock().len(), app.state.lock().len()), (0, 0));
}

#[tokio::test]
async fn failures_leave_nothing_behind() {
    let server = Server::start(|_| Reply::status(403, r#"{"error":{"message":"The code has EXPIRED"}}"#)).await;
    for (answer, status) in
        [("error=access_denied", "failed denied"), ("code=c&state=other", "failed state_mismatch"), ("code=", "failed exchange"), ("code=c", "failed expired")]
    {
        let (app, keys, port) = (App::new(), SessionKeys::default(), free_port().await);
        let sign_in = SignIn::new(OpenRouter::at(&server.url(""), port), keys.openrouter.clone(), app.host(port, Some(answer)));
        sign_in.start().await;
        assert_eq!(app.events().last().unwrap(), status, "{answer}");
        assert!(keys.openrouter.get().is_none() && app.secrets.lock().is_empty() && app.state.lock().is_empty());
    }

    // KnoxChat does not take a callback without the state, and an unreachable API is a problem of the network.
    let (app, port) = (App::new(), free_port().await);
    let unreachable = format!("http://127.0.0.1:{}", free_port().await);
    for (answer, status) in [("code=c", "failed state_mismatch"), ("code=c&state={state}", "failed offline")] {
        let sign_in = SignIn::new(KnoxChat::at("https://web.invalid/", &unreachable, port), SessionKey::default(), app.host(port, Some(answer)));
        sign_in.start().await;
        assert_eq!(app.events().last().unwrap(), status);
    }

    let mut host = app.host(port, None);
    host.open_browser = Box::new(|_| async { bail!("no browser") }.boxed());
    let sign_in = SignIn::new(OpenRouter::at(&server.url(""), port), SessionKey::default(), host);
    sign_in.start().await;
    assert_eq!(app.events(), ["opening_browser", "failed open_browser"]);
    let taken = loopback::bind(port).await.unwrap();
    sign_in.start().await;
    assert_eq!(app.events(), ["opening_browser", "failed port_in_use"]);
    drop(taken);
}

#[tokio::test]
async fn cancelling_is_silent_and_one_sign_in_runs_at_a_time() {
    let (app, port) = (App::new(), free_port().await);
    let sign_in = SignIn::new(OpenRouter::at("http://127.0.0.1:9", port), SessionKey::default(), app.host(port, None));
    let waiting = async |then: &dyn Fn()| {
        let patience = Patience::default();
        while sign_in.status().state != OAuthState::WaitingForConsent {
            patience.check();
            tokio::task::yield_now().await;
        }
        then();
    };
    tokio::join!(sign_in.start(), async {
        waiting(&|| ()).await;
        sign_in.start().await;
        sign_in.cancel();
    });
    assert_eq!(app.events(), ["opening_browser", "waiting_for_consent", "idle"]);

    // Signing out meanwhile ends the sign-in too, and it does not touch the status any more.
    tokio::join!(sign_in.start(), async {
        waiting(&|| ()).await;
        sign_in.sign_out().await;
    });
    assert_eq!(app.events(), ["opening_browser", "waiting_for_consent", "idle", "key changed"]);
}

#[tokio::test]
async fn half_a_session_is_deleted() {
    let account = json!({ "label": "KnoxCoder", "connectedAt": 1 });
    for (key, state) in [(Some("sk"), None), (None, Some(account.clone())), (Some("sk"), Some(json!("broken"))), (None, None)] {
        let (app, keys) = (App::new(), SessionKeys::default());
        app.secrets.lock().extend(key.map(|key| ("openrouter_oauth_api_key".to_string(), json!(key))));
        app.state.lock().extend(state.map(|state| ("openrouter.oauth.account".to_string(), state)));
        let sign_in = SignIn::new(OpenRouter::default(), keys.openrouter.clone(), app.host(1, None));
        sign_in.restore().await;
        assert_eq!(app.events(), ["idle"]);
        assert!(app.secrets.lock().is_empty() && app.state.lock().is_empty() && keys.openrouter.get().is_none());
    }
}

#[test]
fn what_the_user_sees_of_a_status() {
    use knox_types::protocol::oauth::{KnoxAccount, KnoxOAuthStatus, OAuthPane, OpenRouterAccount};
    for (state, has_account, pane) in [
        (OAuthState::Idle, false, OAuthPane::Disconnected),
        (OAuthState::WaitingForConsent, false, OAuthPane::InProgress),
        (OAuthState::Success, true, OAuthPane::Connected),
        (OAuthState::Failed, true, OAuthPane::Connected),
    ] {
        assert_eq!(state.pane(has_account), pane);
    }
    for (state, error, visible) in [
        (OAuthState::Failed, OAuthErrorKind::Denied, true),
        (OAuthState::Failed, OAuthErrorKind::Cancelled, false),
        (OAuthState::Idle, OAuthErrorKind::Denied, false),
    ] {
        assert_eq!(KnoxOAuthStatus { state, error: Some(error), account: None }.visible_error(), visible.then_some(error));
    }
    let knox = KnoxAccount { user_id: 9, username: "knox".into(), token_id: 1, connected_at: 0 };
    assert_eq!(knox.display_handle(), "@knox");
    let mut openrouter = OpenRouterAccount { label: "KnoxCoder".into(), creator_user_id: Some("user_2abcdefghij".into()), key_hash: None, connected_at: 0 };
    assert_eq!(openrouter.display_handle(), "KnoxCoder");
    openrouter.label.clear();
    assert_eq!(openrouter.display_handle(), "user_2ab…");
}
