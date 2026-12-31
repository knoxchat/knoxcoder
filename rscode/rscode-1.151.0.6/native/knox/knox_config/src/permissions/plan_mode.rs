// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Plan mode (P2.1, `core/agent/planMode.ts`): the agent reads and plans until the user executes. It is not a third
//! permission: Edits and Auto apply again then.

use crate::tool_names as tool;
use knox_types::Tool;
use serde_json::Value;

pub const LEAVE_MESSAGE: &str = "leave Plan mode to execute";

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn child_writes(child: &Value) -> bool {
    child.get("isolate") == Some(&Value::Bool(true)) || text(child, "profile") == Some("general")
}

/// Subagents of the `general` profile or in their own worktree write; `explore` and `review` only read.
pub fn task_writes(args: &Value) -> bool {
    child_writes(args) || args.get("children").and_then(Value::as_array).is_some_and(|children| children.iter().any(child_writes))
}

/// The tool is offered in Plan mode.
pub fn offers(tool: &Tool) -> bool {
    tool.readonly || matches!(tool.name(), tool::PLAN | tool::ASK_USER | tool::TASK | tool::TOOL_SEARCH)
}

/// Why a call is refused in Plan mode, or `None`.
pub fn deny_reason(tool: &Tool, args: &Value) -> Option<&'static str> {
    (!offers(tool) || (tool.name() == tool::TASK && task_writes(args))).then_some(LEAVE_MESSAGE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_types::ToolFunction;
    use serde_json::json;

    fn tool(name: &str, readonly: bool) -> Tool {
        Tool { function: ToolFunction { name: name.into(), ..Default::default() }, readonly, ..Default::default() }
    }

    #[test]
    fn reading_and_planning_tools_are_offered() {
        for (name, readonly, offered) in [
            (tool::EDIT_FILE, false, false),
            (tool::READ_FILE, true, true),
            (tool::PLAN, false, true),
            (tool::TASK, false, true),
            (tool::RUN_TERMINAL_COMMAND, false, false),
        ] {
            let tool = tool(name, readonly);
            assert_eq!(offers(&tool), offered, "{name}");
            assert_eq!(deny_reason(&tool, &json!({"action": "create"})), (!offered).then_some(LEAVE_MESSAGE), "{name}");
        }
    }

    #[test]
    fn subagents_that_write_are_refused() {
        for (args, writes) in [
            (json!({}), false),
            (json!({"profile": "explore"}), false),
            (json!({"profile": "general"}), true),
            (json!({"isolate": true}), true),
            (json!({"children": [{"profile": "review"}, {"profile": "general"}]}), true),
            (json!({"children": [{"isolate": true}]}), true),
            (json!(null), false),
        ] {
            assert_eq!(task_writes(&args), writes, "{args}");
            assert_eq!(deny_reason(&tool(tool::TASK, false), &args).is_some(), writes);
        }
    }
}
