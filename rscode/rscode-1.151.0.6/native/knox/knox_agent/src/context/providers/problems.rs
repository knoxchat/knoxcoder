// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `@problems`: what the language servers report, with the lines around it (`ProblemsContextProvider.ts`).

use super::{ContextProvider, ProviderContext, describe};
use crate::context::visible::Visibility;
use anyhow::Result;
use async_trait::async_trait;
use knox_types::{ContextItem, ContextProviderDescription, ContextProviderType};
use knox_util::i18n::{t, t_with};
use knox_util::uri;
use std::collections::HashMap;

const LINES_AROUND: usize = 2;

pub struct Problems;

#[async_trait]
impl ContextProvider for Problems {
    fn description(&self) -> ContextProviderDescription {
        describe("problems", "Problems", t("problemsInOpenedFiles"), ContextProviderType::Normal)
    }

    async fn items(&self, _query: &str, cx: &ProviderContext) -> Result<Vec<ContextItem>> {
        let dirs = cx.ide.workspace_dirs().await?;
        let mut visibility = Visibility::new(&*cx.ide, &dirs);
        let mut texts: HashMap<String, Option<String>> = HashMap::new();
        let mut items = Vec::new();
        for problem in cx.ide.problems(None).await? {
            let file = &problem.filepath;
            if !texts.contains_key(file) {
                let text = if visibility.shows(file).await { Some(cx.ide.read_file(file).await?) } else { None };
                texts.insert(file.clone(), text);
            }
            let Some(Some(text)) = texts.get(file) else { continue };
            let first = (problem.range.start.line as usize).saturating_sub(LINES_AROUND);
            let end = problem.range.end.line as usize + LINES_AROUND;
            let lines = text.split('\n').take(end).skip(first).collect::<Vec<_>>().join("\n");
            let description = uri::describe(file, &dirs)?;
            items.push(ContextItem::new(
                t_with("warningIn", &[("file", &description.basename)]),
                t("problemInOpenedFile"),
                format!("```{}\n{lines}\n```\n{}\n\n", description.found.relative_path_or_basename, problem.message),
            ));
        }
        if items.is_empty() {
            items.push(ContextItem::new(t("noProblemsFound"), t("problemInOpenedFile"), t("noProblemsFoundInFiles")));
        }
        Ok(items)
    }
}
