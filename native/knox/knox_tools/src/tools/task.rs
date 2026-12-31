// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_task`: subagents (`implementations/task.ts`).

use crate::child::StoppedReason;
use crate::context::ToolContext;
use crate::registry::{Offer, basic_tools};
use crate::subagent::agents::{self, CustomAgent};
use crate::subagent::isolation::{Merge, MergeStatus, run_in_worktree};
use crate::subagent::pool::{self, RANK_INTERACTIVE, WorkKind, WorkRequest};
use crate::subagent::profile::Profile;
use crate::subagent::run::{Agent, ChildRequest, ChildResult, OnProgress, run_child};
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Effect, Spec, flag, number, required, text};
use anyhow::Result;
use async_trait::async_trait;
use indexmap::IndexMap;
use knox_config::agent_profile::WorkspaceKind;
use knox_config::tool_names;
use knox_types::{ContextItem, Llm, Tool};
use knox_util::js;
use knox_util::log::Logger;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

const LOG: Logger = Logger("Task");
const MAX_EXPLORES: usize = 3;

pub struct Task;

#[async_trait]
impl BuiltinTool for Task {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::TASK,
            titles: ["task", "wouldLikeToRunTask", "isRunningTask", "hasRunTask"],
            readonly: false,
            group: BUILT_IN_GROUP,
            description: r#"Run a bounded unit of work in an isolated child agent (fresh context) and get back its summary and files touched. Not for a single file read (use builtin_read_file / builtin_glob).
Profiles: explore (default, read-only Q&A/search), review (read-only, diff focus), general (full tools except task/ask_user), rust-review, rust-borrowck (read-only specialists), rust-architect (design first, no code until builtin_plan).
agent="name" uses a custom type from workspace .knoxcoder/agents/<name>.md or ~/.knoxcoder/agents/<name>.md.
children=[{prompt, profile?, agent?, path?, isolate?}] (cap 8) runs several in parallel; with more than one child, writers run in isolated git worktrees and their patches are merged back in turn (overlaps show as a merge CONFLICT, patch kept on disk).
explores=[{prompt, path}] (cap 3) searches disjoint trees concurrently."#.into(),
            parameters: json!({
                "type": "object",
                "required": [],
                "properties": {
                    "prompt": {"type": "string", "description": "Complete instructions for the child agent."},
                    "profile": {
                        "type": "string",
                        "enum": ["explore", "general", "review", "rust-review", "rust-borrowck", "rust-architect"],
                        "description": "explore (default), review, general, or rust-review / rust-borrowck / rust-architect.",
                    },
                    "max_steps": {
                        "type": "number",
                        "description": "Max child tool rounds (explore/review default 12, general 20, cap 40; systems: explore 40, general 80, cap 200).",
                    },
                    "agent": {
                        "type": "string",
                        "description": "Name of a user-defined agent in .knoxcoder/agents/<name>.md or ~/.knoxcoder/agents/<name>.md.",
                    },
                    "isolate": {"type": "boolean", "description": "Run in an isolated git worktree and merge the patch back."},
                    "concurrency": {"type": "number", "description": "Max children in flight (default 3, cap 8)."},
                    "children": {
                        "type": "array",
                        "description": "Parallel children (cap 8). Each: { prompt, profile?, agent?, path?, isolate? }.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "prompt": {"type": "string"},
                                "profile": {"type": "string"},
                                "agent": {"type": "string"},
                                "path": {"type": "string"},
                                "isolate": {"type": "boolean"},
                            },
                        },
                    },
                    "explores": {
                        "type": "array",
                        "description": "Optional parallel explore children (cap 3). Each item is { prompt, path? } for a disjoint subtree.",
                        "items": {"type": "object", "properties": {"prompt": {"type": "string"}, "path": {"type": "string"}}},
                    },
                },
            }),
        }
    }

    fn timeout(&self, _args: &Args) -> Option<Duration> {
        // Several explorers can run for minutes (HL-36).
        Some(Duration::from_secs(600))
    }

    /// 2.x tried a call that ran out of time again, while its first children still worked.
    fn effect(&self) -> Effect {
        Effect::Acts
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let (children, explores) = (children(&args), explores(&args));
        if children.is_empty() && explores.is_empty() {
            required(&args, "prompt")?;
        }
        let systems = WorkspaceKind::of_workspace(&*cx.ide).await.is_some_and(WorkspaceKind::is_systems);
        let call = Call {
            cx,
            systems,
            catalog: Offer::new(systems, false, &*cx.ide).await.select(basic_tools()),
            max_steps: ["max_steps", "maxSteps"].iter().find_map(|key| args.get(*key).filter(|steps| !steps.is_null())).cloned(),
            on_progress: on_progress(cx),
        };
        let limit = pool::concurrency(number(&args, "concurrency"));

        if !children.is_empty() {
            let units: Vec<Unit> = {
                let several = children.len() > 1;
                children.into_iter().map(|child| Unit::of_child(child, several)).collect()
            };
            let done = pool::run_bounded(units, limit, async |unit: Unit| {
                if cx.cancel.is_cancelled() {
                    let name = unit.agent.or(unit.profile).unwrap_or_else(|| "explore".into());
                    return Done::of(ChildResult::skipped(name, "Cancelled before start.", StoppedReason::Aborted));
                }
                call.run(unit).await
            });
            let done = done.await;
            let conflicts = done.iter().filter(|done| done.merge.as_ref().is_some_and(|merge| merge.status == MergeStatus::Conflict)).count();
            let description = match conflicts {
                0 => format!("{} children", done.len()),
                1 => format!("{} children · 1 merge conflict", done.len()),
                _ => format!("{} children · {conflicts} merge conflicts", done.len()),
            };
            return Ok(item(description, listed("Child", &done)));
        }
        if explores.len() > 1 {
            let done = pool::run_bounded(explores.into_iter().map(Unit::of_explore), limit, |unit| call.run(unit)).await;
            return Ok(item(format!("explore×{} parallel", done.len()), listed("Explore", &done)));
        }

        let mut unit = match explores.into_iter().next() {
            Some(explore) => Unit::of_explore(explore),
            None => {
                let prompt = required(&args, "prompt")?.to_string();
                let profile = args.get("profile").and_then(Value::as_str).map(str::to_string);
                let readonly_memory = profile.as_deref() != Some("general");
                Unit { title: prompt.clone(), prompt, profile, agent: None, isolate: false, readonly_memory }
            }
        };
        unit.agent = text(&args, "agent").map(str::to_string);
        unit.isolate = flag(&args, "isolate") == Some(true);
        let done = call.run(unit).await;
        let ChildResult { profile, stopped, steps, .. } = &done.result;
        let plural = if *steps == 1 { "" } else { "s" };
        Ok(item(format!("{profile} · {} · {steps} step{plural}", stopped.as_str()), done.to_text()))
    }
}

fn item(description: String, content: String) -> Vec<ContextItem> {
    vec![ContextItem::new("subagent", description, content)]
}

fn listed(heading: &str, done: &[Done]) -> String {
    done.iter().enumerate().map(|(index, done)| format!("### {heading} {}\n{}", index + 1, done.to_text())).collect::<Vec<_>>().join("\n\n")
}

/// An entry of `children` or `explores`.
#[derive(Default)]
struct Child {
    prompt: String,
    path: Option<String>,
    profile: Option<String>,
    agent: Option<String>,
    isolate: Option<bool>,
}

impl Child {
    /// `None`: it has no prompt.
    fn read(raw: &Value) -> Option<Self> {
        let raw = raw.as_object()?;
        let own = |key| text(raw, key).map(str::to_string);
        Some(Self { prompt: own("prompt")?, path: own("path"), profile: own("profile"), agent: own("agent"), isolate: flag(raw, "isolate") })
    }

    fn scoped_prompt(&self) -> String {
        match &self.path {
            Some(path) => format!("{}\n\nScope your work to path: {path}", self.prompt),
            None => self.prompt.clone(),
        }
    }
}

fn children(args: &Args) -> Vec<Child> {
    args.get("children").and_then(Value::as_array).into_iter().flatten().filter_map(Child::read).take(pool::MAX_FANOUT).collect()
}

fn explores(args: &Args) -> Vec<Child> {
    let raw = ["explores", "prompts"].iter().find_map(|key| args.get(*key).filter(|list| !list.is_null())).and_then(Value::as_array);
    let read = |raw: &Value| match raw {
        Value::String(prompt) => Some(js::trim(prompt)).filter(|prompt| !prompt.is_empty()).map(|prompt| Child { prompt: prompt.into(), ..Child::default() }),
        _ => Child::read(raw),
    };
    raw.into_iter().flatten().filter_map(read).take(MAX_EXPLORES).collect()
}

/// One child to run.
struct Unit {
    prompt: String,
    /// As the call names it; one that does not exist means `explore`.
    profile: Option<String>,
    agent: Option<String>,
    isolate: bool,
    title: String,
    readonly_memory: bool,
}

impl Unit {
    /// Children that write do not see each other's half-done work when there are several. An agent of the user counts as one that writes.
    fn of_child(child: Child, several: bool) -> Self {
        let writes = child.agent.is_some() || !profile_of(child.profile.as_deref()).is_readonly();
        let title = match &child.path {
            Some(path) => format!("{} {path}", child.agent.as_deref().or(child.profile.as_deref()).unwrap_or("explore")),
            None => child.prompt.clone(),
        };
        Self {
            prompt: child.scoped_prompt(),
            isolate: child.isolate.unwrap_or(writes && several),
            title,
            readonly_memory: !writes,
            profile: child.profile,
            agent: child.agent,
        }
    }

    fn of_explore(child: Child) -> Self {
        Self {
            prompt: child.scoped_prompt(),
            profile: Some("explore".into()),
            agent: None,
            isolate: false,
            title: child.path.as_ref().map_or_else(|| child.prompt.clone(), |path| format!("explore {path}")),
            readonly_memory: true,
        }
    }
}

fn profile_of(name: Option<&str>) -> Profile {
    name.and_then(Profile::parse).unwrap_or_default()
}

/// What came of a child, with its merge when it had a worktree.
struct Done {
    result: ChildResult,
    merge: Option<Merge>,
}

impl Done {
    fn of(result: ChildResult) -> Self {
        Self { result, merge: None }
    }

    fn to_text(&self) -> String {
        let merge = self.merge.as_ref().map(|merge| format!("\n\n{}", merge.to_text())).unwrap_or_default();
        format!("{}{merge}", self.result.to_text())
    }
}

/// Shows in the card of the call what each child does.
fn on_progress(cx: &ToolContext) -> OnProgress {
    let Some(show) = cx.on_partial_output.clone() else { return Arc::new(|_, _| {}) };
    let lines: Mutex<IndexMap<String, String>> = Mutex::default();
    Arc::new(move |job, line| {
        let text = {
            let mut lines = lines.lock().unwrap_or_else(PoisonError::into_inner);
            lines.insert(job.into(), line.into());
            lines.iter().map(|(job, line)| format!("{job}: {line}")).collect::<Vec<_>>().join("\n")
        };
        show(vec![ContextItem::new("subagent", "subagent progress", text)]);
    })
}

/// What the children of a call share.
struct Call<'a> {
    cx: &'a ToolContext,
    systems: bool,
    catalog: Vec<Tool>,
    max_steps: Option<Value>,
    on_progress: OnProgress,
}

impl Call<'_> {
    async fn run(&self, unit: Unit) -> Done {
        let agent = match &unit.agent {
            None => Agent::BuiltIn(profile_of(unit.profile.as_deref())),
            Some(name) => match agents::find(&*self.cx.ide, name).await {
                Some(agent) => Agent::Custom(agent),
                None => {
                    let message = format!("Unknown agent \"{name}\". Define it in .knoxcoder/agents/{name}.md.");
                    return Done::of(ChildResult::skipped(name, message, StoppedReason::Error));
                }
            },
        };
        let mut cx = self.cx.clone();
        // 2.x let an agent of the user that only reads change the memory.
        cx.soul.readonly_memory |= if unit.agent.is_some() { agent.base().is_readonly() } else { unit.readonly_memory };
        let mut note = String::new();
        if let Agent::Custom(CustomAgent { model: Some(model), .. }) = &agent
            && !model.is_empty()
        {
            match self.model(model).await {
                Some(llm) => cx.llm = llm,
                None => note = format!("\n(note: model \"{model}\" not found; used the parent model)"),
            }
        }

        let mut done = if unit.isolate {
            let name = if unit.agent.is_some() { agent.name().to_string() } else { unit.profile.clone().unwrap_or_else(|| "general".into()) };
            let label = js::truncate(&unit.title, 24).to_string();
            let work = |cx: ToolContext| async move { self.run_in(unit, agent, &cx).await };
            match run_in_worktree(&cx, &label, work, |result: &ChildResult| result.stopped != StoppedReason::Aborted).await {
                Ok((result, merge)) => Done { result, merge: Some(merge) },
                Err(error) => return Done::of(ChildResult::skipped(name, format!("Worktree isolation failed: {error}"), StoppedReason::Error)),
            }
        } else {
            Done::of(self.run_in(unit, agent, &cx).await)
        };
        done.result.summary.push_str(&note);
        done
    }

    /// The model that an agent asks for.
    async fn model(&self, title: &str) -> Option<Arc<dyn Llm>> {
        let resolve = self.cx.resolve_model.as_ref()?;
        resolve(title.into()).await.unwrap_or_else(|error| {
            LOG.warn(format_args!("The model \"{title}\" of an agent cannot be used: {error:#}"));
            None
        })
    }

    async fn run_in(&self, unit: Unit, agent: Agent, cx: &ToolContext) -> ChildResult {
        let kind = if unit.profile.as_deref() == Some("explore") && unit.agent.is_none() { WorkKind::Explore } else { WorkKind::Task };
        // One budget for all agents (ORG-060). The user waits for these.
        let request = WorkRequest::new(kind, RANK_INTERACTIVE, &*unit.title);
        let Ok(_permit) = cx.services.subagents.pool.acquire(request, &cx.cancel).await else {
            let name = unit.agent.or(unit.profile).unwrap_or_else(|| "general".into());
            return ChildResult::skipped(name, "Cancelled before start.", StoppedReason::Aborted);
        };
        let request = ChildRequest {
            agent,
            prompt: unit.prompt,
            title: unit.title,
            max_steps: self.max_steps.clone(),
            systems: self.systems,
            catalog: self.catalog.clone(),
            on_progress: Arc::clone(&self.on_progress),
        };
        run_child(request, cx).await
    }
}

#[cfg(test)]
mod tests;
