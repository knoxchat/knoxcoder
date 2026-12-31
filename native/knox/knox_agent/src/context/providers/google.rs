// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `@google`: results of Google by way of serper.dev (`GoogleContextProvider.ts`).

use super::{ContextProvider, Params, ProviderContext, describe};
use crate::context::web::{self, Reach};
use anyhow::Result;
use async_trait::async_trait;
use knox_config::fetch::Request;
use knox_types::{ContextItem, ContextProviderDescription, ContextProviderType};
use knox_util::i18n::t;
use knox_util::js;
use serde_json::json;

pub struct Google {
    key: String,
}

impl Google {
    pub fn new(params: &Params) -> Self {
        Self { key: params.text("serperApiKey").unwrap_or_default() }
    }
}

#[async_trait]
impl ContextProvider for Google {
    fn description(&self) -> ContextProviderDescription {
        describe("google", "Google", t("appendGoogleSearchResults"), ContextProviderType::Query)
    }

    async fn items(&self, query: &str, cx: &ProviderContext) -> Result<Vec<ContextItem>> {
        let request = Request {
            url: "https://google.serper.dev/search".into(),
            headers: vec![("X-API-KEY".into(), self.key.clone()), web::json_header()],
            body: Some(js::stringify(&json!({ "q": query }))?),
            ..Request::default()
        };
        let results = web::json(cx, request, Reach::Public).await?;
        let mut content = format!("Google Search: {query}\n\n");
        if let Some(answer) = results.get("answerBox") {
            content += &format!("Answer Box ({}): {}\n\n", web::text(answer, "title"), web::text(answer, "answer"));
        }
        for result in results["organic"].as_array().into_iter().flatten() {
            let lines = ["title", "link", "snippet"].map(|key| web::text(result, key));
            content += &lines.into_iter().filter(|line| !line.is_empty()).collect::<Vec<_>>().join("\n");
            content += "\n\n";
        }
        Ok(vec![ContextItem::new(t("googleSearch"), t("googleSearch"), content)])
    }
}
