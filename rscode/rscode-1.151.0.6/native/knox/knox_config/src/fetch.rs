// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! HTTP as this crate needs it. `knox_llm::http`, which depends on this crate, implements it with the user's proxy and certificates.

use anyhow::Result;
use async_trait::async_trait;
use knox_types::RequestOptions;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Request {
    pub url: String,
    pub headers: Vec<(String, String)>,
    /// A POST with this body; None = GET.
    pub body: Option<String>,
    /// `requestOptions` of the config entry that asks.
    pub options: Option<RequestOptions>,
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
