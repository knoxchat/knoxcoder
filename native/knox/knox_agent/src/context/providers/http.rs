// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `@http`: items from a server of the user's own (`HttpContextProvider.ts`).

use super::{ContextProvider, Params, ProviderContext, describe_hidden};
use crate::context::web::{self, Reach};
use anyhow::Result;
use async_trait::async_trait;
use knox_config::fetch::Request;
use knox_types::{ContextItem, ContextProviderDescription, ContextProviderType};
use knox_util::i18n::t;
use knox_util::js;
use serde_json::{Value, json};

pub struct Http(Params);

impl Http {
    pub fn new(params: &Params) -> Self {
        Self(params.clone())
    }

    fn item(&self, item: &Value) -> ContextItem {
        let text = |key| Some(web::text(item, key)).filter(|_| !item[key].is_null());
        ContextItem::new(
            text("name").or_else(|| self.0.text("title")).unwrap_or_else(|| "HTTP".into()),
            text("description").unwrap_or_else(|| t("httpContextItem")),
            text("content").unwrap_or_default(),
        )
    }
}

#[async_trait]
impl ContextProvider for Http {
    fn description(&self) -> ContextProviderDescription {
        let text = |key, default: &str| self.0.text(key).unwrap_or_else(|| default.into());
        let description = text("description", &t("retrieveContextFromServer"));
        ContextProviderDescription {
            render_inline_as: Some(text("renderInlineAs", "")),
            ..describe_hidden(&text("title", "http"), &text("displayTitle", "HTTP"), description, ContextProviderType::Normal)
        }
    }

    async fn items(&self, query: &str, cx: &ProviderContext) -> Result<Vec<ContextItem>> {
        let mut body = json!({ "query": query, "fullInput": cx.full_input });
        if let Some(options) = self.0.get("options") {
            body["options"] = options.clone();
        }
        let mut headers = vec![web::json_header()];
        for (name, value) in self.0.table("headers").texts() {
            headers.retain(|(other, _)| !other.eq_ignore_ascii_case(&name));
            headers.push((name, value));
        }
        let request = Request { url: self.0.text("url").unwrap_or_default(), headers, body: Some(js::stringify(&body)?), ..Request::default() };
        // A server on this machine is what this provider is for.
        let answer = web::json(cx, request, Reach::Configured).await?;
        Ok(match &answer {
            Value::Array(items) => items.iter().map(|item| self.item(item)).collect(),
            item => vec![self.item(item)],
        })
    }
}
