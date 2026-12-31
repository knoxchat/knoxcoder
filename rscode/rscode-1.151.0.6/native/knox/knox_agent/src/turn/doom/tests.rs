// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use crate::testing::fixture;
use crate::turn::testing::jev;
use serde::Deserialize;
use serde_json::json;

fn call(name: &str, args: Value, output: &str, ok: bool) -> DoomLoopCall {
    DoomLoopCall { name: name.into(), args: Some(args), output: Some(output.into()), ok: Some(ok), ..Default::default() }
}

fn edit(text: &str, file: &str) -> DoomLoopCall {
    call(tool::EDIT_FILE, json!({"filepath": file, "old_string": "x", "new_string": text}), "", true)
}

fn build(output: &str) -> DoomLoopCall {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    call(tool::BUILD, json!({"n": NEXT.fetch_add(1, Ordering::Relaxed)}), output, true)
}

fn ask(question: &str) -> DoomLoopCall {
    call(tool::ASK_USER, json!({"questions": [{"prompt": question}]}), "", true)
}

fn read(file: &str) -> DoomLoopCall {
    call(tool::READ_FILE, json!({"filepath": file}), "", true)
}

fn failed_search(query: &str, timeout: u32) -> DoomLoopCall {
    call(tool::EXACT_SEARCH, json!({"query": query, "timeout": timeout}), "Tool call failed: no hits", false)
}

fn patch(from: &str, to: &str) -> DoomLoopCall {
    let patch = format!("*** Begin Patch\n*** Update File: a.ts\n@@\n-{from}\n+{to}\n*** End Patch");
    call(tool::APPLY_PATCH, json!({"patch": patch}), "", true)
}

fn hit(calls: &[DoomLoopCall]) -> Option<(Kind, usize)> {
    DoomLoop::new(Some(3)).with_calls(calls).detect().map(|hit| (hit.kind, hit.count))
}

#[test]
fn an_edit_starts_the_count_of_equal_calls_anew() {
    let read = || read("a.ts");
    assert_eq!(hit(&[read(), read(), read()]), Some((Kind::Repeat, 3)));
    assert_eq!(hit(&[read(), read(), read(), edit("1", "a.ts"), read(), read()]), None);
}

#[test]
fn a_file_that_goes_back_and_forth_is_a_loop() {
    let edits = |edits: [(&str, &str); 4]| hit(&edits.map(|(text, file)| edit(text, file))).map(|hit| hit.0);
    assert_eq!(edits([("A", "a"), ("B", "a"), ("A", "a"), ("B", "a")]), Some(Kind::OscillatingEdit));
    assert_eq!(edits([("A", "a"), ("B", "a"), ("C", "a"), ("D", "a")]), None);
    assert_eq!(edits([("A", "x"), ("B", "y"), ("A", "x"), ("B", "y")]), None);
    assert_eq!(hit(&[patch("x", "y"), patch("y", "x"), patch("x", "y"), patch("y", "x")]).unwrap().0, Kind::OscillatingEdit);
    assert_eq!(hit(&[patch("a", "b"), patch("b", "c"), patch("c", "d"), patch("d", "e")]), None);
}

#[test]
fn the_same_errors_after_edits_are_a_loop() {
    let error = "src/a.c:10:5: error: 'foo' undeclared";
    let edit = |text| edit(text, "a.ts");
    assert_eq!(hit(&[build(error), edit("1"), build(error), edit("2"), build(error)]).unwrap().0, Kind::OracleStuck);
    let clean = "Build diagnostics: 0 error(s)\n";
    assert_eq!(hit(&[build(error), build(error), build(clean), build(error), build(error)]), None);
    let progress = [build("a.c:1:1: error: one"), edit("1"), build("a.c:2:1: error: two"), edit("2"), build("a.c:3:1: error: three")];
    assert_eq!(hit(&progress), None);
}

#[test]
fn asking_the_user_again_is_a_loop() {
    assert_eq!(hit(&[ask("Which runtime?"), ask("Which runtime?")]), Some((Kind::RepeatQuestion, 2)));
    assert_eq!(hit(&[ask("one"), ask("two")]), None);
}

#[test]
fn closing_the_steps_of_a_plan_is_no_loop() {
    let complete = || call(tool::PLAN, json!({"action": "complete"}), "Plan updated. 1 remaining / 5 total.", true);
    assert_eq!(hit(&[complete(), complete(), complete(), complete()]), None);
}

#[test]
fn the_same_failure_with_trivial_changes_is_a_loop_later() {
    let edit = |text| edit(text, "a.ts");
    let mut calls = vec![failed_search("copy_to_user", 1), edit("1"), failed_search("copy_to_user", 2), edit("2"), failed_search("copy_to_user", 3)];
    assert_eq!(hit(&calls), None);
    calls.extend([edit("3"), failed_search("copy_to_user", 4)]);
    assert_eq!(hit(&calls), Some((Kind::SameStrategy, 4)));
    let others = ["copy_to_user", "copy_from_user", "memcpy", "memmove"].map(|query| [failed_search(query, 1), edit(query)]).concat();
    assert_eq!(hit(&others), None);
}

#[derive(Deserialize)]
struct Cases {
    calls: Vec<DoomLoopCall>,
    cases: Vec<(Option<u32>, Vec<usize>, Option<(String, usize, Option<String>)>)>,
    texts: Vec<(String, Option<String>, String, String)>,
}

#[test]
fn finds_what_2x_finds() {
    let Cases { calls, cases, .. } = fixture("doom_loop.json");
    assert!(cases.len() > 500);
    for (threshold, indexes, expected) in cases {
        let calls: Vec<&DoomLoopCall> = indexes.iter().map(|index| &calls[*index]).collect();
        let found = DoomLoop::new(threshold).with_calls(calls.iter().copied()).detect();
        let found = found.map(|hit| (hit.kind.as_str().to_string(), hit.count, hit.tool_name));
        assert_eq!(found, expected, "threshold {threshold:?}: {calls:#?}");
    }
}

#[test]
fn says_what_2x_says() {
    let kinds = [Kind::Repeat, Kind::FailStreak, Kind::SameStrategy, Kind::OscillatingEdit, Kind::OracleStuck, Kind::PlanStuck, Kind::RepeatQuestion];
    for (kind, tool_name, blocked, summary) in fixture::<Cases>("doom_loop.json").texts {
        let hit = Hit { kind: *kinds.iter().find(|known| known.as_str() == kind).unwrap(), count: 3, tool_name };
        assert_eq!(hit.blocked_message(), blocked);
        assert_eq!(hit.summary_instruction(), summary);
    }
}

#[test]
fn a_waiting_call_counts() {
    let args = json!({"filepath": "a.ts"});
    let doom = DoomLoop::new(Some(3)).with_calls(&[read("a.ts"), read("a.ts")]);
    assert_eq!(doom.detect(), None);
    assert_eq!(doom.detect_with(&[Pending { name: tool::READ_FILE, args: &args }]).unwrap().kind, Kind::Repeat);
    assert_eq!(DoomLoop::new(None).with_calls(&[read("a.ts"), read("a.ts"), read("a.ts")]).detect(), None);
}

#[tokio::test]
async fn jev_is_asked_when_the_rules_find_nothing() {
    let answers = json!({"repeating_failed_strategy": {"type": "noul", "noul": 0.91}, "progress_made": {"type": "noul", "noul": 0.12}});
    let (jev, asked) = jev(answers);
    let cancel = CancellationToken::new();
    let detect =
        async |threshold, calls: &[DoomLoopCall]| DoomLoop::new(threshold).with_calls(calls).detect_with_jev(Some(&jev), "find it", &cancel).await.unwrap();

    let equal = [failed_search("copy_to_user", 1), failed_search("copy_to_user", 1), failed_search("copy_to_user", 1)];
    assert_eq!(detect(Some(3), &equal).await.unwrap().kind, Kind::Repeat);
    assert_eq!(asked.count(), 0);

    let found = |query: &str| call(tool::EXACT_SEARCH, json!({"query": query}), "hits", true);
    let reworded = [failed_search("copy_to_user", 1), found("copy to user"), found("copy_from_user")];
    assert_eq!(detect(None, &reworded).await, None);
    assert_eq!(asked.count(), 0);
    let hit = detect(Some(3), &reworded).await.unwrap();
    assert_eq!((hit.kind, hit.tool_name.as_deref()), (Kind::SameStrategy, Some(tool::EXACT_SEARCH)));
    assert_eq!(asked.count(), 1);
}
