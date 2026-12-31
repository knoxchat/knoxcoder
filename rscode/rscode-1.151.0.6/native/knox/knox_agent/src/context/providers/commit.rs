// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `@commit`: a commit, or the last ones, with their patches (`GitCommitContextProvider.ts`).

use super::{ContextProvider, Params, ProviderContext, describe, first_folder};
use anyhow::Result;
use async_trait::async_trait;
use knox_types::{ContextItem, ContextProviderDescription, ContextProviderType, ContextSubmenuItem};
use knox_util::git::{self, LogOptions};
use knox_util::i18n::t;
use knox_util::log::Logger;

const LOG: Logger = Logger("@commit");

const FORMAT: &str = "%H,%h,%an,%ae,%ad,%P,%s,%b";

pub struct Commit {
    /// Commits of the entry `last … commits`.
    last: usize,
    in_menu: usize,
}

impl Commit {
    pub fn new(params: &Params) -> Self {
        Self { last: params.number("LastXCommitsDepth").unwrap_or(10), in_menu: params.number("Depth").unwrap_or(50) }
    }
}

#[async_trait]
impl ContextProvider for Commit {
    fn description(&self) -> ContextProviderDescription {
        describe("commit", "Commit", t("inputSearch"), ContextProviderType::Submenu)
    }

    async fn items(&self, query: &str, cx: &ProviderContext) -> Result<Vec<ContextItem>> {
        let dir = first_folder(cx).await?;
        let (description, commits) = if query.contains("last ") {
            let options = LogOptions { count: Some(self.last), with_patch: true, ..LogOptions::default() };
            (query.to_string(), git::log(&dir, FORMAT, options).await)
        } else {
            (format!("commit {query}"), git::show(&dir, query, FORMAT).await)
        };
        match commits {
            Ok(text) => Ok(vec![ContextItem::new(query, description, text)]),
            Err(error) => {
                LOG.warn(error);
                Ok(Vec::new())
            }
        }
    }

    async fn submenu(&self, cx: &ProviderContext) -> Result<Vec<ContextSubmenuItem>> {
        let options = LogOptions { count: Some(self.in_menu), ..LogOptions::default() };
        let commits = match git::log(&first_folder(cx).await?, "%H%x00%s", options).await {
            Ok(commits) => commits,
            Err(error) => {
                LOG.warn(error);
                return Ok(Vec::new());
            }
        };
        let last = format!("last {} commits", self.last);
        let entry = |id: &str, title: &str, description: &str| ContextSubmenuItem {
            id: id.into(),
            title: title.into(),
            description: description.into(),
            ..ContextSubmenuItem::default()
        };
        let mut items = vec![entry(&last, &last, &t("recentCommits"))];
        items.extend(commits.lines().filter_map(|line| line.split_once('\0')).map(|(hash, subject)| entry(hash, subject, hash)));
        Ok(items)
    }
}
