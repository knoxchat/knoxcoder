// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a tool works with.

use crate::call::breaker::Breakers;
use crate::child::ChildAgents;
use crate::edit::SeenFiles;
use crate::events::ToolEvent;
use crate::staged::{StagedEdits, staging_ide};
use crate::tool::Args;
use crate::tools::fetch_url::PageClient;
use anyhow::Result;
use async_trait::async_trait;
use knox_config::fetch::Fetch;
use knox_config::hooks::Hooks;
use knox_config::policy::{NarrowingInput, PolicyDecision};
use knox_types::{AgentPolicy, CancellationToken, ContextItem, Ide, Llm, PartialOutput, ResolveModel, Soul};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// Everything a tool may use. Cheap to clone: a wrapper (worktree, staged review, subagent) clones it and replaces what
/// differs, mostly `ide`.
#[derive(Clone)]
pub struct ToolContext {
    pub ide: Arc<dyn Ide>,
    pub llm: Arc<dyn Llm>,
    /// Stops the call. The pipeline gives each try its own, which also ends when the try does.
    pub cancel: CancellationToken,
    /// The session and the turn.
    pub soul: Soul,
    pub tool_call_id: Option<String>,
    /// Output so far of a call that is still running.
    pub on_partial_output: Option<PartialOutput>,
    /// A configured model by title.
    pub resolve_model: Option<ResolveModel>,
    pub options: Arc<CallOptions>,
    pub turn: Arc<Turn>,
    /// ORG-022: the seat of a Department session. The `builtin_org_*` tools refuse without it.
    pub seat: Option<Arc<dyn SeatTools>>,
    pub services: Arc<Services>,
    /// Edits are staged for review: `ide` keeps them in memory.
    pub staged: Option<Arc<StagedEdits>>,
    /// Paths outside the workspace that the policy saw in the arguments and did not deny, so the user knows of them.
    pub(crate) known_outside: Arc<[String]>,
    /// The files that the call around this one has locked.
    pub(crate) held_locks: Arc<[String]>,
}

impl ToolContext {
    pub fn new(ide: Arc<dyn Ide>, llm: Arc<dyn Llm>, services: Arc<Services>) -> Self {
        Self {
            ide,
            llm,
            services,
            cancel: CancellationToken::new(),
            soul: Soul::default(),
            tool_call_id: None,
            on_partial_output: None,
            resolve_model: None,
            options: Arc::default(),
            turn: Arc::default(),
            seat: None,
            staged: None,
            known_outside: Arc::default(),
            held_locks: Arc::default(),
        }
    }

    /// Writes go to `staged` instead of the disk (K-026).
    pub fn with_staged(self, staged: Arc<StagedEdits>) -> Self {
        Self { ide: staging_ide(self.ide, Arc::clone(&staged)), staged: Some(staged), ..self }
    }

    /// Shows output of a call that still runs.
    pub fn partial(&self, items: Vec<ContextItem>) {
        if let Some(show) = &self.on_partial_output {
            show(items);
        }
    }
}

/// A layer above the policy that can only deny more (ORG-020: a seat's charter and ticket scope).
pub type NarrowingFn = dyn Fn(&NarrowingInput) -> Result<Option<PolicyDecision>> + Send + Sync;

/// How calls are checked and limited. A call inside a call (a subagent's, a composite tool's) uses the same.
#[derive(Clone)]
pub struct CallOptions {
    /// The rules of the user and the project. Without them the guard against dangerous commands still counts.
    pub policy: Option<AgentPolicy>,
    pub narrowing: Option<Arc<NarrowingFn>>,
    /// `None`: those of the editor.
    pub workspace_dirs: Option<Vec<String>>,
    pub hooks: Option<Arc<Hooks>>,
    /// The setting for `maxFiles` of `builtin_view_subdirectory`.
    pub default_max_files: Option<u32>,
    /// For tools without a limit of their own.
    pub timeout: Duration,
    /// The limits count, those of the tools too. The build after an edit waits for its command instead.
    pub has_time_limit: bool,
    /// How often a call that failed for a passing reason is tried again.
    pub retries: u32,
    /// The wait before the first retry; it doubles up to ten seconds.
    pub retry_delay: Duration,
    pub circuit_breaker: bool,
}

impl Default for CallOptions {
    fn default() -> Self {
        Self {
            policy: None,
            narrowing: None,
            workspace_dirs: None,
            hooks: None,
            default_max_files: None,
            timeout: Duration::from_secs(30),
            has_time_limit: true,
            retries: 3,
            retry_delay: Duration::from_millis(500),
            circuit_breaker: true,
        }
    }
}

/// What the turn is about, as far as tools care (`turnScope`).
#[derive(Clone, Debug, Default)]
pub struct Turn {
    /// The rules for Rust projects are on (RL-19).
    pub rust_policy: bool,
    /// What the user asked for.
    pub user_task: String,
}

/// What the tools of one window share: programs, other crates' services, and state between calls. A service that is missing makes
/// its tool say so.
#[derive(Default)]
pub struct Services {
    /// The `rg` that comes with the app; empty: the one on the `PATH`.
    pub ripgrep: PathBuf,
    /// HTTP with the user's proxy and certificates.
    pub http: Option<Arc<dyn Fetch>>,
    /// Clients for web pages; `None`: with the proxy and the certificates of the system.
    pub page_client: Option<Arc<PageClient>>,
    pub web_search: Option<Arc<dyn WebSearch>>,
    pub repo_map: Option<Arc<dyn RepoMap>>,
    pub events: Option<Arc<dyn ToolEvents>>,
    pub children: Option<Arc<dyn ChildAgents>>,
    /// Tools that failed too often.
    pub breakers: Breakers,
    /// What the model last read of a file, to tell it when the file has changed.
    pub seen_files: SeenFiles,
}

/// The search endpoint of Knox (`fetchSearchResults`).
#[async_trait]
pub trait WebSearch: Send + Sync {
    async fn search(&self, query: &str, count: usize) -> Result<Vec<ContextItem>>;
}

/// The outline of the repository; `knox_agent` has the grammars for it.
#[async_trait]
pub trait RepoMap: Send + Sync {
    /// `path`: only this folder. `query`: matching files first.
    async fn generate(&self, llm: &dyn Llm, ide: &dyn Ide, path: Option<&str>, query: Option<&str>) -> Result<String>;
}

/// Hears what tools did, for the Memory Brain (`recordSoulEvent`). Awaited, so that the end of a turn sees all of its
/// events; a failure is the listener's to log.
#[async_trait]
pub trait ToolEvents: Send + Sync {
    async fn record(&self, event: ToolEvent);
}

/// The Department's tools: the definitions are here, and `knox_org` checks each call against the charter and the ticket workflow.
#[async_trait]
pub trait SeatTools: Send + Sync {
    async fn run(&self, tool_name: &str, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>>;
}
