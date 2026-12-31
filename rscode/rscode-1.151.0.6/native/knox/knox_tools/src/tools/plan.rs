// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_plan` (`implementations/plan.ts`).

use crate::context::{CallOptions, ToolContext};
use crate::plan::{CLEARED, StepChange, StepRef, StepStatus, TaskPlan, draft};
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Spec, text};
use anyhow::Result;
use async_trait::async_trait;
use knox_config::tool_names;
use knox_types::ContextItem;
use knox_util::js;
use serde_json::{Value, json};

pub struct Plan;

#[async_trait]
impl BuiltinTool for Plan {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::PLAN,
            titles: ["plan", "wouldLikeToPlan", "isUpdatingPlan", "hasUpdatedPlan"],
            readonly: false,
            group: BUILT_IN_GROUP,
            description: r#"Durable task plan for this chat — the work order. Re-injected every turn and kept through compaction.
If no plan exists, call create (steps optional: omit them and the tool drafts concrete steps from the user request). If a plan already exists, keep working it (complete/skip/add); create without new steps returns the current plan instead of wiping it. create with new steps replaces the work order.
complete/skip without step_id targets the current [*] step. Never ask the user to pick steps, toolchain versions, or to "say go" — pick defaults and execute.
Not for a one-file edit."#.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["create", "add", "update", "complete", "skip", "set_current", "list", "clear"],
                        "description": "Optional. Omit to infer: no plan → create; existing plan + steps → add; existing plan + step_id → complete; else list.",
                    },
                    "title": {
                        "type": "string",
                        "description": "Plan title on create, or a single new step title on add. Also used to match a step for complete/skip/update.",
                    },
                    "goal": {
                        "type": "string",
                        "description": "User request to draft steps from when steps are omitted. Defaults to the current user message.",
                    },
                    "steps": {
                        "type": "array",
                        "description": "Step titles. Optional on create — omit to auto-draft. Strings, numbered text, or {title} objects.",
                        "items": {"type": "string"},
                    },
                    "step_id": {
                        "type": "string",
                        "description": "Step id from list, or 1-based index. Optional: complete/skip/set_current default to the current [*] step.",
                    },
                    "status": {
                        "type": "string",
                        "enum": ["pending", "in_progress", "done", "skipped"],
                        "description": "[update] New status for the step.",
                    },
                    "new_title": {"type": "string", "description": "[update] Rename the step."},
                },
            }),
        }
    }

    fn aliases(&self) -> &'static [(&'static str, &'static [&'static str])] {
        &[
            ("steps", &["items", "checklist", "plan_steps", "todos"]),
            ("title", &["name", "goal", "task", "summary"]),
            ("step_id", &["stepId"]),
            ("new_title", &["newTitle", "rename"]),
        ]
    }

    fn normalize(&self, args: &mut Args, _options: &CallOptions) {
        if let Some(Value::String(action)) = args.get_mut("action") {
            *action = alias_action(action);
        }
    }
    fn accepts_loose_types(&self) -> bool {
        true
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let plans = &cx.services.plans;
        let session = cx.soul.session_id.as_deref();
        let existing = plans.get(session);
        let title = text(&args, "title");
        let step = StepRef { id: text(&args, "step_id").or_else(|| text(&args, "stepId")), title };
        let steps = ["steps", "items", "checklist"].iter().find_map(|key| args.get(*key).filter(|steps| !steps.is_null()));
        let steps = steps.filter(|steps| steps.is_array() || steps.is_string()).map(draft::coerce_steps).unwrap_or_default();
        let has_steps = existing.as_ref().is_some_and(|plan| !plan.steps.is_empty());

        let action = match args.get("action").and_then(Value::as_str).map(alias_action) {
            Some(action) if ACTIONS.contains(&action.as_str()) => action,
            // What a call without an action means.
            _ if step.id.is_some() => "complete".into(),
            _ if !steps.is_empty() || title.is_some() => if has_steps { "add" } else { "create" }.into(),
            _ => if has_steps { "list" } else { "create" }.into(),
        };

        let (description, plan) = match (action.as_str(), existing) {
            ("clear", _) => {
                plans.clear(session);
                return Ok(item("cleared", CLEARED.into()));
            }
            // `create` without steps keeps a plan that has some, instead of wiping it.
            ("create", Some(plan)) if has_steps && steps.is_empty() => match title.filter(|title| *title != plan.title) {
                Some(title) => ("updated", plans.rename(session, title)?),
                None => ("listed", plan),
            },
            ("create", _) => ("created", create(steps, title, &args, cx).await),
            ("add", _) if !has_steps => ("created", create(steps, title, &args, cx).await),
            ("add", Some(plan)) if steps.is_empty() && title.is_none() => ("listed", plan),
            ("add", _) => ("updated", plans.add(session, &steps.into_iter().chain(title.map(Value::from)).collect::<Vec<_>>())?),
            ("list", None) => return Ok(item("empty", "No task plan yet.".into())),
            ("list", Some(plan)) => ("listed", plan),
            ("complete", None) => ("listed", plans.create(session, None, &[])),
            (_, None) => ("updated", plans.create(session, None, &[])),
            ("complete", Some(plan)) => match plans.complete(session, step) {
                Ok(plan) => ("updated", plan),
                Err(_) => ("listed", plan),
            },
            (action, Some(plan)) => {
                let status = match action {
                    "skip" => Some(StepStatus::Skipped),
                    "set_current" => Some(StepStatus::InProgress),
                    _ => args.get("status").and_then(|status| serde_json::from_value(status.clone()).ok()),
                };
                let new_title = text(&args, "new_title").or_else(|| text(&args, "newTitle")).filter(|_| action == "update");
                let change = StepChange { status, title: new_title };
                // A step that does not exist means the current one; without one, the plan stays as it is.
                let current = plan.current().map(|step| step.id.clone());
                let current = StepRef { id: current.as_deref(), title: None };
                ("updated", plans.update(session, step, change).or_else(|_| plans.update(session, current, change)).unwrap_or(plan))
            }
        };
        Ok(item(description, render(description, &plan)))
    }
}

const ACTIONS: [&str; 8] = ["create", "add", "update", "complete", "skip", "set_current", "list", "clear"];

/// Hidden: the user sees the plan in its panel.
fn item(description: &str, content: String) -> Vec<ContextItem> {
    vec![ContextItem { hidden: Some(true), ..ContextItem::new("Plan", description, content) }]
}

fn render(description: &str, plan: &TaskPlan) -> String {
    let (remaining, total) = (plan.remaining(), plan.steps.len());
    let current = plan.current().map(|step| format!(" Current: {} ({}).", step.title, step.id)).unwrap_or_default();
    let summary = match remaining {
        0 => format!("Plan complete. 0 remaining / {total} total."),
        _ => format!("Plan {description}. {remaining} remaining / {total} total.{current}"),
    };
    format!("{summary}\n\n{}", plan.to_text())
}

/// A new plan. Without steps they are drafted from the goal, or from what the user asked for.
async fn create(mut steps: Vec<Value>, title: Option<&str>, args: &Args, cx: &ToolContext) -> TaskPlan {
    let mut title = title.map(str::to_string);
    if steps.is_empty() {
        let goal = title.as_deref().or_else(|| text(args, "goal")).or_else(|| text(args, "task")).unwrap_or(js::trim(&cx.turn.user_task));
        let draft = draft::from_model(goal, cx.llm.as_ref(), &cx.cancel).await;
        steps = draft.steps.into_iter().map(Value::from).collect();
        title = title.or(draft.title);
    }
    cx.services.plans.create(cx.soul.session_id.as_deref(), title.as_deref(), &steps)
}

/// `aliasPlanAction`: what models call the actions. An unknown one stays, trimmed.
fn alias_action(raw: &str) -> String {
    let key = re!(r"[\s-]+").replace_all(&js::trim(raw).to_lowercase(), "_").into_owned();
    let action = match key.as_str() {
        "start" | "new" | "draft" | "make" | "init" => "create",
        "append" | "insert" => "add",
        "rename" => "update",
        "done" | "finish" | "check" => "complete",
        "current" | "focus" => "set_current",
        "show" | "get" | "status" => "list",
        "reset" => "clear",
        "create" | "add" | "update" | "complete" | "skip" | "set_current" | "list" | "clear" => &key,
        _ => js::trim(raw),
    };
    action.to_string()
}
