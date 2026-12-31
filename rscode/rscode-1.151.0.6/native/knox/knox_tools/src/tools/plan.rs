// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_plan` (`implementations/plan.ts`).

use crate::context::{CallOptions, ToolContext};
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Spec};
use crate::tools::not_ported;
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

    async fn run(&self, _args: Args, _cx: &ToolContext) -> Result<Vec<ContextItem>> {
        Err(not_ported(self.spec().name))
    }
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
