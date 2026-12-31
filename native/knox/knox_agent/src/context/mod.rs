// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a message brings along (`core/context`).
//!
//! - A context provider (`@file`, `@diff`, …) is one [`ContextProvider`] in one file of [`providers`], which also has the defaults and
//!   [`providers::add_to_config`], the part of loading a config.
//! - [`requests`] answers what the UI asks: items, submenus and files by name.
//! - [`auto_context`] picks files for a message by itself; [`codebase_card`] and [`serial`] describe the project and its consoles.
//!
//! All of it is data for the model. What ignore files and the policy hide stays hidden unless the user names the file ([`visible`]).

pub mod auto_context;
mod cargo_card;
pub mod codebase_card;
mod databases;
mod imports;
pub mod mentions;
pub(crate) mod params;
pub mod providers;
pub mod requests;
pub mod serial;
#[cfg(test)]
pub(crate) mod testing;
mod visible;
pub mod web;

use crate::ast::Grammars;
use anyhow::Result;
use async_trait::async_trait;
use knox_brain::project_memory::{Category, Item};
use knox_config::clipboard::Clipboard;
use knox_shell::jobs::ShellJobs;
use knox_tools::context::WebSearch;
use knox_types::{CancellationToken, ContextItem, ContextProviderDescription, ContextSubmenuItem, Ide, Llm, RangeInFile};
use std::sync::{Arc, Mutex};

/// One `@name` of the chat (`IContextProvider`).
#[async_trait]
pub trait ContextProvider: Send + Sync {
    /// In the language of the user, so it is asked for again after a change.
    fn description(&self) -> ContextProviderDescription;

    /// `getContextItems`. `query` is what the user typed or the id of the item in the submenu.
    async fn items(&self, query: &str, cx: &ProviderContext) -> Result<Vec<ContextItem>>;

    /// `loadSubmenuItems`.
    async fn submenu(&self, _cx: &ProviderContext) -> Result<Vec<ContextSubmenuItem>> {
        Ok(Vec::new())
    }
}

/// What a provider may use for one request.
#[derive(Clone)]
pub struct ProviderContext {
    pub ide: Arc<dyn Ide>,
    /// The selected model. A submenu has none.
    pub llm: Option<Arc<dyn Llm>>,
    /// The whole message.
    pub full_input: String,
    /// The code that the message is about.
    pub selected_code: Vec<RangeInFile>,
    /// Ends the request; dropping its future does the same.
    pub cancel: CancellationToken,
    pub services: Arc<ContextServices>,
}

impl ProviderContext {
    pub fn new(ide: Arc<dyn Ide>, services: Arc<ContextServices>) -> Self {
        Self { ide, llm: None, full_input: String::new(), selected_code: Vec::new(), cancel: CancellationToken::new(), services }
    }
}

/// What the providers of one window share. Without a service, its provider says so.
pub struct ContextServices {
    pub grammars: Arc<Grammars>,
    pub web: Arc<dyn web::Web>,
    pub web_search: Option<Arc<dyn WebSearch>>,
    pub memory: Option<Arc<dyn ProjectMemory>>,
    /// What the user copied; the editor adds to it.
    pub clipboard: Arc<Mutex<Clipboard>>,
    /// The background commands of the window; `None`: those of the process.
    pub shell_jobs: Option<ShellJobs>,
    /// The files that `@` offers.
    pub mentions: mentions::Mentions,
    pub added: providers::Added,
}

impl ContextServices {
    pub fn new(grammars: Arc<Grammars>, web: Arc<dyn web::Web>) -> Self {
        Self {
            grammars,
            web,
            web_search: None,
            memory: None,
            clipboard: Arc::default(),
            shell_jobs: None,
            mentions: mentions::Mentions::default(),
            added: providers::Added::default(),
        }
    }
}

/// The memories of the project (`MemoryManager`).
#[async_trait]
pub trait ProjectMemory: Send + Sync {
    /// The latest ones (`listAll`); see [`knox_brain::project_memory::list`].
    async fn recent(&self, limit: usize) -> Result<Vec<Item>>;
    /// Those that fit the query, the best first.
    async fn recall(&self, query: &str, category: Option<Category>, limit: usize) -> Result<Vec<Item>>;
}
