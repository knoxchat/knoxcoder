// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The store over time: old formats, several windows, retention and repair (`persistence.migration.vitest.ts`,
//! `blobPins.vitest.ts`, `storeHealth.test.ts`, `storeHealthReport.test.ts` and the retention cases of
//! `checkpointBaseline.test.ts`).

use crate::engine::create::CreateOptions;
use crate::engine::health::{CorruptManifest, Health, Repair, Repaired, Severity};
use crate::engine::index::VERSION;
use crate::engine::{Engine, Shared};
use crate::model::{Branch, CaptureMode, ChangeType, Checkpoint, FileSnapshot, FileStats, Manifest};
use crate::store::integrity::digest;
use crate::store::{blobs, workspace};
use crate::testing::{PLAIN, Workspace};
use crate::time::Time;
use knox_util::{clock, crypto};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::{fs, thread};

const DAY: i64 = 86_400_000;

/// A manifest of schema 1 with its contents inline, as 1.138.x and 2.0.0-beta wrote it.
fn write_v1(ws: &Workspace, id: &str, files: &[(&str, &str)], created: &str) {
    let snapshots: Vec<Value> = files
        .iter()
        .map(|(path, content)| json!({"relativePath": path, "content": content, "encoding": "utf8", "lastModified": created, "size": content.len()}))
        .collect();
    let mut manifest = json!({"id": id, "description": id, "created": created, "workspacePath": ws.root, "skippedFiles": [], "schemaVersion": 1,
        "fileInventory": files.iter().map(|(path, _)| path).collect::<Vec<_>>(), "fileSnapshots": snapshots});
    let parsed: Manifest = serde_json::from_value(manifest.clone()).unwrap();
    manifest["contentSha256"] = digest(&parsed).unwrap().into();
    fs::create_dir_all(&ws.engine.store).unwrap();
    fs::write(ws.engine.manifest_path(id), manifest.to_string()).unwrap();
}

fn content(engine: &Engine, id: &str, path: &str) -> String {
    String::from_utf8(engine.state_at(id).unwrap().unwrap()[path].bytes(&engine.store, None).unwrap()).unwrap()
}

#[test]
fn a_store_of_schema_1_opens_and_its_index_is_kept_once() {
    let ws = Workspace::new(&[]);
    write_v1(&ws, "cp_1", &[("a.ts", "const a = 1;\n")], "2026-01-01T00:00:00.000Z");
    write_v1(&ws, "cp_2", &[("a.ts", "const a = 2;\n"), ("b.ts", "b")], "2026-01-02T00:00:00.000Z");
    let entry = |id: &str, day: u32| {
        json!({"id": id, "description": id, "created": format!("2026-01-0{day}T00:00:00.000Z"), "workspacePath": ws.root,
        "fileInventory": ["a.ts"], "fileSnapshots": []})
    };
    let old = json!({"messageCheckpoints": {"m1": "cp_1"}, "stableIdCheckpoints": {}, "checkpointHistory": [entry("cp_1", 1), entry("cp_2", 2)]}).to_string();
    fs::write(ws.engine.store.join("index.json"), &old).unwrap();

    let engine = ws.reopen();
    assert_eq!(engine.history().iter().map(|checkpoint| checkpoint.id.as_str()).collect::<Vec<_>>(), ["cp_1", "cp_2"]);
    assert_eq!(engine.state().messages.get("m1").unwrap(), "cp_1");
    assert_eq!((content(&engine, "cp_2", "a.ts"), content(&engine, "cp_2", "b.ts")), ("const a = 2;\n".into(), "b".into()));
    assert_eq!(ws.index()["indexVersion"], VERSION);
    assert_eq!(fs::read_to_string(engine.store.join("index.json.v0.bak")).unwrap(), old);
    assert_eq!(ws.manifest("cp_1")["schemaVersion"], 1);
    // Old checkpoints have neither.
    let checkpoint = engine.find("cp_1").unwrap();
    assert_eq!((checkpoint.intent, checkpoint.label), (None, None));

    // T11: the known files have the hashes of the blobs, though the manifests have only contents.
    assert_eq!(engine.state().known["b.ts"].hash, crypto::sha256_hex("b"));
    assert!(engine.restore("cp_2", &PLAIN).unwrap().success);
    assert_eq!(ws.read("a.ts"), "const a = 2;\n");
    // They do not say how they were captured, so the next one is whole.
    let next = engine.create(&CreateOptions::default()).unwrap().unwrap();
    assert_eq!(engine.find(&next).unwrap().capture_mode, Some(CaptureMode::Baseline));
}

/// Bundles of old versions have their contents inline.
#[test]
fn contents_move_into_blobs() {
    let ws = Workspace::new(&[]);
    let big = "line of code\n".repeat(160_000);
    let file = |path: &str, content: &str, encoding: &str| -> FileSnapshot {
        let time = "2026-02-01T00:00:00.000Z";
        serde_json::from_value(json!({ "relativePath": path, "content": content, "encoding": encoding, "lastModified": time, "size": 0 })).unwrap()
    };
    let gone = FileSnapshot { deleted: true, change_type: Some(ChangeType::Deleted), ..file("gone.ts", "", "utf8") };
    let info = Checkpoint { id: "cp_big".into(), workspace_path: Some(ws.engine.root.clone()), ..Checkpoint::default() };
    let file_snapshots = vec![file("big.ts", &big, "utf8"), file("logo.png", "iVBORwAA/w==", "base64"), gone];
    ws.engine.add(&mut Manifest { info, file_snapshots, ..Manifest::default() }).unwrap();

    let saved = ws.manifest("cp_big");
    assert_eq!((&saved["schemaVersion"], saved["contentSha256"].as_str().map(str::len)), (&json!(2), Some(64)));
    assert!(saved["fileSnapshots"].as_array().unwrap().iter().all(|file| file.get("content").is_none()));
    assert_eq!(saved["fileSnapshots"][0]["hash"], crypto::sha256_hex(big.as_bytes()));
    assert!(saved["fileSnapshots"][2].get("hash").is_none());
    let engine = ws.reopen();
    assert_eq!(content(&engine, "cp_big", "big.ts"), big);
    let tree = engine.state_at("cp_big").unwrap().unwrap();
    assert_eq!((tree.len(), tree["logo.png"].bytes(&engine.store, None).unwrap()), (2, b"\x89PNG\0\0\xff".to_vec()));
}

#[test]
fn a_lost_or_damaged_index_is_made_again() {
    let ws = Workspace::new(&[("keep.ts", "export const k = 1;\n")]);
    let id = ws.engine.create_for_message("message", Some("index source".into()), Some("stable".into()), None, None).unwrap().unwrap();
    let file = ws.engine.store.join("index.json");
    for damage in [None, Some("{")] {
        fs::remove_file(&file).unwrap();
        if let Some(text) = damage {
            fs::write(&file, text).unwrap();
        }
        let engine = ws.reopen();
        let checkpoint = engine.find(&id).unwrap();
        assert_eq!((checkpoint.description.as_str(), checkpoint.file_stats.unwrap().inventory_count), ("index source", Some(1)));
        assert_eq!(engine.state().messages["message"], id);
        assert_eq!(engine.state().stable_ids["stable"], id);
        assert!(file.exists());
    }
}

#[test]
fn the_index_stays_small() {
    let body = "payload-".repeat(2000);
    let ws = Workspace::new(&[("big.ts", &body)]);
    ws.checkpoint("index first");
    ws.write("big.ts", format!("{body}changed"));
    ws.checkpoint("index second");
    let index = ws.index();
    assert_eq!(index["checkpointHistory"].as_array().unwrap().len(), 2);
    for entry in index["checkpointHistory"].as_array().unwrap() {
        assert!(entry.get("fileSnapshots").is_none() && entry.get("fileInventory").is_none());
        assert_eq!(entry["fileStats"]["inventoryCount"], 1);
    }
    let size = fs::metadata(ws.engine.store.join("index.json")).unwrap().len();
    assert!(size < 8192, "{size}");
}

#[test]
fn intent_and_label_survive_a_reload() {
    let ws = Workspace::new(&[("a.ts", "const a = 1;")]);
    let options =
        CreateOptions { description: Some("Agent turn before write_file".into()), intent: Some("add jwt middleware".into()), ..CreateOptions::default() };
    let id = ws.create(options).unwrap();
    assert!(ws.engine.set_label(&id, Some(" Add jwt middleware · a.ts ")).unwrap());
    let engine = ws.reopen();
    let checkpoint = engine.find(&id).unwrap();
    assert_eq!((checkpoint.intent.as_deref(), checkpoint.label.as_deref()), (Some("add jwt middleware"), Some("Add jwt middleware · a.ts")));
    assert_eq!(content(&engine, &id, "a.ts"), "const a = 1;");
    assert!(engine.set_label(&id, Some(&"é".repeat(200))).unwrap());
    assert_eq!(engine.find(&id).unwrap().label.unwrap().chars().count(), 120);
    assert!(engine.set_label(&id, Some("  ")).unwrap());
    assert!(ws.manifest(&id).get("label").is_none());
}

#[test]
fn tags_and_pins_are_in_the_manifest_too() {
    let ws = Workspace::new(&[("a.ts", "1")]);
    let id = ws.checkpoint("tagged");
    let set = |tag: &str, present| ws.engine.set_tag(&id, tag, present).unwrap();
    assert!(set(" ship ", true) && set("ship", true));
    assert!(!set("", true) && !set(&"x".repeat(81), true) && !set("other", false));
    assert_eq!(ws.manifest(&id)["tags"], json!(["ship"]));
    assert!(set("ship", false));
    assert_eq!(ws.manifest(&id)["tags"], json!([]));
    assert!(ws.engine.set_pinned(&id, true).unwrap());
    assert_eq!(ws.manifest(&id)["pinned"], true);
    assert!(ws.reopen().find(&id).unwrap().is_pinned());
    assert!(!ws.engine.set_pinned("cp_missing", true).unwrap());
    // Fields of a newer version survive, and the digest still holds.
    ws.tamper(&id, |manifest| manifest["fromTheFuture"] = json!({"x": 1}));
    assert!(ws.engine.set_pinned(&id, false).unwrap());
    assert_eq!(ws.manifest(&id)["fromTheFuture"], json!({"x": 1}));
    assert!(ws.engine.load(&id).is_ok());
}

#[test]
fn two_windows_keep_the_checkpoints_of_each_other() {
    let ws = Workspace::new(&[]);
    let windows = [ws.reopen(), ws.reopen()];
    thread::scope(|scope| {
        for (window, engine) in windows.iter().enumerate() {
            scope.spawn(move || {
                for round in 1..=5 {
                    let id = format!("cp_{window}{round}");
                    let created = Time(1_767_225_600_000 + (window as i64 * 10 + round) * DAY);
                    let file = json!({"relativePath": "f.ts", "content": format!("v{window}{round}"), "encoding": "utf8", "lastModified": created, "size": 3});
                    let manifest = json!({"id": id, "description": id, "created": created, "workspacePath": engine.root, "fileInventory": ["f.ts"],
                        "skippedFiles": [], "fileSnapshots": [file]});
                    engine.add(&mut serde_json::from_value(manifest).unwrap()).unwrap();
                }
            });
        }
    });
    let ids = || -> Vec<String> {
        let index = ws.index();
        let mut ids: Vec<String> = index["checkpointHistory"].as_array().unwrap().iter().map(|entry| entry["id"].as_str().unwrap().into()).collect();
        ids.sort();
        ids
    };
    windows.iter().for_each(Engine::save_index);
    // Each has those of the other one, which wrote last or before.
    for window in &windows {
        window.enforce_retention();
        assert_eq!(window.state().history.len(), 10);
    }
    let all: Vec<String> = (0..2).flat_map(|window| (1..=5).map(move |round| format!("cp_{window}{round}"))).collect();
    assert_eq!(ids(), all);

    // What one window deleted, the old view of the other one does not bring back.
    assert!(windows[0].delete("cp_11").unwrap());
    assert!(!ids().contains(&"cp_11".into()));
    windows[0].save_index();
    assert!(!ids().contains(&"cp_11".into()));
    assert!(windows[0].load("cp_12").is_ok());
}

#[test]
fn deleting_frees_only_unshared_blobs() {
    let ws = Workspace::new(&[("keep.ts", "export const keep = 1;\n")]);
    let first = ws.checkpoint("gc first");
    ws.write("keep.ts", "export const keep = 2;\n");
    let second = ws.checkpoint("gc second");
    assert_eq!(ws.blobs().len(), 2);
    assert!(ws.engine.delete(&second).unwrap());
    assert_eq!(ws.blobs().len(), 1);
    assert!(ws.engine.delete(&first).unwrap());
    assert!(ws.blobs().is_empty());
    assert!(!ws.engine.delete(&first).unwrap());
}

#[test]
fn deleting_the_newest_checkpoint_forgets_its_files() {
    let ws = Workspace::new(&[("a.ts", "1")]);
    ws.checkpoint("one");
    ws.write("a.ts", "2");
    let newest = ws.checkpoint("two");
    ws.engine.delete(&newest).unwrap();
    // 2.x compared with the deleted checkpoint and found no change.
    let id = ws.checkpoint("three");
    assert_eq!(content(&ws.engine, &id, "a.ts"), "2");
}

#[test]
fn a_deleted_checkpoint_gives_its_files_to_the_next() {
    let ws = Workspace::new(&[("a.ts", "a1"), ("b.ts", "b1"), ("only-in-baseline.ts", "baseline")]);
    let first = ws.checkpoint("cp1");
    ws.write("a.ts", "a2");
    let middle = ws.checkpoint("cp2");
    ws.write("b.ts", "b3");
    let newest = ws.checkpoint("cp3");
    assert!(ws.engine.delete(&middle).unwrap());
    assert_eq!(ws.ids(), [first.clone(), newest.clone()]);
    assert_eq!(ws.manifest(&newest)["parentCheckpointId"], json!(first));
    for path in ["a.ts", "b.ts", "only-in-baseline.ts"] {
        ws.write(path, "clobbered");
    }
    assert!(ws.restore(&newest).success);
    assert_eq!(["a.ts", "b.ts", "only-in-baseline.ts"].map(|path| ws.read(path)), ["a2", "b3", "baseline"]);
    assert!(ws.restore(&first).success);
    assert_eq!(["a.ts", "b.ts"].map(|path| ws.read(path)), ["a1", "b1"]);
    // Also after the index was lost.
    fs::remove_file(ws.engine.store.join("index.json")).unwrap();
    assert_eq!(content(&ws.reopen(), &newest, "a.ts"), "a2");
}

#[test]
fn the_oldest_checkpoint_leaves_a_whole_one() {
    let ws = Workspace::new(&[("only-in-baseline.ts", "baseline"), ("shared.ts", "1")]);
    ws.checkpoint("baseline with unique file");
    ws.write("shared.ts", "2");
    let newest = ws.checkpoint("delta after shared edit");
    ws.engine.shared.change_settings(|settings| settings.max_checkpoints = 1);
    ws.engine.enforce_retention();
    assert_eq!(ws.ids(), [newest.clone()]);
    assert_eq!(ws.engine.find(&newest).unwrap().capture_mode, Some(CaptureMode::Baseline));
    ws.write("only-in-baseline.ts", "clobbered");
    ws.write("shared.ts", "999");
    assert!(ws.restore(&newest).success);
    assert_eq!((ws.read("only-in-baseline.ts"), ws.read("shared.ts")), ("baseline".into(), "2".into()));
}

/// Two lines from one root: `root → main`, and `root → side`, which was made in between.
fn forked() -> (Workspace, [String; 3]) {
    let ws = Workspace::new(&[("base.ts", "base"), ("f.ts", "root")]);
    let root = ws.checkpoint("root");
    let main = ws.engine.state().active_branch.clone().unwrap();
    let side = Branch { id: "br_side".into(), name: "side".into(), head_checkpoint_id: root.clone(), base_checkpoint_id: root.clone(), ..Branch::default() };
    let switch = |branch: &str| {
        ws.engine.state().active_branch = Some(branch.into());
        ws.engine.rebuild_known();
    };
    ws.engine.state().branches.push(side);
    switch("br_side");
    ws.write("f.ts", "side");
    ws.write("side.ts", "side");
    let on_side = ws.checkpoint("on side");
    switch(&main);
    ws.write("f.ts", "main");
    ws.remove("side.ts");
    let on_main = ws.checkpoint("on main");
    (ws, [root, on_side, on_main])
}

#[test]
fn a_deleted_checkpoint_does_not_mix_branches() {
    let expect = |ws: &Workspace, id: &str, files: &[(&str, &str)]| {
        assert_eq!(ws.tree(id), files.iter().map(|(path, _)| String::from(*path)).collect::<Vec<_>>());
        files.iter().for_each(|(path, text)| assert_eq!(content(&ws.engine, id, path), *text));
    };
    let (side_files, main_files) = ([("base.ts", "base"), ("f.ts", "side"), ("side.ts", "side")], [("base.ts", "base"), ("f.ts", "main")]);
    // The root belongs to both lines: 2.x gave its files only to the next one by time.
    let (ws, [root, side, main]) = forked();
    assert!(ws.engine.delete(&root).unwrap());
    expect(&ws, &side, &side_files);
    expect(&ws, &main, &main_files);
    ws.engine.rebuild_index();
    expect(&ws, &side, &side_files);
    expect(&ws, &main, &main_files);
    // The head of a branch has no next one: 2.x gave its files to the other branch.
    let (ws, [root, side, main]) = forked();
    assert!(ws.engine.delete(&side).unwrap());
    expect(&ws, &main, &main_files);
    assert_eq!(ws.engine.state().branches.iter().find(|branch| branch.id == "br_side").unwrap().head_checkpoint_id, root);
}

#[test]
fn pinned_and_sole_checkpoints_stay() {
    let ws = Workspace::new(&[("a.ts", "1")]);
    let first = ws.checkpoint("first");
    ws.write("a.ts", "2");
    let second = ws.checkpoint("second");
    ws.write("a.ts", "3");
    ws.checkpoint("third");
    assert!(ws.engine.set_pinned(&first, true).unwrap());
    ws.engine.shared.change_settings(|settings| settings.max_checkpoints = 1);
    ws.engine.enforce_retention();
    ws.engine.enforce_retention();
    assert!(ws.ids().contains(&first) && !ws.ids().contains(&second), "{:?}", ws.ids());
    // A person may delete it.
    assert!(ws.engine.delete(&first).unwrap());
}

#[test]
fn a_full_store_loses_the_oldest_unpinned_checkpoint() {
    let payload = "blob-payload-".repeat(400);
    let ws = Workspace::with(&[("blob.ts", &format!("{payload}-1"))], |settings| settings.compress = false);
    let first = ws.checkpoint("quota first");
    ws.write("blob.ts", format!("{payload}-2"));
    let second = ws.checkpoint("quota second");
    ws.write("blob.ts", format!("{payload}-3"));
    let third = ws.checkpoint("quota third");
    ws.engine.set_pinned(&first, true).unwrap();
    let quota = ws.engine.disk_usage() * 85 / 100;
    ws.engine.shared.change_settings(|settings| settings.max_storage_bytes = quota);
    ws.engine.enforce_retention();
    assert_eq!(ws.ids(), [first, third], "{second} is the oldest one without a pin");
}

/// Three checkpoints that each write `f.ts`, so that the blobs of `v1` and `v2` are only in old ones.
fn versions(age: impl Fn(i64) -> i64) -> (Workspace, Arc<Mutex<Option<Vec<String>>>>) {
    let ws = Workspace::new(&[]);
    let now = clock::now_ms();
    for n in 1..=3 {
        clock::set_for_test(Some(now - age(n)));
        ws.write("f.ts", format!("v{n}"));
        ws.checkpoint(&format!("v{n}"));
    }
    clock::set_for_test(None);
    let wanted = Arc::new(Mutex::new(Some(Vec::new())));
    let provider = wanted.clone();
    ws.engine.shared.pins.register_blobs("recipes", Arc::new(move || provider.lock().unwrap().clone().ok_or_else(|| anyhow::anyhow!("db unavailable"))));
    (ws, wanted)
}

fn has(ws: &Workspace) -> [bool; 3] {
    ["v1", "v2", "v3"].map(|text| blobs::exists(&ws.engine.store, &crypto::sha256_hex(text)))
}

#[test]
fn pinned_blobs_outlive_their_checkpoints() {
    let recent = |n| (4 - n) * 1000;
    let evict = |ws: &Workspace| {
        ws.engine.shared.change_settings(|settings| settings.max_checkpoints = 1);
        ws.engine.enforce_retention();
        assert_eq!(ws.ids().len(), 1);
    };
    let (ws, _) = versions(recent);
    evict(&ws);
    assert_eq!(has(&ws), [false, false, true]);

    let (ws, wanted) = versions(recent);
    *wanted.lock().unwrap() = Some(vec![crypto::sha256_hex("v1")]);
    evict(&ws);
    assert_eq!(has(&ws), [true, false, true]);
    // The recipe is gone.
    *wanted.lock().unwrap() = Some(Vec::new());
    assert_eq!(ws.engine.collect_garbage().count, 1);
    assert_eq!(has(&ws), [false, false, true]);

    // By age; the last one always stays.
    let (ws, wanted) = versions(|n| (40 - n) * DAY);
    *wanted.lock().unwrap() = Some(vec![crypto::sha256_hex("v2")]);
    assert_eq!(ws.engine.clean_up(7), 2);
    assert_eq!(has(&ws), [false, true, true]);

    let (ws, wanted) = versions(recent);
    *wanted.lock().unwrap() = Some(vec![crypto::sha256_hex("v1")]);
    ws.engine.shared.change_settings(|settings| (settings.max_checkpoints, settings.max_storage_bytes) = (0, 1));
    ws.engine.enforce_retention();
    assert_eq!(ws.ids().len(), 1);
    assert_eq!(has(&ws), [true, false, true]);
}

#[test]
fn an_unknown_need_stops_the_garbage_collection() {
    let (ws, wanted) = versions(|n| (4 - n) * 1000);
    let orphan = blobs::put(&ws.engine.store, b"orphan", &blobs::PutOptions::default()).unwrap();
    *wanted.lock().unwrap() = None;
    assert_eq!(ws.engine.collect_garbage().count, 0);
    assert!(blobs::exists(&ws.engine.store, &orphan));
}

#[test]
fn old_windows_file_urls_belong_to_the_folder() {
    let ws = Workspace::new(&[]);
    let record = |id: &str, path: String| Checkpoint { id: id.into(), workspace_path: Some(path), created: Time(id.len() as i64), ..Checkpoint::default() };
    let root = ws.engine.root.clone();
    let key =
        Checkpoint { workspace_path: Some("/somewhere/else".into()), workspace_key: Some(workspace::storage_key(&root)), ..record("cp-key", String::new()) };
    ws.engine.state().history = vec![record("cp-1", root.clone()), record("cp-2", "/tmp/other".into()), record("cp-3", format!("file://{root}/")), key];
    assert_eq!(ws.ids(), ["cp-1", "cp-3", "cp-key"]);
    // There is no manifest, and the entry goes all the same.
    assert!(ws.engine.delete("cp-1").unwrap());
    assert_eq!(ws.ids(), ["cp-3", "cp-key"]);
}

#[test]
fn a_history_without_manifests_can_be_repaired() {
    let ws = Workspace::new(&[]);
    let record = |id: &str, files: usize| Checkpoint {
        id: id.into(),
        workspace_path: Some(ws.engine.root.clone()),
        file_stats: Some(FileStats { total: files, modified: files, inventory_count: Some(files), ..FileStats::default() }),
        ..Checkpoint::default()
    };
    ws.engine.state().history = vec![record("cp_1786951919761_y1osvtjus", 6), record("cp_1786956984634_090rjh79j", 8)];
    assert!(ws.engine.health().unwrap().index_needs_rebuild);
    assert!(ws.engine.delete("cp_1786951919761_y1osvtjus").unwrap());
    assert_eq!(ws.ids(), ["cp_1786956984634_090rjh79j"]);
    assert!(ws.engine.repair(Repair { journal: false, index: true, garbage: false }).index_rebuilt);
    assert!(!ws.engine.health().unwrap().index_needs_rebuild);
}

#[test]
fn damage_is_reported_and_repaired() {
    let ws = Workspace::new(&[("keep.ts", "export const k = 1;\n")]);
    let id = ws.checkpoint("health baseline");
    assert_eq!(ws.engine.health().unwrap(), Health { valid_manifest_count: 1, ..Health::default() });
    let orphan = blobs::put(&ws.engine.store, b"orphan-bytes", &blobs::PutOptions::default()).unwrap();
    let before = ws.engine.health().unwrap();
    assert_eq!((before.orphan_blob_count, before.orphan_blob_bytes, before.is_fixable()), (1, 12, true));
    let garbage = Repair { journal: false, index: false, garbage: true };
    let repaired = ws.engine.repair(garbage);
    assert!(before.garbage_collected(&repaired, &ws.engine.health().unwrap()));
    assert!(!blobs::exists(&ws.engine.store, &orphan));
    ws.engine.repair(Repair::ALL);
    assert!(!ws.engine.health().unwrap().is_fixable());

    ws.engine.state().history.clear();
    assert!(ws.engine.health().unwrap().index_needs_rebuild);
    ws.engine.repair(Repair::ALL);
    assert_eq!(ws.ids(), [id.clone()]);

    // The blobs of a manifest whose digest is wrong are not garbage.
    let hash = ws.manifest(&id)["fileSnapshots"][0]["hash"].as_str().unwrap().to_owned();
    ws.tamper(&id, |manifest| manifest["contentSha256"] = "0".repeat(64).into());
    blobs::put(&ws.engine.store, b"true-orphan", &blobs::PutOptions::default()).unwrap();
    let damaged = ws.engine.health().unwrap();
    assert_eq!(damaged.corrupt_manifests, [CorruptManifest { checkpoint_id: id, reason: "contentSha256 mismatch".into() }]);
    assert_eq!((damaged.orphan_blob_count, damaged.severity()), (1, Severity::Critical));
    ws.engine.repair(garbage);
    assert_eq!(ws.blobs(), [hash]);
}

#[test]
fn an_interrupted_restore_is_damage_too() {
    let ws = Workspace::new(&[("keep.ts", "1")]);
    ws.checkpoint("journal source");
    let journal = json!({"schemaVersion": 1, "checkpointId": "cp_missing", "startedAt": "2026-08-17T07:31:59.761Z", "plannedWrites": [], "plannedDeletes": [],
        "completedWrites": [], "status": "writing"});
    fs::write(ws.engine.store.join("restore-journal.json"), journal.to_string()).unwrap();
    let health = ws.engine.health().unwrap();
    assert!(health.incomplete_journal);
    assert_eq!(health.journal_checkpoint_id.as_deref(), Some("cp_missing"));
    assert!(ws.engine.repair(Repair { journal: true, index: false, garbage: false }).journal_recovered);
    assert!(!ws.engine.health().unwrap().incomplete_journal);
}

#[test]
fn lost_blobs_are_reported() {
    let ws = Workspace::new(&[("keep.ts", "1")]);
    let id = ws.checkpoint("blob source");
    fs::remove_dir_all(blobs::objects_dir(&ws.engine.store)).unwrap();
    let health = ws.engine.health().unwrap();
    assert_eq!((health.missing_blobs.len(), health.missing_blobs[0].checkpoint_id.as_str()), (1, id.as_str()));
    assert_eq!((health.manifests_without_blobs[0].checkpoint_id.as_str(), health.severity()), (id.as_str(), Severity::Critical));
}

#[test]
fn how_bad_the_damage_is() {
    let healthy = Health::default;
    let corrupt = || vec![CorruptManifest { checkpoint_id: "cp_a".into(), reason: "checksum".into() }];
    for (health, severity, fixable) in [
        (healthy(), Severity::Healthy, false),
        (Health { corrupt_manifests: corrupt(), index_needs_rebuild: true, valid_manifest_count: 1, ..healthy() }, Severity::Warning, true),
        (Health { corrupt_manifests: corrupt(), ..healthy() }, Severity::Critical, false),
        (Health { incomplete_journal: true, ..healthy() }, Severity::Critical, true),
        (Health { incomplete_journal: true, corrupt_manifests: corrupt(), ..healthy() }, Severity::Critical, true),
        (Health { orphan_blob_count: 2, orphan_blob_bytes: 10, valid_manifest_count: 1, ..healthy() }, Severity::Warning, true),
        (Health { orphan_blob_count: 2, corrupt_manifests: corrupt(), ..healthy() }, Severity::Critical, false),
    ] {
        assert_eq!((health.severity(), health.is_fixable()), (severity, fixable), "{health:?}");
    }
    let dirty = Health { orphan_blob_count: 2, ..healthy() };
    let leftover = Health { orphan_blob_count: 1, corrupt_manifests: corrupt(), ..healthy() };
    let deleted = |blobs_deleted| Repaired { blobs_deleted, ..Repaired::default() };
    assert!(healthy().garbage_collected(&deleted(0), &healthy()));
    assert!(!dirty.garbage_collected(&deleted(0), &dirty));
    assert!(dirty.garbage_collected(&deleted(2), &healthy()));
    assert!(dirty.garbage_collected(&deleted(1), &leftover));
}

#[test]
fn the_listed_number_of_files_is_the_whole_tree() {
    let manifest = |value: Value| serde_json::from_value::<Manifest>(value).unwrap();
    let count = |value| manifest(value).listed_file_count();
    assert_eq!(count(json!({"fileInventory": ["a.ts", "b.ts", "c.ts"], "fileSnapshots": [{"relativePath": "b.ts"}]})), 3);
    assert_eq!(count(json!({"fileSnapshots": [{"relativePath": "keep.ts"}, {"relativePath": "gone.ts", "deleted": true}]})), 1);
    assert_eq!(count(json!({"fileStats": {"total": 1, "created": 0, "deleted": 0, "modified": 1, "inventoryCount": 4}})), 4);

    let ws = Workspace::new(&[("a.ts", "1"), ("b.ts", "1")]);
    ws.checkpoint("ide baseline");
    ws.write("a.ts", "2");
    ws.checkpoint("ide delta");
    assert_eq!(ws.engine.history().iter().map(Checkpoint::listed_file_count).collect::<Vec<_>>(), [2, 2]);
}

#[test]
fn numbers_about_the_history() {
    let ws = Workspace::new(&[("a.ts", "1")]);
    assert_eq!((ws.engine.statistics().avg_checkpoint_size, ws.engine.statistics().oldest_checkpoint), (0, None));
    ws.checkpoint("one");
    ws.write("a.ts", "2");
    ws.checkpoint("two");
    let statistics = ws.engine.statistics();
    assert_eq!((statistics.total_checkpoints, statistics.total_sessions), (2, 1));
    assert!(statistics.oldest_checkpoint < statistics.newest_checkpoint);
    assert!(statistics.total_storage_bytes > 0);
}

#[test]
fn folders_have_their_own_stores() {
    let ws = Workspace::new(&[("proj-a/src/app.ts", "a"), ("proj-b/src/app.ts", "b")]);
    let shared = Arc::new(Shared::new(ws.host.clone()));
    let [a, b] = ["proj-a", "proj-b"].map(|name| Engine::open(shared.clone(), &ws.root.join(name).to_string_lossy()));
    let [id_a, id_b] = [&a, &b].map(|engine| engine.create(&CreateOptions::default()).unwrap().unwrap());
    assert_ne!(a.store, b.store);
    assert_ne!(crate::testing::blob_names(&a.store), crate::testing::blob_names(&b.store));
    assert_ne!(a.find(&id_a).unwrap().workspace_key, b.find(&id_b).unwrap().workspace_key);
    ws.write("proj-b/src/app.ts", "b-edited");
    ws.write("proj-a/src/app.ts", "a-edited");
    assert!(b.restore(&id_b, &PLAIN).unwrap().success);
    assert_eq!((ws.read("proj-b/src/app.ts"), ws.read("proj-a/src/app.ts")), ("b".into(), "a-edited".into()));
}
