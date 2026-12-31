// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Retrieval as a whole.

mod accuracy;
mod answers;
mod bench;
mod parts;
mod prompt;
mod release;
mod scale;
mod search;
mod states;

use super::fusion::{self, FusionHit, Search};
use crate::store::{Db, semantic};
use crate::testing::{TestBrain, new_fact, session};
use crate::types::StoreInput;

/// A brain that searches all projects, with the conversation `s`.
fn global_brain() -> TestBrain {
    let test = TestBrain::new();
    let db = test.db();
    db.save_config("memory_scope", "global").unwrap();
    session(&db, "s");
    drop(db);
    test
}

fn stored(db: &Db, title: &str, content: &str, keywords: &str, importance: f64) -> i64 {
    let new = StoreInput { session_id: Some("s".into()), keywords: Some(keywords.into()), importance: Some(importance), ..new_fact(title, content) };
    semantic::insert(db, &new).unwrap()
}

/// The facts that a search finds.
fn facts(db: &Db, query: &str) -> Vec<FusionHit> {
    fusion::search(db, &Search { facts_only: true, ..Search::new(query) }, None).unwrap().hits
}

fn hit(hits: &[FusionHit], id: i64) -> Option<&FusionHit> {
    hits.iter().find(|hit| hit.memory.semantic().is_some_and(|memory| memory.id == id))
}
