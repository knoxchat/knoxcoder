// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Export, import and sharing (`checkpointBundle.test.ts`, `shareBundles.test.ts` and the import cases of others).

use super::fixture::{fixture, open};
use crate::engine::Shared;
use crate::engine::create::CreateOptions;
use crate::engine::transfer::{ExportOptions, ImportOptions, ShareOptions, panel_record};
use crate::store::audit::{self, Action, Event};
use crate::store::bundle::{Bundle, BundleError, BundleProblem};
use crate::store::{blobs, hmac};
use crate::testing::Workspace;
use crate::{engine::Engine, id};
use knox_util::js;
use serde_json::{Map, Value, json};
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

const REPLACE: ImportOptions = ImportOptions { replace: true, remap_ids: false, allow_workspace_mismatch: false, on_recipes: None };
const ANY: ImportOptions = ImportOptions { replace: false, remap_ids: false, allow_workspace_mismatch: true, on_recipes: None };

fn problem(result: anyhow::Result<usize>) -> BundleProblem {
    result.unwrap_err().downcast_ref::<BundleError>().unwrap().problem
}

/// An engine of the same folder with an empty store.
fn elsewhere(ws: &Workspace) -> (Engine, knox_util::testing::TempDir) {
    let dir = knox_util::testing::TempDir::new("elsewhere");
    let mut shared = Shared::new(ws.host.clone());
    shared.common = dir.path().join("checkpoints");
    (Engine::open(Arc::new(shared), &ws.root.to_string_lossy()), dir)
}

fn text_at(engine: &Engine, id: &str, path: &str) -> String {
    let tree = engine.state_at(id).unwrap().unwrap();
    String::from_utf8(tree[path].bytes(&engine.store, None).unwrap()).unwrap()
}

#[test]
fn a_bundle_is_the_one_of_2_x() {
    let (engine, global) = open();
    let file = global.path().join("bundle.json");
    assert_eq!(engine.export(&file, &ExportOptions::default()).unwrap(), 3);
    let mut own = Bundle::parse(&fs::read(&file).unwrap()).unwrap();
    let theirs = fs::read_to_string(fixture().join("bundle-all.json")).unwrap();
    let saved = Bundle::parse(theirs.as_bytes()).unwrap();
    // The same bytes, packed by another gzip.
    let bytes = |bundle: &Bundle| bundle.blobs.iter().map(|blob| blob.decode().unwrap()).collect::<Vec<_>>();
    assert_eq!(bytes(&own), bytes(&saved));
    (own.exported_at, own.blobs) = (saved.exported_at, saved.blobs);
    // 2.x left these out.
    let left_out: usize = own.checkpoints.iter_mut().map(|record| ["intent", "label"].iter().filter(|key| record.shift_remove(**key).is_some()).count()).sum();
    assert!(left_out > 0);
    assert_eq!(js::stringify_pretty(&own.seal().unwrap()).unwrap(), theirs);
}

#[test]
fn checkpoints_come_back_from_a_bundle() {
    let ws = Workspace::new(&[("src/a.ts", "export const a = 1;\n"), ("src/b.ts", "export const b = 1;\n")]);
    let baseline = ws.checkpoint("baseline");
    ws.write("src/b.ts", "export const b = 2;\n");
    let options =
        CreateOptions { description: Some("after edit".into()), message_id: Some("m1".into()), intent: Some("wish".into()), ..CreateOptions::default() };
    let delta = ws.create(options).unwrap();
    let file = ws.beside("bundle.json");
    assert_eq!(ws.engine.export(&file, &ExportOptions::default()).unwrap(), 2);
    ws.write("src/a.ts", "export const a = 999;\n");
    ws.write("src/b.ts", "export const b = 999;\n");

    let (other, _dir) = elsewhere(&ws);
    assert_eq!(other.import(&file, &REPLACE).unwrap(), 2);
    for id in [&baseline, &delta] {
        assert_eq!(other.state_at(id).unwrap(), ws.engine.state_at(id).unwrap());
    }
    let info = other.find(&delta).unwrap();
    assert_eq!((info.intent.as_deref(), info.parent_checkpoint_id.as_ref()), (Some("wish"), Some(&baseline)));
    {
        let state = other.state();
        assert_eq!(state.messages["m1"], delta);
        assert_eq!((state.active().unwrap().name.as_str(), &state.active().unwrap().head_checkpoint_id), ("main", &delta));
    }
    // The files are older than the import, and still count as changed.
    let next = other.create(&CreateOptions::default()).unwrap().unwrap();
    assert_eq!(text_at(&other, &next, "src/a.ts"), "export const a = 999;\n");
    assert!(other.restore(&delta, &crate::testing::PLAIN).unwrap().success);
    assert_eq!([ws.read("src/a.ts"), ws.read("src/b.ts")], ["export const a = 1;\n", "export const b = 2;\n"]);
}

#[test]
fn a_checkpoint_without_the_ones_before_it_is_still_whole() {
    let ws = Workspace::new(&[("a.ts", "a"), ("b.ts", "b"), ("gone.ts", "x")]);
    let first = ws.checkpoint("first");
    ws.write("b.ts", "b2");
    ws.remove("gone.ts");
    let second = ws.checkpoint("second");
    let file = ws.beside("one.json");
    ws.engine.export(&file, &ExportOptions { checkpoint_ids: vec![second.clone(), second.clone()], ..ExportOptions::default() }).unwrap();
    let (other, _dir) = elsewhere(&ws);
    assert_eq!(other.import(&file, &ImportOptions::default()).unwrap(), 1);
    assert_eq!(other.state_at(&second).unwrap().unwrap().into_keys().collect::<Vec<_>>(), ["a.ts", "b.ts"]);
    // In the store it is from, it is a copy with the same files.
    assert_eq!(ws.engine.import(&file, &ImportOptions::default()).unwrap(), 1);
    let copy = ws.ids().into_iter().find(|id| *id != first && *id != second).unwrap();
    assert_eq!(ws.tree(&copy), ["a.ts", "b.ts"]);
}

#[test]
fn damaged_bundles_change_nothing() {
    let ws = Workspace::new(&[("keep.ts", "export const k = 1;\n")]);
    ws.checkpoint("keep");
    let file = ws.beside("bundle.json");
    ws.engine.export(&file, &ExportOptions::default()).unwrap();
    let original = fs::read(&file).unwrap();
    let (other, _dir) = elsewhere(&ws);
    fs::write(&file, &original[..original.len() / 2]).unwrap();
    assert_eq!(problem(other.import(&file, &ImportOptions::default())), BundleProblem::Truncated);
    let mut changed: Value = serde_json::from_slice(&original).unwrap();
    changed["blobs"][0]["data"] = "bm9wZQ==".into();
    fs::write(&file, changed.to_string()).unwrap();
    assert_eq!(problem(other.import(&file, &ImportOptions::default())), BundleProblem::ChecksumMismatch);
    fs::write(&file, "[1]").unwrap();
    assert_eq!(problem(other.import(&file, &ImportOptions::default())), BundleProblem::InvalidFormat);
    assert!(other.history().is_empty());
    assert!(other.import(&ws.beside("none.json"), &ImportOptions::default()).is_err());
    let failed = audit::trail(&other.store, 10, Some(Action::Import)).unwrap();
    assert_eq!(failed.len(), 4);
    assert!(
        ws.engine.export(&file, &ExportOptions { checkpoint_ids: vec!["cp_x".into()], ..ExportOptions::default() }).unwrap_err().to_string().ends_with("cp_x")
    );
    assert_eq!(other.export(&file, &ExportOptions::default()).unwrap_err().to_string(), "No checkpoints to export");
}

/// A sealed bundle with one checkpoint.
fn crafted(id: &str, path: &str) -> Value {
    let mut record: Map<String, Value> = serde_json::from_value(json!({
        "id": id, "description": "evil", "created": "2026-01-01T00:00:00.000Z", "schemaVersion": 2, "fileInventory": [path],
        "fileSnapshots": [{"relativePath": path, "encoding": "utf8", "lastModified": "2026-01-01T00:00:00.000Z", "size": 0, "deleted": true, "changeType": "deleted"}],
    }))
    .unwrap();
    let digest = crate::store::integrity::digest(&serde_json::from_value(Value::Object(record.clone())).unwrap()).unwrap();
    record.insert("contentSha256".into(), digest.into());
    let bundle = Bundle { exported_at: "2026-01-01T00:00:00.000Z".into(), checkpoint_ids: vec![id.into()], checkpoints: vec![record], ..Bundle::default() };
    serde_json::to_value(bundle.seal().unwrap()).unwrap()
}

#[test]
fn a_bundle_cannot_leave_the_workspace_or_the_store() {
    let ws = Workspace::new(&[("a.ts", "a")]);
    let file = ws.beside("evil.json");
    fs::write(&file, crafted(&id::new_checkpoint_id(), "../outside.txt").to_string()).unwrap();
    assert_eq!(problem(ws.engine.import(&file, &ANY)), BundleProblem::PathEscape);
    assert!(ws.ids().is_empty());
    // 2.x wrote the manifest to where the id leads.
    fs::write(&file, crafted("../../../evil", "a.ts").to_string()).unwrap();
    assert_eq!(ws.engine.import(&file, &ANY).unwrap(), 1);
    assert!(id::is_checkpoint_id(&ws.ids()[0]));
    assert!(!ws.engine.store.join("../../../evil.json").exists());
}

#[test]
fn a_bundle_of_another_workspace_needs_a_yes() {
    let ws = Workspace::new(&[("keep.ts", "k")]);
    ws.checkpoint("ws");
    let file = ws.beside("bundle.json");
    ws.engine.export(&file, &ExportOptions::default()).unwrap();
    let other = Engine::open(ws.engine.shared.clone(), &ws.beside("other").to_string_lossy());
    let refused = other.import(&file, &ImportOptions::default()).unwrap_err();
    let refused = refused.downcast_ref::<BundleError>().unwrap();
    assert_eq!((refused.problem, refused.workspace.as_deref()), (BundleProblem::WorkspaceMismatch, Some(&*ws.engine.root)));
    assert!(other.history().is_empty());
    assert_eq!(other.import(&file, &ANY).unwrap(), 1);
    assert!(other.owns(&other.history()[0]));
}

#[test]
fn imported_checkpoints_are_a_line_of_their_own() {
    let ws = Workspace::new(&[("a.ts", "1")]);
    let first = ws.create(CreateOptions { description: Some("original".into()), message_id: Some("m1".into()), ..CreateOptions::default() }).unwrap();
    ws.write("a.ts", "2");
    let second = ws.checkpoint("second");
    let file = ws.beside("bundle.json");
    ws.engine.export(&file, &ExportOptions::default()).unwrap();
    ws.write("a.ts", "3");
    let third = ws.checkpoint("third");
    for count in [4, 6] {
        let options = ImportOptions { remap_ids: count == 6, ..ImportOptions::default() };
        // The same line twice: 2.x gave the copies the parents of the originals.
        assert_eq!(ws.engine.import(&file, &options).unwrap(), 2);
        assert_eq!(ws.ids().len(), count + 1);
    }
    let copies: Vec<_> = ws.engine.history().into_iter().filter(|own| ![&first, &second, &third].contains(&&own.id)).collect();
    for copy in &copies {
        assert_eq!(text_at(&ws.engine, &copy.id, "a.ts"), if copy.description == "original" { "1" } else { "2" });
        assert!(copy.parent_checkpoint_id.as_ref().is_some_and(|parent| *parent != first));
    }
    {
        let state = ws.engine.state();
        let names: Vec<&str> = state.branches.iter().map(|branch| branch.name.as_str()).collect();
        assert_eq!(names, ["main", "imported", "imported-2"]);
        assert_eq!((&state.active().unwrap().head_checkpoint_id, &state.messages["m1"]), (&third, &first));
    }
    // The line of the workspace goes on as if nothing had happened.
    ws.write("b.ts", "b");
    let fourth = ws.checkpoint("fourth");
    assert_eq!((ws.saved(&fourth), text_at(&ws.engine, &fourth, "a.ts")), (vec!["b.ts".to_owned()], "3".to_owned()));
    let copy = ws.engine.checkout(&copies.last().unwrap().id, None).unwrap();
    assert!(copy.success(), "{copy:?}");
    assert_eq!((ws.read("a.ts").as_str(), ws.exists("b.ts")), ("2", false));
}

#[test]
fn a_replaced_history_is_gone() {
    let ws = Workspace::new(&[("a.ts", "1")]);
    ws.checkpoint("one");
    let file = ws.beside("bundle.json");
    ws.engine.export(&file, &ExportOptions::default()).unwrap();
    ws.write("a.ts", "2");
    let second = ws.checkpoint("two");
    ws.write("a.ts", "3");
    ws.engine.push_stash(None).unwrap();
    let refused = ws.engine.import(&file, &REPLACE).unwrap_err().to_string();
    assert_eq!((refused, ws.ids().len()), (format!("Checkpoint {second} is the base of a stash"), 2));
    for entry in ws.engine.stashes() {
        ws.engine.drop_stash(Some(&entry.id)).unwrap();
    }
    assert_eq!(ws.engine.import(&file, &REPLACE).unwrap(), 1);
    assert!(!ws.engine.manifest_path(&second).exists());
    assert_eq!((ws.ids().len(), ws.blobs().len(), ws.reopen().history().len()), (1, 1, 1));
}

#[test]
fn what_does_not_fit_is_refused() {
    let ws = Workspace::new(&[("keep.ts", &"x".repeat(2048))]);
    ws.checkpoint("quota");
    let file = ws.beside("bundle.json");
    ws.engine.export(&file, &ExportOptions::default()).unwrap();
    let (other, _dir) = elsewhere(&ws);
    other.shared.change_settings(|settings| settings.max_storage_bytes = 64);
    assert_eq!(problem(other.import(&file, &ImportOptions::default())), BundleProblem::TooLarge);
    assert_eq!(problem(other.import(&file, &REPLACE)), BundleProblem::TooLarge);
    fs::File::options().write(true).open(&file).unwrap().set_len(10 * 1024 * 1024 + 1).unwrap();
    assert!(other.import(&file, &ImportOptions::default()).unwrap_err().to_string().starts_with("Checkpoint bundle is too large"));
    assert!(other.history().is_empty());
}

#[test]
fn exports_from_before_bundles_are_read() {
    let ws = Workspace::new(&[]);
    let file = ws.beside("old.json");
    let old = |files: Value| {
        json!({
            "workspace": ws.engine.root,
            "checkpoints": [{"id": "cp_1754000000000_abc", "description": "old", "created": "2026-01-01T00:00:00.000Z", "fileSnapshots": files}],
            "messageCheckpoints": {"m": "cp_1754000000000_abc"},
        })
    };
    fs::write(&file, old(json!([{"relativePath": "a.ts", "encoding": "utf8", "size": 1}])).to_string()).unwrap();
    let error = ws.engine.import(&file, &ImportOptions::default()).unwrap_err().to_string();
    assert_eq!(error, "Legacy bundle is missing file contents; re-export from a current Knox build");
    fs::write(&file, old(json!([{"relativePath": "a.ts", "encoding": "utf8", "size": 3, "content": "old"}])).to_string()).unwrap();
    assert_eq!(ws.engine.import(&file, &ImportOptions::default()).unwrap(), 1);
    assert_eq!(text_at(&ws.engine, "cp_1754000000000_abc", "a.ts"), "old");
    assert_eq!(ws.engine.state().messages["m"], "cp_1754000000000_abc");
}

#[test]
fn recipes_travel_with_their_blobs() {
    let ws = Workspace::new(&[("a.ts", "a")]);
    ws.checkpoint("base");
    let blob = blobs::put(&ws.engine.store, b"recipe", &ws.engine.put_options().unwrap()).unwrap();
    let recipes = vec![json!({"title": "Add Header", "steps": [{"kind": "write_file", "path": "h.ts", "blobHash": blob}]})];
    let file = ws.beside("recipes.json");
    ws.engine.export(&file, &ExportOptions { recipes: recipes.clone(), ..ExportOptions::default() }).unwrap();
    let (other, _dir) = elsewhere(&ws);
    let got = Arc::new(Mutex::new(Vec::new()));
    let (store, taken, hash) = (other.store.clone(), got.clone(), blob.clone());
    let on_recipes = Arc::new(move |recipes: Vec<Value>, hashes: &std::collections::HashSet<String>| {
        assert!(hashes.contains(&hash) && blobs::exists(&store, &hash));
        *taken.lock().unwrap() = recipes;
        Ok(())
    });
    other.import(&file, &ImportOptions { on_recipes: Some(on_recipes), ..REPLACE }).unwrap();
    assert_eq!(*got.lock().unwrap(), recipes);
}

#[test]
fn a_shared_bundle_is_signed_and_listed() {
    let ws = Workspace::new(&[("src/a.ts", "export const a = 1;\n")]);
    let id = ws.checkpoint("share baseline");
    let file = ws.beside("new/handoff.json");
    let options = ShareOptions { checkpoint_ids: vec![id.clone()], description: Some(" USB handoff ".into()), ..ShareOptions::default() };
    let shared = ws.engine.share(&file, options).unwrap();
    assert_eq!((shared.description.as_str(), shared.checkpoint_count, &shared.checkpoint_ids, shared.exists), ("USB handoff", 1, &vec![id.clone()], true));
    let bundle = Bundle::parse(&fs::read(&file).unwrap()).unwrap();
    assert_eq!((&bundle.hmac_sha256, &bundle.hmac_key_id), (&shared.hmac_sha256, &shared.hmac_key_id));
    let again = ws.engine.share(&ws.beside("two.json"), ShareOptions::default()).unwrap();
    assert_eq!((again.description.as_str(), again.shared_by.as_str()), ("Shared 1 checkpoint", "test-machine"));
    fs::remove_file(ws.beside("two.json")).unwrap();
    let listed = ws.engine.shared_bundles().unwrap();
    assert_eq!(listed.iter().map(|bundle| (bundle.id.as_str(), bundle.exists)).collect::<Vec<_>>(), [(again.id.as_str(), false), (shared.id.as_str(), true)]);

    // The signature counts where the key is the same, and only there.
    let mut tampered: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    tampered["hmacSha256"] = "0".repeat(64).into();
    fs::write(&file, tampered.to_string()).unwrap();
    assert_eq!(problem(ws.engine.import(&file, &REPLACE)), BundleProblem::HmacMismatch);
    let (other, _dir) = elsewhere(&ws);
    hmac::read_or_create_key(&other.shared.hmac_key_file()).unwrap();
    assert_eq!(other.import(&file, &REPLACE).unwrap(), 1);
    assert_eq!(other.state_at(&id).unwrap(), ws.engine.state_at(&id).unwrap());
    // A failed one is in the log, but not in the list.
    let _ = other.share(Path::new(&other.root), ShareOptions::default()).unwrap_err();
    assert!(other.shared_bundles().unwrap().is_empty());
}

#[test]
fn events_have_a_row_on_the_page() {
    let event = Event {
        timestamp: "2026-01-01T00:00:00.000Z".into(),
        user_id: "m".into(),
        ..Event::success(Action::Share).resource("/x.json").detail("bundleId", "b")
    };
    let row = panel_record(&event, 3).unwrap();
    assert_eq!(row.id, "2026-01-01T00:00:00.000Z:share:/x.json:3");
    assert_eq!((row.resource_type.as_str(), row.outcome.as_str(), row.details.as_str()), ("checkpoint_bundle", "Success", r#"{"bundleId":"b"}"#));
    let failed = panel_record(&Event::failure(Action::StorageSnapshot, "bad"), 0).unwrap();
    assert_eq!(
        (failed.action.as_str(), failed.resource_type.as_str(), failed.outcome.as_str(), failed.details.as_str()),
        ("storage_snapshot", "checkpoint", "Failure", r#"{"error":"bad"}"#)
    );
}
