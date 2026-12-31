// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `@web`: the search of Knox for the whole message (`WebContextProvider.ts`).

use super::{ContextProvider, Params, ProviderContext, describe_hidden};
use anyhow::Result;
use async_trait::async_trait;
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
        cx.services.web_search.as_ref().ok_or(Unsupported("Web search"))?.search(&cx.full_input, self.count).await
    }
}
