// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Slots in the store (`memory-slots.test.ts`, NEW-03): a new value of a slot that has one value replaces the old one.

use crate::provenance::MemorySrc::{self, External, User};
use crate::store::reconcile::{Action, Stored, store};
use crate::store::{Db, semantic};
use crate::testing::{TestBrain, new_fact, session_in};
use crate::types::SemanticCategory::{self, Decision, Fact, Preference, ProjectContext};
use crate::types::{SemanticMemory, SlotInput, StoreInput};
use knox_util::{clock, js};

struct Say<'a>(SemanticCategory, &'a str, &'a str, MemorySrc);

impl Say<'_> {
    fn into(self, db: &Db, session: &str, slot: Option<SlotInput>) -> Stored {
        let Self(category, title, content, src) = self;
        store(db, &StoreInput { category, session_id: Some(session.into()), src: Some(src), slot, ..new_fact(title, content) }).unwrap()
    }
}

fn row(db: &Db, stored: &Stored) -> SemanticMemory {
    semantic::get(db, stored.id).unwrap().unwrap()
}

fn brain() -> TestBrain {
    let test = TestBrain::new();
    for (id, folder) in [("a", "project-a"), ("b", "project-b")] {
        session_in(&test.db(), id, folder);
    }
    test
}

#[test]
fn a_new_value_replaces_the_old_one_of_the_project() {
    let test = brain();
    let db = test.db();
    let npm = Say(Decision, "Installing dependencies", "This repository uses npm.", User).into(&db, "a", None);
    let other = Say(Decision, "Installing dependencies", "This repository uses npm.", User).into(&db, "b", None);
    // It has almost no words of the first, and another category.
    let pnpm = Say(ProjectContext, "Tooling change", "We moved to pnpm last sprint.", User).into(&db, "a", None);
    assert_eq!(pnpm.verdict.action, Action::Supersede);
    assert!(row(&db, &npm).valid_to.is_some() && row(&db, &other).valid_to.is_none());
    assert_eq!(row(&db, &pnpm).slot_key.as_deref(), Some("project/package manager"));
    let new: Option<i64> = db.value("SELECT new_id FROM brain_memory_supersessions WHERE old_id = ?", [npm.id]).unwrap();
    assert_eq!(new, Some(pnpm.id));

    let again = Say(ProjectContext, "Tooling change", "We moved to pnpm last sprint.", User).into(&db, "a", None);
    assert_eq!((again.verdict.action, again.id), (Action::Noop, pnpm.id));
}

#[test]
fn a_web_page_does_not_replace_the_value_of_the_user() {
    let test = brain();
    let db = test.db();
    let stated = Say(Preference, "Tests", "Unit tests use vitest.", User).into(&db, "a", None);
    let read = Say(ProjectContext, "Old README", "Tests run with jest only.", External).into(&db, "a", None);
    assert_eq!((read.verdict.action, read.verdict.trust_blocked), (Action::Add, true));
    assert!(row(&db, &stated).valid_to.is_none());
}

#[test]
fn a_slot_of_many_values_keeps_them_and_a_named_slot_is_used() {
    let test = brain();
    let db = test.db();
    let slot = |subject: &str, attribute: &str, single| Some(SlotInput { subject: subject.into(), attribute: attribute.into(), single: Some(single) });
    let libraries = slot("project", "http client libraries", false);
    let undici = Say(Fact, "HTTP client", "The API client uses undici.", User).into(&db, "a", libraries.clone());
    let ky = Say(Fact, "Browser HTTP", "The web app uses ky for requests.", User).into(&db, "a", libraries);
    assert_eq!(ky.verdict.action, Action::Add);
    assert!(row(&db, &undici).valid_to.is_none());

    let city = slot("user", "city of residence", true);
    let oslo = Say(Fact, "Where I live", "I live in Oslo.", User).into(&db, "a", city.clone());
    let berlin = Say(Fact, "Relocation", "Moved to Berlin in March.", User).into(&db, "a", city);
    assert_eq!(berlin.verdict.action, Action::Supersede);
    assert!(row(&db, &oslo).valid_to.is_some());
}

/// NEW-14.
#[test]
fn a_fact_is_valid_from_the_start_that_it_states() {
    let test = brain();
    let db = test.db();
    let saved = row(&db, &Say(Fact, "Queue backend", "The job queue has run on NATS since January 2025.", User).into(&db, "b", None));
    assert_eq!(saved.valid_from.as_deref().map(|at| &at[..10]), Some("2025-01-01"));
    assert_eq!(saved.recorded_at.as_deref().map(|at| &at[..4]), Some(&js::iso_string(clock::now_ms())[..4]));
}
