// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Restores and what protects the files of the user (`checkpointIntegration.test.ts`, `restorePreview.test.ts`,
//! `checkpointEncryption.test.ts` and the restore cases of `checkpointBaseline.test.ts`).

use crate::engine::create::CreateOptions;
use crate::engine::diff::{Diff, FileDiff, Status, summarize};
use crate::engine::journal::{FILENAME, Journal};
use crate::engine::restore::{OnConflict, RestoreOptions, Restored};
use crate::engine::{Engine, journal};
use crate::store::encryption::SECRET_ID;
use crate::testing::{PLAIN, Workspace};
use knox_types::checkpoint::CheckpointRef;
use serde_json::json;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::Ordering;

const DEFAULT: fn() -> RestoreOptions = RestoreOptions::default;

fn journal_exists(engine: &Engine) -> bool {
    engine.store.join(FILENAME).exists()
}

/// Runs `action` when the restore is about to write `path`.
fn before_write(ws: &Workspace, path: &'static str, mut action: impl FnMut() + Send + 'static) {
    let hook = move |message: &str| {
        if message.contains("Restoring") && message.contains(path) {
            action();
        }
    };
    *ws.host.on_progress.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Box::new(hook));
}

fn no_hook(ws: &Workspace) {
    *ws.host.on_progress.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
}

/// A folder where the file should be, so that the write fails.
fn block(ws: &Workspace, path: &'static str) {
    let target = ws.root.join(path);
    before_write(ws, path, move || {
        fs::remove_file(&target).unwrap();
        fs::create_dir_all(target.join("in the way")).unwrap();
    });
}

#[test]
fn damaged_checkpoints_write_nothing() {
    let ws = Workspace::new(&[("keep.ts", "export const k = 1;\n")]);
    let id = ws.checkpoint("integrity baseline");
    let whole = ws.manifest(&id);
    ws.write("keep.ts", "export const k = 2;\n");
    for damage in ["checksum", "json", "blob"] {
        fs::write(ws.engine.manifest_path(&id), whole.to_string()).unwrap();
        match damage {
            "checksum" => ws.tamper(&id, |manifest| manifest["fileSnapshots"][0]["hash"] = "tampered".into()),
            "json" => fs::write(ws.engine.manifest_path(&id), "{").unwrap(),
            _ => {
                let hash = whole["fileSnapshots"][0]["hash"].as_str().unwrap();
                fs::write(ws.engine.store.join("objects").join(&hash[..2]).join(hash), "other bytes").unwrap();
            }
        }
        let error = ws.engine.restore(&id, &DEFAULT()).unwrap_err().to_string();
        assert!(error.contains("corrupt"), "{damage}: {error}");
        assert_eq!(ws.read("keep.ts"), "export const k = 2;\n");
        assert_eq!(ws.ids().len(), 1, "{damage}: no safety checkpoint is needed");
    }
    assert_eq!(ws.engine.restore("cp_missing", &DEFAULT()).unwrap_err().to_string(), "Checkpoint cp_missing not found");
}

/// A checkpoint of an old version, which has no digest.
fn plant(ws: &Workspace, path: &str) -> String {
    let id = "cp_1786951919761_y1osvtjus";
    let created = "2026-08-17T07:31:59.761Z";
    let file = json!({"relativePath": path, "content": "pwned", "encoding": "utf8", "lastModified": created, "size": 5, "changeType": "created"});
    let manifest = json!({"id": id, "description": "Crafted escape", "created": created, "workspacePath": ws.root, "captureMode": "baseline",
        "fileSnapshots": [file], "fileInventory": [path]});
    fs::create_dir_all(&ws.engine.store).unwrap();
    fs::write(ws.engine.manifest_path(id), manifest.to_string()).unwrap();
    ws.engine.rebuild_index();
    id.into()
}

#[test]
fn no_path_leads_out_of_the_workspace() {
    for path in ["../outside-knox-cp.txt", "/tmp/outside-knox-cp.txt", "a/../../outside-knox-cp.txt"] {
        let ws = Workspace::new(&[]);
        let id = plant(&ws, path);
        let result = ws.restore(&id);
        assert!(!result.success);
        assert_eq!(result.failed[0].path, path);
        assert!(!ws.beside("outside-knox-cp.txt").exists());
        assert!(!ws.engine.restore_files(&id, &[path.into()]).unwrap().success);
        assert!(!ws.beside("outside-knox-cp.txt").exists());
    }
}

#[cfg(unix)]
#[test]
fn a_link_is_not_followed_out_of_the_workspace() {
    let ws = Workspace::new(&[("lib/a.ts", "1"), ("b.ts", "1")]);
    let id = ws.checkpoint("before the link");
    let outside = ws.beside("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("a.ts"), "somebody else's").unwrap();
    fs::remove_dir_all(ws.root.join("lib")).unwrap();
    std::os::unix::fs::symlink(&outside, ws.root.join("lib")).unwrap();
    ws.write("b.ts", "2");
    // 2.x wrote through the link.
    let result = ws.engine.restore(&id, &DEFAULT()).unwrap();
    assert!(!result.success);
    assert_eq!(result.failed[0].path, "lib/a.ts");
    assert_eq!(fs::read_to_string(outside.join("a.ts")).unwrap(), "somebody else's");
    assert_eq!(ws.read("b.ts"), "2");
}

#[test]
fn a_failed_write_brings_everything_back() {
    let ws = Workspace::new(&[("a.ts", "a old"), ("b.ts", "b old"), ("c.ts", "c old")]);
    let id = ws.checkpoint("txn baseline");
    ws.write("a.ts", "a new");
    ws.write("b.ts", "b new");
    ws.remove("c.ts");
    ws.write("extra.ts", "export const extra = 1;\n");
    before_write(&ws, "c.ts", {
        let folder = ws.root.join("c.ts");
        move || fs::create_dir_all(folder.join("in the way")).unwrap()
    });
    let result = ws.engine.restore(&id, &DEFAULT()).unwrap();
    assert!(!result.success && result.restored.is_empty() && result.removed.is_empty(), "{result:?}");
    assert_eq!(result.failed.iter().map(|file| file.path.as_str()).collect::<Vec<_>>(), ["c.ts"]);
    assert_eq!((ws.read("a.ts"), ws.read("b.ts")), ("a new".into(), "b new".into()));
    assert!(ws.exists("extra.ts"));
    assert!(!journal_exists(&ws.engine));
    assert!(fs::read_dir(&ws.root).unwrap().all(|entry| !entry.unwrap().file_name().to_string_lossy().contains("knox-restore-tmp")));
}

#[test]
fn a_failed_restore_removes_what_it_created() {
    let ws = Workspace::new(&[("a/gone.ts", "old"), ("b/edit.ts", "old")]);
    let id = ws.checkpoint("source");
    fs::remove_dir_all(ws.root.join("a")).unwrap();
    ws.write("b/edit.ts", "new");
    let cancelled = ws.host.cancelled.clone();
    before_write(&ws, "a/gone.ts", move || cancelled.store(true, Ordering::Relaxed));
    let result = ws.engine.restore(&id, &DEFAULT()).unwrap();
    assert_eq!((result.failed[0].path.as_str(), result.failed[0].error.as_str()), ("b/edit.ts", "cancelled"));
    assert!(!ws.exists("a"), "2.x left the file");
    assert_eq!(ws.read("b/edit.ts"), "new");
}

#[test]
fn extra_files_stay_when_a_write_failed() {
    let ws = Workspace::new(&[("keep.ts", "export const k = 1;\n")]);
    let id = ws.checkpoint("extras baseline");
    ws.write("keep.ts", "2");
    ws.write("extra.ts", "export const extra = 1;\n");
    block(&ws, "keep.ts");
    let result = ws.engine.restore(&id, &RestoreOptions { backup: false, ..DEFAULT() }).unwrap();
    assert!(!result.success);
    assert!(result.removed.is_empty());
    assert!(ws.exists("extra.ts"));
}

#[test]
fn cancelling_brings_everything_back() {
    let ws = Workspace::new(&[("a.ts", "a old"), ("b.ts", "b old")]);
    let id = ws.checkpoint("cancel source");
    ws.write("a.ts", "a new");
    ws.write("b.ts", "b new");
    ws.write("extra.ts", "1");
    let cancelled = ws.host.cancelled.clone();
    before_write(&ws, "a.ts", move || cancelled.store(true, Ordering::Relaxed));
    // The way back is not cancelled, or the workspace would stay half restored.
    let result = ws.engine.restore(&id, &DEFAULT()).unwrap();
    assert!(!result.success);
    assert_eq!(result.failed[0].error, "cancelled");
    assert_eq!((ws.read("a.ts"), ws.read("b.ts")), ("a new".into(), "b new".into()));
    assert!(ws.exists("extra.ts"));
    assert!(!journal_exists(&ws.engine));
}

#[test]
fn the_next_start_undoes_a_restore_that_was_cut_off() {
    let ws = Workspace::new(&[("a.ts", "a old"), ("b.ts", "b old"), ("new.ts", "only in the checkpoint")]);
    let id = ws.checkpoint("direct crash source");
    ws.write("a.ts", "a new");
    ws.write("b.ts", "b new");
    ws.remove("new.ts");
    before_write(&ws, "b.ts", || panic!("simulated crash"));
    assert!(catch_unwind(AssertUnwindSafe(|| ws.engine.restore(&id, &DEFAULT()))).is_err());
    no_hook(&ws);
    assert_eq!(ws.read("a.ts"), "a old");
    assert!(journal_exists(&ws.engine));
    fs::write(journal::temp_path(&ws.root.join("b.ts")), "half").unwrap();

    let engine = ws.reopen();
    engine.recover_restore();
    assert_eq!((ws.read("a.ts"), ws.read("b.ts")), ("a new".into(), "b new".into()));
    assert!(!ws.exists("new.ts"));
    assert!(!journal::temp_path(&ws.root.join("b.ts")).exists());
    assert!(!journal_exists(&engine));
}

#[test]
fn a_journal_of_2x_is_finished() {
    let ws = Workspace::new(&[("keep.ts", "export const k = \"before\";\n")]);
    let backup = ws.checkpoint("pre-restore backup");
    ws.write("keep.ts", "export const k = \"partial\";\n");
    let journal = json!({"schemaVersion": 1, "checkpointId": "cp-target", "backupCheckpointId": backup, "startedAt": "2026-08-17T07:31:59.761Z",
        "plannedWrites": ["keep.ts"], "plannedDeletes": [], "completedWrites": ["keep.ts"], "status": "writing"});
    fs::write(ws.engine.store.join(FILENAME), journal.to_string()).unwrap();
    ws.engine.recover_restore();
    assert_eq!(ws.read("keep.ts"), "export const k = \"before\";\n");
    assert!(!journal_exists(&ws.engine));

    // Without its safety checkpoint the journal waits.
    let lost = Journal { backup_checkpoint_id: Some("cp_lost".into()), ..Journal::new("cp-target") };
    ws.engine.write_journal(&lost).unwrap();
    ws.engine.recover_restore();
    assert!(journal_exists(&ws.engine));
}

#[test]
fn journals_of_other_versions_are_left_alone() {
    let ws = Workspace::new(&[("a.ts", "1")]);
    ws.checkpoint("store");
    for text in ["{", r#"{"schemaVersion":2,"checkpointId":"cp"}"#, r#"{"schemaVersion":1,"checkpointId":""}"#] {
        fs::write(ws.engine.store.join(FILENAME), text).unwrap();
        assert_eq!(ws.engine.journal(), None);
    }
}

#[test]
fn no_restore_without_a_safety_checkpoint() {
    let ws = Workspace::new(&[("a.ts", "old")]);
    let id = ws.checkpoint("source");
    ws.write("a.ts", "new");
    // The secret store fails, so no blob can be written.
    ws.engine.shared.change_settings(|settings| settings.encrypt = true);
    *ws.host.secrets.lock().unwrap() = [(SECRET_ID.to_owned(), "not a key".to_owned())].into();
    let result = ws.engine.restore(&id, &DEFAULT());
    assert!(result.is_ok_and(|result| !result.success));
    assert_eq!(ws.read("a.ts"), "new");
}

#[test]
fn the_safety_checkpoint_has_what_a_capture_leaves_out() {
    let ws = Workspace::with(&[("a.ts", "old"), ("b.ts", "old")], |settings| settings.max_file_size = 10);
    let id = ws.checkpoint("source");
    ws.write("a.ts", "too large for a checkpoint");
    let restored = ws.engine.restore(&id, &DEFAULT()).unwrap();
    assert!(restored.success, "{restored:?}");
    assert_eq!(ws.read("a.ts"), "old");
    // 2.x overwrote it without a copy.
    let backup = ws.engine.chronological().pop().unwrap();
    assert_eq!(backup.description, format!("Pre-restore backup for {id}"));
    assert!(ws.engine.restore(&backup.id, &DEFAULT()).unwrap().success);
    assert_eq!(ws.read("a.ts"), "too large for a checkpoint");
}

#[test]
fn the_safety_checkpoint_does_not_evict_the_source() {
    let ws = Workspace::with(&[("a.ts", "1"), ("b.ts", "1")], |settings| settings.max_checkpoints = 2);
    let id = ws.checkpoint("oldest");
    ws.write("a.ts", "2");
    ws.checkpoint("newest");
    // 2.x deleted the oldest checkpoint for the backup, and then its blobs were missing.
    let restored = ws.engine.restore(&id, &DEFAULT()).unwrap();
    assert!(restored.success, "{restored:?}");
    assert_eq!(ws.read("a.ts"), "1");
    assert_eq!(ws.ids().len(), 2);
}

#[cfg(unix)]
#[test]
fn scripts_stay_executable() {
    use std::os::unix::fs::PermissionsExt;
    let ws = Workspace::new(&[("run.sh", "#!/bin/sh\n")]);
    fs::set_permissions(ws.root.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    let id = ws.checkpoint("script");
    ws.write("run.sh", "changed");
    assert!(ws.restore(&id).success);
    assert_eq!(fs::metadata(ws.root.join("run.sh")).unwrap().permissions().mode() & 0o777, 0o755);
}

#[test]
fn unchanged_files_are_not_written() {
    let ws = Workspace::new(&[("same.ts", "1"), ("edit.ts", "1")]);
    let id = ws.checkpoint("source");
    ws.write("edit.ts", "2");
    let time = || fs::metadata(ws.root.join("same.ts")).unwrap().modified().unwrap();
    let before = time();
    let result = ws.restore(&id);
    assert_eq!(result.restored.len(), 2);
    assert_eq!(result.conflicts, ["edit.ts"]);
    assert_eq!(time(), before);
}

#[test]
fn extra_files_go_and_empty_folders_with_them() {
    let ws = Workspace::new(&[("a.ts", "export const a = 1;\n")]);
    let id = ws.checkpoint("direct extras baseline");
    ws.write("a.ts", "export const a = 2;\n");
    ws.write("new/folder/extra.ts", "export const extra = 1;\n");
    ws.write("node_modules/dep.js", "ignored");
    let result = ws.engine.restore(&id, &DEFAULT()).unwrap();
    assert_eq!((result.restored, result.removed), (vec!["a.ts".into()], vec!["new/folder/extra.ts".into()]));
    assert!(!ws.exists("new"));
    assert!(ws.exists("node_modules/dep.js"));

    // An empty checkpoint is restored too, and the workspace folder stays.
    let ws = Workspace::new(&[]);
    let id = ws.create(CreateOptions { allow_empty: true, ..CreateOptions::default() }).unwrap();
    ws.write("only.ts", "1");
    assert!(ws.engine.restore(&id, &DEFAULT()).unwrap().success);
    assert!(ws.root.exists() && !ws.exists("only.ts"));
}

#[test]
fn a_changed_file_is_a_question() {
    let restore = |answers: &[usize]| {
        let ws = Workspace::new(&[("a.ts", "old"), ("b.ts", "old"), ("c.ts", "old")]);
        let id = ws.checkpoint("source");
        ["a.ts", "b.ts", "c.ts"].iter().for_each(|path| ws.write(path, "new"));
        ws.host.answers.lock().unwrap().extend(answers);
        let options = RestoreOptions { on_conflict: OnConflict::Ask, delete_extra: false, ..DEFAULT() };
        let result = ws.engine.restore(&id, &options).unwrap();
        let asked = ws.host.shown.lock().unwrap().len();
        (["a.ts", "b.ts", "c.ts"].map(|path| ws.read(path)).join(" "), result.restored.len(), asked)
    };
    // Yes, no, yes to all. A closed question is a yes.
    assert_eq!(restore(&[0, 1, 0]), ("old new old".into(), 2, 3));
    assert_eq!(restore(&[1, 2]), ("new old old".into(), 2, 2));
    assert_eq!(restore(&[]), ("old old old".into(), 3, 3));

    let ws = Workspace::new(&[("a.ts", "old"), ("b.ts", "old")]);
    let id = ws.checkpoint("source");
    ws.write("a.ts", "new");
    let result = ws.engine.restore(&id, &RestoreOptions { on_conflict: OnConflict::Skip, ..PLAIN }).unwrap();
    assert_eq!((result.restored, result.conflicts), (vec!["b.ts".to_owned()], vec!["a.ts".to_owned()]));
}

#[test]
fn a_checkpoint_without_an_inventory_asks_before_it_deletes() {
    let ws = Workspace::new(&[]);
    let id = plant(&ws, "a.ts");
    ws.tamper(&id, |manifest| drop(manifest.as_object_mut().unwrap().remove("fileInventory")));
    let restore = |answers: &[usize]| {
        ws.write("extra.ts", "1");
        ws.host.answers.lock().unwrap().extend(answers);
        ws.engine.restore(&id, &RestoreOptions { on_conflict: OnConflict::Ask, backup: false, ..DEFAULT() }).unwrap().removed
    };
    assert!(restore(&[1]).is_empty());
    assert!(restore(&[2, 1]).is_empty());
    assert!(ws.host.shown.lock().unwrap().iter().any(|text| text.contains("extra.ts")));
    assert_eq!(restore(&[2, 0]), ["extra.ts"]);
    assert_eq!(restore(&[0]), ["extra.ts"]);
}

#[test]
fn a_preview_says_what_a_restore_does() {
    let ws = Workspace::new(&[("keep.ts", "export const keep = 1;\n"), ("edit.ts", "export const edit = 1;\n"), ("missing.ts", "export const missing = 1;\n")]);
    let id = ws.checkpoint("Preview baseline");
    let preview = ws.engine.preview_restore(&id).unwrap().unwrap();
    assert!(preview.files.is_empty());
    ws.write("edit.ts", "export const edit = 2;\n");
    ws.write("extra.ts", "export const extra = 1;\n");
    ws.remove("missing.ts");

    let preview = ws.engine.preview_restore(&id).unwrap().unwrap();
    assert_eq!((preview.modified, preview.added, preview.deleted), (1, 1, 1));
    assert_eq!((&preview.write_paths, &preview.extra_paths), (&vec!["edit.ts".into(), "missing.ts".into()], &vec!["extra.ts".into()]));
    let files: Vec<_> = preview.files.iter().map(|file| (file.relative_path.as_str(), file.action.as_str(), file.hunk_count)).collect();
    assert_eq!(files, [("edit.ts", "overwrite", 1), ("extra.ts", "delete", 1), ("missing.ts", "create", 1)]);

    let selected = ws.engine.restore_files(&id, &preview.write_paths).unwrap();
    assert!(selected.success);
    assert_eq!(selected.restored, ["edit.ts", "missing.ts"]);
    assert_eq!((ws.read("edit.ts"), ws.read("missing.ts")), ("export const edit = 1;\n".into(), "export const missing = 1;\n".into()));
    assert!(ws.exists("extra.ts") && !journal_exists(&ws.engine));
    assert!(ws.engine.restore_files(&id, &preview.extra_paths).unwrap().success);
    assert!(!ws.exists("extra.ts"));
}

#[test]
fn chosen_files_are_the_ones_of_the_preview() {
    let ws = Workspace::new(&[("keep.ts", "1"), ("edit.ts", "1")]);
    let id = ws.checkpoint("preview");
    ws.write("edit.ts", "2");
    let preview = ws.engine.preview_restore(&id).unwrap().unwrap();
    let result = ws.engine.restore(&id, &RestoreOptions { include: Some(preview.write_paths.clone()), ..PLAIN }).unwrap();
    assert!(result.success);
    assert_eq!(result.restored, preview.write_paths);
    assert_eq!(ws.read("edit.ts"), "1");
}

#[test]
fn a_skipped_file_is_not_deleted() {
    let ws = Workspace::with(&[("a.ts", "1"), ("big.txt", "larger than ten")], |settings| settings.max_file_size = 10);
    let id = ws.checkpoint("source");
    let result = ws.engine.restore_files(&id, &["big.txt".into()]).unwrap();
    assert!(!result.success && ws.exists("big.txt"), "2.x deleted it");
}

#[test]
fn encrypted_checkpoints_need_their_key() {
    let source = "export const secret = \"do-not-store-plaintext\";\n";
    let ws = Workspace::with(&[("secret.ts", source)], |settings| settings.encrypt = true);
    let id = ws.checkpoint("encrypted");
    let blobs = ws.blobs();
    assert!(blobs.iter().all(|name| name.ends_with(".enc")), "{blobs:?}");
    let stored = fs::read(ws.engine.store.join("objects").join(&blobs[0][..2]).join(&blobs[0])).unwrap();
    assert!(!String::from_utf8_lossy(&stored).contains("do-not-store-plaintext"));

    ws.write("secret.ts", "export const secret = \"changed\";\n");
    let engine = ws.reopen();
    assert!(engine.restore(&id, &PLAIN).unwrap().success);
    assert_eq!(ws.read("secret.ts"), source);

    ws.write("secret.ts", "changed again");
    ws.host.secrets.lock().unwrap().clear();
    let without_key: Restored = engine.restore(&id, &PLAIN).unwrap();
    ws.host.secrets.lock().unwrap().insert(SECRET_ID.into(), "00".repeat(32));
    let wrong_key = engine.restore(&id, &PLAIN).unwrap();
    for (result, reason) in [(without_key, "key is unavailable"), (wrong_key, "missing or incorrect")] {
        assert!(!result.success);
        assert_eq!(result.failed[0].path, "*");
        assert!(result.failed[0].error.contains(reason), "{}", result.failed[0].error);
        assert_eq!(ws.read("secret.ts"), "changed again");
    }
}

/// In 2.x the editor kept the secrets in memory then, so nothing failed.
#[test]
fn a_machine_without_a_keyring_restores_what_is_not_encrypted() {
    let ws = Workspace::new(&[("a.ts", "old")]);
    ws.host.no_keyring.store(true, Ordering::Relaxed);
    let id = ws.checkpoint("source");
    ws.write("a.ts", "new");
    assert!(ws.engine.restore(&id, &DEFAULT()).unwrap().success);
    assert_eq!(ws.read("a.ts"), "old");

    // The setting can be off again while old blobs are encrypted.
    let ws = Workspace::with(&[("a.ts", "old")], |settings| settings.encrypt = true);
    let id = ws.checkpoint("source");
    ws.engine.shared.change_settings(|settings| settings.encrypt = false);
    ws.host.no_keyring.store(true, Ordering::Relaxed);
    ws.write("a.ts", "new");
    let result = ws.engine.restore(&id, &PLAIN).unwrap();
    assert!(!result.success && result.failed[0].error.contains("key is unavailable"));
    assert_eq!(ws.read("a.ts"), "new");
}

#[test]
fn a_restore_is_in_the_audit_log() {
    let ws = Workspace::new(&[("a.ts", "1")]);
    let id = ws.checkpoint("source");
    ws.write("a.ts", "2");
    ws.restore(&id);
    let events = fs::read_to_string(ws.engine.store.join("events.jsonl")).unwrap();
    let event = events.lines().map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()).find(|event| event["action"] == "restore").unwrap();
    assert_eq!((&event["resourceId"], &event["outcome"]), (&json!(id), &json!("success")));
    assert_eq!((&event["counts"]["filesRestored"], &event["counts"]["filesFailed"]), (&json!(1), &json!(0)));
}

#[test]
fn the_next_checkpoint_sees_what_a_restore_wrote() {
    let ws = Workspace::new(&[("a.ts", "1")]);
    ws.engine.set_watched(true);
    let id = ws.checkpoint("one");
    ws.write("a.ts", "2");
    ws.engine.file_changed(&ws.root.join("a.ts").to_string_lossy(), crate::model::ChangeType::Modified);
    ws.checkpoint("two");
    ws.restore(&id);
    // The watcher of the app has not said anything yet.
    let after = ws.checkpoint("after the restore");
    assert_eq!(ws.saved(&after), ["a.ts"]);
}

#[test]
fn diffs_between_checkpoints_and_with_the_workspace() {
    let ws = Workspace::new(&[("edit.ts", "one\n"), ("gone.ts", "1"), ("same.ts", "1")]);
    let first = ws.checkpoint("first");
    assert!(ws.engine.diff(&first, None).unwrap().unwrap().old_checkpoint.is_none());
    ws.write("edit.ts", "two\n");
    let second = ws.checkpoint("second");
    ws.remove("gone.ts");
    ws.write("new.ts", "1");
    let third = ws.checkpoint("third");
    let statuses = |diff: &Diff| diff.files.iter().map(|file| (file.path.clone(), file.status)).collect::<Vec<_>>();
    // gone.ts and new.ts have the same contents, so it is a rename.
    let diff = ws.engine.diff(&third, None).unwrap().unwrap();
    assert_eq!(diff.old_checkpoint.as_ref().unwrap().id, second);
    assert_eq!(statuses(&diff), [("new.ts".into(), Status::Renamed)]);
    let whole = ws.engine.diff(&first, Some(&third)).unwrap().unwrap();
    assert_eq!((&whole.old_checkpoint.as_ref().unwrap().id, &whole.new_checkpoint.id), (&first, &third));
    assert_eq!(statuses(&whole), [("edit.ts".into(), Status::Modified), ("new.ts".into(), Status::Renamed)]);
    assert_eq!((whole.files[0].old_content.as_deref(), whole.files[0].new_content.as_deref()), (Some("one\n"), Some("two\n")));
    assert_eq!(ws.engine.diff("cp_missing", None).unwrap(), None);

    ws.write("same.ts", "changed");
    let diff = ws.engine.diff_with_workspace(&second).unwrap().unwrap();
    assert_eq!(diff.new_checkpoint.id, "workspace");
    assert_eq!(statuses(&diff), [("new.ts".into(), Status::Renamed), ("same.ts".into(), Status::Modified)]);
}

#[test]
fn a_summary_has_no_contents() {
    let checkpoint = |id: &str| CheckpointRef { id: id.into(), description: id.into(), created: "2026-08-16T00:00:00.000Z".into() };
    let file = |encoding: Option<&str>| FileDiff {
        path: "src/a.ts".into(),
        status: Status::Modified,
        old_path: None,
        old_content: Some("one\n".into()),
        new_content: Some("two\nthree\n".into()),
        old_encoding: None,
        new_encoding: encoding.map(String::from),
    };
    let summary = summarize(Diff { old_checkpoint: Some(checkpoint("old")), new_checkpoint: checkpoint("new"), files: vec![file(None), file(Some("base64"))] });
    let counts: Vec<_> = summary.files.iter().map(|file| (file.status.as_str(), file.additions, file.deletions, file.hunk_count)).collect();
    assert_eq!(counts, [("modified", 2, 1, 1), ("modified", 0, 0, 1)]);
}
