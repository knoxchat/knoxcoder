// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! When snapshots are taken and how long they stay, against 2.x (`tests/fixtures/upkeep/checkpoints.json`), and going back.

use crate::store::checkpoints::{Checkpoints, Mode, Strategy, roll_back};
use crate::store::{Db, semantic, snapshots};
use crate::testing::{TestBrain, fact, fixture};
use crate::types::MemoryCheckpoint;
use knox_util::clock;
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
struct Scenario {
    name: String,
    config: Value,
    /// As 2.x wrote the settings.
    saved: Value,
    steps: Vec<Step>,
}

#[derive(Deserialize)]
struct Step {
    event: Vec<Value>,
    made: Vec<String>,
    left: Vec<i64>,
    packed: Vec<bool>,
    files: usize,
}

fn set(db: &Db, strategy: &Value) {
    db.save_config("checkpoint_strategy", &strategy.to_string()).unwrap();
}

fn labels(db: &Db) -> Vec<String> {
    db.values("SELECT label FROM brain_checkpoints ORDER BY id", []).unwrap()
}

#[test]
fn takes_and_keeps_like_2x() {
    let start = clock::now_ms() / 1000 * 1000;
    for scenario in fixture::<Vec<Scenario>>("upkeep/checkpoints.json") {
        let test = TestBrain::new();
        let db = test.db();
        fact(&db, "One", "A fact.");
        set(&db, &scenario.config);
        let strategy = Strategy::of(&db).unwrap();
        set(&db, &scenario.saved);
        assert_eq!(Strategy::of(&db).unwrap(), strategy, "{}", scenario.name);

        let mut now = start;
        clock::set_for_test(Some(now));
        let checkpoints = Checkpoints::default();
        let mut count = 0;
        for step in &scenario.steps {
            let what = format!("{}: {:?}", scenario.name, step.event);
            let number = |at: usize| step.event[at].as_i64().unwrap();
            let text = |at: usize| step.event[at].as_str().unwrap();
            let mut made: Vec<String> = Vec::new();
            // Each is a second younger than the one before, which the clock of SQLite would not say.
            let mut note = |checkpoint: Option<MemoryCheckpoint>| {
                let Some(checkpoint) = checkpoint else { return };
                db.run("UPDATE brain_checkpoints SET created_at = datetime('now', ?) WHERE id = ?", (format!("{} seconds", count - 1000), checkpoint.id))
                    .unwrap();
                count += 1;
                made.push(checkpoint.label.split(":20").next().unwrap().to_owned() + if checkpoint.label.starts_with("auto:") { ":<time>" } else { "" });
            };
            let mut later = |ms: i64| {
                now += ms;
                clock::set_for_test(Some(now));
            };
            match text(0) {
                "change" => (0..number(1)).for_each(|_| {
                    later(5);
                    note(checkpoints.record_change(&db).unwrap());
                }),
                "destroy" => {
                    later(5);
                    note(checkpoints.before_destructive(&db, text(1)).unwrap());
                }
                "wait" => later(number(1) * 60_000),
                "linked" => {
                    later(5);
                    note(Some(snapshots::create(&db, "with files", Some(text(1)), false).unwrap()));
                }
                _ => drop(
                    db.run("UPDATE brain_checkpoints SET created_at = datetime('now', ?) WHERE id = ?", (format!("-{} days", number(2)), number(1))).unwrap(),
                ),
            }
            assert_eq!(made, step.made, "{what}");
            let mut left = db.rows::<(i64, String)>("SELECT id, snapshot_path FROM brain_checkpoints ORDER BY id", []).unwrap();
            if scenario.name == "size" && text(0) == "destroy" {
                // 2.x deleted the snapshot it had just taken when it was over the size, and then the memories.
                assert_eq!(left.pop().map(|(id, _)| id), Some(if text(1) == "a" { 2 } else { 3 }));
            } else {
                let files = std::fs::read_dir(db.dir()).unwrap().filter(|file| file.as_ref().unwrap().file_name().to_string_lossy().starts_with("checkpoint-"));
                assert_eq!(files.count(), step.files, "{what}");
            }
            let (ids, packed): (Vec<i64>, Vec<bool>) = left.into_iter().map(|(id, path)| (id, path.ends_with(".gz"))).unzip();
            assert_eq!((ids, packed), (step.left.clone(), step.packed.clone()), "{what}");
        }
        clock::set_for_test(None);
    }
}

#[test]
fn a_strategy_that_cannot_be_read_is_the_usual_one() {
    let test = TestBrain::new();
    let db = test.db();
    db.save_config("checkpoint_strategy", "{ not json").unwrap();
    assert_eq!(Strategy::of(&db).unwrap(), Strategy::default());
    set(&db, &serde_json::json!({ "mode": "time_interval" }));
    assert_eq!(Strategy::of(&db).unwrap(), Strategy { mode: Mode::TimeBased, ..Strategy::default() });
}

#[test]
fn going_back_can_be_undone() {
    let test = TestBrain::new();
    let db = test.db();
    // Nothing is taken by itself, and only one is kept.
    set(&db, &serde_json::json!({ "mode": "manual", "max_checkpoints": 1 }));
    let first = fact(&db, "First", "The gateway port is 4711.");
    let target = snapshots::create(&db, "by hand", None, false).unwrap();
    let second = fact(&db, "Second", "The team writes British English.");
    let here = |id: i64| semantic::get(&db, id).unwrap().is_some();

    let message = roll_back(&db, target.id).unwrap();
    assert!(message.starts_with("Rolled back to checkpoint \"by hand\" — restored 1 semantic"), "{message}");
    assert!(here(first) && !here(second));
    let all = labels(&db);
    assert!(all.len() == 2 && all[1].starts_with("auto:critical:rollback:"), "the target and the state before stay: {all:?}");
    let before = snapshots::list(&db, 1).unwrap()[0].id;
    assert!(message.ends_with(&format!("Checkpoint #{before} has the state before.")));
    // What memory held after a restore is the target, not what the restore replaced.
    assert_eq!(snapshots::nearest_before(&db, "2999-01-01T00:00:00.000Z").unwrap().unwrap().id, target.id);

    roll_back(&db, before).unwrap();
    assert!(here(first) && here(second));
}

#[test]
fn a_restore_that_fails_changes_nothing() {
    let test = TestBrain::new();
    let db = test.db();
    let id = fact(&db, "First", "The gateway port is 4711.");
    let target = snapshots::create(&db, "broken", None, false).unwrap();
    std::fs::write(&target.snapshot_path, "{ \"version\": 3, \"semantic\": [{ \"id\": 1 }, { \"id\": 1 }] }").unwrap();
    assert!(roll_back(&db, target.id).is_err());
    assert_eq!((labels(&db), semantic::get(&db, id).unwrap().map(|fact| fact.title)), (vec!["broken".into()], Some("First".into())));
    assert_eq!(roll_back(&db, 99).unwrap_err().to_string(), "Checkpoint #99 not found");
}
