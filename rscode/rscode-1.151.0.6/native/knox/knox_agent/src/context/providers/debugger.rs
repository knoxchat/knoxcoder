// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `@debugger`: the variables and the call stack of a paused thread (`DebugLocalsProvider.ts`).

use super::{ContextProvider, Params, ProviderContext, describe_hidden};
use anyhow::{Context as _, Result};
use async_trait::async_trait;
use knox_types::{ContextItem, ContextProviderDescription, ContextProviderType, ContextSubmenuItem};
use knox_util::i18n::t;
use knox_util::js;

pub struct Debugger {
    stack_depth: usize,
}

impl Debugger {
    pub fn new(params: &Params) -> Self {
        Self { stack_depth: params.number("stackDepth").filter(|depth| *depth > 0).unwrap_or(3) }
    }
}

fn format(thread: &str, variables: &str, stack: &[String]) -> String {
    let stack: String = stack.iter().enumerate().map(|(index, source)| format!("\n\ncall stack {index}\n```\n{source}\n```")).collect();
    format!("This is the paused thread: {thread}\nCurrent local variables content: \n{variables}.\nCurrent top-level call stack: {stack}")
}

#[async_trait]
impl ContextProvider for Debugger {
    fn description(&self) -> ContextProviderDescription {
        describe_hidden("debugger", "Debugger", t("localVariables"), ContextProviderType::Submenu)
    }

    async fn items(&self, query: &str, cx: &ProviderContext) -> Result<Vec<ContextItem>> {
        let id: usize = js::trim(query).parse().context("Not the id of a thread")?;
        let variables = cx.ide.debug_locals(id).await?;
        let threads = cx.ide.available_threads().await?;
        let thread = threads.iter().find(|thread| usize::try_from(thread.id) == Ok(id)).map_or("", |thread| &thread.name);
        let stack = cx.ide.call_stack_sources(id, self.stack_depth).await?;
        Ok(vec![ContextItem::new("Debugger", t("localVariablesDesc"), format(thread, &variables, &stack))])
    }

    /// The editor lists paused threads only.
    async fn submenu(&self, cx: &ProviderContext) -> Result<Vec<ContextSubmenuItem>> {
        let threads = cx.ide.available_threads().await?.into_iter();
        Ok(threads
            .map(|thread| ContextSubmenuItem { id: thread.id.to_string(), title: thread.name, description: thread.id.to_string(), ..Default::default() })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thread_without_a_stack() {
        assert_eq!(format("main", "x = 1", &[]), "This is the paused thread: main\nCurrent local variables content: \nx = 1.\nCurrent top-level call stack: ");
    }
}
