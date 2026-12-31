// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `@open`: the open files, or only the pinned ones (`OpenFilesContextProvider.ts`).

use super::{ContextProvider, Params, ProviderContext, describe_hidden, with_file};
use crate::context::visible::Visibility;
use anyhow::Result;
use async_trait::async_trait;
use knox_types::{ContextItem, ContextProviderDescription, ContextProviderType};
use knox_util::i18n::t;
use knox_util::uri;

pub struct OpenFiles {
    only_pinned: bool,
}

impl OpenFiles {
    pub fn new(params: &Params) -> Self {
        Self { only_pinned: params.flag("onlyPinned").unwrap_or(false) }
    }
}

#[async_trait]
impl ContextProvider for OpenFiles {
    fn description(&self) -> ContextProviderDescription {
        describe_hidden("open", "Open Files", t("currentlyOpenFiles"), ContextProviderType::Normal)
    }

    async fn items(&self, _query: &str, cx: &ProviderContext) -> Result<Vec<ContextItem>> {
        let files = if self.only_pinned { cx.ide.pinned_files().await? } else { cx.ide.open_files().await? };
        let dirs = cx.ide.workspace_dirs().await?;
        let mut visibility = Visibility::new(&*cx.ide, &dirs);
        let mut items = Vec::new();
        for file in files {
            if visibility.shows(&file).await {
                let text = cx.ide.read_file(&file).await?;
                let uri::Description { found, last_two_parts, basename } = uri::describe(&file, &dirs)?;
                let content = format!("```{}\n{text}\n```", found.relative_path_or_basename);
                items.push(with_file(ContextItem::new(basename, last_two_parts, content), &file));
            }
        }
        Ok(items)
    }
}
