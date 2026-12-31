// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! One iteration: its prompt, its run of the agent loop, and what its last text says about the goal.

use super::shown::{Ask, Shown, shorten};
use super::{Run, stopped};
use crate::compaction::TurnCompaction;
use crate::turn::agent_loop::{AgentLoop, LoopOptions, LoopTools};
use crate::turn::chat::AskUser;
use knox_types::protocol::events::{AutonomousEvent, StoppedReason};
use knox_types::{CancellationToken, ChatMessage, Llm};
use knox_util::js;
use std::sync::Arc;

/// Characters of the memories in the prompt.
const CONTEXT_CHARS: usize = 12_000;
/// The results of so many iterations are in the prompt, with so many characters each. In 2.x it was all of them, and a long run filled the
/// window with them.
const PRIOR_RESULTS: usize = 10;
const PRIOR_CHARS: usize = 1500;

pub(super) struct Step<'a> {
    pub run: &'a Run<'a>,
    pub tools: &'a LoopTools,
    pub cancel: &'a CancellationToken,
    pub user_goal: &'a str,
    /// What the model said is next, at first the goal of the user.
    pub goal: String,
    /// 0 for none.
    pub limit: u32,
    /// From 1 on.
    pub iteration: u32,
    pub results: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Ended {
    /// The model says that the goal is reached, or this was the last iteration.
    Reached,
    Partial,
    /// The loop ended it: the same calls again, or too many.
    Stopped,
    /// The model could not be asked.
    Failed,
    Cancelled,
}

pub(super) struct Done {
    pub ended: Ended,
    pub result: String,
    pub next_goal: Option<String>,
    pub used_tools: bool,
    pub has_checkpoint: bool,
}

impl Step<'_> {
    fn prompt(&self, context: &str) -> String {
        let plan = self.run.options.plan.as_ref().and_then(|plan| plan.prompt_text(&[]));
        let blocks: String = [plan.as_deref().unwrap_or_default(), self.run.codebase_card, self.run.serial]
            .into_iter()
            .filter(|block| !block.is_empty())
            .map(|block| format!("\n\n{block}\n"))
            .collect();
        let user_goal = js::trim(self.user_goal);
        // The model of 2.x saw only what was next, and took that for all there was to do.
        let goal = if self.goal == user_goal { user_goal.to_string() } else { format!("{user_goal}\nNext: {}", self.goal) };
        let limit = if self.limit > 0 { format!(" of {}", self.limit) } else { String::new() };
        let context = match js::truncate(context, CONTEXT_CHARS) {
            "" => "(no prior memory)",
            context => context,
        };
        let first = self.results.len().saturating_sub(PRIOR_RESULTS);
        let prior: Vec<String> = self.results[first..]
            .iter()
            .enumerate()
            .map(|(i, result)| format!("--- Iteration {} ---\n{}", first + i + 1, js::truncate(result, PRIOR_CHARS)))
            .collect();
        let prior = if prior.is_empty() { String::new() } else { format!("\n\nPrior iteration results:\n{}", prior.join("\n\n")) };
        format!(
            "You are an autonomous coding agent. Use tools to make real progress — edit files, search, and run tests/builds. Do not only describe work.

Goal: {goal}
Iteration: {}{limit}
{blocks}
Relevant memory context:
{context}
{prior}

When the goal is fully achieved, end your response with [GOAL_COMPLETE].
If more iterations are needed, end with [GOAL_PARTIAL] and state what remains.
Optionally include [CONFIDENCE: 0.85] (0.0–1.0).",
            self.iteration
        )
    }

    pub async fn take(&self, llm: Arc<dyn Llm>, context: &str) -> Done {
        let Run { session_id, permissions, host, .. } = *self.run;
        let mut messages =
            vec![ChatMessage::system(self.prompt(context)), ChatMessage::user(format!("Iteration {}: work toward the goal using tools.", self.iteration))];
        let shown = Shown::new(host, self.tools, self.cancel, format!("autonomous-{session_id}-{}", self.iteration));
        let approval = Ask { user: AskUser { session_id, permissions, host: &shown, cancel: self.cancel }, shown: &shown };
        let options = LoopOptions {
            holds_on_red_oracle: true,
            stops_on_cancelled_tool: false,
            compaction: TurnCompaction::default(),
            earlier_calls: Vec::new(),
            ..self.run.options.clone()
        };
        let looped =
            AgentLoop { llm, messages: &mut messages, tools: self.tools, host: &shown, approval: &approval, options, cancel: self.cancel.clone() }.run().await;
        let (tools, has_checkpoint) = shown.end();
        let done = |ended, result, next_goal| Done { ended, result, next_goal, used_tools: !tools.is_empty(), has_checkpoint };
        if looped.stopped == StoppedReason::Aborted {
            return done(Ended::Cancelled, String::new(), None);
        }
        let summary = shorten(&looped.summary);
        if !js::trim(&summary).is_empty() {
            host.show(AutonomousEvent::Assistant { content: summary.clone() });
        }
        if looped.stopped == StoppedReason::DoomLoop {
            return done(Ended::Stopped, stopped(&summary, "doom-loop"), None);
        }
        let trace = if tools.is_empty() { String::new() } else { format!("\n\nTools used: {}", tools.join(", ")) };
        let result = js::trim(&format!("{}{trace}", looped.summary)).to_string();
        let next = next_goal(&result);
        match looped.stopped {
            StoppedReason::Completed if is_complete(&result) || (self.limit > 0 && self.iteration >= self.limit) => done(Ended::Reached, result, next),
            StoppedReason::Completed => done(Ended::Partial, result, next),
            // Without an error, the steps of the iteration are used up, and the next one goes on.
            reason => {
                let ended = if reason == StoppedReason::Error { Ended::Failed } else { Ended::Partial };
                done(ended, format!("{result}\n\n[GOAL_PARTIAL] Stopped: {}. Oracle may still be red.", reason.as_str()), next)
            }
        }
    }
}

fn is_complete(result: &str) -> bool {
    re!(r"(?i)\[GOAL[_\s]?COMPLETE\]").is_match(result)
}

/// The first line that says what is next.
fn next_goal(result: &str) -> Option<String> {
    let line = result.split('\n').find(|line| re!(r"(?i)^(next|remaining|sub-goal|focus):").is_match(js::trim(line)))?;
    let goal = js::trim(line.split_once(':')?.1);
    (!goal.is_empty()).then(|| goal.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cases of `memory-regressions`.
    #[test]
    fn reads_what_the_model_says_about_the_goal() {
        assert!(is_complete("Fixed the auth bug.\n[GOAL_COMPLETE]\n[CONFIDENCE: 0.92]") && is_complete("[goal complete]") && is_complete("[GoalComplete]"));
        assert!(!is_complete("Still need tests.\n[GOAL_PARTIAL]") && !is_complete("GOAL_COMPLETE"));
        assert_eq!(next_goal("Read it.\n  Next:  write config.toml \nFocus: tests").as_deref(), Some("write config.toml"));
        assert_eq!(next_goal("Remaining: a: b").as_deref(), Some("a: b"));
        assert_eq!((next_goal("What is next: tests"), next_goal("Next:\nmore")), (None, None));
    }
}
