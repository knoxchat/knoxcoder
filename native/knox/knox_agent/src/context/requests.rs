// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the UI asks for the messages `context/…` (`core/core/context.ts`). The handler has the providers of the loaded config
//! ([`super::providers::of_config`]) and those that extensions have added ([`super::providers::Added`]). `context/getSymbolsForFiles` is
//! [`crate::ast::symbols_of_files`].

use super::{ContextProvider, ContextServices, ProviderContext, auto_context, providers};
use anyhow::Result;
use knox_types::{ContextItem, ContextItemId, ContextSubmenuItem, Ide, ToastType};
use knox_util::crypto;
use knox_util::i18n::t_with;
use knox_util::log::Logger;
use std::collections::HashSet;
use std::sync::Arc;

const LOG: Logger = Logger("Context");

fn find<'a>(providers: &'a [Arc<dyn ContextProvider>], title: &str) -> Option<&'a Arc<dyn ContextProvider>> {
    providers.iter().find(|provider| provider.description().title == title)
}

/// `context/getContextItems`: the items of the provider with this title, all with one new id. A failure is shown to the user.
pub async fn context_items(providers: &[Arc<dyn ContextProvider>], title: &str, query: &str, cx: &ProviderContext) -> Vec<ContextItem> {
    // The shortcuts work without an entry in the config.
    let current_file = providers::current_file();
    let Some(provider) = find(providers, title).or_else(|| (current_file.description().title == title).then_some(&current_file)) else { return Vec::new() };
    let items = tokio::select! {
        biased;
        () = cx.cancel.cancelled() => return Vec::new(),
        items = provider.items(query, cx) => items,
    };
    match items {
        Ok(items) => {
            let id = ContextItemId { provider_title: title.into(), item_id: crypto::uuid() };
            items.into_iter().map(|item| ContextItem { id: Some(id.clone()), ..item }).collect()
        }
        Err(error) => {
            let message = t_with("errorGettingContextItem", &[("name", &title), ("error", &format!("Error: {error:#}"))]);
            LOG.warn(&message);
            if let Err(error) = cx.ide.show_toast(ToastType::Error, &message, &[]).await {
                LOG.warn(error);
            }
            Vec::new()
        }
    }
}

/// `context/loadSubmenuItems`.
pub async fn submenu_items(providers: &[Arc<dyn ContextProvider>], title: &str, cx: &ProviderContext) -> Result<Vec<ContextSubmenuItem>> {
    match find(providers, title) {
        Some(provider) => provider.submenu(cx).await,
        None => Ok(Vec::new()),
    }
}

/// `context/searchFiles`, for each keystroke after `@`.
pub async fn search_files(services: &ContextServices, ide: &dyn Ide, query: &str, limit: Option<usize>) -> Result<Vec<ContextSubmenuItem>> {
    services.mentions.search(ide, query, limit.unwrap_or(super::mentions::MAX_HITS)).await
}

/// `context/getAutoContext`. A message goes out without it when it fails.
pub async fn auto_context(ide: &dyn Ide, message: &str, existing: &HashSet<String>) -> Vec<ContextItem> {
    auto_context::gather(message, ide, existing).await.unwrap_or_else(|error| {
        LOG.error(format_args!("No automatic context: {error:#}"));
        Vec::new()
    })
}
