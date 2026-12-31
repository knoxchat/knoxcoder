// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Landing checkpoints (`landing.vitest.ts`). The G numbers are the gaps listed in `docs/knox/department-contract.md`.

use crate::engine::create::AgentOptions;
use crate::engine::restore::RestoreOptions;
use crate::testing::Workspace;
use knox_types::checkpoint::LandingCheckpointResult;
use std::fs;
use std::sync::{Arc, Mutex};

fn land(ws: &Workspace, paths: &[&str]) -> LandingCheckpointResult {
    ws.engine.create_landing("land", &["org".into()], &paths.iter().map(|path| String::from(*path)).collect::<Vec<_>>())
}

fn landed(ws: &Workspace, paths: &[&str]) -> String {
    let result = land(ws, paths);
    assert_eq!(result.problem, None);
    result.id.unwrap()
}

fn undo(ws: &Workspace, id: &str, paths: &[&str]) -> bool {
    ws.engine.restore_landing(id, &paths.iter().map(|path| String::from(*path)).collect::<Vec<_>>()).success
}

#[test]
fn what_the_checkpoint_of_an_agent_does_not_do() {
    // G1: a second landing in a session gets the checkpoint of the first one.
    let ws = Workspace::new(&[("a.txt", "0"), ("b.txt", "b")]);
    let agent = |description: &str| {
        let options = AgentOptions { description: Some(description.into()), ..AgentOptions::default() };
        ws.engine.create_for_agent(options, Some("chat-1")).unwrap().unwrap()
    };
    // G2: it leaves files out once the agent wrote some.
    ws.engine.track_ai_files(["a.txt".into()]);
    let first = agent("land 1");
    assert_eq!(ws.tree(&first), ["a.txt"]);
    ws.write("a.txt", "1");
    assert_eq!(agent("land 2"), first);

    // G4: large files, archives and ignored files are not in it.
    let ws = Workspace::with(&[("a.zip", "PK"), ("big.txt", &"x".repeat(11)), ("node_modules/x.js", "x")], |settings| settings.max_file_size = 10);
    let id = ws.engine.create_for_agent(AgentOptions::default(), None).unwrap().unwrap();
    assert!(ws.tree(&id).is_empty());
}

#[test]
fn each_landing_has_its_own_whole_checkpoint() {
    let ws = Workspace::new(&[("a.txt", "0"), ("b.txt", "b")]);
    ws.engine.shared.set_session(Some("chat-1".into()));
    ws.engine.track_ai_files(["a.txt".into()]);
    let first = landed(&ws, &["a.txt"]);
    ws.write("a.txt", "1");
    assert_ne!(landed(&ws, &["a.txt"]), first);
    assert_eq!(ws.tree(&first), ["a.txt", "b.txt"]);
    assert_eq!(ws.engine.find(&first).unwrap().tags, Some(vec!["org".into()]));
}

#[test]
fn files_that_no_other_checkpoint_has_come_back() {
    let ws = Workspace::with(&[("big.txt", &"x".repeat(50)), ("node_modules/x.js", "dep"), ("run.sh", "#!/bin/sh\n"), ("other.txt", "v1")], |settings| {
        settings.max_file_size = 10
    });
    let zip = [0x50, 0x4b, 0, 0xff, 0xfe, 1];
    ws.write("a.zip", zip);
    let run = ws.root.join("run.sh");
    #[cfg(unix)]
    fs::set_permissions(&run, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let mode = crate::engine::landing::mode(&fs::metadata(&run).unwrap());
    let paths = ["a.zip", "big.txt", "node_modules/x.js", "run.sh", "new/deep.jar"];
    let id = landed(&ws, &paths);

    ws.write("a.zip", "changed");
    ws.remove("big.txt");
    ws.write("node_modules/x.js", "changed");
    ws.remove("run.sh");
    ws.write("run.sh", "echo no\n");
    ws.write("new/deep.jar", "jar");
    ws.write("other.txt", "user edit");
    assert!(undo(&ws, &id, &paths));
    assert_eq!(fs::read(ws.root.join("a.zip")).unwrap(), zip);
    assert_eq!(ws.read("big.txt"), "x".repeat(50));
    assert_eq!(ws.read("node_modules/x.js"), "dep");
    assert_eq!(crate::engine::landing::mode(&fs::metadata(&run).unwrap()), mode);
    assert!(!ws.exists("new"));
    // G5: nothing else is touched.
    assert_eq!(ws.read("other.txt"), "user edit");
}

#[test]
fn a_whole_restore_undoes_them_too() {
    let ws = Workspace::new(&[("a.txt", "a"), ("a.zip", "before")]);
    let id = landed(&ws, &["a.zip", "b.zip"]);
    ws.write("a.zip", "after");
    ws.write("b.zip", "new");
    let preview = ws.engine.preview_restore(&id).unwrap().unwrap();
    let files: Vec<_> = preview.files.iter().map(|file| format!("{} {}", file.action, file.relative_path)).collect();
    assert_eq!(files, ["overwrite a.zip", "delete b.zip"]);
    assert!(ws.engine.restore(&id, &RestoreOptions::default()).unwrap().success);
    assert_eq!(ws.read("a.zip"), "before");
    assert!(!ws.exists("b.zip"));
}

#[test]
fn a_later_checkpoint_does_not_miss_them() {
    let ws = Workspace::new(&[("a.txt", "a"), ("a.zip", "zip")]);
    landed(&ws, &["a.zip"]);
    ws.write("a.txt", "b");
    let later = ws.checkpoint("later");
    ws.write("a.txt", "c");
    assert!(ws.engine.restore(&later, &RestoreOptions::default()).unwrap().success);
    assert_eq!(ws.read("a.zip"), "zip");
}

#[cfg(unix)]
#[test]
fn what_an_undo_cannot_cover_is_refused() {
    let ws = Workspace::new(&[("real.txt", "x")]);
    let other = ws.beside("other");
    fs::create_dir_all(&other).unwrap();
    std::os::unix::fs::symlink(ws.root.join("real.txt"), ws.root.join("link.txt")).unwrap();
    std::os::unix::fs::symlink(&other, ws.root.join("linkdir")).unwrap();
    fs::create_dir(ws.root.join("dir")).unwrap();
    for (bad, problem) in [
        ("link.txt", "is or goes through a symlink"),
        ("linkdir/x.txt", "is or goes through a symlink"),
        ("dir", "is not a regular file"),
        ("real.txt/below", "has a file where a directory is needed"),
        ("../escape.txt", "is outside the workspace"),
    ] {
        let result = land(&ws, &["real.txt", bad]);
        assert_eq!(result.id, None);
        assert_eq!(result.problem.unwrap(), format!("an undo cannot cover it: {bad} {problem}"));
    }
    assert!(ws.ids().is_empty());
}

#[test]
fn a_referenced_landing_outlives_retention() {
    let ws = Workspace::new(&[("a.zip", "before"), ("a.txt", "0")]);
    let id = landed(&ws, &["a.zip"]);
    for round in 1..=4 {
        ws.write("a.txt", round.to_string());
        ws.checkpoint(&format!("cp {round}"));
    }
    ws.engine.collect_garbage();
    let named = Arc::new(Mutex::new(Some(vec![id.clone()])));
    let provider = named.clone();
    ws.engine.shared.pins.register_checkpoints("test", Arc::new(move || provider.lock().unwrap().clone().ok_or_else(|| anyhow::anyhow!("unreadable"))));
    ws.engine.shared.change_settings(|settings| settings.max_checkpoints = 2);
    ws.engine.enforce_retention();
    assert_eq!(ws.ids().len(), 2);
    ws.write("a.zip", "after");
    assert!(undo(&ws, &id, &["a.zip"]));
    assert_eq!(ws.read("a.zip"), "before");

    // Nobody knows what is referenced, so nothing goes.
    *named.lock().unwrap() = None;
    ws.engine.shared.change_settings(|settings| settings.max_checkpoints = 1);
    ws.engine.enforce_retention();
    assert_eq!(ws.ids().len(), 2);
    ws.engine.shared.pins.unregister_checkpoints("test");
    ws.engine.enforce_retention();
    assert_eq!(ws.ids().len(), 1);
}

#[test]
fn a_landing_survives_the_fold_of_an_earlier_checkpoint() {
    let ws = Workspace::new(&[("a.txt", "0")]);
    let first = ws.checkpoint("first");
    ws.write("a.zip", "before");
    let id = landed(&ws, &["a.zip"]);
    assert!(ws.engine.delete(&first).unwrap());
    ws.write("a.zip", "after");
    assert!(undo(&ws, &id, &["a.zip"]));
    assert_eq!(ws.read("a.zip"), "before");
}

#[test]
fn only_recorded_paths_can_be_undone() {
    let ws = Workspace::new(&[("a.txt", "0")]);
    let id = landed(&ws, &["a.txt"]);
    let result = ws.engine.restore_landing(&id, &["b.txt".into()]);
    assert_eq!(result.failed[0].error, "not recorded in this landing checkpoint");
    let plain = ws.create(crate::engine::create::CreateOptions { allow_empty: true, ..Default::default() }).unwrap();
    assert_eq!(ws.engine.restore_landing(&plain, &[]).failed[0].error, format!("{plain} is not a readable landing checkpoint"));
}
