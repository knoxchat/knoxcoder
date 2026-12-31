// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The built-in context providers, and which of them a config has (`context/providers/{index,defaultProviders}.ts`).

mod clipboard;
mod commit;
mod current_file;
mod database;
mod debugger;
mod diff;
mod discord;
mod file;
mod google;
mod greptile;
mod http;
mod issue;
mod memory;
mod open_files;
mod os;
mod postgres;
mod problems;
mod recipe;
mod repo_map;
mod search;
mod serial;
mod terminal;
mod tree;
mod url;
mod web;

use super::params::Params;
use super::{ContextProvider, ProviderContext};
use knox_config::config::KnoxConfig;
use knox_config::config::file::ContextEntry;
use knox_types::{ConfigValidationError, ContextItem, ContextItemUri, ContextItemUriType, ContextProviderDescription, ContextProviderType};
use knox_util::i18n::t;
use knox_util::uri;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// What the user has to do for a provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tier {
    /// Every config has it.
    Default,
    /// `context:` in config.yaml adds it.
    OptIn,
    /// It asks another service, so it also needs its settings.
    Integration,
}

struct Builtin {
    title: &'static str,
    tier: Tier,
    make: fn(&Params) -> Arc<dyn ContextProvider>,
}

const fn builtin(title: &'static str, tier: Tier, make: fn(&Params) -> Arc<dyn ContextProvider>) -> Builtin {
    Builtin { title, tier, make }
}

const BUILTINS: [Builtin; 25] = [
    builtin("file", Tier::Default, |_| Arc::new(file::File)),
    builtin("diff", Tier::Default, |params| Arc::new(diff::Diff::new(params))),
    builtin("problems", Tier::Default, |_| Arc::new(problems::Problems)),
    builtin("repo-map", Tier::Default, |params| Arc::new(repo_map::RepoMap::new(params))),
    builtin("terminal", Tier::Default, |_| Arc::new(terminal::Terminal)),
    builtin("memory", Tier::Default, |_| Arc::new(memory::Memory)),
    builtin("recipe", Tier::Default, |_| Arc::new(recipe::Recipe)),
    builtin("currentFile", Tier::OptIn, |_| Arc::new(current_file::CurrentFile)),
    builtin("open", Tier::OptIn, |params| Arc::new(open_files::OpenFiles::new(params))),
    builtin("clipboard", Tier::OptIn, |_| Arc::new(clipboard::Clipboard)),
    builtin("commit", Tier::OptIn, |params| Arc::new(commit::Commit::new(params))),
    builtin("tree", Tier::OptIn, |_| Arc::new(tree::Tree)),
    builtin("search", Tier::OptIn, |_| Arc::new(search::Search)),
    builtin("os", Tier::OptIn, |_| Arc::new(os::Os)),
    builtin("url", Tier::OptIn, |_| Arc::new(url::Url)),
    builtin("serial", Tier::OptIn, |_| Arc::new(serial::Serial)),
    builtin("google", Tier::Integration, |params| Arc::new(google::Google::new(params))),
    builtin("discord", Tier::Integration, |params| Arc::new(discord::Discord::new(params))),
    builtin("greptile", Tier::Integration, |params| Arc::new(greptile::Greptile::new(params))),
    builtin("postgres", Tier::Integration, |params| Arc::new(postgres::Postgres::new(params))),
    builtin("database", Tier::Integration, |params| Arc::new(database::Database::new(params))),
    builtin("issue", Tier::Integration, |params| Arc::new(issue::Issue::new(params))),
    builtin("http", Tier::Integration, |params| Arc::new(http::Http::new(params))),
    builtin("web", Tier::Integration, |params| Arc::new(web::Web::new(params))),
    builtin("debugger", Tier::Integration, |params| Arc::new(debugger::Debugger::new(params))),
];

/// What an integration needs and does not have (`integrationProviderReady`).
fn missing(title: &str, params: &Params) -> Option<&'static str> {
    let has = |key| params.text(key).is_some();
    let (is_ready, reason) = match title {
        "google" => (has("serperApiKey"), "requires serperApiKey"),
        "discord" => (has("discordKey"), "requires discordKey"),
        "postgres" => (has("host") && has("database"), "requires host and database"),
        "database" => (params.list("connections").next().is_some(), "requires connections[]"),
        "http" => (has("url"), "requires url"),
        "issue" => (has("githubToken"), "requires githubToken"),
        _ => return None,
    };
    (!is_ready).then_some(reason)
}

/// The providers of a config: those of `context:`, and the defaults that it does not have. The defaults come first. What is wrong with an
/// entry goes to `errors`, without its settings.
pub fn of_config(entries: &[ContextEntry], errors: &mut Vec<ConfigValidationError>) -> Vec<Arc<dyn ContextProvider>> {
    let mut own: Vec<(String, Arc<dyn ContextProvider>)> = Vec::new();
    for ContextEntry { provider: name, params } in entries {
        let params = Params::from(params.as_ref());
        let problem = match BUILTINS.iter().find(|builtin| builtin.title == name) {
            None => format!("Unknown context provider {name}"),
            Some(builtin) => match missing(name, &params) {
                Some(reason) => format!("Integration context provider \"{name}\" skipped: {reason}"),
                None => {
                    let provider = (builtin.make)(&params);
                    // The last entry with a title counts, in the place of the first.
                    let title = provider.description().title;
                    match own.iter_mut().find(|(other, _)| *other == title) {
                        Some((_, place)) => *place = provider,
                        None => own.push((title, provider)),
                    }
                    continue;
                }
            },
        };
        errors.push(ConfigValidationError { fatal: false, message: problem });
    }
    let mut providers = Vec::new();
    for builtin in BUILTINS.iter().filter(|builtin| builtin.tier == Tier::Default) {
        let own = own.iter().position(|(title, _)| title == builtin.title).map(|at| own.remove(at).1);
        providers.push(own.unwrap_or_else(|| (builtin.make)(&Params::default())));
    }
    providers.extend(own.into_iter().map(|(_, provider)| provider));
    providers
}

/// The providers that other extensions add while the window is open (`additionalContextProviders`). They come after those of the config.
#[derive(Clone, Default)]
pub struct Added(Arc<Mutex<Vec<Arc<dyn ContextProvider>>>>);

impl Added {
    fn list(&self) -> MutexGuard<'_, Vec<Arc<dyn ContextProvider>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether it was added. The title of a built-in provider or of another added one is not free.
    pub fn add(&self, provider: Arc<dyn ContextProvider>) -> bool {
        let title = provider.description().title;
        let mut list = self.list();
        let is_free = !title.is_empty() && BUILTINS.iter().all(|builtin| builtin.title != title) && list.iter().all(|other| other.description().title != title);
        if is_free {
            list.push(provider);
        }
        is_free
    }

    /// Whether there were any.
    pub fn clear(&self) -> bool {
        !std::mem::take(&mut *self.list()).is_empty()
    }

    pub fn all(&self) -> Vec<Arc<dyn ContextProvider>> {
        self.list().clone()
    }
}

/// What the UI shows of the providers.
pub fn descriptions(providers: &[Arc<dyn ContextProvider>]) -> Vec<ContextProviderDescription> {
    let with_category = |provider: &Arc<dyn ContextProvider>| {
        let description = provider.description();
        let is_integration = BUILTINS.iter().any(|builtin| builtin.title == description.title && builtin.tier == Tier::Integration);
        let category = description.category.unwrap_or_else(|| if is_integration { "integration" } else { "core" }.into());
        ContextProviderDescription { category: Some(category), ..description }
    };
    providers.iter().map(with_category).collect()
}

/// The part of [`knox_config::config::Complete`] for context providers. [`of_config`] makes them again when they are asked something.
pub fn add_to_config(config: &mut KnoxConfig, errors: &mut Vec<ConfigValidationError>) {
    config.settings.context_providers = descriptions(&of_config(&config.context, errors));
}

/// `@currentFile` works for its shortcut even when the config does not have it.
pub(super) fn current_file() -> Arc<dyn ContextProvider> {
    Arc::new(current_file::CurrentFile)
}

fn describe(title: &str, display_title: &str, description: impl Into<String>, kind: ContextProviderType) -> ContextProviderDescription {
    ContextProviderDescription {
        title: title.into(),
        display_title: display_title.into(),
        description: description.into(),
        render_inline_as: None,
        kind,
        category: None,
    }
}

/// [`describe`], for one whose name does not stay in the message.
fn describe_hidden(title: &str, display_title: &str, description: impl Into<String>, kind: ContextProviderType) -> ContextProviderDescription {
    ContextProviderDescription { render_inline_as: Some(String::new()), ..describe(title, display_title, description, kind) }
}

fn with_file(item: ContextItem, file: &str) -> ContextItem {
    ContextItem { uri: Some(ContextItemUri { kind: ContextItemUriType::File, value: file.into() }), ..item }
}

/// The folder where git runs: that of the first workspace folder.
async fn first_folder(cx: &ProviderContext) -> anyhow::Result<std::path::PathBuf> {
    let dirs = cx.ide.workspace_dirs().await?;
    dirs.first().map(|dir| uri::to_path(dir)).ok_or_else(|| anyhow::anyhow!(t("unableToDetermineWorkspaceDir")))
}

#[cfg(test)]
mod tests;
