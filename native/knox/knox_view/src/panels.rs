// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the panels above the composer show (`knoxGuiPanels.ts` and `gui/widget/panels.ts`). Each panel is `None` while it
//! has nothing to show.
//!
//! - [`meter`]: the steps, tokens and time of the turn, and the autonomous loop.
//! - [`git`]: uncommitted changes.
//! - [`review`]: the session's worktree, and edits that wait for the user.
//! - [`jobs`]: commands and subagents in the background.
//! - [`memories`]: what the last prompt got from Memory Brain.
//! - here: compaction, the plan and the hooks.

pub mod git;
pub mod jobs;
pub mod memories;
pub mod meter;
pub mod review;

use knox_util::i18n::Language;
use knox_util::js;

use crate::State;
use crate::state::ChatMode;
use crate::task_plan::{LivePlan, Step};
use crate::text::Text;

/// Knox's cyan: running, current and done.
pub const ACCENT: u32 = 0x15_99_94;

/// The conversation was made shorter for the model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompactionPanel {
    pub is_open: bool,
    /// How it was made shorter, next to `compactionAppliedTitle`.
    pub method_key: &'static str,
    /// Shown with ` · ` between them.
    pub stats: Vec<Text>,
    /// `None`: `compactionNoSummary`.
    pub summary: Option<String>,
}

impl CompactionPanel {
    pub fn new(state: &State) -> Option<Self> {
        let compaction = state.chat.compaction.as_ref()?;
        let mut stats = vec![Text::with("compactionStats", &[("from", &compaction.original_message_count), ("to", &compaction.compacted_message_count)])];
        stats.extend(compaction.deduplicated.then_some(Text::key("compactionDeduplicated")));
        stats.extend(compaction.summarized.then_some(Text::key("compactionSummarized")));
        Some(Self {
            is_open: state.panels.session.compaction_open,
            method_key: match compaction.summarization_method.as_str() {
                "llm" => "compactionMethodLlm",
                "heuristic" => "compactionMethodHeuristic",
                _ => "compactionMethodNone",
            },
            stats,
            summary: compaction.summary_text.clone().filter(|summary| !summary.is_empty()),
        })
    }
}

/// The agent's plan.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanPanel {
    pub is_open: bool,
    pub is_updating: bool,
    pub title: String,
    /// `2/5`, or that all is done, or that there are no steps yet.
    pub summary: Text,
    /// `3 remaining / 5 total`.
    pub remaining: Option<Text>,
    /// How full the bar is, in percent.
    pub progress: f64,
    pub steps: Vec<Step>,
    /// Index into `steps`.
    pub current: Option<usize>,
    /// Execute shows: the agent only planned so far.
    pub can_execute: bool,
}

impl PlanPanel {
    pub fn new(state: &State) -> Option<Self> {
        let view = &state.panels.session;
        let LivePlan { plan, is_updating, .. } = state.panels.plan.as_ref().filter(|plan| view.dismissed_plan.as_ref() != Some(&plan.version))?;
        let (remaining, total) = (plan.remaining().count(), plan.steps.len());
        Some(Self {
            is_open: view.folded_plan.as_ref() != Some(&plan.structure()),
            is_updating: *is_updating,
            title: plan.title.clone(),
            summary: match (total, remaining) {
                (0, _) => Text::key("taskPlanEmpty"),
                (_, 0) => Text::key("taskPlanAllDone"),
                _ => Text::with("taskPlanFraction", &[("done", &plan.done()), ("total", &total)]),
            },
            remaining: (remaining > 0).then(|| Text::with("taskPlanProgress", &[("remaining", &remaining), ("total", &total)])),
            progress: plan.progress(),
            current: plan.current().and_then(|current| plan.steps.iter().position(|step| step.id == current.id)),
            steps: plan.steps.clone(),
            can_execute: state.chat.plan_mode && remaining > 0 && !state.chat.is_streaming,
        })
    }
}

/// `In progress · main.rs`, for the tooltip of a step.
pub fn step_hint(step: &Step, language: Language) -> String {
    let status = crate::TEXTS.translate(language, step.status.label_key(), &[]);
    std::iter::once(status).chain(step.activity.clone()).collect::<Vec<_>>().join(" · ")
}

/// A line of the hooks' log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookLine {
    pub text: String,
    /// The hook refused, failed or took too long.
    pub is_bad: bool,
}

/// The configured hooks and what they did (K-023).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HooksPanel {
    pub is_open: bool,
    pub title: Text,
    /// Empty: `hooksEmptyLog`.
    pub lines: Vec<HookLine>,
}

impl HooksPanel {
    pub fn new(state: &State) -> Option<Self> {
        let hooks = &state.panels.hooks;
        if state.chat.mode != ChatMode::Agent || (hooks.events.is_empty() && hooks.entries.is_empty()) {
            return None;
        }
        let lines = hooks.entries.iter().map(|entry| {
            // The time of day, UTC.
            let time = js::iso_string(entry.at);
            let time = time.split_once('T').map_or("", |(_, time)| js::truncate(time, 8));
            let tool = entry.tool_name.as_deref().filter(|tool| !tool.is_empty()).map(|tool| format!(" {tool}")).unwrap_or_default();
            let detail = entry.detail.as_deref().filter(|detail| !detail.is_empty()).map(|detail| format!(": {detail}")).unwrap_or_default();
            HookLine {
                text: format!("{time} {}{tool} {} -> {} ({}ms){detail}", entry.event, entry.command, entry.outcome, entry.duration_ms),
                is_bad: matches!(entry.outcome.as_str(), "deny" | "error" | "timeout"),
            }
        });
        Some(Self {
            is_open: hooks.open,
            title: if hooks.events.is_empty() { Text::key("hooksNone") } else { Text::with("hooksActive", &[("events", &hooks.events.join(", "))]) },
            lines: lines.collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use knox_types::ToolStatus;
    use serde_json::json;

    use super::*;
    use crate::state::{HistoryItem, ToolCall};
    use crate::text::assert_translated;

    #[test]
    fn compaction() {
        let mut state = State::default();
        assert_eq!(CompactionPanel::new(&state), None);
        let applied = json!({ "tokensSaved": 1200, "originalMessageCount": 40, "compactedMessageCount": 18, "summarized": true, "deduplicated": true, "summarizationMethod": "none", "summaryText": "Kept the kernel plan." });
        state.chat.compaction = serde_json::from_value(applied).unwrap();
        let panel = CompactionPanel::new(&state).unwrap();
        assert_eq!((panel.method_key, panel.is_open, panel.summary.as_deref()), ("compactionMethodNone", false, Some("Kept the kernel plan.")));
        assert_eq!(panel.stats.iter().map(|text| text.show(Language::English)).collect::<Vec<_>>(), ["40 → 18 messages", "deduplicated", "summarized"]);
        assert_translated([panel.method_key, "compactionMethodLlm", "compactionMethodHeuristic", "compactionAppliedTitle", "compactionNoSummary"]);
    }

    #[test]
    fn the_plan() {
        let mut state = State::default();
        let show = |state: &mut State, steps: &str| {
            let mut item = HistoryItem::reply();
            let output = format!("Task Execution Plan\nTitle: Ship\n{steps}");
            item.tool_calls = vec![ToolCall { output: Some(output), ..ToolCall::new("1", "builtin_plan", "{}", ToolStatus::Done) }];
            state.panels.plan = LivePlan::new(&vec![item].into());
        };
        let panel = PlanPanel::new;
        show(&mut state, "1. [x] Read (a)\n2. [*] Write (b)\n3. [ ] Test (c)");
        state.chat.plan_mode = true;
        let shown = panel(&state).unwrap();
        assert_eq!((shown.is_open, shown.is_updating, shown.can_execute, shown.current), (true, true, true, Some(1)));
        assert_eq!((shown.summary.show(Language::English), shown.remaining.unwrap().show(Language::English)), ("1/3".into(), "2 remaining / 3 total".into()));
        assert_eq!((shown.progress * 10.).round(), 467.);
        assert_eq!(step_hint(&shown.steps[1], Language::English), "In progress");

        let live = state.panels.plan.clone().unwrap();
        state.panels.session.folded_plan = Some(live.plan.structure());
        assert!(!panel(&state).unwrap().is_open);
        state.panels.session.dismissed_plan = Some(live.version);
        assert_eq!(panel(&state), None);
        show(&mut state, "1. [x] Read (a)\n2. [x] Write (b)\n3. [*] Test (c)");
        assert!(panel(&state).is_some_and(|panel| !panel.is_open), "it goes on, folded");
        show(&mut state, "1. [x] Read (a)\n2. [x] Ship (d)");
        let shown = panel(&state).unwrap();
        assert_eq!((shown.is_open, shown.summary, shown.remaining, shown.can_execute), (true, Text::key("taskPlanAllDone"), None, false));
        show(&mut state, "");
        assert_eq!(panel(&state).unwrap().summary, Text::key("taskPlanEmpty"));
    }

    #[test]
    fn hooks() {
        let mut state = State::default();
        assert_eq!(HooksPanel::new(&state), None);
        state.panels.hooks.entries = serde_json::from_value(json!([
            { "at": 3_723_000, "event": "PreToolUse", "toolName": "bash", "command": "check.sh", "outcome": "deny", "durationMs": 12, "detail": "no" },
            { "at": 0, "event": "Stop", "command": "true", "outcome": "allow", "durationMs": 1 },
        ]))
        .unwrap();
        let panel = HooksPanel::new(&state).unwrap();
        assert_eq!(panel.title, Text::key("hooksNone"));
        let line = |text: &str, is_bad| HookLine { text: text.into(), is_bad };
        assert_eq!(panel.lines, [line("01:02:03 PreToolUse bash check.sh -> deny (12ms): no", true), line("00:00:00 Stop true -> allow (1ms)", false)]);
        state.panels.hooks.events = vec!["PreToolUse".into(), "Stop".into()];
        assert_eq!(HooksPanel::new(&state).unwrap().title.show(Language::English), "Hooks: PreToolUse, Stop");
        state.chat.mode = ChatMode::Edit;
        assert_eq!(HooksPanel::new(&state), None);
    }
}
