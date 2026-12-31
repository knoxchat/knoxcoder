// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `@clipboard`: a text that was copied in the editor (`ClipboardContextProvider.ts`).

use super::{ContextProvider, ProviderContext, describe};
use anyhow::Result;
use async_trait::async_trait;
use knox_types::{ContextItem, ContextProviderDescription, ContextProviderType, ContextSubmenuItem};
use knox_util::i18n::t;
use knox_util::js;
use std::sync::PoisonError;

const IN_MENU: usize = 10;
const TITLE_CHARS: usize = 20;

pub struct Clipboard;

#[async_trait]
impl ContextProvider for Clipboard {
    fn description(&self) -> ContextProviderDescription {
        describe("clipboard", "Clipboard", t("recentlyCopied"), ContextProviderType::Submenu)
    }

    async fn items(&self, query: &str, cx: &ProviderContext) -> Result<Vec<ContextItem>> {
        let mut clipboard = cx.services.clipboard.lock().unwrap_or_else(PoisonError::into_inner);
        let text = clipboard.select(js::trim(query));
        Ok(text.map(|text| ContextItem::new("Clipboard Item", js::truncate(text, TITLE_CHARS), text)).into_iter().collect())
    }

    async fn submenu(&self, cx: &ProviderContext) -> Result<Vec<ContextSubmenuItem>> {
        let clipboard = cx.services.clipboard.lock().unwrap_or_else(PoisonError::into_inner);
        let entries = clipboard.recent(IN_MENU).enumerate().map(|(index, copied)| ContextSubmenuItem {
            id: copied.id.clone(),
            title: js::truncate(&copied.content, TITLE_CHARS).into(),
            description: format!("#{}", index + 1),
            ..ContextSubmenuItem::default()
        });
        Ok(entries.collect())
    }
}
