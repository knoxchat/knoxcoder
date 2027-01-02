// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Requests to model providers with the user's `requestOptions`: proxy, certificates, timeout, extra headers and body
//! properties (`pkg/fetch`).

pub mod attribution;
mod error;
mod fetch;
pub mod hosts;
mod proxy;
pub mod sse;

pub use error::{LlmError, LlmErrorKind, is_cancelled};
pub(crate) use error::{root_cause, truthy};
pub use proxy::{PasswordQuestion, ProxyLogin, ProxyResolver, set_proxy_login, set_proxy_resolver};

use anyhow::{Context, Result};
use attribution::apply_openrouter_attribution;
use bytes::Bytes;
use futures::future::BoxFuture;
use indexmap::IndexMap;
use knox_config::policy::network::NetworkPolicy;
use knox_types::{CancellationToken, ClientCertificate, OneOrMany, RequestOptions};
use knox_util::js;
use knox_util::log::Logger;
use knox_util::redact::redact_secrets;
use proxy::{Route, Via};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, USER_AGENT};
use reqwest::{Certificate, Client, ClientBuilder, Identity, Method, Proxy, RequestBuilder, Response, redirect};
use serde_json::{Map, Value};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;
use url::Url;

const LOG: Logger = Logger("fetch");

/// Seconds without a byte from the server before a request fails, unless `requestOptions.timeout` says otherwise.
const DEFAULT_TIMEOUT_SECONDS: f64 = 7200.0;

const KNOX_USER_AGENT: &str = concat!("KnoxCoder/", env!("CARGO_PKG_VERSION"));

/// One request. A header of `requestOptions` replaces one with the same name here.
#[derive(Clone, Debug)]
pub struct Request {
    pub method: Method,
    pub url: String,
    pub headers: IndexMap<String, String>,
    pub body: Option<String>,
    /// Leaves `localhost` to the resolver instead of taking 127.0.0.1.
    pub keep_localhost: bool,
}

impl Request {
    pub fn get(url: impl Into<String>) -> Self {
        Self { method: Method::GET, url: url.into(), headers: IndexMap::new(), body: None, keep_localhost: false }
    }

    pub fn post(url: impl Into<String>, body: String) -> Self {
        Self { method: Method::POST, body: Some(body), ..Self::get(url) }
    }

    pub fn header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.insert(name.to_string(), value.into());
        self
    }
}

/// Sends requests with one set of `requestOptions`. Connections are kept and reused.
#[derive(Debug, Default)]
pub struct Http {
    options: Option<RequestOptions>,
    /// Which hosts a server may redirect to; `None` = any.
    redirects: Option<NetworkPolicy>,
    /// Built on first use, because reading certificates can fail and the file may be there the next time.
    direct: Mutex<Option<Client>>,
    /// With the proxy it uses and its login.
    proxied: Mutex<Option<(Via, Client)>>,
}

impl Http {
    pub fn new(options: Option<RequestOptions>) -> Self {
        Self { options, ..Self::default() }
    }

    pub fn options(&self) -> Option<&RequestOptions> {
        self.options.as_ref()
    }

    fn build_client(&self, via: Option<&Via>) -> Result<Client> {
        let mut builder = client_builder(self.options.as_ref(), via)?;
        if let Some(policy) = self.redirects.clone() {
            builder = builder.redirect(redirect::Policy::custom(move |attempt| {
                let host = attempt.url().host_str().unwrap_or_default();
                match () {
                    () if !policy.allows(host) => {
                        let message = policy.denied_message(host);
                        attempt.error(message)
                    }
                    // As many as without a policy.
                    () if attempt.previous().len() > 10 => attempt.error("too many redirects"),
                    () => attempt.follow(),
                }
            }));
        }
        builder.build().context("Cannot set up the HTTP client")
    }

    fn client(&self, via: Option<&Via>) -> Result<Client> {
        let Some(via) = via else {
            let mut direct = self.direct.lock().unwrap_or_else(PoisonError::into_inner);
            if direct.is_none() {
                *direct = Some(self.build_client(None)?);
            }
            return direct.clone().context("Cannot set up the HTTP client");
        };
        let mut proxied = self.proxied.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, client)) = proxied.as_ref().filter(|(used, _)| used == via) {
            return Ok(client.clone());
        }
        let client = self.build_client(Some(via))?;
        *proxied = Some((via.clone(), client.clone()));
        Ok(client)
    }

    /// Sends `request`. The answer may have any status. Dropping the future or cancelling closes the connection.
    pub async fn send(&self, request: Request, cancel: &CancellationToken) -> Result<Response> {
        let mut url = Url::parse(&request.url).with_context(|| format!("Invalid URL: {}", redact_secrets(&request.url)))?;
        let options = self.options.as_ref();
        let excluded =
            options.and_then(|options| options.no_proxy.as_ref()).is_some_and(|hosts| hosts.iter().any(|host| Some(host.as_str()) == url.host_str()));
        let own_proxy = options.and_then(|options| options.proxy.clone()).filter(|proxy| !proxy.is_empty());
        let mut route = if excluded || own_proxy.is_some() { Route::by(own_proxy.filter(|_| !excluded)) } else { Route::of_app(&url) };

        let mut headers = request.headers;
        if let Some(own) = options.and_then(|options| options.headers.as_ref()) {
            headers.retain(|name, _| !own.keys().any(|own| own.eq_ignore_ascii_case(name)));
            headers.extend(own.clone());
        }
        apply_openrouter_attribution(&url, &mut headers);
        // Servers of local models often listen on 127.0.0.1 only, and `localhost` may resolve to ::1 first.
        if url.host_str() == Some("localhost") && !request.keep_localhost {
            url.set_host(Some("127.0.0.1"))?;
        }

        let headers = header_map(&headers)?;
        let body = request.body.map(|body| {
            let extra = options.and_then(|options| options.extra_body_properties.as_ref());
            Bytes::from(extra.and_then(|extra| with_extra_properties(&body, extra)).unwrap_or(body))
        });
        let send = async {
            loop {
                let mut builder = self.client(route.via())?.request(request.method.clone(), url.clone()).headers(headers.clone());
                if let Some(body) = &body {
                    builder = builder.body(body.clone());
                }
                let result = builder.send().await;
                if !route.logs_in(&url, &result).await {
                    return result.map_err(|error| request_error(&url, &error).into());
                }
            }
        };
        tokio::select! {
            biased;
            () = cancel.cancelled() => Err(LlmError::cancelled().into()),
            response = send => response,
        }
    }
}

fn request_error(url: &Url, error: &reqwest::Error) -> LlmError {
    let cause = root_cause(error);
    if error.is_timeout() {
        return LlmError { cause: Some(cause), ..LlmError::new(LlmErrorKind::Timeout, "Request timed out.") };
    }
    LlmError {
        cause: Some(cause.clone()),
        ..LlmError::new(LlmErrorKind::Connection, format!("request to {} failed, reason: {cause}", redact_secrets(url.as_str())))
    }
}

/// `{...body, ...extra}` on the JSON text of a body; `None` when the body is no JSON object.
fn with_extra_properties(body: &str, extra: &Map<String, Value>) -> Option<String> {
    let mut parsed: Map<String, Value> = match serde_json::from_str(body) {
        Ok(parsed) => parsed,
        Err(error) => {
            LOG.warn(format!("the request body takes no extra properties: {error}"));
            return None;
        }
    };
    parsed.extend(extra.clone());
    js::stringify(&parsed).ok()
}

fn header_map(headers: &IndexMap<String, String>) -> Result<HeaderMap> {
    let mut map = HeaderMap::with_capacity(headers.len());
    for (name, value) in headers {
        let name = HeaderName::try_from(name.as_str()).with_context(|| format!("Header name must be a valid HTTP token [\"{name}\"]"))?;
        // The value may be a key, so the error names the header only.
        let value = HeaderValue::from_str(value).with_context(|| format!("Invalid character in header content [\"{name}\"]"))?;
        map.insert(name, value);
    }
    Ok(map)
}

/// Makes a request with the client that the builder gives.
pub type MakeRequest = Box<dyn Fn(ClientBuilder) -> Result<RequestBuilder> + Send + Sync>;

/// Asks for a page of the web, with the proxy of the app and the same certificates as for models.
pub fn send_page(url: Url, make: MakeRequest) -> BoxFuture<'static, Result<Response>> {
    Box::pin(async move {
        let mut route = Route::of_app(&url);
        loop {
            let result = make(client_builder(None, route.via())?)?.send().await;
            if !route.logs_in(&url, &result).await {
                return result.map_err(|error| error.without_url().into());
            }
        }
    })
}

fn client_builder(options: Option<&RequestOptions>, via: Option<&Via>) -> Result<ClientBuilder> {
    let timeout = options.and_then(|options| options.timeout).unwrap_or(DEFAULT_TIMEOUT_SECONDS);
    let default_headers = HeaderMap::from_iter([(USER_AGENT, HeaderValue::from_static(KNOX_USER_AGENT))]);
    let mut builder = Client::builder()
        .default_headers(default_headers)
        // Not `HTTPS_PROXY` by itself: the app knows whether it counts.
        .no_proxy()
        .read_timeout(Duration::try_from_secs_f64(timeout).unwrap_or(Duration::from_secs(7200)))
        .tls_danger_accept_invalid_certs(options.and_then(|options| options.verify_ssl) == Some(false))
        // The certificates of the system are trusted anyway; Mozilla's make a system without any work.
        .tls_certs_merge(mozilla_certificates()?);
    if let Some(Via { proxy, login }) = via {
        let mut proxy = Proxy::all(proxy).with_context(|| format!("Invalid proxy URL: {}", without_login(proxy)))?;
        if let Some(login) = login {
            proxy = proxy.custom_http_auth(login.clone());
        }
        builder = builder.proxy(proxy);
    }
    for path in options.and_then(|options| options.ca_bundle_path.as_ref()).map(paths).unwrap_or_default() {
        let pem = std::fs::read(path).with_context(|| format!("Cannot read the CA bundle {path}"))?;
        builder = builder.tls_certs_merge(Certificate::from_pem_bundle(&pem).with_context(|| format!("Cannot use the CA bundle {path}"))?);
    }
    if let Some(certificate) = options.and_then(|options| options.client_certificate.as_ref()) {
        builder = builder.identity(identity(certificate)?);
    }
    Ok(builder)
}

fn mozilla_certificates() -> Result<Vec<Certificate>> {
    if cfg!(any(target_os = "macos", target_os = "windows")) {
        return Ok(Vec::new());
    }
    webpki_root_certs::TLS_SERVER_ROOT_CERTS.iter().map(|certificate| Ok(Certificate::from_der(certificate)?)).collect()
}

fn paths(bundle: &OneOrMany) -> Vec<&str> {
    match bundle {
        OneOrMany::One(path) => vec![path],
        OneOrMany::Many(paths) => paths.iter().map(String::as_str).collect(),
    }
}

/// The proxy's address for a message. Its user name may be a token.
pub(crate) fn without_login(proxy: &str) -> String {
    let Ok(mut url) = Url::parse(proxy) else { return "(not a URL)".into() };
    let has_login = !url.username().is_empty() || url.password().is_some();
    if has_login && (url.set_password(None).is_err() || url.set_username("***").is_err()) {
        return "(not a URL)".into();
    }
    url.to_string()
}

/// The client certificate with its key, which may be encrypted (PKCS#8, `BEGIN ENCRYPTED PRIVATE KEY`).
fn identity(options: &ClientCertificate) -> Result<Identity> {
    let read = |path: &str| std::fs::read_to_string(path).with_context(|| format!("Cannot read the client certificate file {path}"));
    let (certificate, key) = (read(&options.cert)?, read(&options.key)?);
    let key = match options.passphrase.as_deref().filter(|passphrase| !passphrase.is_empty() && key.contains("ENCRYPTED")) {
        Some(passphrase) => decrypt_key(&key, passphrase).with_context(|| format!("Cannot decrypt the client key {}", options.key))?,
        None => key,
    };
    Identity::from_pem(format!("{certificate}\n{key}").as_bytes()).context("Cannot use the client certificate")
}

/// An encrypted private key (PKCS#8, `BEGIN ENCRYPTED PRIVATE KEY`) as a plain one, both in the PEM format.
pub fn decrypt_key(pem: &str, passphrase: &str) -> Result<String> {
    use pkcs8::der::pem::LineEnding;
    if pem.contains("DEK-Info") {
        anyhow::bail!("the key has the old OpenSSL encryption; convert it with `openssl pkcs8 -topk8 -v2 aes-256-cbc`");
    }
    let (label, document) = pkcs8::SecretDocument::from_pem(pem).map_err(|error| anyhow::anyhow!("{error}"))?;
    anyhow::ensure!(label == "ENCRYPTED PRIVATE KEY", "unexpected PEM label {label}");
    let encrypted = pkcs8::EncryptedPrivateKeyInfoRef::try_from(document.as_bytes()).map_err(|error| anyhow::anyhow!("{error}"))?;
    let key = encrypted.decrypt(passphrase).map_err(|error| anyhow::anyhow!("{error}"))?;
    Ok(key.to_pem("PRIVATE KEY", LineEnding::LF).map_err(|error| anyhow::anyhow!("{error}"))?.to_string())
}

#[cfg(test)]
mod tests;
