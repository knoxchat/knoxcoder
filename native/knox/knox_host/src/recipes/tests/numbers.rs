// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! From the events of the recipes to the numbers of the dashboard (MC-71, `metrics.test.ts`).

use super::super::audit_event;
use indexmap::IndexMap;
use knox_brain::recipes::metrics::{self, Event, Run, capture, matched, revert};
use knox_brain::recipes::replay::Outcome;
use knox_brain::self_improve::health::Audit;
use knox_checkpoints::engine::dashboard;
use knox_checkpoints::store::audit;
use knox_types::protocol::host::RecipeMetrics;
use knox_util::testing::TempDir;
use serde_json::{Map, Value};

fn summary(events: Vec<Event>) -> RecipeMetrics {
    dashboard::recipes(&events.into_iter().map(audit_event).collect::<Vec<_>>())
}

fn exact(outcome: Outcome, written: usize) -> Event {
    metrics::replay("a", outcome, 1, &Run { written: &[&"x".repeat(written)], ..Run::default() }).unwrap()
}

#[test]
fn an_exact_replay_saves_a_call_and_what_it_wrote() {
    let made = summary(vec![exact(Outcome::Applied, 400)]);
    assert_eq!((made.attempts, made.applied, made.llm_calls_avoided, made.tokens_saved, made.wrong_apply_rate), (1, 1, 1, 100, 0.0));
    let failed = summary(vec![exact(Outcome::FailedVerify, 400)]);
    assert_eq!((failed.attempts, failed.failed_verify, failed.llm_calls_avoided, failed.tokens_saved, failed.wrong_apply_rate), (1, 1, 0, 0, 1.0));
}

#[test]
fn a_later_revert_is_a_wrong_apply() {
    let applied = || exact(Outcome::Applied, 40);
    let made = summary(vec![applied(), applied(), applied(), exact(Outcome::FailedVerify, 0), revert("a")]);
    assert_eq!((made.attempts, made.wrong_apply_rate, made.tokens_saved), (4, 0.5, 30));
}

#[test]
fn slots_skips_and_near_misses_are_counted() {
    let made = summary(vec![
        metrics::replay("a", Outcome::Applied, 1, &Run { is_slotted: true, ..Run::default() }).unwrap(),
        capture(None, Some("no_mutation")),
        capture(None, Some("no_oracle")),
        capture(Some("a"), None),
        matched(false, Some(("Create Button", 0.62))),
        matched(true, Some(("Create Button", 1.0))),
        matched(false, None),
    ]);
    assert_eq!((made.slot_replays, made.skips, made.near_misses), (Some(1), Some(2), Some(1)));
    assert_eq!(made.skip_reasons, Some(IndexMap::from([("no_mutation".into(), 1), ("no_oracle".into(), 1)])));
}

/// The audit log of 2.x is counted as 2.x did.
#[test]
fn logs_of_2x_give_the_same_numbers() {
    let all: Value = serde_json::from_str(include_str!("../../../../knox_brain/tests/fixtures/recipes/shared.json")).unwrap();
    let rows = all["summaries"].as_array().unwrap();
    assert!(!rows.is_empty());
    for row in rows {
        let map = |value: &Value| value.as_object().cloned().unwrap_or_else(Map::new);
        let events = row["events"].as_array().unwrap().iter().map(|event| audit::Event {
            counts: map(&event["counts"]),
            details: map(&event["details"]),
            ..audit::Event::success(serde_json::from_value(event["action"].clone()).unwrap())
        });
        let made = serde_json::to_value(dashboard::recipes(&events.collect::<Vec<_>>())).unwrap();
        for (name, expected) in row["summary"].as_object().unwrap() {
            let same = match (expected.as_f64(), made[name].as_f64()) {
                (Some(expected), Some(made)) => (expected - made).abs() < 1e-12,
                _ => made[name] == *expected,
            };
            assert!(same, "{name}: {} instead of {expected}", made[name]);
        }
    }
}

/// The report about recipes reads the same log (`recipeHealthLoad.test.ts`).
#[test]
fn a_report_reads_the_log() {
    let store = TempDir::new("recipe-log");
    let audit = |lines: &[(&str, &str)]| {
        let line = |(action, details): &(&str, &str)| {
            format!(r#"{{"timestamp":"2026-01-01T00:00:00.000Z","action":"{action}","userId":"m","outcome":"success","details":{details}}}"#)
        };
        let mut lines: Vec<String> = lines.iter().map(line).collect();
        lines.insert(1, "not-json".into());
        std::fs::write(audit::log_path(store.path()), lines.join("\n")).unwrap();
        Audit::from(dashboard::recipes(&audit::read(store.path()).unwrap()))
    };
    let found = audit(&[
        ("recipe_capture", r#"{"captured":false,"reason":"secret_detected"}"#),
        ("recipe_capture", r#"{"captured":true}"#),
        ("recipe_match", r#"{"replayable":false,"nearMiss":true}"#),
    ]);
    let expected = Audit { skips: 1, skip_reasons: [("secret_detected".to_owned(), 1)].into(), near_misses: 1, wrong_apply_rate: None };
    assert_eq!(found, expected);
    assert_eq!(audit(&[("recipe_replay", r#"{"status":"failed_verify"}"#)]).wrong_apply_rate, Some(1.0));
}
