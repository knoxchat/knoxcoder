// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Runs the agents that a tool starts (the end of `core/tools/subagent/runSubagent.ts`).

use super::agent_loop::{AgentLoop, CheckedByHost, LoopHost, LoopOptions, LoopTools};
use super::oracle::last_oracle;
use super::plan::Plan;
use super::scope::TurnScope;
use anyhow::Result;
use async_trait::async_trait;
use knox_brain::config::MemoryConfig;
use knox_llm::Jev;
use knox_tools::child::{ChildAgents, ChildOutcome, ChildTask, StoppedReason};
use knox_tools::context::ToolContext;
use knox_types::protocol::events::{self, LoopToolCall};
use knox_types::{ContextItem, Tool, ToolCallError};
use serde_json::Value;
use std::sync::Arc;

/// What a child gets from the turn that started it. `cx.soul` names the session and the turn.
#[async_trait]
pub trait ParentTurn: Send + Sync {
    /// A clone of the scope of that turn; the default when it has ended.
    async fn scope(&self, cx: &ToolContext) -> TurnScope;

    /// The skills that fit the task, as the prompt names them.
    async fn skills(&self, _prompt: &str, _cx: &ToolContext) -> Option<String> {
        None
    }

    /// See [`ChildAgents::memories`].
    async fn memories(&self, _prompt: &str, _cx: &ToolContext) -> Option<String> {
        None
    }

    /// The plan of the session. It is no work order for the child, but a compaction keeps it.
    fn plan(&self, _cx: &ToolContext) -> Option<Arc<dyn Plan>> {
        None
    }
}

/// The [`ChildAgents`] of the app.
pub struct Children {
    pub parent: Arc<dyn ParentTurn>,
    pub jev: Option<Arc<Jev>>,
    pub memory: Arc<MemoryConfig>,
}

#[async_trait]
impl ChildAgents for Children {
    async fn project_context(&self, prompt: &str, cx: &ToolContext) -> String {
        let skills = self.parent.skills(prompt, cx).await.filter(|skills| !skills.is_empty());
        let project = self.parent.scope(cx).await.for_child();
        skills.map(|skills| format!("{project}\n\n{skills}")).unwrap_or(project)
    }

    async fn memories(&self, prompt: &str, cx: &ToolContext) -> Option<String> {
        self.parent.memories(prompt, cx).await
    }

    async fn run(&self, mut task: ChildTask, cx: &ToolContext) -> Result<ChildOutcome> {
        let mut messages = std::mem::take(&mut task.messages);
        let tools = LoopTools::from(std::mem::take(&mut task.tools));
        let options = LoopOptions {
            max_steps: task.max_steps,
            doom_loop_threshold: task.doom_loop_threshold,
            holds_on_open_plan: false,
            plan: self.parent.plan(cx),
            jev: self.jev.clone(),
            memory: Arc::clone(&self.memory),
            ..Default::default()
        };
        // The task's `run_tool` asks for the parent's rights.
        let result = AgentLoop {
            llm: Arc::clone(&cx.llm),
            messages: &mut messages,
            tools: &tools,
            host: &Child(&task),
            approval: &CheckedByHost,
            options,
            cancel: cx.cancel.clone(),
        }
        .run()
        .await;
        let stopped = match result.stopped {
            events::StoppedReason::Completed => StoppedReason::Completed,
            events::StoppedReason::MaxSteps => StoppedReason::MaxSteps,
            events::StoppedReason::Aborted => StoppedReason::Aborted,
            events::StoppedReason::Error => StoppedReason::Error,
            events::StoppedReason::DoomLoop => StoppedReason::DoomLoop,
        };
        Ok(ChildOutcome { stopped, steps: result.steps, summary: result.summary, build_errors: last_oracle(&messages).map(|oracle| oracle.errors) })
    }
}

struct Child<'a>(&'a ChildTask);

#[async_trait]
impl LoopHost for Child<'_> {
    async fn run(&self, tool: &Tool, call: &LoopToolCall) -> Result<Vec<ContextItem>, ToolCallError> {
        (self.0.run_tool)(tool.clone(), Value::Object(call.args.clone())).await
    }

    fn missing_tool(&self, name: &str) -> String {
        (self.0.missing_tool)(name)
    }
}

#[cfg(test)]
mod tests;
