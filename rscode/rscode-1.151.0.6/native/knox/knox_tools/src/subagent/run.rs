// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! One child agent from its task to its result (`runSubagent.ts`).

use super::agents::CustomAgent;
use super::profile::Profile;
use super::touched::{FileStat, Touched};
use crate::child::{ChildOutcome, ChildTask, StoppedReason};
use crate::context::{ParentRights, ToolContext};
use crate::run::{Verification, run_tool};
use anyhow::Context as _;
use knox_config::agent_profile::doom_loop_threshold;
use knox_types::protocol::jobs::JobStatus;
use knox_types::{AgentProfile, ChatMessage, ContextItem, Tool, ToolCallError, ToolCallErrorCode};
use knox_util::js;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Agent {
    BuiltIn(Profile),
    Custom(CustomAgent),
}

impl Agent {
    pub fn name(&self) -> &str {
        match self {
            Self::BuiltIn(profile) => profile.name(),
            Self::Custom(agent) => &agent.name,
        }
    }

    /// Whose tools and limits it has.
    pub fn base(&self) -> Profile {
        match self {
            Self::BuiltIn(profile) => *profile,
            Self::Custom(agent) => agent.base(),
        }
    }

    fn allows(&self, tool: &Tool) -> bool {
        let is_listed = match self {
            Self::Custom(CustomAgent { tools: Some(tools), .. }) => tools.iter().any(|name| name == tool.name()),
            _ => true,
        };
        is_listed && self.base().allows(tool)
    }

    fn system_prompt(&self) -> String {
        match self {
            Self::BuiltIn(profile) => profile.system_prompt(),
            Self::Custom(CustomAgent { name, prompt, .. }) => format!(
                "You are a child agent ({name}). Complete only the assigned task. Return a concise summary. Do not spawn further subagents.\n\n{prompt}"
            ),
        }
    }
}

/// Hears of a child: the id of its job, and what it does.
pub type OnProgress = Arc<dyn Fn(&str, &str) + Send + Sync>;

pub struct ChildRequest {
    pub agent: Agent,
    pub prompt: String,
    /// For the row of the job.
    pub title: String,
    /// What the call asks for; the profile has its limits.
    pub max_steps: Option<Value>,
    /// The workspace is a kernel or alike, which takes more steps (HL-37).
    pub systems: bool,
    /// The tools to choose from.
    pub catalog: Vec<Tool>,
    pub on_progress: OnProgress,
}

/// What the last build or test of a child said.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Oracle {
    Pass,
    Fail,
    /// There was none.
    Unverified,
    /// The child did not get that far.
    Skipped,
}

impl Oracle {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Fail => "fail",
            Self::Unverified => "unverified",
            Self::Skipped => "skipped",
        }
    }
}

/// What the parent gets of a child: its transcript stays behind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChildResult {
    /// The profile, or the name of the custom agent.
    pub profile: String,
    pub steps: u32,
    pub oracle: Oracle,
    pub files: Vec<(String, FileStat)>,
    pub summary: String,
    pub stopped: StoppedReason,
}

impl ChildResult {
    /// A child that did not run.
    pub fn skipped(profile: impl Into<String>, summary: impl Into<String>, stopped: StoppedReason) -> Self {
        Self { profile: profile.into(), steps: 0, oracle: Oracle::Skipped, files: Vec::new(), summary: summary.into(), stopped }
    }

    /// The format that models know (`formatSubagentResult`).
    pub fn to_text(&self) -> String {
        let mut lines =
            vec![format!("profile: {}", self.profile), format!("steps: {}", self.steps), format!("oracle: {}", self.oracle.as_str()), "files:".to_string()];
        lines.extend(self.files.iter().map(|(file, stat)| match stat {
            FileStat::Touched => format!("  - {file}"),
            FileStat::Edited { added, removed } => format!("  - {file} (+{added}/−{removed})"),
        }));
        if self.files.is_empty() {
            lines.push("  - (none)".into());
        }
        let summary = js::trim(&self.summary);
        lines.push(format!("summary: {}", if summary.is_empty() { "(no summary)" } else { summary }));
        lines.join("\n")
    }
}

/// What the calls of a child share.
struct Calls {
    cx: ToolContext,
    rights: Arc<dyn ParentRights>,
    allowed: HashSet<String>,
    profile: String,
    job: String,
    on_progress: OnProgress,
    touched: Mutex<Touched>,
    count: AtomicU32,
    verification: Verification,
}

fn missing_tool(name: &str, profile: &str) -> String {
    format!("Tool \"{name}\" is not available to this {profile} subagent.")
}

impl Calls {
    async fn run(&self, tool: &Tool, args: &Value) -> Result<Vec<ContextItem>, ToolCallError> {
        let name = tool.name();
        // The loop only knows these; a tool that it finds elsewhere is refused all the same.
        if !self.allowed.contains(name) {
            return Err(ToolCallError::new(ToolCallErrorCode::ToolNotFound, name, missing_tool(name, &self.profile)));
        }
        if !self.rights.allows(tool, args, &self.cx).await.map_err(|error| ToolCallError::from_error(&error, name))? {
            let message = "Blocked: this tool was not approved. The call was not executed. Continue with a different approach or wait for the user.";
            return Err(ToolCallError::new(ToolCallErrorCode::PermissionDenied, name, message));
        }
        self.touched.lock().unwrap_or_else(PoisonError::into_inner).record(name, args);
        let line = format!("step {}: {name}", self.count.fetch_add(1, Ordering::Relaxed) + 1);
        self.cx.services.subagents.jobs.progress(&self.job, &line);
        (self.on_progress)(&self.job, &line);
        run_tool(tool, args, &self.verification, &self.cx).await
    }
}

/// Runs a child to its end. It ends with the call of its parent, or alone when the user stops its job; a failure is in the result. The
/// permit of the [pool](super::pool) is the caller's to hold.
pub async fn run_child(request: ChildRequest, cx: &ToolContext) -> ChildResult {
    let ChildRequest { agent, prompt, title, max_steps, systems, catalog, on_progress } = request;
    let (profile, base) = (agent.name().to_string(), agent.base());
    let prompt = js::trim(&prompt);
    if prompt.is_empty() {
        return ChildResult::skipped(profile, "Subagent prompt was empty.", StoppedReason::Error);
    }
    let Some(rights) = cx.parent_rights.clone() else {
        return ChildResult::skipped(profile, "Subagents are not available here.", StoppedReason::Error);
    };
    let tools: Vec<Tool> = catalog.into_iter().filter(|tool| agent.allows(tool) && rights.offers(tool)).collect();

    let cancel = cx.cancel.child_token();
    let job = cx.services.subagents.jobs.start(&profile, &title, cancel.clone());
    on_progress(job.id(), "started");
    let model = cx.llm.description();
    let model_title = if model.title.is_empty() { &model.model } else { &model.title };
    let calls = Arc::new(Calls {
        // The card of the parent shows the steps, not what each program prints.
        cx: ToolContext { cancel: cancel.clone(), on_partial_output: None, ..cx.clone() },
        rights,
        allowed: tools.iter().map(|tool| tool.name().to_string()).collect(),
        profile: profile.clone(),
        job: job.id().to_string(),
        on_progress: Arc::clone(&on_progress),
        touched: Mutex::default(),
        count: AtomicU32::new(0),
        verification: Verification { model_title: model_title.clone(), ..Verification::default() },
    });

    let outcome = async {
        let children = cx.services.children.as_ref().context("Subagents are not available here.")?;
        let memories = children.memories(prompt, &calls.cx).await;
        let project = children.project_context(prompt, &calls.cx).await;
        // The plan is what the parent works on: context for the child, not its work order.
        let plan = cx.services.plans.prompt(cx.soul.session_id.as_deref());
        let gap = if plan.is_empty() { "" } else { "\n\n" };
        let mut messages = vec![ChatMessage::system(format!("{}{gap}{plan}{project}", agent.system_prompt()))];
        messages.extend(memories.map(ChatMessage::user));
        messages.push(ChatMessage::user(prompt));
        let task = ChildTask {
            messages,
            tools,
            max_steps: Some(base.max_steps(max_steps.as_ref(), systems)),
            doom_loop_threshold: doom_loop_threshold(None, if systems { AgentProfile::Systems } else { AgentProfile::Default }),
            missing_tool: Arc::new({
                let profile = profile.clone();
                move |name| missing_tool(name, &profile)
            }),
            run_tool: Arc::new({
                let calls = Arc::clone(&calls);
                move |tool, args| {
                    let calls = Arc::clone(&calls);
                    Box::pin(async move { calls.run(&tool, &args).await })
                }
            }),
        };
        children.run(task, &calls.cx).await
    }
    .await;

    let files = calls.touched.lock().unwrap_or_else(PoisonError::into_inner).list(base.is_readonly());
    let was_stopped = cancel.is_cancelled();
    let result = match outcome {
        Ok(ChildOutcome { stopped, steps, summary, build_errors }) => {
            let oracle = match build_errors {
                None => Oracle::Unverified,
                Some(0) => Oracle::Pass,
                Some(_) => Oracle::Fail,
            };
            ChildResult { profile, steps, oracle, files, summary, stopped: if was_stopped { StoppedReason::Aborted } else { stopped } }
        }
        Err(error) => {
            let stopped = if was_stopped { StoppedReason::Aborted } else { StoppedReason::Error };
            ChildResult { files, ..ChildResult::skipped(profile, error.to_string(), stopped) }
        }
    };
    on_progress(job.id(), &format!("finished ({})", result.stopped.as_str()));
    let status = if result.stopped == StoppedReason::Aborted { JobStatus::Killed } else { JobStatus::Exited };
    job.finish(status, result.oracle.as_str(), &result.summary);
    result
}

#[cfg(test)]
mod tests;
