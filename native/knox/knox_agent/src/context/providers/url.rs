// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `@url`: a public web page as Markdown (K-038, `URLContextProvider.ts`).

use super::{ContextProvider, ProviderContext, describe};
use anyhow::Result;
use async_trait::async_trait;
use knox_types::{ContextItem, ContextProviderDescription, ContextProviderType};
use knox_util::i18n::t;

pub struct Url;

#[async_trait]
impl ContextProvider for Url {
    fn description(&self) -> ContextProviderDescription {
        describe("url", "URL", t("givenUrlWebpage"), ContextProviderType::Query)
    }

    async fn items(&self, query: &str, cx: &ProviderContext) -> Result<Vec<ContextItem>> {
        Ok(vec![cx.services.web.page(&*cx.ide, query).await?])
    }
}
