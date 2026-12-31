// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MC-71: what recipes saved and what they broke, for the dashboard (`metrics.ts`).
//!
//! The app writes an event into the audit log of the checkpoints for each replay, revert, capture and match, and
//! [`summarize`] makes the numbers of them. They stay on the careful side:
//! - an attempt is a replay that touched files: one that applied or that failed its check;
//! - only an exact replay avoids a call of the model;
//! - tokens are those that the model would have written for the files, without its reply when a recipe was adapted;
//! - a wrong apply is an attempt that failed its check or was taken back later.

use super::replay::Outcome;
use crate::types::text_enum;
use knox_types::protocol::host::RecipeMetrics;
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

/// The parts of a line of the audit log that count here.
#[derive(Clone, Copy, Debug)]
pub struct Logged<'a> {
    pub action: &'a str,
    pub counts: &'a Map<String, Value>,
    pub details: &'a Map<String, Value>,
}

impl<'a> From<&'a Event> for Logged<'a> {
    fn from(event: &'a Event) -> Self {
        Self { action: event.action.as_str(), counts: &event.counts, details: &event.details }
    }
}

/// The app adds the number of recipes by scope.
pub fn summarize<'a>(events: impl IntoIterator<Item = Logged<'a>>) -> RecipeMetrics {
    let mut out = RecipeMetrics {
        attempts: 0,
        applied: 0,
        failed_verify: 0,
        reverted: 0,
        llm_calls_avoided: 0,
        tokens_saved: 0,
        wrong_apply_rate: 0.0,
        slot_replays: Some(0),
        near_misses: Some(0),
        skips: Some(0),
        skip_reasons: Some(Default::default()),
        project_count: Some(0),
        global_count: Some(0),
    };
    let add = |total: &mut Option<u32>, count: u32| *total = Some(total.unwrap_or(0).saturating_add(count));
    for Logged { action, counts, details } in events {
        // A number of another version may have a fraction.
        let count = |name: &str| counts.get(name).and_then(Value::as_f64).map(|count| count.max(0.0) as u64);
        let is = |name: &str, value: bool| details.get(name).and_then(Value::as_bool) == Some(value);
        match Action::parse(action) {
            Some(Action::Replay) => {
                match details.get("status").and_then(Value::as_str) {
                    Some("applied") => out.applied += 1,
                    Some("failed_verify") => out.failed_verify += 1,
                    _ => continue,
                }
                out.llm_calls_avoided = out.llm_calls_avoided.saturating_add(count("llmCallsAvoided").unwrap_or(0) as u32);
                out.tokens_saved = out.tokens_saved.saturating_add(count("tokensSaved").unwrap_or(0));
                add(&mut out.slot_replays, count("slotReplays").map_or(u32::from(is("slotted", true)), |count| count as u32));
            }
            Some(Action::Revert) => out.reverted += 1,
            Some(Action::Capture) if is("captured", false) => {
                add(&mut out.skips, 1);
                let reason = details.get("reason").and_then(Value::as_str).filter(|reason| !reason.is_empty()).unwrap_or("unknown");
                *out.skip_reasons.get_or_insert_default().entry(reason.into()).or_insert(0) += 1;
            }
            Some(Action::Match) if is("nearMiss", true) => add(&mut out.near_misses, 1),
            _ => {}
        }
    }
    out.attempts = out.applied + out.failed_verify;
    if out.attempts > 0 {
        out.wrong_apply_rate = (f64::from(out.failed_verify + out.reverted) / f64::from(out.attempts)).min(1.0);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use indexmap::IndexMap;

    fn summary(events: &[Event]) -> RecipeMetrics {
        summarize(events.iter().map(Logged::from))
    }

    fn exact(outcome: Outcome, written: usize) -> Option<Event> {
        replay("a", outcome, 1, &Run { written: &[&"x".repeat(written)], ..Run::default() })
    }

    #[test]
    fn an_exact_replay_saves_a_call_and_what_it_wrote() {
        let event = exact(Outcome::Applied, 400).unwrap();
        assert_eq!(
            serde_json::to_value(&event).unwrap(),
            serde_json::json!({
                "action": "recipe_replay", "resourceId": "a", "isSuccess": true,
                "counts": { "files": 1, "llmCallsAvoided": 1, "tokensSaved": 100, "slotReplays": 0 },
                "details": { "status": "applied", "mode": "exact", "slotted": false }
            })
        );
        let made = summary(&[event]);
        assert_eq!((made.attempts, made.applied, made.llm_calls_avoided, made.tokens_saved, made.wrong_apply_rate), (1, 1, 1, 100, 0.0));
        let failed = summary(&[exact(Outcome::FailedVerify, 400).unwrap()]);
        assert_eq!((failed.attempts, failed.failed_verify, failed.llm_calls_avoided, failed.tokens_saved, failed.wrong_apply_rate), (1, 1, 0, 0, 1.0));
    }

    #[test]
    fn a_later_revert_is_a_wrong_apply() {
        let applied = || exact(Outcome::Applied, 40).unwrap();
        let made = summary(&[applied(), applied(), applied(), exact(Outcome::FailedVerify, 0).unwrap(), revert("a")]);
        assert_eq!((made.attempts, made.wrong_apply_rate, made.tokens_saved), (4, 0.5, 30));
    }

    #[test]
    fn an_adapted_recipe_pays_for_its_reply() {
        let (written, reply) = ("x".repeat(400), "y".repeat(80));
        let event = replay("a", Outcome::Applied, 1, &Run { written: &[&written], adapt_reply: Some(&reply), is_slotted: false }).unwrap();
        assert_eq!((&event.counts["llmCallsAvoided"], &event.counts["tokensSaved"]), (&0.into(), &80.into()));
        for outcome in [Outcome::Refused, Outcome::Drifted, Outcome::FailedApply] {
            assert_eq!(exact(outcome, 40), None);
        }
    }

    #[test]
    fn slots_skips_and_near_misses_are_counted() {
        let made = summary(&[
            replay("a", Outcome::Applied, 1, &Run { is_slotted: true, ..Run::default() }).unwrap(),
            capture(None, Some("no_mutation")),
            capture(None, Some("no_oracle")),
            capture(Some("a"), None),
            matched(false, Some(("Create Button", 0.62))),
            matched(true, Some(("Create Button", 1.0))),
            matched(false, None),
        ]);
        assert_eq!((made.slot_replays, made.skips, made.near_misses), (Some(1), Some(2), Some(1)));
        assert_eq!(made.skip_reasons, Some(IndexMap::from([("no_mutation".into(), 1), ("no_oracle".into(), 1)])));
        let (none, other) = (Map::new(), Logged { action: "create", counts: &Map::new(), details: &Map::new() });
        assert_eq!(summarize([other, Logged { action: "recipe_replay", counts: &none, details: &none }]).attempts, 0);
    }
}
