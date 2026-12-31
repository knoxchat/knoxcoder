// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Many facts: the answers stay those of 2.x, and a turn stays fast.
//!
//! `cargo test --release -p knox_brain --lib retrieval::tests::scale -- --ignored --nocapture --test-threads=1` measures.

use super::answers::check_questions;
use super::bench::BenchMemory;
use crate::memory::{ContextRequest, Memory, NewMessage};
use crate::retrieval::context::BuildContext;
use crate::store::lex_backfill;
use crate::summary_tree;
use crate::testing::{TestBrain, fixture};
use crate::thompson::{Rng, Seeded};
use crate::window::MemoryWindow;
use serde_json::Value;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(super) const VOCABULARY: &str = "token database test deploy cache user session service module config build release branch request handler error log queue \
    worker schema index query network file parser client server retry timeout feature flag style format package import export function class interface memory \
    thread buffer stream event hook route page widget layout theme color font icon invoice order cart payment ledger audit report metric alert dashboard \
    billing tenant quota";
const DAY: &str = "2026-12-01 08:00:00";

/// Texts from a seeded generator, the same ones as 2.x wrote.
pub(super) struct Words {
    pub(super) rng: Seeded,
    words: Vec<&'static str>,
}

impl Words {
    pub(super) fn new(seed: u32) -> Self {
        Self { rng: Seeded::new(seed), words: VOCABULARY.split_whitespace().collect() }
    }

    pub(super) fn pick(&mut self) -> &'static str {
        self.words[(self.rng.next() * self.words.len() as f64) as usize]
    }

    pub(super) fn text(&mut self, count: usize) -> String {
        (0..count).map(|_| self.pick()).collect::<Vec<_>>().join(" ")
    }

    pub(super) fn keywords(&mut self) -> String {
        format!("{}, {}, {}", self.pick(), self.pick(), self.pick())
    }
}

/// A brain with `items` facts and a third as many turns, 200 facts in a conversation, four of five in the same project.
pub(super) fn brain(items: usize) -> TestBrain {
    let brain = TestBrain::new();
    let db = brain.db();
    db.save_config("memory_scope", "project").unwrap();
    let sessions = items.div_ceil(200).max(5);
    let project = |session: usize| if session % 5 == 4 { "p1" } else { "p0" };
    let known: Value = fixture("retrieval/bench.json");
    let known: Vec<BenchMemory> = serde_json::from_value(known["fixtures"]["memories"].clone()).unwrap();
    let mut words = Words::new(1234);
    db.atomic(|| {
        for session in 0..sessions {
            let folder = format!("/tmp/knox-fixture/scale/{}", project(session));
            let sql = "INSERT INTO brain_sessions (id, title, workspace_directory, project_id, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?5)";
            db.run(sql, (format!("s{session}"), format!("Session {session}"), folder, project(session), DAY))?;
        }
        let insert = "INSERT INTO brain_semantic (category, title, content, source_session_id, keywords, importance_score, salience, scope_key, created_at)
                      VALUES (?, ?, ?, ?, ?, ?, 0.5, ?, ?)";
        for memory in &known {
            db.run(insert, (&memory.category, &memory.title, &memory.content, "s0", &memory.keywords, memory.importance, "p0", DAY))?;
        }
        for at in known.len()..items {
            let session = at % sessions;
            let (title, content) = (format!("{} note {at}", words.text(4)), format!("{}.", words.text(24)));
            let (keywords, importance) = (words.keywords(), 0.2 + words.rng.next() * 0.5);
            let category = ["fact", "decision", "code_pattern"][at % 3];
            db.run(insert, (category, title, content, format!("s{session}"), keywords, importance, project(session), DAY))?;
        }
        for at in 0..items / 3 {
            let sql = "INSERT INTO brain_episodic (session_id, role, content, importance_score, created_at) VALUES (?, 'user', ?, 0.5, ?)";
            db.run(sql, (format!("s{}", at % sessions), format!("{}.", words.text(30)), DAY))?;
        }
        // Rows without the parts of their names are filled in later, which would change the answers in between.
        while lex_backfill::run(&db, 5000)? {}
        for session in 0..sessions {
            summary_tree::ingest_session(&db, &format!("s{session}"))?;
        }
        Ok(())
    })
    .unwrap();
    drop(db);
    brain
}

#[test]
fn contexts_of_many_facts_are_the_same() {
    check_questions("scale-2000");
}

#[test]
#[ignore = "takes a minute"]
fn contexts_of_a_hundred_thousand_facts_are_the_same() {
    check_questions("scale-10000");
    check_questions("scale-100000");
}

/// What the chat waits for before it asks the model: the message is stored and all the phases run. 2.x needed 216 ms (median) on the
/// machine of the port. This needed 65.
#[test]
#[ignore = "measures"]
fn a_turn_is_fast() {
    let answers: Value = crate::testing::packed_fixture("retrieval/scale-2000.json.gz");
    let messages: Vec<&str> = answers["questions"].as_array().unwrap().iter().map(|asked| asked["message"].as_str().unwrap()).collect();
    let TestBrain { dir: _dir, brain } = brain(10_000);
    let memory = Memory::new(Arc::new(brain));
    memory.open_session("s0", "Session 0", "/tmp/knox-fixture/scale/p0").unwrap();
    let time = |message: &&str| {
        let started = Instant::now();
        memory.record_message(&NewMessage::new("s0", "user", message)).unwrap();
        memory.build_context(&ContextRequest { message: (*message).into(), session_id: Some("s0".into()), ..ContextRequest::default() }).unwrap();
        started.elapsed()
    };
    for message in &messages {
        time(message);
    }
    let mut times: Vec<Duration> = std::iter::repeat_n(&messages, 5).flatten().map(time).collect();
    times.sort();
    println!("10000 facts: median {:.1?}, max {:.1?}", times[times.len() / 2], times[times.len() - 1]);
}

/// 2.x needed 202 ms (median) for 10,000 facts and 1,124 ms for 100,000, on the machine of the port. This needed 127 and 449.
#[test]
#[ignore = "measures"]
fn a_context_is_fast() {
    let answers: Value = crate::testing::packed_fixture("retrieval/scale-2000.json.gz");
    let messages: Vec<&str> = answers["questions"].as_array().unwrap().iter().map(|asked| asked["message"].as_str().unwrap()).collect();
    for items in [10_000, 100_000] {
        let brain = brain(items);
        let window = MemoryWindow { w: 200_000, w_out: 8_000, ..MemoryWindow::new("", None, None) };
        let time = |message: &&str| {
            let started = Instant::now();
            brain.brain.build_context(&BuildContext { session_id: Some("s0"), window: window.clone(), ..BuildContext::new(message) }, None).unwrap();
            started.elapsed()
        };
        // The first question also counts the leaves of all trees.
        let first = time(&messages[0]);
        assert!(first < Duration::from_secs(20), "{first:?}");
        for message in &messages {
            time(message);
        }
        let mut times: Vec<Duration> = std::iter::repeat_n(&messages, 5).flatten().map(time).collect();
        times.sort();
        let at = |share: f64| times[((times.len() as f64 * share).ceil() as usize).saturating_sub(1)];
        let mean = times.iter().sum::<Duration>() / times.len() as u32;
        println!("{items} facts: median {:.1?}, p95 {:.1?}, max {:.1?}, mean {mean:.1?}, the first {first:.1?}", at(0.5), at(0.95), at(1.0));
    }
}
