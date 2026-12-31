// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use crate::outputs::MemoryKind;
use crate::recipes::OrgRecipes;
use crate::store::By;
use crate::testing::{TestDepartment, block_on, put_reviewed};
use async_trait::async_trait;
use knox_brain::recipes::Recipe;
use knox_brain::recipes::matcher::Match;
use parking_lot::Mutex;
use std::sync::Arc;
use std::sync::atomic::Ordering;

#[derive(Default)]
struct Cookbook {
    calls: Mutex<Vec<String>>,
    fails: bool,
}

#[async_trait]
impl OrgRecipes for Cookbook {
    fn find(&self, _message: &str, _paths: &[String]) -> Result<Option<Match>> {
        Ok(None)
    }

    fn get(&self, _id: &str) -> Result<Option<Recipe>> {
        Ok(None)
    }

    async fn capture(&self, landing: &RecipeCapture<'_>) -> Result<Captured> {
        self.calls.lock().push(format!("capture {} {}", landing.checkpoint_id, landing.files.len()));
        anyhow::ensure!(!self.fails, "disk full");
        if landing.files.iter().any(|(path, ..)| path.ends_with(".key")) {
            return Ok(Captured::Skipped("secret_detected".into()));
        }
        Ok(Captured::Recipe(RecipeUse { id: "r-1".into(), how: RecipeOrigin::Captured }))
    }

    fn undo(&self, recipe: &RecipeUse) -> Result<()> {
        self.calls.lock().push(format!("undo {}", recipe.id));
        Ok(())
    }
}

/// Lands a change of one file: the record, the row and the tree.
fn land(test: &TestDepartment, n: i64, path: &str, before: Option<&str>, after: Option<&str>) -> LandingRecord {
    let change = put_reviewed(test, n, TicketState::Landed, &[path]);
    test.tree.set(path, after);
    let work = of_landing(&test.office.store, &change.id, &change.ticket_id, &change.oracles, 5).unwrap();
    let file = NewLandedFile { path: path.into(), before: before.map(str::to_string), after: after.map(str::to_string), binary: false };
    let (batch, checkpoint_id) = (vec![change.ticket_id.clone()], format!("cp-{n}"));
    let landing = NewLanding { cr_id: change.id, ticket_id: change.ticket_id, checkpoint_id, at: 5, batch, files: vec![file], work };
    test.site(None).unwrap().landings().add(landing).unwrap()
}

fn work_of(test: &TestDepartment, seq: usize) -> LandingWork {
    test.site(None).unwrap().landings().all()[seq - 1].work.clone().unwrap()
}

fn fact(id: &str, kind: MemoryKind, replaces: Option<&str>) -> LandingMemory {
    LandingMemory { id: id.into(), kind, scope: "file:a.ts".into(), replaces: replaces.map(str::to_string), closed: None }
}

/// Files facts as the Librarian does.
fn file(test: &TestDepartment, n: i64, facts: &[LandingMemory]) {
    facts.iter().for_each(|fact| drop(test.brain.facts.lock().insert(fact.id.clone(), None)));
    record_facts(test, &format!("KX-{n}"), facts).unwrap();
}

fn followed(off_tree: &[&str], back_on_tree: &[&str]) -> Followed {
    Followed { off_tree: crate::testing::strings(off_tree), back_on_tree: crate::testing::strings(back_on_tree) }
}

#[test]
fn a_landing_pays_what_it_owes_once() {
    let mut test = TestDepartment::new();
    let recipes = Arc::new(Cookbook::default());
    test.department.recipes = Some(recipes.clone());
    for (n, ticket, injected, cited) in [(1, "KX-1", vec!["7", "8"], vec!["7"]), (2, "KX-1", vec!["8", "9"], vec![]), (3, "KX-2", vec!["5"], vec!["5"])] {
        let row = serde_json::json!({
            "schemaVersion": 1, "id": format!("LG-{n}"), "seat": "engineer-1", "ticketId": ticket, "model": "m", "tokensIn": 1, "tokensOut": 1,
            "wallMs": 1, "steps": 1, "memory": {"injected": injected, "cited": cited}, "at": n,
        });
        test.office.store.put_raw(RowKind::Ledger, &row, By::new("engineer-1")).unwrap();
    }
    let record = land(&test, 1, "a.ts", Some("old\n"), Some("new\n"));
    let work = record.work.as_ref().unwrap();
    assert_eq!((work.reviewers.clone(), work.oracle.as_ref().unwrap().command.as_deref()), (vec!["tech-lead".to_string()], Some("npm test")));
    let site = test.site(None).unwrap();
    block_on(site.settle_landing(&record)).unwrap();
    // The last session first.
    let calls = ["index cp-1 KX-1 Ticket 1: a.ts".to_string(), r#"credit CR-1 ["8", "9", "7"] ["7"]"#.into()];
    assert_eq!(*test.brain.calls.lock(), calls);
    assert_eq!(*recipes.calls.lock(), ["capture cp-1 1"]);
    let work = work_of(&test, 1);
    assert_eq!((work.steps.indexed, work.steps.credited, work.steps.recipe), (Some(true), Some(true), Some(RecipeStep::Done)));
    assert_eq!(work.recipe, Some(RecipeUse { id: "r-1".into(), how: RecipeOrigin::Captured }));
    block_on(reconcile(&test));
    assert_eq!((test.brain.calls.lock().len(), recipes.calls.lock().len()), (2, 1));
}

/// Contract I-14: a Brain that is down, or none, leaves steps open and stops nothing.
#[test]
fn a_failing_brain_leaves_steps_open() {
    let mut test = TestDepartment::new();
    test.brain.is_down.store(true, Ordering::Relaxed);
    let record = land(&test, 1, "a.ts", Some("old\n"), Some("new\n"));
    block_on(test.site(None).unwrap().settle_landing(&record)).unwrap();
    assert_eq!(work_of(&test, 1).steps, WorkSteps::default());
    test.brain.is_down.store(false, Ordering::Relaxed);
    block_on(reconcile(&test));
    assert_eq!(work_of(&test, 1).steps.credited, Some(true));

    test.department.memory = None;
    land(&test, 2, "b.ts", None, Some("b\n"));
    landing_reverted(&test, "CR-2", "reverted by INC-1");
    let work = work_of(&test, 2);
    assert_eq!((work.status, work.reason.as_deref(), work.steps.undone), (LandingStatus::Reverted, Some("reverted by INC-1"), Some(true)));
}

#[test]
fn a_capture_is_not_tried_twice() {
    let mut test = TestDepartment::new();
    let recipes = Arc::new(Cookbook { fails: true, ..Cookbook::default() });
    test.department.recipes = Some(recipes.clone());
    let record = land(&test, 1, "a.ts", Some("old\n"), Some("new\n"));
    block_on(test.site(None).unwrap().settle_landing(&record)).unwrap();
    assert_eq!(work_of(&test, 1).steps.recipe, Some(RecipeStep::Started));
    block_on(reconcile(&test));
    assert_eq!(recipes.calls.lock().len(), 1);

    let recipes = Arc::new(Cookbook::default());
    test.department.recipes = Some(recipes);
    land(&test, 2, "a.key", None, Some("k\n"));
    block_on(reconcile(&test));
    assert_eq!((work_of(&test, 2).steps.recipe, work_of(&test, 2).recipe), (Some(RecipeStep::Done), None));
}

/// Contract I-13: what a landing said about the code falls with it, and a lesson stays.
#[test]
fn a_revert_closes_facts_and_keeps_lessons() {
    let mut test = TestDepartment::new();
    let recipes = Arc::new(Cookbook::default());
    test.department.recipes = Some(recipes.clone());
    land(&test, 1, "a.ts", Some("old\n"), Some("new\n"));
    block_on(reconcile(&test));
    file(&test, 1, &[fact("1", MemoryKind::State, None), fact("2", MemoryKind::Lesson, None)]);
    landing_reverted(&test, "CR-1", "reverted by INC-1");
    assert_eq!(test.brain.open(), ["2"]);
    assert_eq!(*recipes.calls.lock(), ["capture cp-1 1", "undo r-1"]);
    let work = work_of(&test, 1);
    assert_eq!(
        (work.status, work.steps.undone, work.memories_made[0].closed.as_ref().unwrap().by),
        (LandingStatus::Reverted, Some(true), LandingStatus::Reverted)
    );
    assert_eq!(dead_tickets(&test), ["KX-1"]);
    // A Brain that went back to an older state is corrected by the next run.
    test.brain.facts.lock().insert("1".into(), None);
    block_on(reconcile(&test));
    assert_eq!(test.brain.open(), ["2"]);
    // What is filed after the undo closes at once.
    file(&test, 1, &[fact("3", MemoryKind::State, None)]);
    assert_eq!(test.brain.open(), ["2"]);
}

#[test]
fn restores_of_the_user_are_followed() {
    let test = TestDepartment::new();
    land(&test, 1, "a.ts", Some("old\n"), Some("new\n"));
    file(&test, 1, &[fact("1", MemoryKind::State, None), fact("2", MemoryKind::Lesson, None)]);
    test.tree.set("a.ts", Some("old\n"));
    assert_eq!(block_on(reconcile(&test)), followed(&["CR-1"], &[]));
    assert_eq!((test.brain.open(), test.tree.get("a.ts").as_deref()), (vec!["2".to_string()], Some("old\n")));
    test.tree.set("a.ts", Some("new\n"));
    assert_eq!(block_on(reconcile(&test)), followed(&[], &["CR-1"]));
    assert_eq!(test.brain.open(), ["1", "2"]);
    let work = work_of(&test, 1);
    assert_eq!((work.status, work.reason, work.memories_made[0].closed.clone()), (LandingStatus::Live, None, None));
    // An edit of the user says nothing about the landing.
    test.tree.set("a.ts", Some("new\nmine\n"));
    assert_eq!(block_on(reconcile(&test)), Followed::default());

    // What something else closed stays closed.
    test.brain.facts.lock().insert("1".into(), Some("2020-01-01 00:00:00".into()));
    test.tree.set("a.ts", Some("old\n"));
    block_on(reconcile(&test));
    test.tree.set("a.ts", Some("new\n"));
    block_on(reconcile(&test));
    assert_eq!(test.brain.open(), ["2"]);
}

#[test]
fn an_interrupted_landing_is_no_choice_of_the_user() {
    let test = TestDepartment::new();
    land(&test, 1, "a.ts", Some("old\n"), Some("new\n"));
    test.tree.set("a.ts", Some("old\n"));
    std::fs::write(test.office.store.dir().join("revert-journal.json"), "{ torn").unwrap();
    assert_eq!(block_on(reconcile(&test)), Followed::default());
    RevertJournal::clear(&test.office.store, None).unwrap();
    assert_eq!(block_on(reconcile(&test)), followed(&["CR-1"], &[]));
}

#[test]
fn an_older_fact_is_true_again_when_the_newer_landing_goes() {
    let test = TestDepartment::new();
    land(&test, 1, "a.ts", Some("old\n"), Some("new\n"));
    file(&test, 1, &[fact("1", MemoryKind::State, None)]);
    land(&test, 2, "b.ts", None, Some("b\n"));
    file(&test, 2, &[fact("2", MemoryKind::State, Some("1"))]);
    test.memory.as_ref().unwrap().supersede("1", "2", "newer").unwrap();
    assert_eq!(test.brain.open(), ["2"]);
    test.tree.set("b.ts", None);
    assert_eq!(block_on(reconcile(&test)), followed(&["CR-2"], &[]));
    assert_eq!(test.brain.open(), ["1"]);
    test.tree.set("b.ts", Some("b\n"));
    assert_eq!(block_on(reconcile(&test)), followed(&[], &["CR-2"]));
    assert_eq!(test.brain.open(), ["2"]);
    // Not when the landing of the older fact is gone, too.
    test.tree.set("a.ts", Some("old\n"));
    test.tree.set("b.ts", None);
    block_on(reconcile(&test));
    assert!(test.brain.open().is_empty());
}

#[test]
fn records_from_before_the_work_stay_out() {
    let test = TestDepartment::new();
    let file = NewLandedFile { path: "a.ts".into(), before: Some("gone".into()), after: Some("older".into()), binary: false };
    let landing =
        NewLanding { cr_id: "CR-9".into(), ticket_id: "KX-9".into(), checkpoint_id: "cp".into(), at: 1, batch: Vec::new(), files: vec![file], work: None };
    test.site(None).unwrap().landings().add(landing).unwrap();
    assert_eq!(block_on(reconcile(&test)), Followed::default());
    assert_eq!(test.site(None).unwrap().landings().all()[0].work, None);
    assert!(test.brain.calls.lock().is_empty() && dead_tickets(&test).is_empty());
    assert!(not_filed(&test.site(None).unwrap()).unwrap().is_empty());
}

#[test]
fn the_librarian_gets_landings_that_it_has_not_seen() {
    let test = TestDepartment::new();
    for n in 1..=7 {
        land(&test, n, &format!("{n}.ts"), None, Some("x\n"));
    }
    file(&test, 7, &[]);
    let open: Vec<String> = not_filed(&test.site(None).unwrap()).unwrap().into_iter().map(|record| record.ticket_id).collect();
    assert_eq!(open, ["KX-2", "KX-3", "KX-4", "KX-5", "KX-6"]);
}

#[test]
fn doubt_about_the_tree_keeps_a_landing() {
    let record = |seq: u64, files: &[(&str, Option<&str>, Option<&str>)]| LandingRecord {
        version: 1,
        seq,
        cr_id: format!("CR-{seq}"),
        ticket_id: format!("KX-{seq}"),
        checkpoint_id: "cp".into(),
        at: 0,
        batch: Vec::new(),
        files: files
            .iter()
            .map(|(path, before, after)| {
                let sha = |text: &Option<&str>| text.map(str::to_string);
                (path.to_string(), LandedFile { before_sha: sha(before), after_sha: sha(after), ..LandedFile::default() })
            })
            .collect(),
        post_land: None,
        work: None,
    };
    let first = record(1, &[("a.ts", Some("A"), Some("B"))]);
    let second = record(2, &[("a.ts", Some("B"), Some("C")), ("b.ts", None, Some("N"))]);
    let standing = |records: &[LandingRecord], a: Option<&str>, b: Option<&str>| {
        let hashes = [("a.ts", a), ("b.ts", b)].map(|(path, sha)| (path.to_string(), sha.map(str::to_string))).into();
        let standing = tree_standing(records, &hashes);
        records.iter().map(|record| standing[record.cr_id.as_str()]).collect::<Vec<_>>()
    };
    use Standing::*;
    let both = [first.clone(), second];
    for (a, b, expected) in
        [(Some("C"), Some("N"), [There, There]), (Some("B"), None, [There, Gone]), (Some("A"), None, [Gone, Gone]), (Some("edited"), None, [Unknown, Unknown])]
    {
        assert_eq!(standing(&both, a, b), expected, "{a:?} {b:?}");
    }
    let back = record(3, &[("a.ts", Some("B"), Some("A"))]);
    assert_eq!(standing(&[first, back], Some("A"), None)[0], There);
}
