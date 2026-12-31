// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the Memory page shows, and which model a task gets.

use super::*;
use crate::graph;
use crate::health::Upkeep;
use crate::store::snapshots;
use crate::types::AddEntityInput;
use knox_types::protocol::brain::{EffectiveContext, MemoryLevel};
use knox_util::clock;

fn level<'a>(sizes: &'a EffectiveContext, id: &str) -> &'a MemoryLevel {
    sizes.memory_levels.iter().find(|level| level.id == id).unwrap()
}

/// MEM-08: what can be addressed is what is stored.
#[test]
fn buffers_and_the_graph_are_no_capacity() {
    let app = App::new();
    app.open("s");
    app.learn("s", "Stored leaf", "Addressable knowledge that belongs in C_addr as M4.");
    let before = app.effective_context().unwrap();
    assert!(before.c_addr > 0.0);

    app.take_in("the user is typing a long draft that must not become addressable storage", None).unwrap();
    app.inner
        .with_session("s", |session| session.memory.add("slot", "scratchpad tokens for this call", crate::pipeline::working_memory::Source::User, 0.9, None))
        .unwrap();
    graph::add(&app.db(), &AddEntityInput { name: "Channel entity".into(), ..AddEntityInput::default() }).unwrap();

    let after = app.effective_context().unwrap();
    assert_eq!(after.c_addr, before.c_addr);
    assert!(after.sensory_buffer_tokens.unwrap() > 0.0 && after.working_memory_tokens.unwrap() > 0.0);
    assert_eq!((before.graph_entity_count, after.graph_entity_count, after.graph_channel_size), (Some(0), Some(1), Some(1)));
    assert!(level(&after, "M1").tokens > 0.0 && ["M1", "M2"].iter().all(|id| level(&after, id).in_c_addr == Some(false)));
    let stored: f64 = after.memory_levels.iter().filter(|level| level.in_c_addr == Some(true)).map(|level| level.tokens).sum();
    assert_eq!(after.c_addr, stored);
}

#[test]
fn what_is_forgotten_is_not_addressable() {
    let app = App::new();
    app.open("s");
    app.learn("s", "Staging proxy", "The staging proxy listens on port 9100.");
    let one = app.effective_context().unwrap().c_addr;
    let id = app.learn("s", "Rate limiter", "The rate limiter uses a token bucket with a burst of forty requests.");
    assert!(app.effective_context().unwrap().c_addr > one);
    assert!(app.forget(id).unwrap());
    assert_eq!(app.effective_context().unwrap().c_addr, one);
}

#[tokio::test]
async fn the_last_prompt_and_its_citations_are_measured() {
    let app = App::new();
    app.open("s");
    let id = app.learn("s", "Rate limiter", "The rate limiter uses a token bucket with a burst of forty requests.");
    let new = app.effective_context().unwrap();
    assert_eq!((new.c_use, new.window_utilization, new.rec_rolling), (Some(0.0), Some(0.0), None));
    let window = MemoryWindow::new("m", Some(32_000), Some(4_000));
    app.build_context(&ContextRequest { window: Some(window), ..about("s", "what is the burst of the rate limiter?") }).unwrap();
    let answer = format!("The token bucket allows a burst of forty requests [mem:semantic:{id}].");
    app.finish_turn(&ended("s", "what is the burst of the rate limiter?", &answer)).await.unwrap();
    let used = app.effective_context().unwrap();
    assert!(used.c_use.unwrap() > 0.0);
    assert_eq!((used.last_context_max_tokens, used.rec_rolling), (Some(32_000.0), Some(1.0)));

    // The figures of a bench come first.
    std::fs::write(app.brain().path().with_file_name(crate::published_window::FILE_NAME), r#"{"rec":0.93,"h_0_85":120000,"sigma":0.04,"epsilon_b":null}"#)
        .unwrap();
    let published = app.effective_context().unwrap();
    assert_eq!((published.rec_rolling, published.h_0_85, published.sigma, published.epsilon_b), (Some(0.93), Some(120_000.0), Some(0.04), Some(None)));
}

/// The window is that of the model, and no setting.
#[test]
fn the_window_follows_the_model() {
    struct Models;
    impl Host for Models {
        fn window_of(&self, model: &str) -> MemoryWindow {
            MemoryWindow::new(model, Some(if model == "hard" { 200_000 } else { 16_000 }), Some(4_000))
        }
    }
    let app = App::with(Arc::new(Models));
    app.set_model(Some(Script::new([])));
    assert_eq!(app.effective_context().unwrap().w, Some(8192.0));
    for (key, model) in [("easy_model", "easy"), ("medium_model", "medium"), ("hard_model", "hard")] {
        app.set_config(key, model).unwrap();
    }
    let easy = app.route_task("hi", None, 0);
    assert_eq!((easy.model_id.as_str(), easy.w), ("easy", Some(16_000)));
    let hard = app.route_task(&"```rust\nfn a() {}\n```\n".repeat(80), None, 12);
    assert_eq!((hard.model_id.as_str(), hard.w), ("hard", Some(200_000)));
}

/// IMP-01, MEM-32, MEM-73.
#[test]
fn the_cycle_is_sound_until_a_budget_is_broken() {
    let app = App::new();
    app.open("s");
    app.prompt("s", "phase status test");
    let status = app.phase_status();
    assert!(status.last_completed.is_some());
    assert!(status.budget_invariant_met && status.reachability_invariant_met && status.losslessness_invariant_met && status.cycle_invariant_met);
    app.brain().note_budget(crate::invariants::Budget::of(5_000.0, 4_000.0, 1_000.0), Some("s")).unwrap();
    let status = app.phase_status();
    assert!(!status.budget_invariant_met && !status.cycle_invariant_met);
}

/// `memoryToolActive`.
#[test]
fn the_tool_is_offered_once_there_is_something_to_remember() {
    let app = App::new();
    let start = clock::now_ms();
    clock::set_for_test(Some(start));
    assert!(!app.is_worth_offering());
    app.open("s");
    let id = app.learn("s", "Staging proxy", "The staging proxy listens on port 9100.");
    assert!(!app.is_worth_offering(), "it is not asked again at once");
    clock::set_for_test(Some(start + 61_000));
    assert!(app.is_worth_offering());
    app.forget(id).unwrap();
    assert!(app.is_worth_offering());
    clock::set_for_test(None);
}

/// REL-20.
#[test]
fn settings_hold_at_once() {
    let app = App::new();
    app.open("s");
    app.record_message(&NewMessage::new("s", "user", "The staging proxy listens on port 9100.")).unwrap();
    app.set_config("topic_shift_jaccard", "0.42").unwrap();
    app.set_config("wm_mismatch_decay", "0.4").unwrap();
    let config = app.brain().config();
    assert_eq!((config.topic_shift_jaccard, config.wm_mismatch_decay), (0.42, 0.4));
    assert_eq!(app.held("s").len(), 1);
    app.set_config("working_memory_token_budget", "50000").unwrap();
    assert!(app.held("s").is_empty());
    assert_eq!(app.effective_context().unwrap().working_memory_budget, Some(50_000.0));
}

#[test]
fn upkeep_sees_what_the_turns_do() {
    let TestBrain { dir: _dir, brain } = TestBrain::new();
    let brain = Arc::new(brain);
    let care = Arc::new(Upkeep::new(brain.clone()));
    let memory = Memory::with(brain.clone(), Arc::new(()), care.clone());
    memory.open_session("s", "s", "/w/app").unwrap();
    let labels =
        || snapshots::list(&brain.db().unwrap(), 10).unwrap().into_iter().map(|taken| taken.label.rsplit_once(":20").unwrap().0.to_owned()).collect::<Vec<_>>();
    let topics = ["parser", "socket", "invoice", "camera", "ledger", "sensor", "backup", "tunnel", "avatar", "queue"];
    let facts: Vec<i64> = topics
        .iter()
        .map(|topic| memory.store(&StoreInput { session_id: Some("s".into()), ..new_fact(topic, &format!("The {topic} is written in Rust")) }).unwrap().id)
        .collect();
    assert_eq!(labels(), ["auto:adaptive"], "after ten changes");
    assert!(memory.forget(facts[0]).unwrap());
    assert_eq!(labels(), ["auto:critical:delete", "auto:adaptive"]);

    memory.build_context(&about("s", "How is the socket written?")).unwrap();
    let built = care.metrics.last_build().unwrap();
    assert!(built.tokens > 0 && built.max_tokens >= built.tokens);
    assert_eq!(care.metrics.summary().by_operation["build_context"].count, 1);
}
