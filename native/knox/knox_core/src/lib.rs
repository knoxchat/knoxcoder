// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The core of Knox (`core/core`, and what `host/extension` had of a chat turn): it answers the requests of the UI with the config, the
//! models, the tools and the agent. It knows no editor. A window (`knox_host`) or a runner on the command line gives it [`Parts`], and what
//! only some programs have is behind the traits in [`features`].
//!
//! - [`turns`] runs a turn of the chat. [`request`] makes the request for the model, and [`lifecycle`] is what happens before and after.
//! - [`tools`] runs one call of a tool, and [`agent`] has the jobs, the worktree, the review and the hooks around the tools.
//! - [`llm`] makes the models and answers without the agent.
//! - [`config`] completes a loaded config, and answers what the UI asks about it. [`files`] hears of changes on disk.
//! - [`answer_for_missing_parts`] answers for the parts that are not there.
//!
//! One [`Core`] is for one window. Nothing here is shared between windows but what is on disk, so that closing one stops only its own work.
#![forbid(unsafe_code)]

/// A constant pattern in JavaScript's syntax and meaning ([`knox_util::js::regex`]), compiled once.
macro_rules! re {
    ($pattern:expr) => {{
        static PATTERN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| knox_util::js::regex($pattern));
        &*PATTERN
    }};
}

pub mod agent;
pub mod config;
mod context;
pub mod features;
pub mod files;
mod history;
pub mod lifecycle;
pub mod llm;
mod off;
pub mod request;
mod stats;
pub mod tools;
pub mod turns;

#[cfg(test)]
mod testing;
#[cfg(test)]
mod tests;

pub use off::answer_for_missing_parts;

use anyhow::{Context as _, Result};
use async_trait::async_trait;
use config::Completion;
use features::{BackgroundAgents, Features, Host, Memory, Recipes};
use knox_agent::ast::Grammars;
use knox_agent::compaction::HistoryCompactor;
use knox_agent::context::ContextServices;
use knox_agent::repo_map::{RepoMapOptions, generate_repo_map};
use knox_agent::turn::child::Children;
use knox_agent::turn::memory_blocks::MemoryBlocks;
use knox_brain::soul::turn::Turns as Intents;
use knox_config::config::ConfigHandler;
use knox_config::skills::Sources;
use knox_llm::http::{Http, page_client};
use knox_llm::{Jev, Models};
use knox_shell::job_board::{JobBoard, JobSource};
use knox_shell::jobs::{ShellJobs, Subscription};
use knox_tools::context::{RepoMap, Services};
use knox_tools::plan::PlanStore;
use knox_tools::review::Reviews;
use knox_tools::tools::fetch_url::CheckedWeb;
use knox_tools::worktree::Worktree;
use knox_types::protocol::Request;
use knox_types::{CancellationToken, Ide, Llm};
use knox_util::log::Logger;
use knox_util::messenger::Messenger;
use knox_util::paths;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use tokio::runtime::Handle;
use tokio::task::AbortHandle;

const LOG: Logger = Logger("Core");

/// What a core is made of.
pub struct Parts {
    pub ide: Arc<dyn Ide>,
    /// Takes the handlers of the core, and the events for the UI.
    pub messenger: Arc<Messenger>,
    pub models: Models,
    pub jev: Jev,
    pub grammars: Arc<Grammars>,
    pub host: Arc<dyn Host>,
    /// Runs the work that nobody waits for.
    pub runtime: Handle,
    pub features: Features,
}

pub struct Core {
    pub ide: Arc<dyn Ide>,
    pub messenger: Arc<Messenger>,
    pub config: Arc<ConfigHandler>,
    pub jev: Jev,
    /// What the user asked for in the turns that run. The checkpoints of the window note it, and tell here which of them belong to a turn.
    pub intents: Arc<Intents>,
    pub tools: Arc<Services>,
    pub context: Arc<ContextServices>,
    pub jobs: JobBoard,
    shell_jobs: ShellJobs,
    models: llm::ModelCache,
    host: Arc<dyn Host>,
    memory: Arc<dyn Memory>,
    recipes: Arc<dyn Recipes>,
    background: Option<Arc<dyn BackgroundAgents>>,
    runtime: Handle,
    turns: Arc<turns::Running>,
    calls: tools::Calls,
    memory_blocks: Mutex<MemoryBlocks>,
    reviews: Reviews,
    /// The agent works here instead of in the workspace.
    worktree: Mutex<Option<Worktree>>,
    /// One change of the worktree at a time.
    worktree_action: tokio::sync::Mutex<()>,
    /// Where the loaded skills come from.
    skills_from: tokio::sync::Mutex<Option<Sources>>,
    submenu_refresh: Mutex<Option<AbortHandle>>,
    subscriptions: Mutex<Vec<Subscription>>,
    closed: CancellationToken,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The outline of the repository for `builtin_view_repo_map` and what builds on it.
struct Outline(Arc<Grammars>);

#[async_trait]
impl RepoMap for Outline {
    async fn generate(&self, llm: &dyn Llm, ide: &dyn Ide, path: Option<&str>, query: Option<&str>) -> Result<String> {
        let options =
            RepoMapOptions { include_signatures: true, relative_paths: true, path: path.map(Into::into), query: query.map(Into::into), ..Default::default() };
        generate_repo_map(llm, ide, &self.0, &options).await
    }
}

impl Core {
    /// Answers its requests from now on. There is no config before [`ConfigHandler::reload_profiles`], which is for the caller to call.
    pub fn new(parts: Parts) -> Arc<Self> {
        let Parts { ide, messenger, mut models, jev, grammars, host, runtime, features } = parts;
        let Features { memory, recipes, background, mut jobs, memory_actions, events, project_memory, web_search, page_client: pages, ripgrep } = features;
        let pages = pages.or_else(|| Some(Arc::new(page_client)));
        models.compactor = Some(Arc::new(HistoryCompactor));
        let shell_jobs = ShellJobs::new();
        let turns = Arc::new(turns::Running::new(Arc::clone(&memory)));

        let children = Children { parent: Arc::clone(&turns) as _, jev: Some(Arc::new(jev.clone())), memory: memory.config() };
        let tools = Arc::new(Services {
            ripgrep,
            http: Some(Arc::new(Http::default())),
            page_client: pages.clone(),
            web_search: web_search.clone(),
            repo_map: Some(Arc::new(Outline(Arc::clone(&grammars)))),
            events,
            children: Some(Arc::new(children)),
            memory: memory_actions,
            plans: PlanStore::in_folder(paths::sessions()),
            shell_jobs: Some(shell_jobs.clone()),
            ..Services::default()
        });
        let web = Arc::new(CheckedWeb::new(pages));
        let context =
            Arc::new(ContextServices { web_search, memory: project_memory, shell_jobs: Some(shell_jobs.clone()), ..ContextServices::new(grammars, web) });

        let completion = Completion { ide: Arc::clone(&ide), models: models.clone(), jev: jev.clone(), jobs: shell_jobs.clone() };
        let own: [Box<dyn JobSource>; 2] = [Box::new(shell_jobs.clone()), Box::new(tools.subagents.jobs.clone())];
        jobs.splice(0..0, own);
        let core = Arc::new(Self {
            config: Arc::new(ConfigHandler::new(Arc::clone(&ide), Arc::new(completion))),
            intents: Arc::default(),
            jobs: JobBoard::new(jobs),
            models: llm::ModelCache::new(models),
            calls: tools::Calls::default(),
            memory_blocks: Mutex::default(),
            reviews: Reviews::default(),
            worktree: Mutex::default(),
            worktree_action: tokio::sync::Mutex::default(),
            skills_from: tokio::sync::Mutex::default(),
            submenu_refresh: Mutex::default(),
            subscriptions: Mutex::default(),
            closed: CancellationToken::new(),
            ide,
            messenger,
            jev,
            tools,
            context,
            shell_jobs,
            host,
            memory,
            recipes,
            background,
            runtime,
            turns,
        });
        core.serve();
        core.start();
        core
    }

    fn serve(self: &Arc<Self>) {
        agent::serve(self);
        config::serve(self);
        context::serve(self);
        files::serve(self);
        history::serve(self);
        lifecycle::serve(self);
        llm::serve(self);
        request::serve(self);
        stats::serve(self);
        tools::serve(self);
        turns::serve(self);
    }

    fn start(self: &Arc<Self>) {
        self.memory.start();
        agent::watch_jobs(self);
        config::watch(self);
        let ide = Arc::clone(&self.ide);
        self.spawn(async move {
            paths::migrate_v1_dev_data();
            match ide.workspace_dirs().await {
                Ok(dirs) => {
                    let dirs: Vec<_> = dirs.iter().map(|dir| knox_util::uri::to_path(dir)).collect();
                    paths::migrate("v2-project-knox-to-global", || Ok(paths::migrate_project_knoxignore(&dirs)?));
                }
                Err(error) => LOG.warn(format_args!("Failed to seed ~/.knoxcoder/.knoxignore: {error:#}")),
            }
        });
    }

    /// Answers `R` for as long as the core lives.
    pub(crate) fn on<R: Request, F>(self: &Arc<Self>, handler: impl Fn(Arc<Self>, R) -> F + Send + Sync + Copy + 'static)
    where
        F: Future<Output = Result<R::Response>> + Send + 'static,
    {
        let core = Arc::downgrade(self);
        self.messenger.on(move |request: R| {
            let core: Weak<Self> = core.clone();
            async move { handler(core.upgrade().context("Knox was closed")?, request).await }
        });
    }

    /// Work that nobody waits for. It ends when the core does.
    fn spawn(&self, work: impl Future<Output = ()> + Send + 'static) {
        drop(self.runtime.spawn(self.closed.clone().run_until_cancelled_owned(work)));
    }

    /// The URIs of the workspace folders; none when the editor cannot say.
    async fn workspace_dirs(&self) -> Vec<String> {
        self.ide.workspace_dirs().await.unwrap_or_else(|error| {
            LOG.warn(format_args!("no workspace folders: {error:#}"));
            Vec::new()
        })
    }

    /// The path of the first workspace folder; empty without one.
    async fn workspace_dir(&self) -> String {
        self.workspace_dirs().await.first().map(|dir| knox_util::uri::to_path(dir).display().to_string()).unwrap_or_default()
    }

    /// The window closes: stops the turns with their questions, the tools and every process that they started. What is on disk stays: sessions,
    /// plans, staged edits and the worktree of the agent.
    pub fn close(&self) {
        self.closed.cancel();
        self.turns.stop_all();
        self.calls.cancel(None, None);
        self.jobs.shut_down();
        lock(&self.subscriptions).clear();
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        self.close();
    }
}
