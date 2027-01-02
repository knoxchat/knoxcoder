// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The proxy between Knox and the web, and the login that it asks for (`@vscode/proxy-agent`, `lookupProxyAuthorization`).

use super::root_cause;
use async_trait::async_trait;
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use reqwest::header::{HeaderValue, PROXY_AUTHENTICATE};
use reqwest::{Response, StatusCode};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use url::{Host, Url};

/// Finds the proxy for a URL, if it needs one.
pub type ProxyResolver = dyn Fn(&str) -> Option<String> + Send + Sync;

/// A proxy wants a user name and a password.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PasswordQuestion {
    pub host: String,
    pub port: u16,
    pub realm: String,
    /// From 1 for each request. From 2 on the proxy did not take the last answer.
    pub attempt: u32,
}

/// Finds the login for a proxy. The app does it, because it knows the settings and can ask the user.
#[async_trait]
pub trait ProxyLogin: Send + Sync {
    /// `Negotiate …` for the proxy at this URL, from the Kerberos ticket of the user.
    async fn ticket(&self, proxy: &str) -> Option<String>;
    /// User name and password.
    async fn password(&self, question: PasswordQuestion) -> Option<(String, String)>;
}

static RESOLVER: RwLock<Option<Arc<ProxyResolver>>> = RwLock::new(None);
static LOGIN: RwLock<Option<Arc<dyn ProxyLogin>>> = RwLock::new(None);
/// The `Proxy-Authorization` that each proxy took last.
static KNOWN: Mutex<BTreeMap<String, HeaderValue>> = Mutex::new(BTreeMap::new());

/// How long a proxy has to say which logins it takes.
const CHALLENGE_LIMIT: Duration = Duration::from_secs(10);

/// Requests without a `requestOptions.proxy` ask `resolver`, which must answer at once. VS Code did this for every extension,
/// with its `http.proxy` setting and the proxy of the system. Requests to this machine never use a proxy.
pub fn set_proxy_resolver(resolver: Arc<ProxyResolver>) {
    *RESOLVER.write().unwrap_or_else(PoisonError::into_inner) = Some(resolver);
}

pub fn set_proxy_login(login: Arc<dyn ProxyLogin>) {
    *LOGIN.write().unwrap_or_else(PoisonError::into_inner) = Some(login);
}

fn of_app(url: &Url) -> Option<String> {
    let local = match url.host()? {
        Host::Domain(name) => name == "localhost",
        Host::Ipv4(address) => address.is_loopback(),
        Host::Ipv6(address) => address.is_loopback(),
    };
    let resolver = RESOLVER.read().unwrap_or_else(PoisonError::into_inner).clone().filter(|_| !local)?;
    resolver(url.as_str())
}

/// A proxy and the login to use with it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Via {
    pub proxy: String,
    pub login: Option<HeaderValue>,
}

/// The way of one request, and what was tried to get the proxy to take it.
#[derive(Debug, Default)]
pub(super) struct Route {
    via: Option<Via>,
    /// The login of an address in `config.yaml` is a part of it.
    is_own: bool,
    tried_ticket: bool,
    passwords: u32,
}

impl Route {
    pub fn by(proxy: Option<String>) -> Self {
        Self { via: proxy.map(|proxy| Via { proxy, login: None }), is_own: true, ..Self::default() }
    }

    /// With the proxy of the app, if it has one for `url`.
    pub fn of_app(url: &Url) -> Self {
        let via = of_app(url).map(|proxy| Via { login: known(&proxy), proxy });
        Self { via, ..Self::default() }
    }

    pub fn via(&self) -> Option<&Via> {
        self.via.as_ref()
    }

    /// Whether to send the request again: the proxy refused it, and there is another login now.
    pub async fn logs_in(&mut self, url: &Url, result: &reqwest::Result<Response>) -> bool {
        if self.is_own || !is_refused(url, result) {
            return false;
        }
        let Some(Via { proxy, login: used }) = self.via.clone() else { return false };
        if let Some(found) = known(&proxy).filter(|found| Some(found) != used.as_ref()) {
            // Another request asked in the meantime.
            self.via = Some(Via { proxy, login: Some(found) });
            return true;
        }
        lock_known().remove(&proxy);
        let Some(header) = self.ask(&proxy, url, result).await else { return false };
        let Ok(mut login) = HeaderValue::from_str(&header) else { return false };
        login.set_sensitive(true);
        lock_known().insert(proxy.clone(), login.clone());
        self.via = Some(Via { proxy, login: Some(login) });
        true
    }

    /// The next `Proxy-Authorization` to try.
    async fn ask(&mut self, proxy: &str, url: &Url, result: &reqwest::Result<Response>) -> Option<String> {
        let login = LOGIN.read().unwrap_or_else(PoisonError::into_inner).clone()?;
        let proxy_url = Url::parse(proxy).ok()?;
        let offers = match result {
            Ok(response) => response.headers().get_all(PROXY_AUTHENTICATE).iter().map(|offer| String::from_utf8_lossy(offer.as_bytes()).into_owned()).collect(),
            Err(_) => offers_of(&proxy_url, url).await,
        };
        let offers_ticket = offers.iter().any(|offer| re!(r"(?i)^(?:Negotiate|Kerberos)(?: |$)").is_match(offer));
        if offers_ticket
            && !std::mem::replace(&mut self.tried_ticket, true)
            && let Some(header) = login.ticket(proxy).await
        {
            return Some(header);
        }
        let basic = offers.iter().find(|offer| re!(r"(?i)^Basic(?: |$)").is_match(offer));
        // A proxy that did not say what it takes gets the usual.
        if basic.is_none() && !offers.is_empty() {
            return None;
        }
        self.passwords += 1;
        let realm = basic.and_then(|offer| re!(r#"(?i) realm="([^"]+)""#).captures(offer)).map(|found| found[1].to_owned()).unwrap_or_default();
        let (host, port) = (proxy_url.host_str()?.to_owned(), proxy_url.port_or_known_default()?);
        let (user, password) = login.password(PasswordQuestion { host, port, realm, attempt: self.passwords }).await?;
        Some(format!("Basic {}", BASE64_STANDARD.encode(format!("{user}:{password}"))))
    }
}

fn lock_known() -> std::sync::MutexGuard<'static, BTreeMap<String, HeaderValue>> {
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner)
}

fn known(proxy: &str) -> Option<HeaderValue> {
    lock_known().get(proxy).cloned()
}

/// Whether the proxy, and not the server, wants a login (407).
fn is_refused(url: &Url, result: &reqwest::Result<Response>) -> bool {
    match result {
        Ok(response) => url.scheme() == "http" && response.status() == StatusCode::PROXY_AUTHENTICATION_REQUIRED,
        // `TunnelError::ProxyAuthRequired` of hyper_util, which has no type that is public.
        Err(error) => error.is_connect() && root_cause(error).ends_with("proxy authorization required"),
    }
}

/// Which logins the proxy takes for a tunnel to `url`. The HTTP client does not tell, so this asks for one without a login. Empty:
/// the proxy did not say.
async fn offers_of(proxy: &Url, url: &Url) -> Vec<String> {
    let ask = async {
        if proxy.scheme() != "http" {
            return None;
        }
        let host = proxy.host_str()?.trim_matches(['[', ']']);
        let mut stream = TcpStream::connect((host, proxy.port_or_known_default()?)).await.ok()?;
        let target = format!("{}:{}", url.host_str()?, url.port_or_known_default()?);
        stream.write_all(format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n").as_bytes()).await.ok()?;
        let mut lines = BufReader::new(stream.take(64 * 1024)).lines();
        let mut offers = Vec::new();
        while let Some(line) = lines.next_line().await.ok()?.filter(|line| !line.is_empty()) {
            offers.extend(
                line.split_once(':').filter(|(name, _)| PROXY_AUTHENTICATE == name.to_ascii_lowercase().as_str()).map(|(_, offer)| offer.trim().to_owned()),
            );
        }
        Some(offers)
    };
    tokio::time::timeout(CHALLENGE_LIMIT, ask).await.ok().flatten().unwrap_or_default()
}

#[cfg(test)]
pub(super) mod tests;
