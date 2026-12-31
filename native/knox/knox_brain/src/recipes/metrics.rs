// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MC-71: what recipes saved and what they broke, for the dashboard (`metrics.ts`).
//!
//! The app writes an event into the audit log of the checkpoints for each replay, revert, capture and match, and
//! `knox_checkpoints::engine::dashboard::recipes` makes the numbers of them. They stay on the careful side:
//! - an attempt is a replay that touched files: one that applied or that failed its check;
//! - only an exact replay avoids a call of the model;
//! - tokens are those that the model would have written for the files, without its reply when a recipe was adapted;
//! - a wrong apply is an attempt that failed its check or was taken back later.

use super::replay::Outcome;
use crate::types::text_enum;
use knox_util::js;
use serde::Serialize;
use serde_json::{Map, Value};

text_enum! {
    /// The `action` in the audit log.
    Action { Replay = "recipe_replay", Revert = "recipe_revert", Capture = "recipe_capture", Match = "recipe_match" } else Match
}

/// An event for the audit log, in the parts of `knox_checkpoints::store::audit::Event`.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub action: Action,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_id: Option<String>,
    pub is_success: bool,
    pub counts: Map<String, Value>,
    pub details: Map<String, Value>,
}

impl Event {
    fn new(action: Action, resource_id: Option<&str>, is_success: bool) -> Self {
        Self { action, resource_id: resource_id.map(str::to_owned), is_success, counts: Map::new(), details: Map::new() }
    }

    fn detail(mut self, name: &str, value: impl Into<Value>) -> Self {
        self.details.insert(name.into(), value.into());
        self
    }

    fn count(mut self, name: &str, count: u64) -> Self {
        self.counts.insert(name.into(), count.into());
        self
    }
}

fn tokens(text: &str) -> u64 {
    js::len(text).div_ceil(4) as u64
}

/// How a replay was run.
#[derive(Clone, Copy, Debug, Default)]
pub struct Run<'a> {
    /// What the replay wrote.
    pub written: &'a [&'a str],
    /// The reply of the model, when the recipe was adapted.
    pub adapt_reply: Option<&'a str>,
    /// Whether values were put into slots.
    pub is_slotted: bool,
}

/// `None` when the replay did not touch a file.
pub fn replay(recipe_id: &str, outcome: Outcome, applied_files: usize, run: &Run<'_>) -> Option<Event> {
    let is_applied = outcome == Outcome::Applied;
    if !is_applied && outcome != Outcome::FailedVerify {
        return None;
    }
    let is_exact = run.adapt_reply.is_none();
    let written: u64 = run.written.iter().map(|text| tokens(text)).sum();
    let saved = if is_applied { written.saturating_sub(run.adapt_reply.map_or(0, tokens)) } else { 0 };
    let event = Event::new(Action::Replay, Some(recipe_id), is_applied)
        .count("files", applied_files as u64)
        .count("llmCallsAvoided", u64::from(is_applied && is_exact))
        .count("tokensSaved", saved)
        .count("slotReplays", u64::from(is_applied && run.is_slotted));
    Some(event.detail("status", outcome.as_str()).detail("mode", if is_exact { "exact" } else { "adapt" }).detail("slotted", run.is_slotted))
}

/// `skipped` is the reason why nothing was captured.
pub fn capture(recipe_id: Option<&str>, skipped: Option<&str>) -> Event {
    let event = Event::new(Action::Capture, recipe_id, skipped.is_none()).detail("captured", skipped.is_none());
    match skipped.filter(|reason| !reason.is_empty()) {
        Some(reason) => event.detail("reason", reason),
        None => event,
    }
}

/// `best` is the title and the score of the best match.
pub fn matched(is_replayable: bool, best: Option<(&str, f64)>) -> Event {
    let event = Event::new(Action::Match, None, is_replayable);
    let event = event.detail("replayable", is_replayable).detail("nearMiss", !is_replayable && best.is_some_and(|(title, _)| !title.is_empty()));
    match best {
        Some((title, score)) if !title.is_empty() => event.detail("title", title).detail("score", score),
        Some((_, score)) => event.detail("score", score),
        None => event,
    }
}

pub fn revert(recipe_id: &str) -> Event {
    Event::new(Action::Revert, Some(recipe_id), true).detail("reason", "restore")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn replayed(outcome: Outcome, written: usize, reply: Option<usize>) -> Option<Event> {
        let reply = reply.map(|length| "y".repeat(length));
        replay("a", outcome, 1, &Run { written: &[&"x".repeat(written)], adapt_reply: reply.as_deref(), is_slotted: false })
    }

    #[test]
    fn an_exact_replay_saves_a_call_and_what_it_wrote() {
        assert_eq!(
            serde_json::to_value(replayed(Outcome::Applied, 400, None)).unwrap(),
            serde_json::json!({
                "action": "recipe_replay", "resourceId": "a", "isSuccess": true,
                "counts": { "files": 1, "llmCallsAvoided": 1, "tokensSaved": 100, "slotReplays": 0 },
                "details": { "status": "applied", "mode": "exact", "slotted": false }
            })
        );
        let failed = replayed(Outcome::FailedVerify, 400, None).unwrap();
        assert_eq!((failed.is_success, &failed.counts["tokensSaved"], &failed.counts["llmCallsAvoided"]), (false, &0.into(), &0.into()));
    }

    #[test]
    fn an_adapted_recipe_pays_for_its_reply() {
        let event = replayed(Outcome::Applied, 400, Some(80)).unwrap();
        assert_eq!((&event.counts["llmCallsAvoided"], &event.counts["tokensSaved"]), (&0.into(), &80.into()));
        for outcome in [Outcome::Refused, Outcome::Drifted, Outcome::FailedApply] {
            assert_eq!(replayed(outcome, 40, None), None);
        }
    }
}
