// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! How providers and commands reach the web: with the checks of `builtin_fetch_url` (network policy, private addresses, redirects).

use super::ProviderContext;
use anyhow::{Context as _, Result, anyhow, bail};
use async_trait::async_trait;
use http::StatusCode;
use knox_config::fetch::{Request, Response};
use knox_config::policy::network::{self, NetworkPolicy};
use knox_tools::tools::fetch_url::CheckedWeb;
pub use knox_tools::tools::fetch_url::Reach;
use knox_types::{ContextItem, Ide};
use knox_util::i18n::t_with;
use knox_util::js;
use serde_json::Value;

/// Tests have pages of their own.
#[async_trait]
pub trait Web: Send + Sync {
    /// A public page as Markdown, named after its title or its host.
    async fn page(&self, ide: &dyn Ide, url: &str) -> Result<ContextItem>;
    /// The answer to a request, whatever its status.
    async fn send(&self, ide: &dyn Ide, request: Request, reach: Reach) -> Result<Response>;
}

async fn policy(ide: &dyn Ide) -> Result<NetworkPolicy> {
    Ok(network::resolve(&ide.ide_settings().await.context("Cannot read the network settings")?))
}

#[async_trait]
impl Web for CheckedWeb {
    async fn page(&self, ide: &dyn Ide, url: &str) -> Result<ContextItem> {
        CheckedWeb::page(self, policy(ide).await?, url).await
    }

    async fn send(&self, ide: &dyn Ide, request: Request, reach: Reach) -> Result<Response> {
        CheckedWeb::send(self, policy(ide).await?, request, reach).await
    }
}

pub(crate) fn json_header() -> (String, String) {
    ("Content-Type".into(), "application/json".into())
}

/// What a status means, such as `Not Found`.
pub(crate) fn reason(status: u16) -> String {
    StatusCode::from_u16(status).ok().and_then(|status| status.canonical_reason()).map_or_else(|| format!("HTTP {status}"), Into::into)
}

/// The JSON that a server answers. An error has the meaning of its status and not what the server wrote.
pub(super) async fn json(cx: &ProviderContext, request: Request, reach: Reach) -> Result<Value> {
    let response = cx.services.web.send(&*cx.ide, request, reach).await?;
    if !response.is_ok() {
        bail!(reason(response.status));
    }
    serde_json::from_str(&response.body).map_err(|error| anyhow!(t_with("malformedJsonFromServer", &[("json", &error.to_string())])))
}

/// A field as text; empty when it is missing.
pub(super) fn text(value: &Value, key: &str) -> String {
    match &value[key] {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        other => js::stringify(other).unwrap_or_default(),
    }
}
