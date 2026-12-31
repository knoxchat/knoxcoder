// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `@search`: lines that ripgrep finds (`SearchContextProvider.ts`).

use super::{ContextProvider, ProviderContext, describe_hidden};
use anyhow::Result;
use async_trait::async_trait;
use knox_types::{ContextItem, ContextProviderDescription, ContextProviderType, SearchOptions};
use knox_util::i18n::{t, t_with};

pub struct Search;

#[async_trait]
impl ContextProvider for Search {
    fn description(&self) -> ContextProviderDescription {
        describe_hidden("search", "Search", t("useRipgrepSearch"), ContextProviderType::Query)
    }

    async fn items(&self, query: &str, cx: &ProviderContext) -> Result<Vec<ContextItem>> {
        let results = cx.ide.search_results(query, SearchOptions::default()).await?;
        let content = format!("{}\n\n{results}", t_with("searchResultsFor", &[("query", &query)]));
        Ok(vec![ContextItem::new(t("searchResults"), t("searchResults"), content)])
    }
}
