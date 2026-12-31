// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `@web`: a search for the whole message (`WebContextProvider.ts`). 2.x asked an address of Knox that was none, so it always failed.

use super::{ContextProvider, Params, ProviderContext, describe_hidden};
use anyhow::Result;
use async_trait::async_trait;
use knox_tools::tools::search_web;
use knox_types::{ContextItem, ContextProviderDescription, ContextProviderType, Unsupported};
use knox_util::i18n::t;

pub struct Web {
    count: usize,
}

impl Web {
    pub fn new(params: &Params) -> Self {
        Self { count: params.number("n").unwrap_or(6) }
    }
}

#[async_trait]
impl ContextProvider for Web {
    fn description(&self) -> ContextProviderDescription {
        describe_hidden("web", "Web", t("searchTheWeb"), ContextProviderType::Normal)
    }

    async fn items(&self, _query: &str, cx: &ProviderContext) -> Result<Vec<ContextItem>> {
        let found = match &cx.services.web_search {
            Some(service) => service.search(&cx.full_input, self.count).await,
            None => Err(Unsupported("Web search").into()),
        };
        match (found, &cx.llm) {
            (Err(error), Some(llm)) => search_web::by_model(&**llm, &cx.full_input, cx.cancel.clone(), &error).await,
            (found, _) => found,
        }
    }
}
