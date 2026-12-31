// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The agent's plan as the plan tool prints it (`knoxGuiPanels.ts`). How far the running tools got in it, and its panel,
//! are not here yet.

use knox_util::js;

use crate::state::{HistoryItem, ToolOutputItem};

const MARKER: &str = "Task Execution Plan";
const CLEARED: &str = "Task Execution Plan cleared.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepStatus {
    Pending,
    InProgress,
    Done,
    Skipped,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub id: String,
    pub title: String,
    pub status: StepStatus,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskPlan {
    pub title: String,
    pub steps: Vec<Step>,
}

impl TaskPlan {
    fn parse(text: &str) -> Option<Self> {
        if !text.contains(MARKER) {
            return None;
        }
        let mut plan = Self { title: "Task plan".into(), steps: Vec::new() };
        for line in text.lines() {
            if let Some(title) = line.strip_prefix("Title:") {
                if !js::trim(title).is_empty() {
                    plan.title = js::trim(title).into();
                }
            } else if let Some(step) = re!(r"^\d+\. \[([ x*\-])\] (.*) \(([^)]+)\)\s*$").captures(line) {
                let status = match &step[1] {
                    "x" => StepStatus::Done,
                    "*" => StepStatus::InProgress,
                    "-" => StepStatus::Skipped,
                    _ => StepStatus::Pending,
                };
                plan.steps.push(Step { id: step[3].into(), title: step[2].into(), status });
            }
        }
        Some(plan)
    }

    /// The newest plan of the chat, unless the agent cleared it.
    pub fn latest(history: &[impl AsRef<HistoryItem>]) -> Option<Self> {
        for item in history.iter().rev().map(AsRef::as_ref) {
            let outputs = item.tool_calls.iter().flat_map(|call| {
                let items = call.output_items.iter().map(|ToolOutputItem { name, description, content }| {
                    (name.as_deref() == Some("Plan") && description.as_deref() == Some("cleared"), content.as_str())
                });
                items.chain(call.output.iter().map(|output| (false, output.as_str())))
            });
            for (is_cleared, content) in outputs.chain([(false, item.content.as_str())]) {
                if is_cleared || content.contains(CLEARED) {
                    return None;
                }
                if let Some(plan) = Self::parse(content) {
                    return Some(plan);
                }
            }
        }
        None
    }

    pub fn remaining(&self) -> impl Iterator<Item = &Step> {
        self.steps.iter().filter(|step| matches!(step.status, StepStatus::Pending | StepStatus::InProgress))
    }
}

/// What Execute sends. `None`: the plan is complete.
pub fn execute_prompt(plan: Option<&TaskPlan>) -> Option<String> {
    let Some(plan) = plan else { return Some("Execute the approved plan.".into()) };
    let titles: Vec<_> = plan.remaining().map(|step| step.title.as_str()).collect();
    (!titles.is_empty()).then(|| format!("Execute the approved plan. Remaining {}: {}.", titles.len(), titles.join("; ")))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use knox_types::{ChatRole, ToolStatus};

    use super::*;
    use crate::state::ToolCall;

    const PLAN: &str = "## Task Execution Plan\n[pinned]\nTitle: Ship it\n1. [x] Read (a)\n2. [*] Write (the file) (b)\n3. [ ] Test (c)\n4. [-] Docs (d)\nRemaining 2: Write; Test";

    fn call(output: &str) -> HistoryItem {
        let mut item = HistoryItem::reply();
        item.tool_calls = vec![ToolCall { output: Some(output.into()), ..ToolCall::new("1", "builtin_plan", "{}", ToolStatus::Done) }];
        item
    }

    #[test]
    fn the_newest_plan_counts() {
        let plan = TaskPlan::latest(&[call(PLAN), HistoryItem::new(ChatRole::User, "go")].map(Arc::new)).unwrap();
        assert_eq!((plan.title.as_str(), plan.steps.len()), ("Ship it", 4));
        assert_eq!(plan.steps[1], Step { id: "b".into(), title: "Write (the file)".into(), status: StepStatus::InProgress });
        assert_eq!(execute_prompt(Some(&plan)).unwrap(), "Execute the approved plan. Remaining 2: Write (the file); Test.");
        assert_eq!(TaskPlan::latest(&[call(PLAN), call(CLEARED)].map(Arc::new)), None);
        assert_eq!(TaskPlan::latest(&[HistoryItem::new(ChatRole::Assistant, "no plan")].map(Arc::new)), None);
    }

    #[test]
    fn a_complete_plan_is_not_executed() {
        let done = TaskPlan::parse("Task Execution Plan\n1. [x] Read (a)").unwrap();
        assert_eq!((done.title.as_str(), execute_prompt(Some(&done))), ("Task plan", None));
        assert_eq!(execute_prompt(None).unwrap(), "Execute the approved plan.");
    }
}
