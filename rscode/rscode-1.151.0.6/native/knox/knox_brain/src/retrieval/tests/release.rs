// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What must hold before a release (MEM-80): recall and time while the facts grow, accuracy, how old a fact may get, and
//! that nothing is left of what was forgotten.
//!
//! `cargo test --release -p knox_brain a_release_holds -- --ignored --nocapture` runs all of it. The normal tests run each
//! part with fewer facts.
//!
//! 2.x also had a limit of 300 ms with 1,000,000 facts, but no run ever measured so many, so that row always passed.

use super::{accuracy, bench};
use crate::invariants;
use crate::retrieval::fusion::{self, Search};
use crate::store::archive;
use crate::store::batch::{self, Target};
use crate::store::{graph, learning, reconcile, snapshots};
use crate::summary_tree;
use crate::testing::{TestBrain, dump, session_in};
use crate::types::{AddEntityInput, AssociateInput, MemoryKind, SemanticCategory, StoreInput};
use serde_json::Value;

const NONCE: &str = "zephyrerasurebenchxyz";
const ENTITY: &str = "ZephyrErasureOnlyEntity";

/// Plants facts that nothing else says, forgets them, and returns where something of them is left.
fn left_after_forgetting() -> Vec<String> {
    const SESSION: &str = "erasure-bench";
    let test = TestBrain::new();
    let db = test.db();
    session_in(&db, SESSION, "project");
    let store = |title: &str, content: &str, keywords: &str| {
        let new = StoreInput {
            category: SemanticCategory::Fact,
            title: title.into(),
            content: content.into(),
            keywords: Some(keywords.into()),
            importance: Some(0.8),
            session_id: Some(SESSION.into()),
            ..StoreInput::default()
        };
        reconcile::store(&db, &new).unwrap().id
    };
    let kept = store("Keep companion", "companion fact stays live after the planted leaves are erased", "companion");
    let (alpha, beta) = (format!("{NONCE}alpha"), format!("{NONCE}beta"));
    let planted = [
        store(&format!("Erase {ENTITY}"), &format!("The {alpha} document names {ENTITY} only here."), &alpha),
        store(&format!("{beta} leaf"), &format!("Planted erasure fact about {beta} unique-erase-b"), &beta),
        // One that sleeps in the frozen index.
        store(&format!("{NONCE}gamma leaf"), &format!("Frozen erasure fact about {NONCE}gamma unique-erase-c"), "gamma"),
    ];
    let edge = AssociateInput {
        source_type: MemoryKind::Semantic,
        source_id: planted[0],
        target_type: MemoryKind::Semantic,
        target_id: kept,
        relationship: "related".into(),
        strength: Some(0.8),
    };
    learning::associate(&db, &edge).unwrap();
    let entity = AddEntityInput {
        name: ENTITY.into(),
        entity_type: "concept".into(),
        description: Some("only evidence is the forgotten leaf".into()),
        ..Default::default()
    };
    graph::add_entity(&db, &entity).unwrap();
    summary_tree::ingest_session(&db, SESSION).unwrap();
    archive::archive(&db, MemoryKind::Semantic, &planted[2..], "test").unwrap();
    let checkpoint = snapshots::create(&db, "complete", None, true).unwrap();
    let is_found = |query: &str| !fusion::search(&db, &Search { facts_only: true, limit: Some(20), ..Search::new(query) }, None).unwrap().hits.is_empty();
    assert!(is_found(&alpha) && is_found(&beta) && dump(&db).to_string().contains(ENTITY));

    let forgotten = batch::delete(&db, Target::Semantic, &planted).unwrap();
    assert_eq!((forgotten.deleted, forgotten.failed), (planted.len(), 0));

    let tells = |rows: &Value| {
        let rows = rows.to_string().to_lowercase();
        rows.contains(NONCE) || rows.contains(&ENTITY.to_lowercase())
    };
    let mut left = Vec::new();
    for word in [&alpha, &beta] {
        if is_found(word) {
            left.push(format!("a search finds {word}"));
        }
    }
    // Every table, and the words of every index.
    let tables = dump(&db);
    for (name, rows) in tables["tables"].as_object().unwrap() {
        if tells(rows) {
            left.push(format!("something is in {name}"));
        }
    }
    let path = snapshots::get(&db, checkpoint.id).unwrap().unwrap().snapshot_path;
    for (key, rows) in snapshots::read(path.as_ref()).unwrap() {
        if tells(&rows) {
            left.push(format!("something is in {key} of the snapshot"));
        }
    }
    if !invariants::check_erasure(&db).unwrap().met {
        left.push("the invariant does not hold".into());
    }
    assert!(tables.to_string().contains("companion fact stays live"));
    left
}

#[test]
fn nothing_is_left_of_what_was_forgotten() {
    assert_eq!(left_after_forgetting(), Vec::<String>::new());
}

/// The rows that fail, each with the reasons (`gateRelease`).
fn release(rows: [(&str, Vec<String>); 4]) -> Vec<String> {
    rows.into_iter().filter(|(_, failures)| !failures.is_empty()).map(|(name, failures)| format!("{name}: {}", failures.join("; "))).collect()
}

#[test]
fn one_failure_stops_a_release() {
    let rows = |erasure: &[&str]| [("growth", vec![]), ("accuracy", vec![]), ("age", vec![]), ("erasure", erasure.iter().map(ToString::to_string).collect())];
    assert_eq!(release(rows(&[])), Vec::<String>::new());
    assert_eq!(release(rows(&["a leftover hit", "another"])), ["erasure: a leftover hit; another"]);
}

#[test]
#[ignore = "takes a minute; in release mode"]
fn a_release_holds() {
    let failures = release([
        ("growth", bench::growth_failures(&[1_000, 10_000, 100_000])),
        ("accuracy", accuracy::failures(accuracy::synthetic())),
        ("age", bench::age_failures()),
        ("erasure", left_after_forgetting()),
    ]);
    assert_eq!(failures, Vec::<String>::new());
}
