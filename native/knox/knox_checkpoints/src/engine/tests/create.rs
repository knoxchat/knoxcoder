// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a checkpoint holds (`createApi.test.ts`, `checkpointEncoding.test.ts`, `checkpointRename.test.ts` and the capture
//! cases of `checkpointBaseline.test.ts`).

use crate::engine::create::{AgentOptions, CreateOptions};
use crate::engine::diff::Status;
use crate::model::{CaptureMode, ChangeType, SkipReason};
use crate::store::blobs::COMPRESS_THRESHOLD;
use crate::store::encoding::Encoding;
use crate::testing::Workspace;
use knox_util::clock;
use std::fs::{self, File};
use std::time::{Duration, SystemTime};

fn described(description: &str) -> CreateOptions {
    CreateOptions { description: Some(description.into()), ..CreateOptions::default() }
}

fn agent(description: &str, session: Option<&str>) -> AgentOptions {
    AgentOptions { description: Some(description.into()), session_id: session.map(String::from), ..AgentOptions::default() }
}

#[test]
fn the_first_checkpoint_has_every_file_and_restores_them() {
    let ws = Workspace::new(&[("src/untouched.ts", "export const a = 1;\n"), ("src/will-edit.ts", "export const b = 1;\n"), (".env", "SECRET=super-secret\n")]);
    let baseline = ws.checkpoint("Baseline of untouched workspace");
    assert!(crate::id::is_checkpoint_id(&baseline));
    assert_eq!(ws.engine.find(&baseline).unwrap().capture_mode, Some(CaptureMode::Baseline));
    assert_eq!(ws.saved(&baseline), ["src/untouched.ts", "src/will-edit.ts"]);

    ws.write("src/will-edit.ts", "export const b = 2;\n");
    ws.write("src/untouched.ts", "export const a = 999;\n");
    let delta = ws.checkpoint("After edits");
    assert_eq!(ws.engine.find(&delta).unwrap().capture_mode, Some(CaptureMode::Delta));

    assert!(ws.restore(&baseline).success);
    assert_eq!(ws.read("src/untouched.ts"), "export const a = 1;\n");
    assert_eq!(ws.read("src/will-edit.ts"), "export const b = 1;\n");
    assert_eq!(ws.read(".env"), "SECRET=super-secret\n");
}

#[test]
fn a_checkpoint_without_changes_needs_permission() {
    let ws = Workspace::new(&[("keep.ts", "export const k = 1;\n")]);
    ws.checkpoint("baseline");
    assert_eq!(ws.create(described("again")), None);
    assert!(ws.create(CreateOptions { allow_empty: true, ..described("backup") }).is_some());
    assert_eq!(ws.ids().len(), 2);
}

#[test]
fn included_files_are_the_only_ones() {
    let ws = Workspace::new(&[("a.ts", "export const a = 1;\n"), ("b.ts", "export const b = 1;\n")]);
    let tags = ["manual", "filtered", "filtered"].map(String::from).to_vec();
    let id = ws.create(CreateOptions { tags, include: vec!["a.ts".into()], ..described("Only a.ts") }).unwrap();
    let manifest = ws.engine.load(&id).unwrap();
    assert_eq!(ws.saved(&id), ["a.ts"]);
    assert_eq!(manifest.info.tags, Some(vec!["manual".into(), "filtered".into()]));
    assert_eq!(manifest.info.capture_mode, Some(CaptureMode::Delta));
    assert_eq!(ws.engine.find(&id).unwrap().tags, manifest.info.tags);

    // There still is no whole checkpoint, so the next one is.
    let baseline = ws.checkpoint("Full baseline after filtered capture");
    assert_eq!(ws.engine.find(&baseline).unwrap().capture_mode, Some(CaptureMode::Baseline));
    assert_eq!(ws.saved(&baseline), ["a.ts", "b.ts"]);
}

#[test]
fn excluded_files_are_left_for_the_next_checkpoint() {
    let ws = Workspace::new(&[("keep.ts", "1"), ("skip.ts", "1")]);
    let id = ws.create(CreateOptions { exclude: vec!["skip.ts".into()], ..described("Exclude skip.ts") }).unwrap();
    assert_eq!(ws.saved(&id), ["keep.ts"]);

    ws.checkpoint("whole");
    ws.write("skip.ts", "2");
    assert_eq!(ws.create(CreateOptions { exclude: vec!["skip.ts".into()], ..described("nothing else") }), None);
    // 2.x forgot the change.
    let id = ws.checkpoint("with it");
    assert_eq!(ws.saved(&id), ["skip.ts"]);
}

#[test]
fn an_incremental_checkpoint_has_only_the_changes() {
    let ws = Workspace::new(&[("a.ts", "export const a = 1;\n"), ("b.ts", "export const b = 1;\n")]);
    let baseline = ws.checkpoint("baseline");
    ws.write("a.ts", "export const a = 2;\n");
    let id = ws.engine.create_incremental(AgentOptions { tags: vec!["ai-session".into()], ..agent("delta after edit", None) }, None).unwrap().unwrap();
    assert_ne!(id, baseline);
    let checkpoint = ws.engine.find(&id).unwrap();
    assert_eq!(checkpoint.capture_mode, Some(CaptureMode::Delta));
    assert_eq!(checkpoint.tags, Some(vec!["incremental".into(), "ai-session".into()]));
    assert_eq!(checkpoint.message_id, None);
    assert_eq!(ws.saved(&id), ["a.ts"]);
    assert_eq!(ws.engine.create_incremental(agent("no further edits", None), None).unwrap(), None);
}

#[test]
fn the_files_of_an_agent_limit_its_checkpoint() {
    let ws = Workspace::new(&[("a.ts", "1"), ("b.ts", "1"), ("c.ts", "1")]);
    ws.checkpoint("baseline");
    for path in ["a.ts", "b.ts", "c.ts"] {
        ws.write(path, "2");
    }
    ws.engine.track_ai_files(["a.ts".into()]);
    let options = AgentOptions { tags: vec!["ai".into()], ..agent("agent restricted", Some("agent-session-cp13")) };
    let id = ws.engine.create_for_agent(options, None).unwrap().unwrap();
    assert_eq!(ws.saved(&id), ["a.ts"]);
    assert!(ws.engine.find(&id).unwrap().tagged("ai"));

    ws.engine.file_changed(&ws.root.join("c.ts").to_string_lossy(), ChangeType::Modified);
    ws.engine.track_ai_files(["a.ts".into()]);
    let id = ws.engine.create_for_agent(agent("agent plus watcher", Some("agent-session-cp13-watcher")), None).unwrap().unwrap();
    assert_eq!(ws.saved(&id), ["a.ts", "c.ts"]);
}

#[test]
fn a_message_has_one_checkpoint() {
    let ws = Workspace::new(&[("a.ts", "1")]);
    let first = ws.engine.create_for_message("message", None, Some("stable".into()), None, None).unwrap();
    ws.write("a.ts", "2");
    assert_eq!(ws.engine.create_for_message("message", None, None, None, None).unwrap(), first);
    assert_eq!(ws.engine.create_for_message("other", None, Some("stable".into()), None, None).unwrap(), first);
    assert_eq!(ws.engine.find(&first.unwrap()).unwrap().description, "Checkpoint for message message");
}

#[test]
fn encodings_survive_a_restore() {
    let ws = Workspace::new(&[]);
    let files: [(&str, Vec<u8>, &str); 5] = [
        ("icon.png", b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01".to_vec(), "base64"),
        ("doc.pdf", b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n1 0 obj\n".to_vec(), "base64"),
        ("notes.txt", b"hello\0world".to_vec(), "base64"),
        ("hello-le.txt", Encoding::Utf16Le.encode("\u{feff}Hello, 世界"), "utf16le"),
        ("hello-be.txt", Encoding::Utf16Be.encode("\u{feff}Hello, 世界"), "utf16be"),
    ];
    for (path, bytes, _) in &files {
        ws.write(path, bytes);
    }
    ws.write("pack.zip", b"PK\x03\x04not-a-real-zip");
    let id = ws.checkpoint("binary and encoding fixtures");
    let manifest = ws.engine.load(&id).unwrap();
    for (path, _, encoding) in &files {
        assert_eq!(manifest.file_snapshots.iter().find(|file| file.relative_path == *path).unwrap().encoding, *encoding, "{path}");
        ws.write(path, "ascii now");
    }
    assert!(!ws.saved(&id).contains(&"pack.zip".to_owned()));
    assert!(ws.restore(&id).success);
    for (path, bytes, _) in &files {
        assert_eq!(fs::read(ws.root.join(path)).unwrap(), *bytes, "{path}");
    }
}

#[test]
fn a_renamed_file_is_one_change() {
    let ws = Workspace::new(&[("a.ts", "export const a = 1;\n"), ("keep.ts", "export const keep = 1;\n")]);
    let baseline = ws.checkpoint("baseline");
    fs::rename(ws.root.join("a.ts"), ws.root.join("b.ts")).unwrap();
    let renamed = ws.checkpoint("renamed a to b");
    let manifest = ws.engine.load(&renamed).unwrap();
    assert_eq!(manifest.file_snapshots.iter().find(|file| file.relative_path == "b.ts").unwrap().renamed_from.as_deref(), Some("a.ts"));
    assert_eq!(manifest.info.changed_paths, Some(vec!["b.ts".into()]));

    let diff = ws.engine.diff(&renamed, Some(&baseline)).unwrap().unwrap();
    let files: Vec<_> = diff.files.iter().map(|file| (file.path.as_str(), file.status, file.old_path.as_deref())).collect();
    assert_eq!(files, [("b.ts", Status::Renamed, Some("a.ts"))]);
}

#[test]
fn a_copied_file_names_its_source() {
    let ws = Workspace::new(&[("src.ts", "export const src = 1;\n")]);
    let baseline = ws.checkpoint("baseline");
    ws.write("dup.ts", "export const src = 1;\n");
    let copied = ws.checkpoint("copied src");
    assert_eq!(ws.engine.load(&copied).unwrap().file_snapshots[0].copied_from.as_deref(), Some("src.ts"));
    let diff = ws.engine.diff(&copied, Some(&baseline)).unwrap().unwrap();
    let files: Vec<_> = diff.files.iter().map(|file| (file.path.as_str(), file.status, file.old_path.as_deref())).collect();
    assert_eq!(files, [("dup.ts", Status::Copied, Some("src.ts"))]);
}

#[test]
fn files_deep_in_the_tree_are_captured() {
    let deep = (0..12).map(|level| format!("d{level}/")).collect::<String>() + "deep.ts";
    let ws = Workspace::new(&[(&deep, "export const deep = 12;\n")]);
    let id = ws.checkpoint("Deep tree baseline");
    assert_eq!(ws.saved(&id), [deep.as_str()]);
    assert_eq!(ws.engine.load(&id).unwrap().file_inventory, Some(vec![deep]));
}

fn set_time(ws: &Workspace, path: &str, time: SystemTime) {
    File::options().write(true).open(ws.root.join(path)).unwrap().set_modified(time).unwrap();
}

#[test]
fn a_watcher_saves_the_walk() {
    let ws = Workspace::new(&[("src/app.ts", "export const n = 1;\n"), ("gone.ts", "1")]);
    ws.engine.set_watched(true);
    ws.checkpoint("watcher baseline");
    let scans = ws.engine.scan_metrics().scans;

    ws.write("src/app.ts", "export const n = 2;\n");
    set_time(&ws, "src/app.ts", SystemTime::now() - Duration::from_secs(120));
    ws.engine.file_changed(&ws.root.join("src/app.ts").to_string_lossy(), ChangeType::Modified);
    ws.remove("gone.ts");
    ws.engine.file_changed(&ws.root.join("gone.ts").to_string_lossy(), ChangeType::Deleted);
    let id = ws.checkpoint("watcher delta");
    assert_eq!(ws.engine.scan_metrics().scans, scans);
    assert_eq!(ws.saved(&id), ["src/app.ts"]);
    assert_eq!(ws.tree(&id), ["src/app.ts"]);
    let manifest = ws.engine.load(&id).unwrap();
    assert_eq!(manifest.file_inventory, Some(vec!["src/app.ts".into()]));
    assert_eq!(
        String::from_utf8(ws.engine.state_at(&id).unwrap().unwrap()["src/app.ts"].bytes(&ws.engine.store, None).unwrap()).unwrap(),
        "export const n = 2;\n"
    );
}

#[test]
fn a_watcher_is_not_trusted_after_new_rules_or_folders() {
    let ws = Workspace::new(&[("a.ts", "1"), ("log.ts", "1")]);
    ws.engine.set_watched(true);
    ws.checkpoint("baseline");
    // Nobody named the file in the new folder.
    ws.write("new/b.ts", "1");
    ws.engine.file_changed(&ws.root.join("new").to_string_lossy(), ChangeType::Created);
    let id = ws.checkpoint("folder");
    assert_eq!(ws.saved(&id), ["new/b.ts"]);
    ws.write(".knoxignore", "log.ts\n");
    ws.engine.file_changed(&ws.root.join(".knoxignore").to_string_lossy(), ChangeType::Created);
    let id = ws.checkpoint("rules");
    assert!(!ws.tree(&id).contains(&"log.ts".to_owned()));
}

#[test]
fn a_file_moved_in_with_an_old_time_is_found() {
    let ws = Workspace::new(&[("a.ts", "one\n")]);
    ws.checkpoint("baseline");
    let old = ws.beside("old.ts");
    fs::write(&old, "two\n").unwrap();
    File::options().write(true).open(&old).unwrap().set_modified(SystemTime::now() - Duration::from_secs(3600)).unwrap();
    fs::rename(&old, ws.root.join("a.ts")).unwrap();
    // 2.x looked at the time only.
    let id = ws.checkpoint("moved");
    assert_eq!(ws.saved(&id), ["a.ts"]);
}

#[test]
fn a_file_that_grew_too_large_leaves_the_checkpoint() {
    let ws = Workspace::with(&[("a.ts", "1"), ("big.txt", "small")], |settings| settings.max_file_size = 10);
    ws.checkpoint("baseline");
    ws.write("big.txt", "x".repeat(11));
    let id = ws.checkpoint("grown");
    let skipped = ws.engine.find(&id).unwrap().skipped_files.unwrap();
    assert_eq!(skipped.iter().map(|file| (file.path.as_str(), file.reason)).collect::<Vec<_>>(), [("big.txt", SkipReason::TooLarge)]);
    assert_eq!(ws.tree(&id), ["a.ts"]);
    // What the checkpoint did not save, a restore neither writes nor deletes.
    let restored = ws.engine.restore(&id, &crate::engine::restore::RestoreOptions::default()).unwrap();
    assert!(restored.success && restored.removed.is_empty(), "{restored:?}");
    assert_eq!(ws.read("big.txt").len(), 11);
}

#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_read_is_not_deleted() {
    use std::os::unix::fs::PermissionsExt;
    let ws = Workspace::new(&[("a.ts", "1"), ("private/b.ts", "1")]);
    ws.checkpoint("baseline");
    let folder = ws.root.join("private");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0)).unwrap();
    if fs::read_dir(&folder).is_ok() {
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
        return; // Root reads everything.
    }
    ws.write("a.ts", "2");
    let id = ws.checkpoint("without the folder");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(ws.tree(&id), ["a.ts", "private/b.ts"]);
}

#[test]
fn checkpoints_never_have_the_same_time() {
    let ws = Workspace::new(&[("a.ts", "1")]);
    clock::set_for_test(Some(1_800_000_000_000));
    ws.checkpoint("one");
    // Another size: the clock of the files is the real one, and by it both may be written at the same time.
    ws.write("a.ts", "two");
    ws.checkpoint("two");
    clock::set_for_test(None);
    assert_eq!(ws.engine.history().iter().map(|checkpoint| checkpoint.created.0).collect::<Vec<_>>(), [1_800_000_000_000, 1_800_000_000_001]);
}

#[test]
fn equal_files_share_a_blob() {
    let ws = Workspace::new(&[("shared.ts", "export const shared = 1;\n")]);
    let first = ws.checkpoint("cas first");
    let second = ws.create(CreateOptions { force_baseline: true, ..described("cas second") }).unwrap();
    let (a, b) = (ws.manifest(&first), ws.manifest(&second));
    for manifest in [&a, &b] {
        assert_eq!(manifest["schemaVersion"], 2);
        assert!(manifest["fileSnapshots"][0].get("content").is_none());
    }
    assert_eq!(a["fileSnapshots"][0]["hash"], b["fileSnapshots"][0]["hash"]);
    assert_eq!(ws.blobs().len(), 1);
    assert!(!ws.blobs()[0].ends_with(".gz"));
    let manifests: u64 = [&first, &second].iter().map(|id| fs::metadata(ws.engine.manifest_path(id)).unwrap().len()).sum();
    assert!(ws.engine.disk_usage() > manifests);
    ws.write("shared.ts", "export const shared = 2;\n");
    assert!(ws.restore(&first).success);
    assert_eq!(ws.read("shared.ts"), "export const shared = 1;\n");
}

#[test]
fn large_blobs_are_compressed_when_the_setting_says_so() {
    let large = format!("export const blob = \"{}\";\n", "x".repeat(COMPRESS_THRESHOLD + 32));
    for (compress, suffix) in [(true, true), (false, false)] {
        let ws = Workspace::with(&[("large.ts", &large)], |settings| settings.compress = compress);
        let id = ws.checkpoint("large");
        assert!(ws.blobs().iter().all(|name| name.ends_with(".gz") == suffix), "{:?}", ws.blobs());
        ws.write("large.ts", "export const blob = \"changed\";\n");
        assert!(ws.restore(&id).success);
        assert_eq!(ws.read("large.ts"), large);
    }
}

#[test]
fn memory_is_pinned_except_for_automatic_checkpoints() {
    let ws = Workspace::new(&[("a.ts", "1")]);
    let id = ws.checkpoint("manual");
    ws.write("a.ts", "2");
    ws.engine.create_for_message("auto-1", None, None, None, None).unwrap().unwrap();
    let pins = ws.host.memory.lock().unwrap().clone();
    assert_eq!(pins.iter().map(|pin| (&pin.checkpoint_id, pin.label.as_str())).collect::<Vec<_>>(), [(&id, &*format!("workspace {}: manual", &id[..8]))]);
    assert_eq!(pins[0].files, ["a.ts"]);
    ws.engine.delete(&id).unwrap();
    assert!(ws.host.memory.lock().unwrap().is_empty());
}
