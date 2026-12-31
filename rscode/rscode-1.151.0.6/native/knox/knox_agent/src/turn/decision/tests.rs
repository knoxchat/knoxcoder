// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use crate::testing::fixture;
use knox_brain::recipes::{Recipe, Slot, Step};
use serde::Deserialize;
use serde_json::json;

fn recipe(status: Status, scope: Scope, title: &str, slots: usize, is_command: bool) -> Recipe {
    let slot: Slot = serde_json::from_value(json!({"name": "x", "kind": "identifier"})).unwrap();
    let step: Step = serde_json::from_value(json!({"kind": "command", "command": "npm test"})).unwrap();
    let mut recipe = Recipe {
        id: "a".repeat(64),
        status,
        scope,
        title: title.into(),
        intent_fingerprint: "finger".into(),
        slots: vec![slot; slots],
        steps: if is_command { vec![step] } else { Vec::new() },
        ..Default::default()
    };
    (recipe.stats.ok, recipe.stats.reverted) = (5, 0);
    recipe
}

fn verified() -> Match {
    found(recipe(Status::Verified, Scope::Project, "t", 0, false))
}

fn found(recipe: Recipe) -> Match {
    Match { recipe, score: 1.0, reason: Reason::FingerprintExact, why: String::new(), similarity: 1.0, fusion: 0.0, overlap: 0.0, replayable: true }
}

fn failure(reason: &str) -> Failure {
    Failure { precondition: serde_json::from_value(json!({"kind": "framework", "value": "react"})).unwrap(), reason: reason.into() }
}

/// A recipe that fits, with everything checked.
fn input(matched: &Match) -> Input<'_> {
    Input { matched: Some(matched), failures: Some(&[]), auto_replay: AutoReplay::Exact, ..Default::default() }
}

fn assert_decides(input: &Input<'_>, mode: Mode, asks: bool, why: &str) {
    let decision = decide(input);
    assert_eq!((decision.mode, decision.needs_confirmation), (mode, asks), "{}", decision.why);
    assert!(decision.why.contains(why), "{}", decision.why);
}

#[test]
fn without_a_verified_recipe_a_model_writes() {
    assert_decides(&Input::default(), Mode::Generate, false, "no verified recipe");
    let candidate = found(recipe(Status::Candidate, Scope::Project, "t", 0, false));
    assert_decides(&input(&candidate), Mode::Generate, false, "not verified");
    let poor = Match { score: 0.1, replayable: false, ..verified() };
    assert_decides(&input(&poor), Mode::Generate, false, "0.1 is too low");
}

#[test]
fn a_recipe_is_only_a_hint_when_a_replay_is_off_or_unsafe() {
    let exact = verified();
    assert_decides(&Input { auto_replay: AutoReplay::Off, ..input(&exact) }, Mode::Suggest, false, "off");
    let similar = Match { score: 0.6, replayable: false, reason: Reason::FingerprintSimilar, similarity: 0.62, ..verified() };
    assert_decides(&input(&similar), Mode::Suggest, false, "similar to \"t\", 62% overlap, not reused");
    let missing = [failure("required file a.ts does not exist")];
    assert_decides(&Input { failures: Some(&missing), ..input(&exact) }, Mode::Suggest, false, "a.ts");
    assert_decides(&Input { failures: None, ..input(&exact) }, Mode::Suggest, false, "not checked");
    assert_decides(&Input { recent_reverts: 2, ..input(&exact) }, Mode::Suggest, false, "reverted 2x");
    let global = found(recipe(Status::Verified, Scope::Global, "t", 0, false));
    let missing = [failure("framework react not detected")];
    assert_eq!(decide(&Input { failures: Some(&missing), ..input(&global) }).why, "global recipe refused (framework react not detected)");
}

#[test]
fn the_same_request_runs_without_a_question() {
    let exact = verified();
    assert_decides(&input(&exact), Mode::Exact, false, "used 5x, 0 reverts");
    assert_decides(&Input { auto_replay: AutoReplay::Ask, ..input(&exact) }, Mode::Exact, true, "");
    assert_decides(&Input { is_hard: true, ..input(&exact) }, Mode::Exact, false, "");
    let with_slot = found(recipe(Status::Verified, Scope::Project, "t", 1, false));
    assert_decides(&input(&with_slot), Mode::Exact, false, "slots filled");
}

#[test]
fn whatever_differs_needs_a_question() {
    let slots = found(recipe(Status::Verified, Scope::Project, "t", 1, false));
    let with = |unfilled, guessed, changed| Input { slots: SlotState { unfilled, guessed, changed }, ..input(&slots) };
    assert_decides(&with(1, 0, 0), Mode::Exact, true, "1 slot need values");
    assert_decides(&with(0, 1, 0), Mode::Exact, true, "inferred");
    assert_decides(&with(0, 0, 1), Mode::Exact, true, "slots filled");
    let exact = verified();
    assert_decides(&Input { drift: Drift::Mergeable, ..input(&exact) }, Mode::Exact, true, "clean merge");
    assert_decides(&Input { composed: 2, ..input(&exact) }, Mode::Exact, true, "2 disjoint recipes will run in sequence");
    assert_decides(&Input { replayable: 2, ..input(&exact) }, Mode::Exact, true, "2 recipes match");
    let command = found(recipe(Status::Verified, Scope::Project, "t", 0, true));
    assert_decides(&input(&command), Mode::Exact, true, "command recipe");
}

#[test]
fn a_recipe_is_adapted_only_when_the_user_wants_it() {
    let exact = verified();
    let similar = Match { score: 0.9, reason: Reason::FingerprintSimilarFusion, ..verified() };
    for input in [Input { drift: Drift::Changed, ..input(&exact) }, input(&similar)] {
        assert_decides(&input, Mode::Suggest, false, "adapt is off");
        assert_decides(&Input { auto_replay: AutoReplay::Adapt, ..input.clone() }, Mode::Adapt, true, "");
        assert_decides(&Input { auto_replay: AutoReplay::Adapt, is_hard: true, ..input }, Mode::Suggest, false, "too risky");
    }
}

#[derive(Debug, Deserialize)]
struct Case {
    status: Status,
    scope: Scope,
    title: String,
    slots: usize,
    command: bool,
    score: f64,
    exact: bool,
    similarity: f64,
    replayable: bool,
    auto: String,
    failures: Option<Vec<String>>,
    hard: bool,
    unfilled: usize,
    guessed: usize,
    changed: usize,
    drift: String,
    reverts: i64,
    replays: usize,
    composed: usize,
}

#[test]
fn decides_like_2x() {
    #[derive(Deserialize)]
    struct Cases {
        decisions: Vec<(Case, String, String, bool)>,
    }
    for (case, mode, why, asks) in fixture::<Cases>("turn.json").decisions {
        let mut recipe = recipe(case.status, case.scope, &case.title, case.slots, case.command);
        (recipe.stats.ok, recipe.stats.reverted) = (4, 1);
        let reason = if case.exact { Reason::FingerprintExact } else { Reason::FingerprintSimilar };
        let matched = Match { score: case.score, reason, similarity: case.similarity, replayable: case.replayable, ..found(recipe) };
        let failures: Option<Vec<Failure>> = case.failures.as_ref().map(|reasons| reasons.iter().map(|reason| failure(reason)).collect());
        let decision = decide(&Input {
            matched: Some(&matched),
            failures: failures.as_deref(),
            is_hard: case.hard,
            auto_replay: AutoReplay::parse(&case.auto),
            slots: SlotState { unfilled: case.unfilled, guessed: case.guessed, changed: case.changed },
            drift: match case.drift.as_str() {
                "none" => Drift::None,
                "merge" => Drift::Mergeable,
                _ => Drift::Changed,
            },
            recent_reverts: case.reverts,
            replayable: case.replays,
            composed: case.composed,
        });
        assert_eq!((decision.mode.as_str(), &decision.why, decision.needs_confirmation), (&*mode, &why, asks), "{case:?}");
    }
}
