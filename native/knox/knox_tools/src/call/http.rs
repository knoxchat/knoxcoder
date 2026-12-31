// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Tools of the config that are a URL: the arguments are posted to it, and the answer has the items.

use crate::context::ToolContext;
use crate::tool::Args;
use anyhow::{Context, Result, anyhow};
use knox_config::fetch::{Fetch, Guarded, Request};
use knox_config::policy::network;
use knox_types::{ContextItem, ToolCallError, ToolCallErrorCode};
use serde::Deserialize;
use serde_json::json;
use url::Url;

#[derive(Deserialize)]
struct Answer {
    output: Vec<ContextItem>,
}

/// `callToolFromUri`.
pub(super) async fn call(uri: &str, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
    let invalid = |message: String| ToolCallError::new(ToolCallErrorCode::InvalidUri, uri, message);
    let scheme = re!(r"^[a-zA-Z][a-zA-Z0-9+.-]*:").find(uri).map(|scheme| scheme.as_str().to_ascii_lowercase());
    match scheme.as_deref() {
        Some("http:" | "https:") if uri.split_once("://").is_some_and(|(_, host)| !host.is_empty() && !host.starts_with('/')) => {}
        None | Some("http:" | "https:") => return Err(invalid(format!("Invalid tool URI: {uri}")).with("uri", uri).into()),
        Some(scheme) => return Err(invalid(format!("Unsupported protocol: {scheme}")).with("protocol", scheme).into()),
    }
    let http = cx.services.http.as_ref().ok_or_else(|| anyhow!("Tools over HTTP are not available here"))?;
    let settings = cx.ide.ide_settings().await.context("Cannot read the network settings")?;
    let policy = network::resolve(&settings);
    let host = Url::parse(uri).ok().and_then(|url| url.host_str().map(String::from)).unwrap_or_default();
    if !policy.allows(&host) {
        return Err(ToolCallError::new(ToolCallErrorCode::NetworkError, uri, policy.denied_message(&host)).retryable(false).into());
    }
    let http = Guarded { http: &**http, policy };
    let request = Request {
        url: uri.into(),
        headers: vec![("Content-Type".into(), "application/json".into())],
        body: Some(json!({ "arguments": args }).to_string()),
        ..Request::default()
    };
    let response = http.fetch(request).await?;
    if !response.is_ok() {
        let message = format!("HTTP tool call failed with status {}: {uri}", response.status);
        return Err(ToolCallError::new(ToolCallErrorCode::NetworkError, uri, message)
            .retryable(response.status >= 500 || response.status == 429)
            .with("url", uri)
            .with("status", response.status)
            .into());
    }
    Ok(serde_json::from_str::<Answer>(&response.body)?.output)
}
