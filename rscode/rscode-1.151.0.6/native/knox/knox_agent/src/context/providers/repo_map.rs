// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `@repo-map`: the outline of the project or of a folder (MN-13, `RepoMapContextProvider.ts`).

use super::{ContextProvider, Params, ProviderContext, describe};
use crate::repo_map::{RepoMapOptions, generate_repo_map};
use anyhow::{Context as _, Result};
use async_trait::async_trait;
use knox_types::{ContextItem, ContextProviderDescription, ContextProviderType, ContextSubmenuItem};
use knox_util::i18n::t;

const TITLE: &str = "Repository Structure Map";
const ENTIRE_PROJECT: &str = "entire-codebase";

pub struct RepoMap {
    include_signatures: bool,
}

impl RepoMap {
    pub fn new(params: &Params) -> Self {
        Self { include_signatures: params.flag("includeSignatures").unwrap_or(true) }
    }
}

#[async_trait]
impl ContextProvider for RepoMap {
    fn description(&self) -> ContextProviderDescription {
        describe("repo-map", TITLE, t("pleaseSelectFolder"), ContextProviderType::Submenu)
    }

    async fn items(&self, query: &str, cx: &ProviderContext) -> Result<Vec<ContextItem>> {
        let llm = cx.llm.as_deref().with_context(|| t("modelNotFound"))?;
        let options = RepoMapOptions {
            include_signatures: self.include_signatures,
            dir_uris: (query != ENTIRE_PROJECT).then(|| vec![query.to_string()]),
            relative_paths: true,
            ..RepoMapOptions::default()
        };
        let map = generate_repo_map(llm, &*cx.ide, &cx.services.grammars, &options).await?;
        Ok(vec![ContextItem::new(TITLE, t("overviewRepoStructure"), map)])
    }

    async fn submenu(&self, cx: &ProviderContext) -> Result<Vec<ContextSubmenuItem>> {
        let all = ContextSubmenuItem {
            id: ENTIRE_PROJECT.into(),
            title: t("entireCodebase"),
            description: t("searchEntireCodebase"),
            ..ContextSubmenuItem::default()
        };
        let mut items = vec![all];
        items.extend(cx.services.mentions.folders(&*cx.ide).await?);
        Ok(items)
    }
}
