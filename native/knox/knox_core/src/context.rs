// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What `@` offers and what it adds to a message (`core/core/context.ts`).

use crate::Core;
use anyhow::{Result, ensure};
use knox_agent::ast::{Symbol, symbols_of_files};
use knox_agent::context::{ContextProvider, ProviderContext, providers::of_config, requests};
use knox_config::config::KnoxConfig;
use knox_types::protocol::core::{GetAutoContext, GetContextItems, GetSymbolsForFiles, LoadSubmenuItems, SearchFiles};
use std::sync::Arc;

pub(crate) fn serve(core: &Arc<Core>) {
    core.on(|core, request: LoadSubmenuItems| async move {
        let Some(config) = core.current_config().await else { return Ok(Vec::new()) };
        requests::submenu_items(&core.providers(&config), &request.title, &core.provider_context()).await
    });
    core.on(|core, request: SearchFiles| async move { requests::search_files(&core.context, &*core.ide, &request.query, request.limit).await });
    core.on(|core, request: GetContextItems| async move {
        let Some(config) = core.current_config().await else { return Ok(Vec::new()) };
        let llm = Some(core.model_of(&config, Some(&request.selected_model_title)).await?);
        let cx = ProviderContext { llm, full_input: request.full_input, selected_code: request.selected_code, ..core.provider_context() };
        Ok(requests::context_items(&core.providers(&config), &request.name, &request.query, &cx).await)
    });
    core.on(|core, request: GetSymbolsForFiles| async move {
        let symbols = symbols_of_files(&*core.ide, &core.context.grammars, &request.uris).await?;
        let to_json = |symbols: Vec<Symbol>| symbols.iter().map(serde_json::to_value).collect::<Result<Vec<_>, _>>();
        symbols.into_iter().map(|(uri, symbols)| Ok((uri, to_json(symbols)?))).collect()
    });
    core.on(|core, request: GetAutoContext| async move {
        Ok(requests::auto_context(&*core.ide, &request.message, &request.existing_context_paths.into_iter().collect()).await)
    });
}

impl Core {
    fn providers(&self, config: &KnoxConfig) -> Vec<Arc<dyn ContextProvider>> {
        // Loading the config has told about bad entries.
        let mut providers = of_config(&config.context, &mut Vec::new());
        providers.extend(self.context.added.all());
        providers
    }

    /// `registerCustomContextProvider`: from now on `@` offers this one too. An error when its title is taken.
    pub async fn add_context_provider(&self, provider: Arc<dyn ContextProvider>) -> Result<()> {
        let title = provider.description().title;
        ensure!(self.context.added.add(provider), "The name \"{title}\" of the context provider is taken");
        self.config.reload().await;
        Ok(())
    }

    /// Takes back what [`Core::add_context_provider`] has added.
    pub async fn drop_added_context_providers(&self) {
        if self.context.added.clear() {
            self.config.reload().await;
        }
    }

    fn provider_context(&self) -> ProviderContext {
        ProviderContext { cancel: self.closed.child_token(), ..ProviderContext::new(Arc::clone(&self.ide), Arc::clone(&self.context)) }
    }
}
