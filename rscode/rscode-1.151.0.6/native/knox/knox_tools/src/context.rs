// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a tool works with.

use crate::call::breaker::Breakers;
use crate::child::ChildAgents;
use crate::edit::SeenFiles;
use crate::events::ToolEvent;
use crate::plan::PlanStore;
use crate::staged::{StagedEdits, staging_ide};
use crate::subagent::Subagents;
use crate::tool::Args;
use crate::tools::fetch_url::PageClient;
use anyhow::Result;
use async_trait::async_trait;
use knox_config::fetch::Fetch;
use knox_config::hooks::Hooks;
use knox_config::policy::{NarrowingInput, PolicyDecision};
use knox_config::skills::Skills;
use knox_shell::jobs::ShellJobs;
use knox_types::{AgentPolicy, CancellationToken, ContextItem, Ide, Llm, PartialOutput, ResolveModel, Soul, Tool};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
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
    /// The editor below `staged`, for work whose files the user does not review, such as those of a throwaway worktree.
    pub(crate) unstaged: Option<Arc<dyn Ide>>,
    /// Decides about the calls of children as the loop decides about those of the parent. Without it no child runs.
    pub parent_rights: Option<Arc<dyn ParentRights>>,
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
            unstaged: None,
            parent_rights: None,
            known_outside: Arc::default(),
            held_locks: Arc::default(),
        }
    }

    /// Writes go to `staged` instead of the disk (K-026).
    pub fn with_staged(self, staged: Arc<StagedEdits>) -> Self {
        let unstaged = Some(Arc::clone(&self.ide));
        Self { ide: staging_ide(self.ide, Arc::clone(&staged)), staged: Some(staged), unstaged, ..self }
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
    /// The background commands of the window; `None`: those of the process, which all windows would see and stop.
    pub shell_jobs: Option<ShellJobs>,
    /// The jobs and the permits of child agents.
    pub subagents: Subagents,
    /// The skills that the model can load.
    pub skills: LoadedSkills,
    /// `None`: as if the user had turned the Memory Brain off.
    pub memory: Option<Arc<dyn MemoryActions>>,
    /// The task plans of the sessions, also for the prompt, the loop and the UI.
    pub plans: PlanStore,
    /// Tools that failed too often.
    pub breakers: Breakers,
    /// What the model last read of a file, to tell it when the file has changed.
    pub seen_files: SeenFiles,
}

impl Services {
    pub fn shell_jobs(&self) -> &ShellJobs {
        self.shell_jobs.as_ref().unwrap_or_else(|| ShellJobs::global())
    }
}

/// The skills of the workspace (`SkillManager` of the tools). The host loads them again when their files or settings change.
#[derive(Default)]
pub struct LoadedSkills(Mutex<Option<Arc<Skills>>>);

impl LoadedSkills {
    pub fn set(&self, skills: Skills) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(skills));
    }

    /// `None`: they were never loaded.
    pub fn get(&self) -> Option<Arc<Skills>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

/// The Memory Brain, for `builtin_memory` (`BrainManager.dispatch`).
#[async_trait]
pub trait MemoryActions: Send + Sync {
    /// The switch in the settings; it counts for the model too (FIX-05).
    fn is_enabled(&self) -> bool;

    /// Does one of the actions in the schema of the tool. `args` say `from_model: true`: the model may only credit a memory that it was
    /// shown (FIX-39). `cx` has the model, for what the brain does with one.
    async fn dispatch(&self, action: &str, args: Args, cx: &ToolContext) -> Result<String>;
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

/// What the user allows the parent of a child agent (`approveTool` of the chat): its permission mode, the settings of the tools, the
/// policy, and Plan mode. A child never has more rights than its parent.
#[async_trait]
pub trait ParentRights: Send + Sync {
    /// Whether the parent could have this tool: not one that is switched off or left out.
    fn offers(&self, tool: &Tool) -> bool;

    /// Decides about a call of a child, and asks the user when the call of a parent would. `cx` is that of the child; the folders for the
    /// policy are in its options, because a child may work in a worktree. `false` is a denial; an error is one that has a reason.
    async fn allows(&self, tool: &Tool, args: &Value, cx: &ToolContext) -> Result<bool>;
}

/// The Department's tools: the definitions are here, and `knox_org` checks each call against the charter and the ticket workflow.
#[async_trait]
pub trait SeatTools: Send + Sync {
    async fn run(&self, tool_name: &str, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>>;
}
