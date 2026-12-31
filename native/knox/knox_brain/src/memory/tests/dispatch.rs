// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The answers of the memory tool are those of 2.x.

use super::*;
use crate::testing::fixture;
use fancy_regex::Regex;
use knox_util::testing::like_fixture;
use serde::Deserialize;
use std::path::Path;

#[derive(Deserialize)]
struct Call {
    action: String,
    args: Value,
    answer: Option<String>,
    error: Option<String>,
    events: Vec<(String, Value)>,
}

/// Times, sizes and the folder of the test, as the recorder wrote them.
fn masked(text: &str, dir: &Path) -> String {
    let rules =
        [(r"\d{4}-\d\d-\d\d[T ]\d\d:\d\d:\d\d(?:\.\d+Z?)?Z?", "<time>"), (r"[\d.]+ KB", "<size> KB"), (r"\d{4}-\d\d-\d\d", "<day>"), (r"\d{10,}", "<ms>")];
    let rules = rules.into_iter().chain([(r"Fragmentation: [\d.]+%", "Fragmentation: <part>%")]);
    // The answers of 2.x have `<dir>` already.
    rules.fold(like_fixture(text, dir, "<dir>"), |text, (rule, name)| Regex::new(rule).unwrap().replace_all(&text, name).into_owned())
}

/// Where an answer differs on purpose.
const BETTER: [(&str, &str, &str); 12] = [
    // 2.x said that they were never shown, to a model that had just read them.
    ("attribute", r#"{"id":1,"helpful":true"#, "Memory [mem:semantic:1] marked helpful."),
    ("attribute", r#"{"id":3,"helpful":true"#, "Memory [mem:semantic:3] marked helpful."),
    ("boost_memory", r#""helpful""#, "Memory #1 FSRS helpful — stability: 27.283, difficulty: 4.999"),
    ("boost_memory", r#""unused""#, "Memory #1 FSRS unused — stability: 27.283, difficulty: 4.999"),
    // The category that it really has.
    ("store", r#""nonsense""#, "Memory stored successfully (ID: 6). Category: fact, Title: \"Odd category\""),
    (
        "search_entities",
        "{}",
        "Entity search results for: \"\"\n  [#1] [service] ReportsBucket (confidence: 0.80, mentions: 1)\n    Where exports go\n  [#2] [module] ExportJob (confidence: 0.80, mentions: 1)",
    ),
    // 2.x took the last id of another table when the row was there already.
    ("tag", r#""exports""#, "Tag \"exports\" added to semantic#1 (ID: 4)"),
    ("add_to_collection", r#""collection_id":1"#, "Added semantic#1 to collection #1 (item ID: 1)"),
    // 2.x put an item without a memory into no collection.
    ("add_to_collection", "{}", "it needs memory_type"),
    ("add_edge", "999", "Entity #999 not found"),
    (
        "get_audit_log",
        "tag:added",
        "Audit Log (2 entries):\n  [<time>] tag:added → tag#4\n    id=4, memory_type=semantic, memory_id=1, tag=exports\n  [<time>] tag:added → tag#4\n    id=4, memory_type=semantic, memory_id=1, tag=exports",
    ),
    (
        "batch_store",
        "Two",
        "Batch Store:\n  Stored: 1 (IDs: 12)\n  Failed: 1\n  Errors:\n    ⚠ Failed to store \"Two\": Memory write blocked by security scanner (semantic.content):\n[critical] Instruction override attempt",
    ),
];

/// An error of the runtime or of SQLite that says nothing to a model; here it says what is missing.
fn is_internal(error: &str) -> bool {
    error.starts_with("Cannot read properties") || error.starts_with("SQLITE_CONSTRAINT")
}

/// Rows of the same second have no order in 2.x.
fn in_any_order(action: &str, answer: &str) -> Vec<String> {
    let mut lines: Vec<String> = answer.lines().map(str::to_owned).collect();
    if matches!(action, "list_sessions" | "get_audit_log") {
        lines.sort();
    }
    lines
}

#[tokio::test]
async fn answers_and_events_are_those_of_2x() {
    let app = App::new();
    let dir = app.dir.path().to_path_buf();
    let calls: Vec<Call> = fixture("turn/dispatch.json");
    let mut wrong = Vec::new();
    for Call { action, args, answer, error, events } in calls {
        let (given, at) = (|name: &str| args[name].as_str().unwrap_or_default(), format!("{action} {args}"));
        let result = match &*action {
            "@track" => app.open_session(given("id"), given("title"), given("dir")).map(|()| String::new()),
            "@message" => app.record_message(&NewMessage::new(given("id"), given("role"), given("content"))).map(|id| id.unwrap().to_string()),
            _ => app.dispatch(&action, args.as_object().unwrap().clone()).await,
        };
        let is_error = result.is_err();
        let (is, was) = (masked(&result.unwrap_or_else(|error| error.to_string()), &dir), masked(answer.as_ref().or(error.as_ref()).unwrap(), &dir));
        let better = BETTER.iter().find(|(of, part, _)| *of == action && at.contains(part)).map(|(_, _, answer)| *answer);
        let is_right = match (&*action, better) {
            // The names of the fields are those of `knox_types`.
            ("get_phase_status" | "get_effective_context", _) => same_figures(&is, &was),
            (_, Some(better)) => is == better,
            // It is about the conversation that is open, and not about every project.
            ("build_context", _) if args == json!({}) => is.starts_with("<memory-context>") && is.contains("Session: Export job"),
            // A restore can be undone here, and says how.
            ("rollback_checkpoint", _) if !is_error => is.split_once('\n').unwrap().0 == was,
            // The list of actions is shorter here.
            _ if was.starts_with("Unknown action") => is.split_once(". ").unwrap().0 == was.split_once(". ").unwrap().0,
            _ if is_internal(&was) => is_error && !is_internal(&is) && !is.contains("constraint"),
            _ => is_error == error.is_some() && in_any_order(&action, &is) == in_any_order(&action, &was),
        };
        if !is_right {
            wrong.push(format!("{at}\n   is {is:?}\n  was {was:?}"));
        }
        let told: Vec<(String, Value)> =
            app.events().into_iter().map(|(name, data)| (name.to_owned(), serde_json::from_str(&masked(&data.to_string(), &dir)).unwrap())).collect();
        let names = |events: &[(String, Value)]| events.iter().map(|(name, _)| name.clone()).collect::<Vec<_>>();
        let is_same = match &*action {
            // 2.x told of a procedure and of an item that are not there.
            "execute_procedure" if is.contains("not found") => told.is_empty(),
            "add_to_collection" if is_error => told.is_empty(),
            // Nothing is answered from a cache.
            "recall" => names(&told) == names(&events) && ["semantic_count", "episodic_count"].iter().all(|name| told[0].1[*name] == events[0].1[*name]),
            _ if better.is_some() || args["id"].is_string() => names(&told) == names(&events),
            _ => told == events,
        };
        if !is_same {
            wrong.push(format!("{at}\n   told {told:?}\n  2.x told {events:?}"));
        }
    }
    assert!(wrong.is_empty(), "{} differ:\n{}", wrong.len(), wrong.join("\n"));
}

/// Every figure that both have is the same.
fn same_figures(is: &str, was: &str) -> bool {
    let (is, was): (Value, Value) = (serde_json::from_str(&is.replace("<ms>", "0")).unwrap(), serde_json::from_str(&was.replace("<ms>", "0")).unwrap());
    // 2.x counted phases that do not exist, and noted what its health check found. Here only a sleep does. And more praise counts here.
    let own = ["rec_rolling", "last_completed", "phase_counts", "background_sleep_active", "routed_model", "cycle_invariant_met", "freshness_invariant_met"];
    is.as_object().unwrap().iter().filter(|(name, _)| !own.contains(&name.as_str())).all(|(name, value)| was.get(name) == Some(value))
}

#[test]
fn an_unknown_action_is_answered_with_those_that_there_are() {
    let app = App::new();
    let answer = app.act("nonsense", &Map::new()).unwrap();
    let (_, listed) = answer.split_once("Available actions: ").unwrap();
    // These ask a model or wait for something.
    let waits = ["consolidate", "rollback_checkpoint", "llm_extract_entities", "llm_summarize_session", "llm_evaluate_importance", "llm_post_action_memory"];
    for action in listed.split(", ").filter(|action| !waits.contains(action)) {
        let told = app.act(action, &Map::new()).unwrap_or_else(|error| error.to_string());
        assert!(!told.starts_with("Unknown action"), "{action}");
    }
}
