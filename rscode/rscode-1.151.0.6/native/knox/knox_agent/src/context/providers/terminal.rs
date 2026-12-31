// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `@terminal`: what the terminal shows (`TerminalContextProvider.ts`).

use super::{ContextProvider, ProviderContext, describe};
use anyhow::Result;
use async_trait::async_trait;
use knox_types::{ContextItem, ContextProviderDescription, ContextProviderType};
use knox_util::i18n::t;

pub struct Terminal;

#[async_trait]
impl ContextProvider for Terminal {
    fn description(&self) -> ContextProviderDescription {
        describe("terminal", "Terminal", t("lastTerminalCommand"), ContextProviderType::Normal)
    }

    async fn items(&self, _query: &str, cx: &ProviderContext) -> Result<Vec<ContextItem>> {
        let content = format!("Current terminal content:\n\n{}", cx.ide.terminal_contents().await?);
        Ok(vec![ContextItem::new("Terminal", t("terminalContent"), content)])
    }
}
