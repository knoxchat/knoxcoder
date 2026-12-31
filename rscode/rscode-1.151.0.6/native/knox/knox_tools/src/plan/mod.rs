// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The task plan of a session (HL-17; `planStore.ts`, `planPersist.ts`, `planDraft.ts`): what is in it and how it reads.
//!
//! [`PlanStore`] keeps the plans. The tool changes them, the prompt of each turn carries [`TaskPlan::to_text`], and the loop does not
//! end a turn while [`PlanStore::open_plan`] has steps left. The text survives compaction, because its [`MARKER`] is protected there.

pub mod draft;
mod file;
mod store;

pub use store::{PlanStore, StepChange, StepRef};

use knox_util::js;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// `TASK_EXECUTION_PLAN_MARKER`.
pub const MARKER: &str = "Task Execution Plan";
/// `PLAN_CLEARED_TEXT`: plans before it in a chat do not count any more.
pub const CLEARED: &str = "Task Execution Plan cleared.";
/// `PLAN_HOLD_MARKER`.
pub const HOLD_MARKER: &str = "[Task plan]";

const DEFAULT_TITLE: &str = "Task plan";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    #[default]
    Pending,
    InProgress,
    Done,
    Skipped,
}

impl StepStatus {
    /// With the other names that models use.
    pub fn parse(raw: &str) -> Option<Self> {
        Some(match raw {
            "pending" => Self::Pending,
            "in_progress" | "current" | "active" => Self::InProgress,
            "done" | "complete" | "completed" => Self::Done,
            "skipped" | "skip" => Self::Skipped,
            _ => return None,
        })
    }

    pub fn is_open(self) -> bool {
        matches!(self, Self::Pending | Self::InProgress)
    }

    fn mark(self) -> char {
        match self {
            Self::Pending => ' ',
            Self::InProgress => '*',
            Self::Done => 'x',
            Self::Skipped => '-',
        }
    }

    fn from_mark(mark: &str) -> Self {
        match mark {
            "x" => Self::Done,
            "*" => Self::InProgress,
            "-" => Self::Skipped,
            _ => Self::Pending,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanStep {
    pub id: String,
    pub title: String,
    pub status: StepStatus,
}

impl PlanStep {
    /// A step as the model writes it: a text, or `{title, id?, status?}`. `None` when it says nothing.
    fn read(raw: &Value, index: usize) -> Option<Self> {
        let text = |value: Option<&Value>| value.and_then(Value::as_str).map(js::trim).map(str::to_string);
        let title = match raw {
            Value::Object(step) => text(step.get("title").filter(|title| title.is_string()).or_else(|| step.get("step"))),
            _ => text(Some(raw)),
        };
        let title = title.filter(|title| !title.is_empty())?;
        let id = text(raw.get("id")).filter(|id| !id.is_empty()).unwrap_or_else(|| step_id(&title, index));
        let status = raw.get("status").and_then(Value::as_str).and_then(StepStatus::parse).unwrap_or_default();
        Some(Self { id, title, status })
    }
}

fn step_id(title: &str, index: usize) -> String {
    let slug = re!(r"[^a-z0-9]+").replace_all(&title.to_lowercase(), "-").into_owned();
    match js::truncate(slug.trim_matches('-'), 24) {
        "" => format!("step-{}", index + 1),
        slug => format!("{}-{slug}", index + 1),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskPlan {
    pub title: String,
    pub steps: Vec<PlanStep>,
    pub updated_at: i64,
}

impl TaskPlan {
    /// Steps still to do.
    pub fn open_steps(&self) -> impl Iterator<Item = &PlanStep> {
        self.steps.iter().filter(|step| step.status.is_open())
    }

    /// `countPlanRemaining`.
    pub fn remaining(&self) -> usize {
        self.open_steps().count()
    }

    pub fn current(&self) -> Option<&PlanStep> {
        self.steps.iter().find(|step| step.status == StepStatus::InProgress)
    }

    /// If nothing is in progress, the next pending step becomes current.
    fn promote_next(&mut self) {
        if self.current().is_none()
            && let Some(next) = self.steps.iter_mut().find(|step| step.status == StepStatus::Pending)
        {
            next.status = StepStatus::InProgress;
        }
    }

    /// What is left in one line (`formatPlanRemainingLine`, K-066): Execute hands this over, not what the panel shows.
    pub fn remaining_line(&self) -> String {
        match self.remaining() {
            0 => "Remaining 0: plan is complete.".into(),
            count => format!("Remaining {count}: {}", self.open_steps().map(|step| step.title.as_str()).collect::<Vec<_>>().join("; ")),
        }
    }

    /// The plan as the model reads it (`formatPlanText`).
    pub fn to_text(&self) -> String {
        let mut lines = vec![format!("## {MARKER}"), "[pinned]".into(), format!("Title: {}", self.title)];
        if self.steps.is_empty() {
            lines.push("(no steps yet)".into());
        }
        lines.extend(self.steps.iter().enumerate().map(|(index, step)| format!("{}. [{}] {} ({})", index + 1, step.status.mark(), step.title, step.id)));
        lines.push(self.remaining_line());
        lines.push(format!("{} remaining / {} total", self.remaining(), self.steps.len()));
        if self.remaining() > 0 {
            lines.push(match self.current() {
                Some(step) => {
                    format!("Do this step now: {} ({}). complete it when finished, then the next pending step becomes current.", step.title, step.id)
                }
                None => "set_current the next pending step and do that work.".into(),
            });
            lines.push("Remaining > 0 means you are not done. complete or skip leftovers before you stop.".into());
        }
        lines.join("\n")
    }

    /// Reads [`TaskPlan::to_text`]; `None` when the text has no plan (`parsePlanText`).
    pub fn parse(text: &str) -> Option<Self> {
        if !text.contains(MARKER) {
            return None;
        }
        let mut plan = Self { title: DEFAULT_TITLE.into(), steps: Vec::new(), updated_at: 0 };
        for line in text.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line)) {
            if let Some(found) = re!(r"^Title:\s*(.*)$").captures(line) {
                let title = js::trim(&found[1]);
                if !title.is_empty() {
                    plan.title = title.into();
                }
            } else if let Some(found) = re!(r"^\d+\. \[([ x*\-])\] (.*) \(([^)]+)\)\s*$").captures(line) {
                plan.steps.push(PlanStep { id: found[3].into(), title: found[2].into(), status: StepStatus::from_mark(&found[1]) });
            }
        }
        Some(plan)
    }

    /// What the loop tells a model that wants to stop with open steps (`buildPlanHoldInstruction`).
    pub fn hold_instruction(&self) -> String {
        let mut lines = vec![format!("{HOLD_MARKER} {} of {} steps still open. You are not done.", self.remaining(), self.steps.len()), "Open steps:".into()];
        lines.extend(self.open_steps().map(|step| {
            let current = if step.status == StepStatus::InProgress { "(current) " } else { "" };
            format!("- {current}{} ({})", step.title, step.id)
        }));
        lines.push(match self.current() {
            Some(step) => {
                format!("Keep working \"{}\". When it is actually finished, builtin_plan action=complete step_id=\"{}\".", step.title, step.id)
            }
            None => "builtin_plan action=set_current on the next pending step, then do that work.".into(),
        });
        lines.push(
            "For every open step you already finished, builtin_plan action=complete. If a step is obsolete, action=skip. \
             Do not send a final summary until remaining is 0."
                .into(),
        );
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests;
