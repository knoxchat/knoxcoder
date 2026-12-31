// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! HTTP as this crate needs it. `knox_llm::http`, which depends on this crate, implements it with the user's proxy and certificates.

use crate::policy::network::NetworkPolicy;
use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use knox_types::RequestOptions;
use url::Url;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Request {
    pub url: String,
    pub headers: Vec<(String, String)>,
    /// A POST with this body; None = GET.
    pub body: Option<String>,
    /// `requestOptions` of the config entry that asks.
    pub options: Option<RequestOptions>,
    /// The hosts that it may be redirected to. [`Guarded`] sets this.
    pub policy: NetworkPolicy,
}

impl Request {
    pub fn get(url: impl Into<String>) -> Self {
        Self { url: url.into(), ..Self::default() }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub body: String,
}

impl Response {
    pub fn is_ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

#[async_trait]
pub trait Fetch: Send + Sync {
    /// The answer, whatever its status. An error means there was none.
    async fn fetch(&self, request: Request) -> Result<Response>;
}

/// Sends requests only where the network policy of the user allows: for addresses in the config and in files of a project.
pub struct Guarded<'a> {
    pub http: &'a dyn Fetch,
    pub policy: NetworkPolicy,
}

#[async_trait]
impl Fetch for Guarded<'_> {
    async fn fetch(&self, request: Request) -> Result<Response> {
        let url = Url::parse(&request.url).context("Invalid URL")?;
        let host = url.host_str().unwrap_or_default();
        ensure!(self.policy.allows(host), "{}", self.policy.denied_message(host));
        self.http.fetch(Request { policy: self.policy.clone(), ..request }).await
    }
}
