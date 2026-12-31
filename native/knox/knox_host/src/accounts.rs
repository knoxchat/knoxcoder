// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The KnoxChat and OpenRouter accounts (`host/oauth`). All windows share them: a sign-in in one shows in the others and
//! gives their models the key.

use crate::secrets::SecretStorage;
use crate::window::Window;
use crate::{Editor, TEXTS};
use anyhow::{Context, Result};
use async_trait::async_trait;
use futures::FutureExt;
use futures::future::ready;
use knox_llm::oauth::session::SessionKeys;
use knox_llm::oauth::{self, CallbackPage, KnoxChat, OpenRouter, SecretStore, SignIn, StateStore, openrouter};
use knox_types::ToastType;
use knox_types::protocol::events::UiEvent;
use knox_types::protocol::host::{
    KnoxOAuthCancel, KnoxOAuthSignOut, KnoxOAuthStart, KnoxOAuthStatusGet, OpenRouterOAuthCancel, OpenRouterOAuthSignOut, OpenRouterOAuthStart,
    OpenRouterOAuthStatusGet,
};
use knox_types::protocol::oauth::OAuthStatus;
use knox_util::i18n::{Language, language};
use knox_util::log::Logger;
use serde_json::Value;
use std::sync::{Arc, Mutex, Weak};

const LOG: Logger = Logger("accounts");

/// The four requests about one account.
macro_rules! serve {
    ($accounts:ident, $window:ident, $account:ident: $status:ty, $start:ty, $cancel:ty, $sign_out:ty) => {
        let accounts = $accounts.clone();
        $window.messenger.on(move |_: $status| ready(Ok(accounts.$account.status())));
        let accounts = $accounts.clone();
        $window.messenger.on(move |_: $cancel| ready(Ok(accounts.$account.cancel())));
        let (accounts, window) = ($accounts.clone(), Arc::downgrade($window));
        $window.messenger.on(move |_: $start| {
            accounts.windows.asked_in(&window);
            let account = accounts.$account.clone();
            // The answer does not wait for the user, whom events tell how it goes.
            crate::runtime().spawn(async move { account.start().await });
            ready(Ok(()))
        });
        let (accounts, window) = ($accounts.clone(), Arc::downgrade($window));
        $window.messenger.on(move |_: $sign_out| {
            accounts.windows.asked_in(&window);
            let account = accounts.$account.clone();
            async move { Ok(account.sign_out().await) }
        });
    };
}

pub struct Accounts {
    windows: Arc<Windows>,
    knoxchat: SignIn<KnoxChat>,
    openrouter: SignIn<OpenRouter>,
}

impl Accounts {
    /// Call [`Self::restore`] once the first window is there.
    pub(crate) fn new(keys: &SessionKeys, secrets: Arc<dyn SecretStore>, state: Arc<dyn StateStore>, knoxchat: KnoxChat, openrouter: OpenRouter) -> Self {
        let windows = Arc::new(Windows::default());
        let knoxchat_host = windows.host(&secrets, &state, "oauth.callback", UiEvent::KnoxOAuth, |windows, _| windows.warn("oauth.signedOutLocal", None));
        let openrouter_host = windows.host(&secrets, &state, "oauth.openrouterCallback", UiEvent::OpenRouterOAuth, |windows, account| {
            let key = account.and_then(|account| account.key_hash);
            windows.warn("oauth.openrouterSignedOutLocal", key.map(|key| openrouter::key_settings_url(&key)));
        });
        Self {
            knoxchat: SignIn::new(knoxchat, keys.knoxchat.clone(), knoxchat_host),
            openrouter: SignIn::new(openrouter, keys.openrouter.clone(), openrouter_host),
            windows,
        }
    }

    /// Takes up the accounts of the last run.
    pub async fn restore(&self) {
        tokio::join!(self.knoxchat.restore(), self.openrouter.restore());
    }

    /// Answers the requests about the accounts in `window`.
    pub(crate) fn serve(self: &Arc<Self>, window: &Arc<Window>) {
        serve!(self, window, knoxchat: KnoxOAuthStatusGet, KnoxOAuthStart, KnoxOAuthCancel, KnoxOAuthSignOut);
        serve!(self, window, openrouter: OpenRouterOAuthStatusGet, OpenRouterOAuthStart, OpenRouterOAuthCancel, OpenRouterOAuthSignOut);
        self.windows.0.lock().unwrap().push(Arc::downgrade(window));
    }
}

#[derive(Default)]
struct Windows(Mutex<Vec<Weak<Window>>>);

impl Windows {
    fn open(&self) -> Vec<Arc<Window>> {
        let mut windows = self.0.lock().unwrap();
        windows.retain(|window| window.strong_count() > 0);
        windows.iter().filter_map(Weak::upgrade).collect()
    }

    /// The browser opens and messages show in the window that asked last.
    fn asked_in(&self, window: &Weak<Window>) {
        let mut windows = self.0.lock().unwrap();
        windows.retain(|other| !other.ptr_eq(window));
        windows.push(window.clone());
    }

    /// Tells the user that the key is still valid at the provider, with a button to `manage` it there.
    fn warn(&self, text: &'static str, manage: Option<String>) {
        let Some(window) = self.open().pop() else { return };
        crate::runtime().spawn(async move {
            let button = TEXTS.t("oauth.manageKey");
            let buttons = if manage.is_some() { std::slice::from_ref(&button) } else { &[] };
            let pressed = window.editor.notify(ToastType::Warning, &TEXTS.t(text), buttons).await;
            if let Some(url) = manage.filter(|_| pressed.is_ok_and(|pressed| pressed == Some(button))) {
                report(window.editor.open_external(&url).await);
            }
        });
    }

    /// What a sign-in needs of the app. `texts` is the start of the keys of its page.
    fn host<A: Clone + Send + Sync + 'static>(
        self: &Arc<Self>,
        secrets: &Arc<dyn SecretStore>,
        state: &Arc<dyn StateStore>,
        texts: &'static str,
        event: fn(OAuthStatus<A>) -> UiEvent,
        key_not_revoked: fn(&Self, Option<A>),
    ) -> oauth::Host<A> {
        let [browser, status, changed, left] = std::array::from_fn(|_| self.clone());
        oauth::Host {
            secrets: secrets.clone(),
            state: state.clone(),
            open_browser: Box::new(move |url| {
                let window = browser.open().pop();
                async move { window.context("No window is open")?.editor.open_external(&url).await }.boxed()
            }),
            callback_page: Box::new(move || CallbackPage {
                lang: if language() == Language::Chinese { "zh-Hans" } else { "en" }.into(),
                title: TEXTS.t(&format!("{texts}Title")),
                body: TEXTS.t(&format!("{texts}Close")),
            }),
            status_changed: Box::new(move |now| status.open().iter().for_each(|window| window.messenger.send(event(now.clone())))),
            key_changed: Box::new(move || {
                for window in changed.open() {
                    crate::runtime().spawn(async move { drop(window.config.reload().await) });
                }
            }),
            key_not_revoked: Box::new(move |account| key_not_revoked(&left, account)),
        }
    }
}

fn report(result: Result<()>) {
    if let Err(error) = result {
        LOG.warn(format!("{error:#}"));
    }
}

/// [`SecretStorage`] for a sign-in.
#[async_trait]
impl SecretStore for SecretStorage {
    async fn get(&self, key: &str) -> Result<Option<String>> {
        SecretStorage::get(self, key).await
    }
    async fn set(&self, key: &str, value: &str) -> Result<()> {
        self.store(key, value).await
    }
    async fn delete(&self, key: &str) -> Result<()> {
        self.store(key, "").await
    }
}

/// Knox's global state, which any window can reach.
pub(crate) struct GlobalState(pub Arc<dyn Editor>);

#[async_trait]
impl StateStore for GlobalState {
    async fn get(&self, key: &str) -> Result<Option<Value>> {
        self.0.global_state(key).await
    }
    async fn set(&self, key: &str, value: Value) -> Result<()> {
        self.0.set_global_state(key, Some(value)).await
    }
    async fn delete(&self, key: &str) -> Result<()> {
        self.0.set_global_state(key, None).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{FakeEditor, eventually, open_window};
    use crate::window::Shared;
    use knox_agent::ast::Grammars;
    use knox_llm::Models;
    use knox_types::protocol::oauth::OAuthState;
    use knox_util::testing::{GlobalDir, Patience, TempDir};
    use serde_json::json;

    /// Nothing listens there, so a provider never confirms anything.
    const NOWHERE: &str = "http://127.0.0.1:1";

    fn shared(dir: &TempDir, editor: &Arc<FakeEditor>) -> Arc<Shared> {
        let secrets = Arc::new(SecretStorage::new(dir.path().to_owned(), editor.clone()));
        let keys = SessionKeys::default();
        // Port 0 is any free one.
        let providers = (KnoxChat::at(&format!("{NOWHERE}/authorize"), NOWHERE, 0), OpenRouter::at(NOWHERE, 0));
        let accounts = Accounts::new(&keys, secrets.clone(), Arc::new(GlobalState(editor.clone())), providers.0, providers.1);
        let storage = dir.path().to_owned();
        Arc::new(Shared { storage, secrets, models: Models::new(keys), accounts: Arc::new(accounts), grammars: Arc::new(Grammars::new("")) })
    }

    #[tokio::test]
    async fn every_window_has_the_account_and_a_sign_out_ends_it_everywhere() {
        let (_home, dir) = (GlobalDir::new(), TempDir::new("accounts"));
        let editor = Arc::new(FakeEditor::default());
        let shared = shared(&dir, &editor);
        let (first, first_events) = open_window(&shared, &editor);
        let (second, second_events) = open_window(&shared, &editor);
        shared.secrets.store("openrouter_oauth_api_key", "sk-or-test").await.unwrap();
        editor.set_global_state("openrouter.oauth.account", Some(json!({ "label": "ada", "keyHash": "abc", "connectedAt": 1 }))).await.unwrap();
        shared.accounts.restore().await;
        assert_eq!(second.messenger.request(OpenRouterOAuthStatusGet {}).await.unwrap().account.unwrap().label, "ada");
        assert_eq!(first.messenger.request(KnoxOAuthStatusGet {}).await.unwrap().account, None);
        assert_eq!(shared.models.keys.openrouter.get().as_deref(), Some("sk-or-test"));

        let signed_out = |events: &Mutex<Vec<UiEvent>>| {
            let events = events.lock().unwrap();
            events.iter().rev().find_map(|event| if let UiEvent::OpenRouterOAuth(status) = event { Some(status.account.is_none()) } else { None }).unwrap()
        };
        assert!(!signed_out(&first_events) && !signed_out(&second_events));
        first.messenger.request(OpenRouterOAuthSignOut {}).await.unwrap();
        assert!(signed_out(&first_events) && signed_out(&second_events));
        assert_eq!(shared.models.keys.openrouter.get(), None);
        assert!(shared.secrets.get("openrouter_oauth_api_key").await.unwrap().is_none() && editor.global.lock().unwrap().is_empty());
        // OpenRouter could not be reached, so its key may still be valid.
        eventually(|| !editor.toasts.lock().unwrap().is_empty()).await;
        assert_eq!(editor.toasts.lock().unwrap()[0].2, ["Manage key"]);
    }

    #[tokio::test]
    async fn the_browser_opens_for_a_sign_in_that_can_be_cancelled() {
        let (_home, dir) = (GlobalDir::new(), TempDir::new("accounts-start"));
        let editor = Arc::new(FakeEditor::default());
        let shared = shared(&dir, &editor);
        let (window, _events) = open_window(&shared, &editor);
        window.messenger.request(KnoxOAuthStart {}).await.unwrap();
        let state = async || window.messenger.request(KnoxOAuthStatusGet {}).await.unwrap().state;
        let patience = Patience::default();
        while state().await != OAuthState::WaitingForConsent {
            patience.check();
            tokio::task::yield_now().await;
        }
        assert!(editor.opened.lock().unwrap()[0].starts_with("http://127.0.0.1:1/authorize?"));
        window.messenger.request(KnoxOAuthCancel {}).await.unwrap();
        while state().await != OAuthState::Idle {
            patience.check();
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test]
    async fn a_closed_window_is_forgotten() {
        let (_home, dir) = (GlobalDir::new(), TempDir::new("accounts-closed"));
        let editor = Arc::new(FakeEditor::default());
        let shared = shared(&dir, &editor);
        let (window, _events) = open_window(&shared, &editor);
        assert_eq!(shared.accounts.windows.open().len(), 1);
        drop(window);
        assert!(shared.accounts.windows.open().is_empty());
    }
}
