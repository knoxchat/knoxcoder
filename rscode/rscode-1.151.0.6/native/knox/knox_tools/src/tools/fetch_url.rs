// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_fetch_url` (K-022, `implementations/fetchUrl.ts`): a public web page as Markdown.
//!
//! The model chooses the address, so a page must not lead into the user's own network: every address of a host has to be public, a
//! request goes to just the addresses that were checked, and each redirect is checked again.

mod page;

use crate::context::ToolContext;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Spec, text};
use anyhow::{Context as _, Result, bail, ensure};
use async_trait::async_trait;
use futures::stream::{self, BoxStream, TryStreamExt};
use knox_config::policy::network::{self, NetworkPolicy};
use knox_config::tool_names;
use knox_types::{ContextItem, ContextItemUri, ContextItemUriType};
use knox_util::js;
use reqwest::header::{ACCEPT, CONTENT_TYPE, LOCATION, USER_AGENT};
use reqwest::{ClientBuilder, StatusCode, redirect};
use serde_json::json;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::task::spawn_blocking;
use url::{Host, Url};

const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_CHARS: usize = 60_000;
const TIME_LIMIT: Duration = Duration::from_secs(15);
const MAX_REDIRECTS: usize = 5;

pub struct FetchUrl;

#[async_trait]
impl BuiltinTool for FetchUrl {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::FETCH_URL,
            titles: ["fetchUrl", "wouldLikeToFetchUrl", "isFetchingUrl", "hasFetchedUrl"],
            readonly: true,
            group: BUILT_IN_GROUP,
            description: "Fetch a web page by URL and return it as readable Markdown (JSON and text are returned as-is). Public http(s) only; localhost and private networks are blocked. Output is size-limited.".into(),
            parameters: json!({"type": "object", "required": ["url"], "properties": {"url": {"type": "string", "description": "Absolute http(s) URL"}}}),
        }
    }

    fn aliases(&self) -> &'static [(&'static str, &'static [&'static str])] {
        &[("url", &["uri", "link", "href", "address"])]
    }

    fn timeout(&self, _args: &Args) -> Option<Duration> {
        Some(Duration::from_secs(30))
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let url = text(&args, "url").context("url is required")?;
        let settings = cx.ide.ide_settings().await.context("Cannot read the network settings")?;
        let web = Web { client: cx.services.page_client.clone() };
        let guard = Guard { policy: network::resolve(&settings), allow_private: std::env::var("KNOX_FETCH_URL_ALLOW_PRIVATE").is_ok_and(|value| value == "1") };
        Ok(vec![fetch(url, &guard, &web, TIME_LIMIT).await?])
    }
}

/// `isBlockedAddress`: anything that is not on the public internet, however it is written.
fn is_blocked(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => {
            let [a, b, ..] = address.octets();
            matches!((a, b), (0 | 10 | 127 | 224.., _) | (100, 64..=127) | (169, 254) | (172, 16..=31) | (192, 0 | 168) | (198, 18 | 19))
        }
        IpAddr::V6(address) => {
            let parts = address.segments();
            let v4 = |high: u16, low: u16| is_blocked(Ipv4Addr::from((u32::from(high) << 16) | u32::from(low)).into());
            match parts {
                // `::1`, and IPv4 in its two notations.
                [0, 0, 0, 0, 0, 0 | 0xffff, high, low] => address == Ipv6Addr::LOCALHOST || v4(high, low),
                // 6to4, which has the IPv4 address of a gateway.
                [0x2002, high, low, ..] => v4(high, low),
                // NAT64, Teredo; then private, link-local, site-local and multicast addresses.
                [0x64, 0xff9b, ..] | [0x2001, 0, ..] => true,
                [first, ..] => matches!(first, 0xfc00..=0xfdff | 0xfe80..=0xfeff | 0xff00..),
            }
        }
    }
}

struct Guard {
    policy: NetworkPolicy,
    /// For servers of the user's own, with `KNOX_FETCH_URL_ALLOW_PRIVATE=1`.
    allow_private: bool,
}

/// How to reach the web. Tests have pages of their own.
#[async_trait]
trait Pages: Send + Sync {
    async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>>;
    /// Asks only `addresses` for it, unless there are none, and follows no redirect.
    async fn get(&self, url: &Url, addresses: &[IpAddr]) -> Result<Answer>;
}

struct Answer {
    status: StatusCode,
    location: Option<String>,
    content_type: String,
    body: BoxStream<'static, Result<Vec<u8>>>,
}

impl Guard {
    /// `assertFetchableUrl`: the URL, and the addresses that were found for its host.
    async fn check(&self, raw: &str, pages: &dyn Pages) -> Result<(Url, Vec<IpAddr>)> {
        let url = Url::parse(raw).with_context(|| format!("Invalid URL: {raw}")).map_err(|error| anyhow::anyhow!("{error}"))?;
        ensure!(matches!(url.scheme(), "http" | "https"), "Only http and https URLs can be fetched (got {}:)", url.scheme());
        ensure!(url.username().is_empty() && url.password().is_none(), "URLs with embedded credentials are not allowed");
        let Some(host) = url.host() else { bail!("Invalid URL: {raw}") };
        let name = url.host_str().unwrap_or_default();
        ensure!(self.policy.allows(name), "{}", self.policy.denied_message(name));
        if self.allow_private {
            return Ok((url, Vec::new()));
        }
        let address = match host {
            Host::Ipv4(address) => Some(address.into()),
            Host::Ipv6(address) => Some(address.into()),
            Host::Domain(_) => None,
        };
        if let Some(address) = address {
            ensure!(!is_blocked(address), "Blocked address: {address}");
            return Ok((url, vec![address]));
        }
        let plain = name.trim_end_matches('.').to_lowercase();
        let is_local = plain == "localhost" || [".localhost", ".local", ".internal"].iter().any(|end| plain.ends_with(end));
        ensure!(!is_local, "Blocked host: {plain}");
        let Ok(addresses) = pages.resolve(name).await else { bail!("Could not resolve host: {plain}") };
        ensure!(!addresses.is_empty() && !addresses.iter().copied().any(is_blocked), "Blocked host (resolves to a private address): {plain}");
        Ok((url, addresses))
    }
}

/// `fetchUrlContent`.
async fn fetch(raw: &str, guard: &Guard, pages: &dyn Pages, limit: Duration) -> Result<ContextItem> {
    let read = async {
        let (mut url, mut addresses) = guard.check(raw, pages).await?;
        for _ in 0..=MAX_REDIRECTS {
            let answer = pages.get(&url, &addresses).await?;
            if !answer.status.is_redirection() {
                let text = read(answer).await?;
                return Ok((url, text));
            }
            let Some(location) = answer.location else { bail!("Redirect ({}) without a Location header", answer.status.as_u16()) };
            (url, addresses) = guard.check(url.join(&location)?.as_str(), pages).await?;
        }
        bail!("Too many redirects (max {MAX_REDIRECTS})")
    };
    let (url, body) =
        tokio::time::timeout(limit, read).await.with_context(|| format!("Timed out fetching {raw}")).map_err(|error| anyhow::anyhow!("{error}"))??;

    let mut is_cut = body.is_cut;
    let host = url.host_str().unwrap_or_default().to_string();
    let base = url.clone();
    let (title, mut content) = if body.is_html { spawn_blocking(move || page::read(&body.text, base)).await?? } else { (None, body.text) };
    if js::len(&content) > MAX_CHARS {
        content.truncate(js::truncate(&content, MAX_CHARS).len());
        is_cut = true;
    }
    if is_cut {
        content.push_str("\n\n[Output truncated: page exceeded the size limit.]");
    }
    let uri = ContextItemUri { kind: ContextItemUriType::Url, value: url.to_string() };
    Ok(ContextItem { uri: Some(uri), ..ContextItem::new(title.unwrap_or(host), url.as_str(), content) })
}

struct Body {
    text: String,
    is_html: bool,
    is_cut: bool,
}

async fn read(answer: Answer) -> Result<Body> {
    let Answer { status, content_type, mut body, .. } = answer;
    if !status.is_success() {
        bail!("{}", format!("HTTP {} {}", status.as_u16(), status.canonical_reason().unwrap_or_default()).trim_end());
    }
    let is_html = content_type.is_empty() || re!("html|xml").is_match(&content_type);
    ensure!(is_html || re!("json|text|javascript|yaml|csv").is_match(&content_type), "Unsupported content type: {content_type}");
    let mut bytes = Vec::new();
    while bytes.len() <= MAX_BYTES
        && let Some(chunk) = body.try_next().await?
    {
        bytes.extend(chunk);
    }
    let is_cut = bytes.len() > MAX_BYTES;
    bytes.truncate(MAX_BYTES);
    Ok(Body { text: String::from_utf8_lossy(&bytes).into_owned(), is_html, is_cut })
}

/// Makes the client for a page with the proxy and the certificates of the user. Without one, those of the system count.
pub type PageClient = dyn Fn(&Url) -> Result<ClientBuilder> + Send + Sync;

struct Web {
    client: Option<Arc<PageClient>>,
}

#[async_trait]
impl Pages for Web {
    async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>> {
        Ok(tokio::net::lookup_host((host, 0)).await?.map(|address| address.ip()).collect())
    }

    async fn get(&self, url: &Url, addresses: &[IpAddr]) -> Result<Answer> {
        let mut builder = match &self.client {
            Some(client) => client(url)?,
            None => ClientBuilder::new(),
        };
        // The resolver may give another answer the next time, so the request goes to the addresses that were checked.
        if let (Some(host), false) = (url.domain(), addresses.is_empty()) {
            let addresses: Vec<SocketAddr> = addresses.iter().map(|address| SocketAddr::new(*address, 0)).collect();
            builder = builder.resolve_to_addrs(host, &addresses);
        }
        let client = builder.redirect(redirect::Policy::none()).build()?;
        let request = client
            .get(url.clone())
            .header(USER_AGENT, "KnoxCoder/1.0 (+fetch_url)")
            .header(ACCEPT, "text/html,application/xhtml+xml,application/json,text/*;q=0.9,*/*;q=0.5");
        let response = request.send().await.with_context(|| format!("Cannot fetch {url}"))?;
        let header = |name| response.headers().get(name).map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned());
        Ok(Answer {
            status: response.status(),
            location: header(LOCATION),
            content_type: header(CONTENT_TYPE).unwrap_or_default().to_lowercase(),
            body: Box::pin(stream::try_unfold(response, async |mut response| Ok(response.chunk().await?.map(|chunk| (chunk.to_vec(), response))))),
        })
    }
}

#[cfg(test)]
mod tests;
