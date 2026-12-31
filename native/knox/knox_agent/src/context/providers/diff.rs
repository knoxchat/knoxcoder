// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `@diff`: the changes that are not committed (`DiffContextProvider.ts`).

use super::{ContextProvider, Params, ProviderContext, describe};
use anyhow::Result;
use async_trait::async_trait;
use knox_types::{ContextItem, ContextProviderDescription, ContextProviderType};
use knox_util::i18n::t;

pub struct Diff {
    include_unstaged: bool,
}

impl Diff {
    pub fn new(params: &Params) -> Self {
        Self { include_unstaged: params.flag("includeUnstaged").unwrap_or(true) }
    }
}

#[async_trait]
impl ContextProvider for Diff {
    fn description(&self) -> ContextProviderDescription {
        describe("diff", "Git Diff", t("currentGitDiff"), ContextProviderType::Normal)
    }

    async fn items(&self, _query: &str, cx: &ProviderContext) -> Result<Vec<ContextItem>> {
        let diff = cx.ide.diff(self.include_unstaged).await?;
        let content = if diff.is_empty() { t("gitShowsNoChanges") } else { format!("```git diff\n{}\n```", diff.join("\n")) };
        Ok(vec![ContextItem::new("Git Diff", t("currentGitDiff"), content)])
    }
}
