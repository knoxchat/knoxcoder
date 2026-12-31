// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use crate::pipeline::attention;
use crate::retrieval::item::{InjectedMemoryItem, ItemKind};
use crate::retrieval::query::RetrievalQuery;
use crate::text::words::Intent;
use serde_json::json;

const W: u64 = 128_000;
const T0: i64 = 1_760_000_000_000;

fn config() -> MemoryConfig {
    MemoryConfig { working_memory_max_slots: 7.0, working_memory_decay_rate: 0.0, ..MemoryConfig::default() }
}

fn holding(items: &[(&str, &str, f64)]) -> WorkingMemory {
    let mut memory = WorkingMemory::new(&config(), W);
    for (id, content, relevance) in items {
        memory.add(id, content, Source::Semantic, *relevance, None);
    }
    memory
}

fn relevance(memory: &mut WorkingMemory, id: &str) -> Option<f64> {
    memory.items().iter().find(|item| item.id == id).map(|item| item.relevance)
}

const TASK_A: (&str, &str, f64) = ("task-a", "oauth jwt refresh token design", 0.9);

#[test]
fn a_question_lowers_what_it_passes_by_until_it_drops_out() {
    let mut memory = holding(&[("task-a", "oauth jwt refresh token design", 0.35), ("b", "readme badges shields layout", 0.4)]);
    memory.attend("update the README badges", &config());
    assert_eq!(relevance(&mut memory, "task-a"), None);
    assert!(relevance(&mut memory, "b").unwrap() > 0.4);
}

#[test]
fn a_follow_up_without_words_changes_nothing() {
    let mut memory = holding(&[TASK_A]);
    memory.attend("continue", &config());
    memory.attend("ok", &config());
    assert_eq!(relevance(&mut memory, "task-a"), Some(0.9));
}

#[test]
fn the_prompt_gets_what_is_relevant_enough_and_shares_a_word() {
    let mut memory = holding(&[("weak", "oauth jwt leftover", 0.3), ("strong", "readme badges layout", 0.8)]);
    assert_eq!(memory.context("", &config()).unwrap(), "=== Active Working Memory ===\n[semantic|rel:0.80] readme badges layout");
    let mut memory = holding(&[TASK_A]);
    assert_eq!(memory.context("update the README badges", &config()), None);
    assert!(memory.context("oauth jwt refresh", &config()).unwrap().ends_with("rel:0.90] oauth jwt refresh token design"));
}

#[test]
fn the_question_of_the_turn_is_not_said_twice() {
    let mut memory = holding(&[TASK_A]);
    memory.add(CURRENT_TURN, "now update the README badges", Source::User, 0.7, None);
    assert_eq!(memory.context("readme badges", &config()), None);
    assert!(!memory.context("oauth", &config()).unwrap().contains("README"));
    memory.add("tool", "a result", Source::Tool, 0.7, None);
    memory.end_call();
    assert_eq!(memory.items().iter().map(|item| item.id.as_str()).collect::<Vec<_>>(), ["task-a"]);
}

#[test]
fn a_new_task_starts_empty_and_a_follow_up_keeps_what_it_is_about() {
    let query = |text: &str, intent| RetrievalQuery { text: text.into(), intent, words: Vec::new(), fts: None };
    let mut memory = holding(&[TASK_A]);
    attention::focus(&mut memory, "continue", &query("oauth jwt refresh", Intent::Continuation), &config());
    assert!(relevance(&mut memory, "task-a").unwrap() > 0.9);
    attention::focus(&mut memory, "now update the README badges", &query("", Intent::NewTask), &config());
    assert!(memory.items().is_empty());
}

#[test]
fn there_is_one_slot_for_the_message_however_weak_it_is() {
    let mut memory = holding(&[]);
    for message in ["URGENT CRITICAL: oauth jwt now!!!", "URGENT CRITICAL: readme badges now!!!"] {
        attention::hold(&mut memory, message, &attention::weigh(message, "user"));
    }
    let items = memory.items();
    assert_eq!((items.len(), items[0].id.as_str()), (1, CURRENT_TURN));
    assert!(items[0].content.contains("readme badges"));
    let mut memory = holding(&[]);
    attention::hold(&mut memory, "hello", &attention::weigh("hello", ""));
    assert_eq!(memory.items().len(), 1);
}

/// Only a title with evidence raises what is held.
#[test]
fn what_failed_the_gate_is_not_looked_at_again() {
    let shown = |kind, title: &str, reason: &str| InjectedMemoryItem { kind, title: title.into(), reason: reason.into(), ..InjectedMemoryItem::default() };
    let mut memory = holding(&[TASK_A]);
    let items = [
        shown(ItemKind::Semantic, "unrelated xyzzzz nomatch", "no-evidence"),
        shown(ItemKind::Working, "Working memory", "Active scratchpad for this session"),
    ];
    attention::look_at_shown(&mut memory, &items, &config());
    assert_eq!(relevance(&mut memory, "task-a"), Some(0.9));
    let mut memory = holding(&[("task-a", TASK_A.1, 0.5)]);
    attention::look_at_shown(&mut memory, &[shown(ItemKind::Semantic, "oauth jwt refresh", "lexical: oauth, jwt")], &config());
    assert!(relevance(&mut memory, "task-a").unwrap() > 0.5);
}

/// The least relevant one goes first, whatever its age, and the slot count and the tokens are both a limit.
#[test]
fn what_matters_least_makes_room() {
    let mut memory = WorkingMemory::new(&MemoryConfig { working_memory_max_slots: 2.0, ..config() }, W);
    for (id, relevance) in [("a", 0.9), ("b", 0.3), ("c", 0.5)] {
        memory.add(id, id, Source::Tool, relevance, None);
    }
    assert_eq!(memory.items().iter().map(|item| item.id.clone()).collect::<Vec<_>>(), ["a", "c"]);
    memory.token_budget = 10.0;
    memory.add("d", &"x".repeat(36), Source::Tool, 0.1, None);
    assert_eq!(memory.items().iter().map(|item| item.id.clone()).collect::<Vec<_>>(), ["a", "d"]);
}

/// It fades with time, also while the app is closed, and is read and written in the form of 2.x.
#[test]
fn it_is_saved_and_fades_while_nobody_looks() {
    clock::set_for_test(Some(T0));
    let config = MemoryConfig { working_memory_decay_rate: 0.001, ..config() };
    let mut memory = WorkingMemory::new(&config, W);
    memory.add("keep", "oauth jwt", Source::User, 0.9, json!({ "role": "user" }).as_object().cloned());
    memory.add("weak", "badges", Source::Episodic, 0.25, None);
    let saved = serde_json::to_value(memory.saved()).unwrap();
    assert_eq!(
        saved["items"][0],
        json!({ "id": "keep", "content": "oauth jwt", "source": "user", "relevance": 0.9, "added_at": T0, "last_refreshed": T0, "token_count": 3, "metadata": { "role": "user" } })
    );
    assert_eq!((saved["maxSlots"].as_f64(), saved["decayRate"].as_f64(), saved["serializedAt"].as_i64()), (Some(7.0), Some(0.001), Some(T0)));

    clock::set_for_test(Some(T0 + 100_000));
    let mut restored = WorkingMemory::restored(&config, W, serde_json::from_value(saved).unwrap());
    let items = restored.items();
    assert_eq!(items.len(), 1);
    assert!((items[0].relevance - 0.8).abs() < 1e-9);
    let stats = restored.stats();
    assert_eq!((stats.slot_count, stats.total_tokens, stats.oldest_item_age_ms), (1, 3, 100_000));
    clock::set_for_test(None);
}
