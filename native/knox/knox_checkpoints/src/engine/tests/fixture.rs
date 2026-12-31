// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A store that 2.x wrote, with one file of every format: `tests/fixtures/store-2x`. Its workspace was
//! `/tmp/knox-fixture/project`, and `trees.json` has the SHA-256 of every file at every checkpoint, as 2.x rebuilt them.

use crate::engine::journal::{Journal, Phase};
use crate::engine::{Engine, Shared};
use crate::store::bundle::Bundle;
use crate::store::encryption::SECRET_ID;
use crate::store::{atomic, audit, durable, hmac, stash};
use crate::testing::TestHost;
use knox_util::crypto::sha256_hex;
use knox_util::js;
use knox_util::testing::GlobalDir;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const WORKSPACE: &str = "/tmp/knox-fixture/project";

pub(super) fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/store-2x")
}

fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap().map(Result::unwrap) {
        let to = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy(&entry.path(), &to);
        } else {
            fs::copy(entry.path(), to).unwrap();
        }
    }
}

/// An engine with a copy of the store, and the folder that has to live as long.
pub(super) fn open() -> (Engine, GlobalDir) {
    let global = GlobalDir::new();
    let host = Arc::new(TestHost::default());
    host.secrets.lock().unwrap().insert(SECRET_ID.into(), "07".repeat(32));
    let shared = Arc::new(Shared::new(host));
    copy(&fixture().join("store"), &crate::store::workspace::store_path(&shared.common, WORKSPACE));
    let mut engine = Engine::open(shared, WORKSPACE);
    // The key of the folder where the store was made: the same path has another one on Windows.
    engine.key = "bd0ef274fe819a08".into();
    (engine, global)
}

fn text(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

#[test]
fn every_file_of_every_checkpoint_is_there() {
    let (engine, _global) = open();
    let trees: BTreeMap<String, BTreeMap<String, String>> = serde_json::from_str(&text(&fixture().join("trees.json"))).unwrap();
    let key = engine.read_key().unwrap();
    assert_eq!(engine.history().len(), 3);
    for checkpoint in engine.history() {
        let tree = engine.state_at(&checkpoint.id).unwrap().unwrap();
        let hashes: BTreeMap<String, String> =
            tree.into_iter().map(|(path, state)| (path, sha256_hex(&state.bytes(&engine.store, key.as_ref()).unwrap()))).collect();
        assert_eq!(hashes, trees[&checkpoint.id]);
    }
    let health = engine.health().unwrap();
    assert_eq!((health.is_fixable(), health.incomplete_journal, health.valid_manifest_count), (true, true, 3));
    assert_eq!((health.orphan_blob_count, health.missing_blobs.len(), health.index_needs_rebuild), (0, 0, false));
}

#[test]
fn saving_gives_the_same_files() {
    let (engine, _global) = open();
    let store = &engine.store;
    let same = |name: &str, save: &dyn Fn()| {
        let before = text(&store.join(name));
        save();
        assert_eq!(text(&store.join(name)), before, "{name}");
    };
    for checkpoint in engine.history() {
        // The label and the pin came later, so they are at the end there.
        if checkpoint.label.is_none() {
            same(&format!("{}.json", checkpoint.id), &|| engine.save(&mut engine.load(&checkpoint.id).unwrap()).unwrap());
        }
    }
    same("stash/index.json", &|| stash::save(store, &stash::load(store)).unwrap());
    same("sessions.json", &|| durable::save_sessions(store, &durable::load_sessions(store)).unwrap());
    same("undo-stack.json", &|| durable::save_undo_stack(store, &durable::load_undo_stack(store).unwrap()).unwrap());
    same("restore-journal.json", &|| engine.write_journal(&engine.journal().unwrap()).unwrap());
    let log: String = audit::read(store).unwrap().iter().map(|event| js::stringify(event).unwrap() + "\n").collect();
    assert_eq!(log, text(&store.join("events.jsonl")));

    let index = |text: &str| {
        let mut index: Value = serde_json::from_str(text).unwrap();
        assert!(index["lastUpdated"].take().is_string());
        js::stringify_pretty(&index).unwrap()
    };
    let before = text(&store.join("index.json"));
    engine.save_index();
    assert_eq!(index(&text(&store.join("index.json"))), index(&before));
}

#[test]
fn a_shared_bundle_is_the_same_too() {
    let saved = text(&fixture().join("bundle.json"));
    let bundle = Bundle::parse(saved.as_bytes()).unwrap();
    let key = hmac::read_key(&fixture().join("hmac.key")).unwrap().unwrap();
    hmac::verify(&bundle, Some(&key)).unwrap();
    assert!(hmac::verify(&Bundle { content_sha256: "0".repeat(64), ..bundle.clone() }, Some(&key)).is_err());
    assert_eq!(js::stringify_pretty(&bundle).unwrap(), saved);
}

#[test]
fn an_unfinished_restore_without_a_backup_leaves_the_files_alone() {
    let (engine, _global) = open();
    let journal = engine.journal().unwrap();
    assert_eq!((journal.status, journal.backup_checkpoint_id.as_deref(), journal.planned_writes.len()), (Phase::Writing, None, 5));
    engine.recover_restore();
    assert!(engine.journal().is_none() && !Path::new(WORKSPACE).exists());

    // A journal of a version that is not known is not touched.
    let file = engine.store.join(crate::engine::journal::FILENAME);
    atomic::write(&file, json!({ "schemaVersion": 9, "checkpointId": "cp_x" }).to_string().as_bytes()).unwrap();
    assert!(engine.journal().is_none() && Journal::new("cp_x").checkpoint_id == "cp_x");
    engine.recover_restore();
    assert!(file.exists());
}
