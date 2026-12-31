// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `@currentFile`: the file in front of the user (`CurrentFileContextProvider.ts`).

use super::{ContextProvider, ProviderContext, describe_hidden, with_file};
use crate::context::visible::Visibility;
use anyhow::Result;
use async_trait::async_trait;
use knox_types::{ContextItem, ContextProviderDescription, ContextProviderType};
use knox_util::i18n::t;
use knox_util::uri;

/// The query of the UI when it attaches the file by itself.
const NOT_MENTIONED: &str = "non-mention-usage";

pub struct CurrentFile;

#[async_trait]
impl ContextProvider for CurrentFile {
    fn description(&self) -> ContextProviderDescription {
        describe_hidden("currentFile", "Current File", t("theCurrentlyOpenFile"), ContextProviderType::Normal)
    }

    async fn items(&self, query: &str, cx: &ProviderContext) -> Result<Vec<ContextItem>> {
        let Some(file) = cx.ide.current_file().await? else { return Ok(Vec::new()) };
        let dirs = cx.ide.workspace_dirs().await?;
        let uri::Description { found, last_two_parts, basename } = uri::describe(&file.path, &dirs)?;
        let (name, prefix) = if query == NOT_MENTIONED {
            // Nobody asked for the file, so one that is hidden stays hidden.
            if !Visibility::new(&*cx.ide, &dirs).shows(&file.path).await {
                return Ok(Vec::new());
            }
            (t("openFile") + &basename, t("fileOpenDoNotReference"))
        } else {
            (basename, t("thisIsCurrentlyOpenFile"))
        };
        let content = format!("{prefix}\n\n```{}\n{}\n```", found.relative_path_or_basename, file.contents);
        Ok(vec![with_file(ContextItem::new(name, last_two_parts, content), &file.path)])
    }
}
