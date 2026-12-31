// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Signing in to KnoxChat and OpenRouter with OAuth and PKCE (`core/auth`, `host/oauth`, KN-360).
//!
//! [`SignIn`] opens the consent page in the browser, waits for the answer on a port of 127.0.0.1 and turns the code into an API
//! key. The key goes to the app's secret storage and into a [`session::SessionKey`], where models find it. What is shown about
//! the account is kept apart from it and never has the key in it.

mod http;
pub mod knoxchat;
mod loopback;
pub mod openrouter;
mod pkce;
pub mod session;
#[cfg(test)]
mod tests;

pub use knoxchat::KnoxChat;
pub use loopback::CallbackPage;
pub use openrouter::OpenRouter;

use anyhow::Result;
use async_trait::async_trait;
use futures::future::BoxFuture;
use knox_types::CancellationToken;
use knox_types::protocol::oauth::{OAuthErrorKind, OAuthState, OAuthStatus};
use knox_util::log::Logger;
use pkce::Secrets;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use session::SessionKey;
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

const LOG: Logger = Logger("oauth");

/// The app's storage for keys, such as the keychain of the system.
#[async_trait]
pub trait SecretStore: Send + Sync {
    async fn get(&self, key: &str) -> Result<Option<String>>;
    async fn set(&self, key: &str, value: &str) -> Result<()>;
    async fn delete(&self, key: &str) -> Result<()>;
}

/// The app's storage for values that are not secret and outlive a session (the global state of an extension).
#[async_trait]
pub trait StateStore: Send + Sync {
    async fn get(&self, key: &str) -> Result<Option<Value>>;
    async fn set(&self, key: &str, value: Value) -> Result<()>;
    async fn delete(&self, key: &str) -> Result<()>;
}

/// What the app does for a sign-in. The callbacks must return at once.
pub struct Host<A> {
    pub secrets: Arc<dyn SecretStore>,
    pub state: Arc<dyn StateStore>,
    /// May take as long as the user needs to allow it.
    pub open_browser: Box<dyn Fn(String) -> BoxFuture<'static, Result<()>> + Send + Sync>,
    /// The page that the browser shows after the consent.
    pub callback_page: Box<dyn Fn() -> CallbackPage + Send + Sync>,
    pub status_changed: Box<dyn Fn(OAuthStatus<A>) + Send + Sync>,
    /// The key is another one now, so the config has to be read again.
    pub key_changed: Box<dyn Fn() + Send + Sync>,
    /// Signed out here, but the provider did not confirm that the key is gone. The user should be told.
    pub key_not_revoked: Box<dyn Fn(Option<A>) + Send + Sync>,
}

/// The result of a sign-in, which only the providers here can make.
pub struct Session<A> {
    account: A,
    api_key: String,
    refresh_token: Option<String>,
}

/// What [`SignIn`] needs to know about a provider.
#[async_trait]
pub trait Provider: Send + Sync + 'static {
    type Account: Clone + Serialize + DeserializeOwned + Send + Sync + 'static;
    const API_KEY_SECRET: &'static str;
    const REFRESH_TOKEN_SECRET: Option<&'static str>;
    const ACCOUNT_STATE: &'static str;
    /// Whether the callback must bring back the `state` of the request. A wrong one never passes.
    const REQUIRES_STATE: bool;
    /// Whether every sign-in makes another key, so that the one before has to be deleted.
    const KEEPS_OLD_KEYS: bool;

    /// The port of the redirect address. It is registered, so there is no other one to try.
    fn port(&self) -> u16;
    fn authorize_url(&self, challenge: &str, state: &str) -> String;
    async fn exchange(&self, code: &str, verifier: &str, cancel: &CancellationToken) -> Result<Session<Self::Account>, OAuthErrorKind>;
    /// Whether nothing of the session is left at the provider.
    async fn revoke(&self, api_key: Option<&str>, refresh_token: Option<&str>, account: Option<&Self::Account>) -> bool;
}

/// The sign-in of one provider. Clones share it.
pub struct SignIn<P: Provider>(Arc<Inner<P>>);

impl<P: Provider> Clone for SignIn<P> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

struct Inner<P: Provider> {
    provider: P,
    key: SessionKey,
    host: Host<P::Account>,
    current: Mutex<Current<P::Account>>,
}

struct Current<A> {
    state: OAuthState,
    error: Option<OAuthErrorKind>,
    account: Option<A>,
    /// Counts sign-ins and sign-outs. What started under an older number has no say any more.
    generation: u64,
    cancel: CancellationToken,
}

impl<P: Provider> Drop for Inner<P> {
    fn drop(&mut self) {
        self.current.get_mut().unwrap_or_else(PoisonError::into_inner).cancel.cancel();
    }
}

impl<P: Provider> SignIn<P> {
    /// `key` is the one of this provider in [`session::SessionKeys`]. Call [`Self::restore`] next.
    pub fn new(provider: P, key: SessionKey, host: Host<P::Account>) -> Self {
        let current = Current { state: OAuthState::Idle, error: None, account: None, generation: 0, cancel: CancellationToken::new() };
        Self(Arc::new(Inner { provider, key, host, current: Mutex::new(current) }))
    }

    pub fn status(&self) -> OAuthStatus<P::Account> {
        let current = self.current();
        OAuthStatus { state: current.state, error: current.error, account: current.account.clone() }
    }

    /// Ends a running sign-in, without an error to show.
    pub fn cancel(&self) {
        self.current().cancel.cancel();
    }

    /// Takes up the session of the last run. Half of one is deleted.
    pub async fn restore(&self) {
        let generation = self.current().generation;
        let session = self.stored_session().await.unwrap_or_else(|error| {
            LOG.warn(format!("failed to restore the session: {error}"));
            None
        });
        {
            let mut current = self.current();
            if current.generation != generation {
                return;
            }
            let (account, key) = session.unzip();
            self.0.key.set(key.as_deref());
            current.account = account;
        }
        self.enter(OAuthState::Idle, None);
        if self.0.key.get().is_some() {
            (self.0.host.key_changed)();
        }
    }

    /// Signs in, and returns when that is done or has failed. The status says how it goes. Nothing happens while another sign-in
    /// is running.
    pub async fn start(&self) {
        let (generation, cancel) = {
            let mut current = self.current();
            if current.state.in_progress() {
                return;
            }
            current.generation += 1;
            current.cancel = CancellationToken::new();
            // Set at once, so that a second call finds it.
            current.state = OAuthState::OpeningBrowser;
            (current.generation, current.cancel.clone())
        };
        self.enter(OAuthState::OpeningBrowser, None);
        let outcome = self.sign_in(generation, &cancel).await;
        if self.current().generation != generation {
            return;
        }
        let outcome = match outcome {
            Ok(session) => self.keep(session).await,
            Err(kind) => Err(kind),
        };
        match outcome {
            Ok(previous) => {
                self.enter(OAuthState::Success, None);
                (self.0.host.key_changed)();
                if let Some((key, account)) = previous.filter(|_| P::KEEPS_OLD_KEYS) {
                    self.0.provider.revoke(Some(&key), None, account.as_ref()).await;
                }
            }
            Err(OAuthErrorKind::Cancelled) => self.enter(OAuthState::Idle, None),
            Err(kind) => self.enter(OAuthState::Failed, Some(kind)),
        }
    }

    /// Forgets the session here, and then deletes the key at the provider.
    pub async fn sign_out(&self) {
        let (key, account) = {
            let mut current = self.current();
            current.generation += 1;
            current.cancel.cancel();
            let key = self.0.key.get();
            self.0.key.set(None);
            (key, current.account.take())
        };
        let refresh_token = match P::REFRESH_TOKEN_SECRET {
            Some(name) => self.0.host.secrets.get(name).await.unwrap_or_else(|error| {
                LOG.warn(format!("failed to read the refresh token: {error}"));
                None
            }),
            None => None,
        };
        if let Err(error) = self.forget().await {
            LOG.warn(format!("failed to delete the stored session: {error}"));
        }
        self.enter(OAuthState::Idle, None);
        (self.0.host.key_changed)();
        if !self.0.provider.revoke(key.as_deref(), refresh_token.as_deref(), account.as_ref()).await {
            (self.0.host.key_not_revoked)(account);
        }
    }

    fn current(&self) -> MutexGuard<'_, Current<P::Account>> {
        self.0.current.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn enter(&self, state: OAuthState, error: Option<OAuthErrorKind>) {
        {
            let mut current = self.current();
            (current.state, current.error) = (state, error);
        }
        (self.0.host.status_changed)(self.status());
    }

    async fn sign_in(&self, generation: u64, cancel: &CancellationToken) -> Result<Session<P::Account>, OAuthErrorKind> {
        let Inner { provider, host, .. } = &*self.0;
        let secrets = Secrets::generate()?;
        // Bound before the browser opens, which can answer at once when the user agreed earlier.
        let listener = loopback::bind(provider.port()).await?;
        let enter = |state| {
            if self.current().generation == generation {
                self.enter(state, None);
            }
        };
        let page = (host.callback_page)();
        let state = loopback::ExpectedState { value: &secrets.state, required: P::REQUIRES_STATE };
        let mut code = pin!(loopback::wait_for_code(listener, state, &page, loopback::TIMEOUT, cancel));
        let opened = (host.open_browser)(provider.authorize_url(&secrets.challenge, &secrets.state));
        let code = tokio::select! {
            biased;
            opened = opened => {
                opened.map_err(|error| {
                    LOG.warn(format!("failed to open the browser: {error}"));
                    OAuthErrorKind::OpenBrowser
                })?;
                enter(OAuthState::WaitingForConsent);
                code.await?
            }
            code = &mut code => code?,
        };
        enter(OAuthState::Exchanging);
        tokio::select! {
            biased;
            () = cancel.cancelled() => Err(OAuthErrorKind::Cancelled),
            session = provider.exchange(&code, &secrets.verifier, cancel) => session,
        }
    }

    /// Takes over the session and stores it. Returns the one before, if it had another key.
    async fn keep(&self, session: Session<P::Account>) -> Result<Option<(String, Option<P::Account>)>, OAuthErrorKind> {
        let previous = {
            let mut current = self.current();
            let key = self.0.key.get();
            self.0.key.set(Some(&session.api_key));
            let account = current.account.replace(session.account.clone());
            key.filter(|key| *key != session.api_key.trim()).map(|key| (key, account))
        };
        self.store(&session).await.map_err(|error| {
            LOG.warn(format!("failed to store the session: {error}"));
            OAuthErrorKind::Exchange
        })?;
        Ok(previous)
    }

    async fn store(&self, session: &Session<P::Account>) -> Result<()> {
        let host = &self.0.host;
        host.secrets.set(P::API_KEY_SECRET, &session.api_key).await?;
        if let (Some(name), Some(token)) = (P::REFRESH_TOKEN_SECRET, &session.refresh_token) {
            host.secrets.set(name, token).await?;
        }
        host.state.set(P::ACCOUNT_STATE, serde_json::to_value(&session.account)?).await
    }

    async fn stored_session(&self) -> Result<Option<(P::Account, String)>> {
        let host = &self.0.host;
        let stored = host.state.get(P::ACCOUNT_STATE).await?;
        let account = stored.clone().and_then(|account| serde_json::from_value(account).ok());
        let key = host.secrets.get(P::API_KEY_SECRET).await?.filter(|key| !key.is_empty());
        match (account, key) {
            (Some(account), Some(key)) => Ok(Some((account, key))),
            (_, key) => {
                if stored.is_some() || key.is_some() {
                    self.forget().await?;
                }
                Ok(None)
            }
        }
    }

    async fn forget(&self) -> Result<()> {
        let host = &self.0.host;
        host.secrets.delete(P::API_KEY_SECRET).await?;
        if let Some(name) = P::REFRESH_TOKEN_SECRET {
            host.secrets.delete(name).await?;
        }
        host.state.delete(P::ACCOUNT_STATE).await
    }
}
