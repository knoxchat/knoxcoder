// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! An agent that a tool starts (`builtin_task`, some composite tools). The loop that runs it is in `knox_agent`, which depends on this
//! crate, so it comes in through a trait.

use crate::context::ToolContext;
use async_trait::async_trait;
use futures::future::BoxFuture;
use knox_types::{ChatMessage, ContextItem, Tool, ToolCallError};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;

/// Why an agent loop ended (`AgentLoopStoppedReason`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StoppedReason {
    Completed,
    MaxSteps,
    Aborted,
    Error,
    DoomLoop,
}

impl StoppedReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::MaxSteps => "max_steps",
            Self::Aborted => "aborted",
            Self::Error => "error",
            Self::DoomLoop => "doom_loop",
        }
    }
}

/// Runs one call of the child, with the name of the tool and its arguments.
pub type RunTool = Arc<dyn Fn(Tool, Value) -> BoxFuture<'static, Result<Vec<ContextItem>, ToolCallError>> + Send + Sync>;

/// What the loop works on.
#[derive(Clone)]
pub struct ChildTask {
    /// The system prompt, the memory and the task.
    pub messages: Vec<ChatMessage>,
    pub tools: Vec<Tool>,
    /// `None`: no limit.
    pub max_steps: Option<u32>,
    /// Equal calls or failures in a row that end the loop; `None`: no limit.
    pub doom_loop_threshold: Option<u32>,
    /// What the model reads after a call of a tool that the child does not have.
    pub missing_tool: Arc<dyn Fn(&str) -> String + Send + Sync>,
    pub run_tool: RunTool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChildOutcome {
    pub stopped: StoppedReason,
    pub steps: u32,
    pub summary: String,
    /// Errors of the last build or test in the transcript; `None`: there was none.
    pub build_errors: Option<u32>,
}

#[async_trait]
pub trait ChildAgents: Send + Sync {
    /// What a child is told of the project beside its task: the card of the codebase, the rules for Rust, the serial console and
    /// matching skills, each after an empty line. The plan of the parent is not in it. Empty: nothing.
    async fn project_context(&self, prompt: &str, cx: &ToolContext) -> String;

    /// Memories of the parent's session for this task, without a trace in the parent's record of what it was told. It is the whole
    /// message, quoted, with the heading `## Parent memory` in it (MEM-63: never system text). `None`: there are none, or the brain is off.
    async fn memories(&self, prompt: &str, cx: &ToolContext) -> Option<String>;

    /// Runs the loop with the model and the cancellation of `cx`.
    async fn run(&self, task: ChildTask, cx: &ToolContext) -> anyhow::Result<ChildOutcome>;
}
