// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::journal::{JournalChange, JournalFile, LandingJournal, Outcome, recover};
use super::revert::*;
use super::*;
use crate::department::Department;
use crate::store::By;
use crate::testing::{TestDepartment, TestStore, block_on, put_reviewed, ticket};
use crate::types::*;
use std::sync::atomic::Ordering;

fn record(seq: u64, files: &[(&str, Option<&str>, Option<&str>)]) -> LandingRecord {
    let file = |&(path, before, after): &(&str, Option<&str>, Option<&str>)| {
        let file = NewLandedFile { path: path.into(), before: before.map(str::to_string), after: after.map(str::to_string), binary: false };
        (path.to_string(), file.into())
    };
    LandingRecord {
        version: 1,
        seq,
        cr_id: format!("CR-{seq}"),
        ticket_id: format!("KX-{seq}"),
        checkpoint_id: "cp".into(),
        at: seq as i64,
        batch: Vec::new(),
        files: files.iter().map(file).collect(),
        post_land: None,
        work: None,
    }
}

fn new_landing(n: i64, files: Vec<NewLandedFile>) -> NewLanding {
    NewLanding { cr_id: format!("CR-{n}"), ticket_id: format!("KX-{n}"), checkpoint_id: "cp".into(), at: n, batch: vec![format!("KX-{n}")], files, work: None }
}

fn tree(files: &[(&str, Option<&str>)]) -> FileContents {
    files.iter().map(|(path, text)| (path.to_string(), text.map(str::to_string))).collect()
}

// Records

#[test]
fn a_landing_is_undone_on_a_tree_that_moved_since() {
    let landed = record(1, &[("a.ts", Some("1\n2\n3\n4\n5\n"), Some("1\nTWO\n3\n4\n5\n"))]);
    let undone = undo(&[landed], &tree(&[("a.ts", Some("1\nTWO\n3\n4\nFIVE\n"))])).unwrap();
    assert_eq!(undone, tree(&[("a.ts", Some("1\n2\n3\n4\nFIVE\n"))]));
}

#[test]
fn the_newest_landing_is_undone_first_and_files_come_and_go() {
    let first = record(1, &[("a.ts", Some("x\n"), Some("y\n")), ("gone.ts", Some("g\n"), None)]);
    let second = record(2, &[("a.ts", Some("y\n"), Some("z\n")), ("new.ts", None, Some("n\n"))]);
    let undone = undo(&[first, second], &tree(&[("a.ts", Some("z\n")), ("gone.ts", None), ("new.ts", Some("n\n"))])).unwrap();
    assert_eq!(undone, tree(&[("a.ts", Some("x\n")), ("new.ts", None), ("gone.ts", Some("g\n"))]));
}

#[test]
fn what_cannot_be_undone_says_why() {
    let mut binary = record(1, &[]);
    let image = NewLandedFile { path: "img.png".into(), before: Some("a".into()), after: Some("b".into()), binary: true };
    binary.files.insert("img.png".into(), image.into());
    assert_eq!(binary.files["img.png"].before, None);
    for (record, path, now, reason) in [
        (binary, "img.png", Some("?"), "CR-1: img.png was not recorded (binary or too large); restore checkpoint cp by hand"),
        (record(1, &[("a.ts", None, Some("n\n"))]), "a.ts", Some("n\nmine\n"), "CR-1: a.ts was added or deleted by the land and changed since"),
        (record(1, &[("a.ts", Some("1\n2\n"), Some("1\nTWO\n"))]), "a.ts", Some("1\nTWO!\n"), "CR-1: a.ts: conflicting edits near line 2"),
    ] {
        assert_eq!(undo(&[record], &tree(&[(path, now)])), Err(CannotUndo { path: path.into(), reason: reason.into() }));
    }
    let undone_already = record(1, &[("a.ts", Some("x\n"), Some("y\n"))]);
    assert!(undo(&[undone_already], &tree(&[("a.ts", Some("x\n"))])).unwrap().is_empty());
}

#[test]
fn the_first_red_landing_is_found_with_few_checks() {
    for culprit in 0..8 {
        let probe = async |k: usize| Ok(if k > culprit { Probe::Red } else { Probe::Green });
        let (found, probes) = block_on(bisect(8, probe)).unwrap();
        assert_eq!(found, Bisected::Culprit(culprit));
        assert!(probes <= 4);
    }
    assert_eq!(block_on(bisect(3, async |_| Ok(Probe::Red))).unwrap(), (Bisected::NotLandings, 1));
    let unknown = block_on(bisect(3, async |k| Ok(if k == 0 { Probe::Green } else { Probe::Unknown }))).unwrap();
    assert_eq!(unknown.0, Bisected::Inconclusive("the tree with 1 of 3 suspects could not be verified".into()));
}

#[test]
fn a_record_has_the_bytes_of_2x() {
    let store = TestStore::new();
    let landings = Landings::of(&store, Some("web"));
    let file = |path: &str, before: Option<&str>, after: Option<&str>, binary| NewLandedFile {
        path: path.into(),
        before: before.map(str::to_string),
        after: after.map(str::to_string),
        binary,
    };
    let record = landings
        .add(new_landing(1, vec![file("b.ts", Some("x"), None, false), file("10", None, Some(""), false), file("A.png", Some("1"), Some("2"), true)]))
        .unwrap();
    let path = store.dir().join("landings-web/1-CR-1.json");
    let sha = |text: &str| crypto::sha256_hex(text);
    let expected = format!(
        concat!(
            r#"{{"version":1,"seq":1,"crId":"CR-1","ticketId":"KX-1","checkpointId":"cp","at":1,"batch":["KX-1"],"files":{{"10":{{"after":"","afterSha":"{}"}},"#,
            r#""A.png":{{"beforeSha":"{}","afterSha":"{}","omitted":true}},"b.ts":{{"before":"x","beforeSha":"{}"}}}}}}"#
        ),
        sha(""),
        sha("1"),
        sha("2"),
        sha("x")
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), expected);
    #[cfg(unix)]
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&fs::metadata(&path).unwrap().permissions()) & 0o777, 0o600);

    // What another step wrote survives an older copy.
    landings.update(&record, |record| record.batch.push("KX-2".into())).unwrap();
    let checked = SoulOracle { kind: OracleKind::Test, passed: true, command: Some("npm test".into()), signature: None };
    landings.set_post_land(&record, Some(&checked), 9).unwrap();
    let now = &landings.all()[0];
    assert_eq!((now.batch.len(), now.post_land.as_ref().map(|check| check.at)), (2, Some(9)));
    assert!(fs::read_to_string(&path).unwrap().ends_with(r#""postLand":{"passed":true,"command":"npm test","at":9}}"#));
}

#[test]
fn old_records_go_and_damaged_ones_are_no_evidence() {
    let store = TestStore::new();
    let landings = Landings::of(&store, None);
    assert!(landings.all().is_empty());
    let count = MAX_RECORDS as i64 + 3;
    for n in 1..=count {
        landings.add(new_landing(n, Vec::new())).unwrap();
    }
    let records = landings.all();
    assert_eq!((records.len(), records[0].seq, records[records.len() - 1].seq), (MAX_RECORDS, 4, count as u64));
    let damaged = &records[1];
    fs::write(landings.dir().join("5-CR-5.json"), "{\"version\":1").unwrap();
    assert_eq!(landings.all().len(), MAX_RECORDS - 1);
    assert_eq!(landings.update(damaged, |_| {}).unwrap(), None);
    assert!(landings.set_post_land(damaged, None, 1).unwrap().post_land.is_some_and(|check| !check.passed));
}

// Interrupted landings (ORG-158)

const BEFORE: &str = "exports.greet = () => 1;\n";
const AFTER: &str = "exports.greet = () => 'hi';\n";

fn landing(state: TicketState, files: &[(&str, Option<&str>)]) -> TestDepartment {
    let test = TestDepartment::new();
    let change = put_reviewed(&test, 1, state, &["src/greet.js", "src/new.js"]);
    let file = |path: &str, before: Option<&str>, after: &str| JournalFile {
        path: path.into(),
        before: before.map(str::to_string),
        after: Some(after.into()),
        binary: None,
    };
    let files_of_change = vec![file("src/greet.js", Some(BEFORE), AFTER), file("src/new.js", None, "1\n")];
    let changes = vec![JournalChange { cr_id: change.id, ticket_id: change.ticket_id, files: files_of_change }];
    let journal = LandingJournal { version: 1, checkpoint_id: "cp-1".into(), at: 5, changes, runs: change.oracles };
    journal.write(&test.office.store, None).unwrap();
    assert_eq!(LandingJournal::read(&test.office.store, None), Some(journal));
    test.tree.set("src/greet.js", Some(BEFORE));
    files.iter().for_each(|(path, text)| test.tree.set(path, *text));
    test
}

fn recovered(department: &Department) -> Vec<(Outcome, String)> {
    block_on(recover(department)).unwrap().into_iter().map(|recovery| (recovery.outcome, recovery.reason)).collect()
}

fn state(department: &Department) -> (TicketState, ChangeRequestState) {
    let ticket = department.office.store.get::<Ticket>("KX-1").unwrap().unwrap();
    (ticket.state, department.office.store.get::<ChangeRequest>("CR-1").unwrap().unwrap().state)
}

#[test]
fn a_landing_with_every_file_is_finished_from_its_journal() {
    let test = landing(TicketState::Landing, &[("src/greet.js", Some(AFTER)), ("src/new.js", Some("1\n"))]);
    assert_eq!(recovered(&test)[0].0, Outcome::Finished);
    assert_eq!(state(&test), (TicketState::Landed, ChangeRequestState::Landed));
    let record = &test.site(None).unwrap().landings().all()[0];
    assert_eq!((record.checkpoint_id.as_str(), record.at, record.work.as_ref().unwrap().author.as_str()), ("cp-1", 5, "engineer-1"));
    assert_eq!(LandingJournal::read(&test.office.store, None), None);
    assert!(recovered(&test).is_empty());
}

/// A crash after each of the rows that follow the files.
#[test]
fn rows_that_are_there_are_not_written_twice() {
    for died_after in 0..3 {
        let files = [("src/greet.js", Some(AFTER)), ("src/new.js", Some("1\n"))];
        let test = landing(if died_after == 0 { TicketState::Queued } else { TicketState::Landing }, &files);
        if died_after >= 1 {
            test.site(None).unwrap().landings().add(NewLanding { checkpoint_id: "cp-1".into(), ..new_landing(1, Vec::new()) }).unwrap();
        }
        if died_after >= 2 {
            let change = test.office.store.get::<ChangeRequest>("CR-1").unwrap().unwrap();
            test.set_change_state(&change, ChangeRequestState::Landed, "release").unwrap();
        }
        assert_eq!(recovered(&test)[0].0, Outcome::Finished, "{died_after}");
        assert_eq!(state(&test), (TicketState::Landed, ChangeRequestState::Landed));
        assert_eq!(test.site(None).unwrap().landings().all().len(), 1);
        assert_eq!(test.office.store.history(RowKind::ChangeRequest, "CR-1").unwrap().len(), 2);
    }
}

#[test]
fn a_landing_of_half_its_files_is_put_back() {
    let test = landing(TicketState::Landing, &[("src/greet.js", Some(AFTER))]);
    test.tree.is_full.store(true, Ordering::Relaxed);
    // The journal stays until the files are back.
    assert_eq!(recovered(&test)[0], (Outcome::Left, "could not undo the half-written land: disk full".into()));
    assert!(LandingJournal::read(&test.office.store, None).is_some());
    test.tree.is_full.store(false, Ordering::Relaxed);
    assert_eq!(recovered(&test), [(Outcome::Undone, "put back src/greet.js".into())]);
    assert_eq!(test.tree.get("src/greet.js").as_deref(), Some(BEFORE));
    assert_eq!(state(&test), (TicketState::InProgress, ChangeRequestState::Bounced));
    assert_eq!(LandingJournal::read(&test.office.store, None), None);
}

#[test]
fn a_queued_ticket_keeps_its_approval() {
    let test = landing(TicketState::Queued, &[]);
    assert_eq!(recovered(&test), [(Outcome::Undone, "nothing had been written".into())]);
    assert_eq!(state(&test), (TicketState::Queued, ChangeRequestState::Open));
}

#[test]
fn nothing_is_touched_when_the_user_edited_a_file() {
    let test = landing(TicketState::Landing, &[("src/greet.js", Some("user text\n")), ("src/new.js", Some("1\n"))]);
    let reason = "src/greet.js changed since; workspace checkpoint cp-1 is the tree before the land; written by the land: src/new.js";
    assert_eq!(recovered(&test), [(Outcome::Left, reason.into())]);
    assert_eq!(test.tree.get("src/greet.js").as_deref(), Some("user text\n"));
    assert_eq!(test.tree.get("src/new.js").as_deref(), Some("1\n"));
    assert_eq!(state(&test).0, TicketState::InProgress);
    let memos = test.office.store.all::<Memo>().unwrap();
    assert_eq!((memos.len(), memos[0].to.is_seat(CEO_SEAT_ID), memos[0].subject.as_str()), (1, true, "Interrupted land: KX-1"));
}

/// 2.x wrote the text of a file that is no text, where bytes had been lost.
#[test]
fn a_binary_file_of_2x_is_never_taken_for_its_text() {
    let test = landing(TicketState::Landing, &[]);
    let store = &test.office.store;
    let mut journal = LandingJournal::read(store, None).unwrap();
    journal.changes[0].files =
        vec![JournalFile { path: "i.png".into(), before: Some("\u{fffd}PNG".into()), after: Some("\u{fffd}GIF".into()), binary: Some(true) }];
    journal.write(store, None).unwrap();
    test.tree.set("i.png", Some("\u{fffd}GIF"));
    let (outcome, reason) = recovered(&test).remove(0);
    assert_eq!((outcome, reason.starts_with("i.png changed since; ")), (Outcome::Left, true), "{reason}");
    assert_eq!(test.tree.get("i.png").as_deref(), Some("\u{fffd}GIF"));
}

#[test]
fn a_ticket_that_lands_without_a_journal_goes_back() {
    let test = landing(TicketState::Landing, &[]);
    for text in [None, Some("{\"version\":1,")] {
        LandingJournal::clear(&test.office.store, None).unwrap();
        if let Some(text) = text {
            fs::write(test.office.store.dir().join("landing-journal.json"), text).unwrap();
        }
        test.office.store.put(&Ticket { state: TicketState::Landing, ..ticket(1) }, By::new("release")).unwrap();
        assert_eq!(recovered(&test), [(Outcome::Left, "no landing journal".into())]);
        assert_eq!(state(&test).0, TicketState::InProgress);
    }
}

// Interrupted reverts (ORG-163)

fn revert(files: &[(&str, Option<&str>)]) -> (TestDepartment, RevertJournal) {
    let test = TestDepartment::new();
    files.iter().for_each(|(path, text)| test.tree.set(path, *text));
    let report = RedTreeReport { trigger: "npm test".into(), source: RedTreeSource::UserBuild, output: None, oracle: None, after_ticket: None };
    let cause = RevertCause::Oncall { incident_id: "INC-1".into(), report, probes: 2 };
    let journal = RevertJournal { version: 1, checkpoint_id: "cp-2".into(), at: 7, ticket_id: "KX-1".into(), cr_id: "CR-1".into(), cause, files: Vec::new() }
        .with_files(&tree(&[("a.ts", Some("bad\n")), ("b.ts", Some("new\n"))]), &tree(&[("a.ts", Some("good\n")), ("b.ts", None)]));
    journal.write(&test.office.store, None).unwrap();
    (test, journal)
}

#[test]
fn the_tree_says_how_far_a_revert_came() {
    let foreign = Settlement::Foreign { paths: vec!["a.ts".into()], written: vec!["b.ts".into()] };
    for (files, settled, after) in [
        // Half written: the rest is written.
        ([Some("good\n"), Some("new\n")], Settlement::Reverted { completed: vec!["b.ts".into()] }, [Some("good\n"), None]),
        ([Some("good\n"), None], Settlement::Reverted { completed: Vec::new() }, [Some("good\n"), None]),
        ([Some("bad\n"), Some("new\n")], Settlement::NotStarted, [Some("bad\n"), Some("new\n")]),
        ([Some("mine\n"), None], foreign, [Some("mine\n"), None]),
    ] {
        let (test, journal) = revert(&[("a.ts", files[0]), ("b.ts", files[1])]);
        assert_eq!(block_on(settle(&test.site(None).unwrap(), &journal)).unwrap(), settled);
        assert_eq!([test.tree.get("a.ts").as_deref(), test.tree.get("b.ts").as_deref()], after);
    }
    let (test, journal) = revert(&[("a.ts", Some("good\n")), ("b.ts", Some("new\n"))]);
    test.tree.is_full.store(true, Ordering::Relaxed);
    assert_eq!(block_on(settle(&test.site(None).unwrap(), &journal)).unwrap(), Settlement::WriteFailed("disk full".into()));
}

#[test]
fn a_revert_journal_that_cannot_be_read_still_counts() {
    let (test, journal) = revert(&[]);
    let store = &test.office.store;
    let file = store.dir().join("revert-journal.json");
    let expected = concat!(
        r#"{"version":1,"checkpointId":"cp-2","at":7,"ticketId":"KX-1","crId":"CR-1","cause":{"kind":"oncall","incidentId":"INC-1","#,
        r#""report":{"trigger":"npm test","source":"user_build"},"probes":2},"files":[{"path":"a.ts","before":"bad\n","after":"good\n"},{"path":"b.ts","before":"new\n"}]}"#
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), expected);
    assert_eq!(RevertJournal::read(store, None), Some(journal.clone()));
    let epic = RevertCause::Epic { epic_id: "EP-1".into(), landings: vec![LandingRef { cr_id: "CR-1".into(), ticket_id: "KX-1".into() }] };
    RevertJournal { cause: epic, files: Vec::new(), ..journal }.write(store, Some("web")).unwrap();
    assert!(
        fs::read_to_string(store.dir().join("revert-journal-web.json")).unwrap().contains(r#""crId":"CR-1","files":[],"cause":{"kind":"epic","epicId":"EP-1""#)
    );
    fs::write(&file, "{\"version\":1").unwrap();
    assert!(RevertJournal::exists(store, None) && RevertJournal::read(store, None).is_none());
    RevertJournal::clear(store, None).unwrap();
    assert!(!RevertJournal::exists(store, None) && RevertJournal::exists(store, Some("web")));
}
