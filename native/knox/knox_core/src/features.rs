// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the core asks of the parts that have a switch of their own, and of the program around it. Without an implementation each of them
//! behaves as if it were switched off.

use async_trait::async_trait;
use knox_agent::context::ProjectMemory;
use knox_brain::config::MemoryConfig;
use knox_brain::soul::outcome::Outcome;
use knox_shell::job_board::JobSource;
use knox_tools::context::{MemoryActions, ToolContext, ToolEvents, WebSearch};
use knox_tools::tools::fetch_url::PageClient;
use knox_types::protocol::events::CompactionApplied;
use knox_types::protocol::turn::{FinishTurn, RecipeCaptureOutcome, RecipeDecision, StartTurn};
use knox_types::{Llm, ModelDescription};
use std::path::PathBuf;
use std::sync::Arc;

/// The time that a prompt waits for its memories (`memory_build_timeout_ms`).
const MEMORY_BUILD_TIMEOUT_MS: u64 = 5_000;

/// The program around the core: a window of the editor, or a runner on the command line.
pub trait Host: Send + Sync {
    /// The user trusts the workspace, so the hooks that its repository brings may run.
    fn is_trusted(&self) -> bool;

    /// The title of the model that takes over when the one of the chat keeps failing (`knoxchat.fallbackModel`).
    fn fallback_model(&self) -> Option<String> {
        None
    }
}

/// The Memory Brain around a turn. What tools, providers and the UI ask of it is in [`Features`] and its own requests. `workspace_dir` is the
/// URI of the first folder of the workspace, here and in [`Recipes`].
#[async_trait]
pub trait Memory: Send + Sync {
    /// Once, when the core starts (`startBrainAutoConsolidation`).
    fn start(&self) {}

    /// After each load of the config: the model of the chat, for what the brain does with one (`BrainManager.setLlm`).
    fn use_model(&self, _llm: Arc<dyn Llm>) {}

    /// After each load of the config: the models that memory may be planned for.
    fn use_models(&self, _models: &[ModelDescription]) {}

    /// The settings that the agent loop reads when it shortens a chat.
    fn config(&self) -> Arc<MemoryConfig> {
        Arc::default()
    }

    /// The session that a call without one belongs to (`getActiveSessionId`).
    fn active_session(&self) -> Option<String> {
        None
    }

    /// Whether `builtin_memory` is worth a place in every request: the brain is on and holds something (`memoryToolActive`).
    async fn offers_tool(&self) -> bool {
        false
    }

    /// The user sent a message. The turn waits for this, so it has to give up in time. Returns how long the prompt may wait for its
    /// memories, in milliseconds (the first half of `startNativeTurn`).
    async fn turn_started(&self, _turn: &StartTurn, _workspace_dir: &str) -> u64 {
        MEMORY_BUILD_TIMEOUT_MS
    }

    /// What the builds and tests of the turn say about it (FIX-40). It is asked once, right after the turn, before the next one can begin.
    fn outcome(&self, _session_id: &str) -> Outcome {
        Outcome::default()
    }

    /// The turn is over and its recipe is captured: records the answer and learns from it. Nobody waits for this (`runMemoryPostTurn`).
    async fn turn_ended(&self, _ended: &EndedTurn) {}

    /// Memories for the task of a subagent; see [`ChildAgents::memories`](knox_tools::child::ChildAgents::memories).
    async fn for_child(&self, _prompt: &str, _cx: &ToolContext) -> Option<String> {
        None
    }

    /// A chat got shorter, and what it lost should stay in memory (`pinCompactionSoul`).
    async fn compacted(&self, _compaction: &CompactionApplied) {}

    /// The user deleted a session (`BrainManager.deleteSession`).
    async fn forget_session(&self, _session_id: &str) {}

    /// The window closes: saves what is open, and ends what waits for a model or for its time. [`Self::turn_ended`] can still come.
    fn quit(&self) {}
}

/// A turn that is over.
#[derive(Clone, Debug, Default)]
pub struct EndedTurn {
    pub turn: FinishTurn,
    /// What its tools did.
    pub tools: String,
    pub workspace_dir: String,
    pub outcome: Outcome,
    /// The user stopped it.
    pub is_cancelled: bool,
}

/// What recipes add to the start of a turn.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RecipeStart {
    pub decision: Option<RecipeDecision>,
    /// A worked example for the prompt.
    pub hint: Option<String>,
}

/// Recipes around a turn (`recipeCapture.ts`).
#[async_trait]
pub trait Recipes: Send + Sync {
    /// Before the first request of a turn: replays, offers or suggests a recipe (MC-24). The turn waits for this.
    async fn turn_started(&self, _turn: &StartTurn, _workspace_dir: &str) -> RecipeStart {
        RecipeStart::default()
    }

    /// After the turn: makes a recipe of verified work (MC-14). `None`: recipes are off.
    async fn turn_ended(&self, _turn: &FinishTurn, _workspace_dir: &str) -> Option<RecipeCaptureOutcome> {
        None
    }
}

struct Off;

impl Memory for Off {}
impl Recipes for Off {}

/// The parts that a core can do without.
pub struct Features {
    pub memory: Arc<dyn Memory>,
    pub recipes: Arc<dyn Recipes>,
    /// Jobs beside those of the core: the seats of the Department.
    pub jobs: Vec<Box<dyn JobSource>>,
    /// The Memory Brain for `builtin_memory`.
    pub memory_actions: Option<Arc<dyn MemoryActions>>,
    /// Hears what tools, background commands, reviews and the worktree of the agent did (`recordSoulEvent`).
    pub events: Option<Arc<dyn ToolEvents>>,
    /// The memories of the project for `@memory`.
    pub project_memory: Option<Arc<dyn ProjectMemory>>,
    pub web_search: Option<Arc<dyn WebSearch>>,
    pub page_client: Option<Arc<PageClient>>,
    /// The `rg` that comes with the app; empty: the one on the `PATH`.
    pub ripgrep: PathBuf,
}

impl Default for Features {
    fn default() -> Self {
        Self {
            memory: Arc::new(Off),
            recipes: Arc::new(Off),
            jobs: Vec::new(),
            memory_actions: None,
            events: None,
            project_memory: None,
            web_search: None,
            page_client: None,
            ripgrep: PathBuf::new(),
        }
    }
}
