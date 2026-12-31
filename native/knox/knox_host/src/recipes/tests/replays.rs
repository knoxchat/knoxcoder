// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The tools and the checkpoints that a replay uses, and replays with them.

use super::super::replay::How;
use super::super::site::difference;
use super::*;
use anyhow::anyhow;
use indexmap::IndexMap;
use knox_brain::recipes::ports::{Blobs, Files, Tools};
use knox_brain::recipes::preconditions::Workspace;
use knox_brain::recipes::{Precondition, Slot, SlotKind};
use knox_checkpoints::engine::replay::{FileState, Tree};
use knox_checkpoints::engine::restore::RestoreOptions;
use knox_util::git;
use serde_json::json;

fn said<T: std::fmt::Debug>(result: Result<T>) -> String {
    format!("{:#}", result.unwrap_err())
}

fn oracle(kind: OracleKind, command: Option<&str>) -> Recipe {
    let steps = vec![Step { kind: StepKind::WriteFile, path: Some("a.ts".into()), ..Step::default() }];
    Recipe { oracle: Some(Oracle { kind, passed_at: "x".into(), command: command.map(Into::into) }), steps, ..Recipe::default() }
}

#[tokio::test]
async fn writes_and_deletes_are_confirmed_on_the_disk() {
    let place = Place::new().await;
    let site = place.site().await;
    site.write_file("a.txt", b"hello").await.unwrap();
    assert_eq!(place.calls(), [("builtin_write_file".to_owned(), json!({ "filepath": "a.txt", "contents": "hello", "openAfterWrite": false }))]);
    site.delete_file("a.txt").await.unwrap();
    assert_eq!(place.calls(), [("builtin_delete_file".to_owned(), json!({ "filepath": "a.txt" }))]);

    // Staged for a review.
    place.write("a.txt", "old");
    place.tools(|_, _| Ok(Vec::new()));
    assert_eq!(said(site.write_file("a.txt", b"hello").await), "write was held for review or changed on the way; nothing was applied");
    assert_eq!(said(site.delete_file("a.txt").await), "delete was held for review or the file is still on disk");
    place.tools(|_, _| Err(anyhow!("permission denied")));
    assert_eq!(said(site.write_file("a.txt", b"x").await), "permission denied");
    place.calls();
    assert_eq!(said(site.write_file("a.bin", &[0xff, 0xfe, 0]).await), "binary files are not replayed");
    assert_eq!(place.calls(), []);
}

#[tokio::test]
async fn files_are_read_below_the_workspace_only() {
    let place = Place::new().await;
    let site = place.site().await;
    assert_eq!(site.current_hash("none.txt").await.unwrap(), None);
    place.write("a.txt", "hello");
    assert_eq!(site.current_hash("a.txt").await.unwrap().unwrap(), "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824");
    assert_eq!(site.read_current("a.txt").await.unwrap().unwrap(), "hello");
    assert_eq!(said(site.current_hash("../outside.txt").await), "path escapes workspace: ../outside.txt");
    assert!(said(site.write_file("../outside.txt", b"x").await).starts_with("path escapes"));
}

#[tokio::test]
async fn a_check_passes_only_when_its_command_ended_well() {
    let place = Place::new().await;
    let site = place.site().await;
    let test = oracle(OracleKind::Test, Some("npm test"));
    site.verify(&test).await.unwrap();
    assert_eq!(place.calls(), [("builtin_run_terminal_command".to_owned(), json!({ "command": "npm test", "block_until_ms": 600_000 }))]);
    place.tools(|_, _| Ok(terminal(1, "1 failed")));
    assert_eq!(said(site.verify(&test).await), "1 failed");
    place.tools(|_, _| Ok(terminal(2, "boom")));
    assert!(site.run_command("npm i").await.is_err());
    // It did not start, or nobody knows how it ended.
    place.tools(|_, _| Ok(vec![ContextItem::new("Terminal", "Terminal command", "no shell")]));
    assert_eq!(said(site.verify(&test).await), "no shell");
    // The exit code of the last command in a line hides the one that failed.
    place.tools(|_, _| Ok(terminal(0, "error[E0308]: mismatched types\nerror: could not compile `a`")));
    assert!(site.verify(&test).await.is_err());

    place.calls();
    assert_eq!(said(site.verify(&oracle(OracleKind::Test, None)).await), "recipe has no command to verify the replay");
    let network = said(site.verify(&oracle(OracleKind::Build, Some("git push origin main"))).await);
    assert_eq!(network, "oracle command not run: command uses the network");
    assert_eq!(place.calls(), []);
}

/// The tool returns after two minutes, while the command goes on.
#[tokio::test]
async fn a_slow_command_is_waited_for() {
    let place = Place::new().await;
    let site = place.site().await;
    place.tools(|name, args| match name {
        "builtin_await_shell" if args["job_id"] == "sh_1" => Ok(terminal(1, "1 failed")),
        _ => Ok(vec![ContextItem::new("Terminal", "Terminal command running (sh_1)", "so far so good")]),
    });
    assert_eq!(said(site.verify(&oracle(OracleKind::Test, Some("npm test"))).await), "1 failed");
    assert_eq!(place.calls().len(), 2);
}

#[tokio::test]
async fn a_recipe_of_another_project_is_not_there() {
    let place = Place::new().await;
    let steps = vec![Step { kind: StepKind::WriteFile, path: Some("a.ts".into()), blob_hash: Some("h".into()), ..Step::default() }];
    let foreign = place.store("other-project", "x", steps).await;
    let project = place.project().await;
    assert!(!project.holds(&foreign) && project.holds(&Recipe { scope: knox_brain::recipes::Scope::Global, ..foreign.clone() }));
    assert_eq!(place.recipes.preview(&project, &foreign.id, &IndexMap::new()).await.unwrap(), None);
    assert_eq!(place.recipes.replay(&project, vec![foreign.id], How::default()).await.unwrap(), None);
}

#[tokio::test]
async fn an_adapted_recipe_gets_a_branch_of_its_own() {
    let place = Place::new().await;
    place.write("a.ts", "1\n");
    let mut site = place.site().await;
    // Also when nothing changed since the last checkpoint.
    let first = site.create_checkpoint("x").await.unwrap();
    assert_ne!(site.create_checkpoint("x").await.unwrap(), first);
    assert_eq!(site.branch.get(), None);
    site.what_if = Some(("r1".into(), "make header".into()));
    site.create_checkpoint("x").await.unwrap();
    assert!(site.branch.get().unwrap().starts_with("what-if/"), "{:?}", site.branch.get());
    assert!(site.restore_checkpoint("gone").await.is_err());
}

#[test]
fn a_capture_has_what_differs_between_two_checkpoints() {
    let tree = |files: &[(&str, Option<&str>)]| -> Tree {
        files.iter().map(|(path, hash)| (path.to_string(), FileState { hash: hash.map(Into::into), encoding: "utf8".into(), size: 0, content: None })).collect()
    };
    let read = |hash: &str| match hash {
        "secret" => Ok(format!("TOKEN=ghp_{}", "a1B2".repeat(9)).into_bytes()),
        "image" => Ok([b"\x89PNG\0".as_slice(), b"TOKEN=abc"].concat()),
        _ => Ok(b"x".to_vec()),
    };
    let before = tree(&[("same.ts", Some("h1")), ("mod.ts", Some("h2")), ("gone.ts", Some("h3"))]);
    let after = tree(&[("same.ts", Some("h1")), ("mod.ts", Some("h2b")), ("new.ts", Some("h4")), ("a.ts", Some("secret")), ("img.png", Some("image"))]);
    let changes = difference(&before, &after, read).unwrap().unwrap();
    let rows: Vec<_> = changes.iter().map(|file| (file.path.as_str(), file.hash.as_deref(), file.base_hash.as_deref(), file.has_secret, file.bytes)).collect();
    assert_eq!(rows[..3], [("a.ts", Some("secret"), None, true, 46), ("gone.ts", None, Some("h3"), false, 0), ("img.png", Some("image"), None, false, 14)]);
    assert_eq!(rows[3..], [("mod.ts", Some("h2b"), Some("h2"), false, 1), ("new.ts", Some("h4"), None, false, 1)]);
    assert!(changes[2].is_binary && !changes[3].is_binary);
    // A checkpoint of an old version.
    assert_eq!(difference(&tree(&[]), &tree(&[("a.ts", None)]), read).unwrap(), None);
}

#[tokio::test]
async fn a_replay_counts_and_can_be_undone() {
    let place = Place::new().await;
    let recipe = place.verified("add greeting", &[("src/hi.ts", "hi\n"), ("src/ho.ts", "ho\n")]).await;
    let project = place.project().await;
    let shown = place.recipes.preview(&project, &recipe.id, &IndexMap::new()).await.unwrap().unwrap();
    assert_eq!((shown.allowed, shown.files, shown.added, shown.entries.unwrap()[0].action.as_str()), (true, 2, 4, "create"));

    let done = place.recipes.replay(&project, vec![recipe.id.clone()], How::default()).await.unwrap().unwrap();
    assert_eq!((done.status.as_str(), done.applied_paths, done.failure_context), ("applied", vec!["src/hi.ts".into(), "src/ho.ts".into()], None));
    assert_eq!((place.read("src/hi.ts").as_deref(), place.recipe(&recipe.id).await.stats.ok), (Some("hi\n"), 1));

    place.window.checkpoints.manager.restore(&done.checkpoint_id.unwrap(), RestoreOptions::default()).await.unwrap();
    assert_eq!(place.read("src/hi.ts"), None);
    let undone = place.recipes.undone(&["src/hi.ts".into()]).await;
    assert_eq!(undone.len(), 1);
    place.recipes.revert(undone).await;
    let after = place.recipe(&recipe.id).await;
    assert_eq!((after.status, after.stats.reverted, after.stats.ok), (Status::Quarantined, 1, 0));
    assert_eq!(place.recipes.counts().await, Some((1, 0)));
}

#[tokio::test]
async fn a_replay_that_fails_its_check_leaves_no_trace() {
    let place = Place::new().await;
    place.write("src/hi.ts", "mine\n");
    let recipe = place.verified("add greeting", &[("src/new.ts", "new\n")]).await;
    let write = obedient(place.dir.path().into());
    place.tools(move |name, args| if name == "builtin_run_terminal_command" { Ok(terminal(1, "1 failed")) } else { write(name, args) });
    let done = place.recipes.replay(&place.project().await, vec![recipe.id.clone()], How::default()).await.unwrap().unwrap();
    assert_eq!((done.status.as_str(), done.restored, done.applied_paths.len()), ("failed_verify", true, 0));
    assert_eq!(done.reason.as_deref(), Some("replay failed verification: 1 failed"));
    let context = done.failure_context.unwrap();
    assert!(context.contains("Files were restored") && context.contains("create    src/new.ts"), "{context}");
    assert_eq!((place.read("src/new.ts"), place.read("src/hi.ts").as_deref()), (None, Some("mine\n")));
    assert_eq!(place.recipe(&recipe.id).await.stats.failed_verify, 1);
}

#[tokio::test]
async fn slots_get_the_values_of_the_user() {
    let place = Place::new().await;
    let plain = place.verified("add Button", &[("src/Button.ts", "class Button {}\n")]).await;
    let id = plain.id.clone();
    let sql = "UPDATE brain_recipes SET slots = ?, slot_values = ? WHERE id = ?";
    let slots = json!([Slot { name: "name".into(), kind: SlotKind::Identifier, examples: vec!["Button".into()], ..Slot::default() }]).to_string();
    place.recipes.db(move |db| db.run(sql, (slots, json!({ "name": "Button" }).to_string(), id))).await.unwrap();
    let project = place.project().await;
    let with = |value: &str| IndexMap::from_iter([("name".to_owned(), value.to_owned())]);
    let unsafe_value = place.recipes.preview(&project, &plain.id, &with("../x")).await.unwrap().unwrap();
    assert_eq!((unsafe_value.allowed, unsafe_value.text.as_str()), (false, "unsafe slot value for name"));
    let refused = place.recipes.replay(&project, vec![plain.id.clone()], How { slot_values: with("../x"), ..How::default() }).await.unwrap().unwrap();
    assert!(refused.status == "refused" && refused.failure_context.unwrap().contains("Slot substitution refused: name"));
    let done = place.recipes.replay(&project, vec![plain.id], How { slot_values: with("Card"), ..How::default() }).await.unwrap().unwrap();
    assert_eq!((done.applied_paths, place.read("src/Card.ts").as_deref()), (vec!["src/Card.ts".to_owned()], Some("class Card {}\n")));
}

#[tokio::test]
async fn several_recipes_stop_at_the_first_that_fails() {
    let place = Place::new().await;
    let mut ids = Vec::new();
    for name in ["a", "b", "c"] {
        ids.push(place.verified(name, &[(&format!("{name}.ts"), name)]).await.id);
    }
    place.write("b.ts", "mine");
    let done = place.recipes.replay(&place.project().await, ids.clone(), How::default()).await.unwrap().unwrap();
    assert_eq!((done.status.as_str(), &done.recipe_id, done.applied_paths, done.checkpoint_id.is_some()), ("drifted", &ids[1], vec!["a.ts".to_owned()], true));
    let context = done.failure_context.unwrap();
    assert!(context.ends_with(&format!("Applied before failure: a.ts\nStopped before remaining recipes: {}", ids[2])), "{context}");
    assert_eq!((place.read("a.ts").as_deref(), place.read("b.ts").as_deref(), place.read("c.ts")), (Some("a"), Some("mine"), None));

    std::fs::remove_file(place.dir.path().join("b.ts")).unwrap();
    let done = place.recipes.replay(&place.project().await, ids, How::default()).await.unwrap().unwrap();
    assert_eq!((done.status.as_str(), done.applied_paths), ("applied", vec!["b.ts".to_owned(), "c.ts".to_owned()]), "{:?}", done.failure_context);
}

#[tokio::test]
async fn only_the_plan_that_was_shown_is_applied() {
    let place = Place::new().await;
    let recipe = place.verified("add greeting", &[("hi.ts", "hi\n")]).await;
    let write = |text: &str| knox_brain::recipes::replay::Write { text: text.into(), over: None };
    let plan = || Plan {
        writes: IndexMap::from_iter([("hi.ts".into(), write("hello\n"))]),
        extra: IndexMap::from_iter([("extra.ts".into(), write("x"))]),
        ..Plan::default()
    };
    let keep = || drop(place.recipes.state().plans.insert(recipe.id.clone(), plan()));
    let replay = async |request: knox_types::protocol::turn::RecipeReplay| {
        let _ = std::fs::remove_file(place.dir.path().join("hi.ts"));
        place.window.messenger.request(request).await.unwrap().unwrap()
    };
    let request = || knox_types::protocol::turn::RecipeReplay { recipe_id: recipe.id.clone(), ..Default::default() };

    keep();
    let done = replay(request()).await;
    assert_eq!((done.applied_paths, done.what_if_branch.is_some()), (vec!["hi.ts".to_owned()], true));
    assert_eq!((place.read("hi.ts").as_deref(), place.read("extra.ts")), (Some("hello\n"), None));
    keep();
    replay(knox_types::protocol::turn::RecipeReplay { approved_extra_paths: Some(vec!["extra.ts".into()]), ..request() }).await;
    assert_eq!(place.read("extra.ts").as_deref(), Some("x"));
    // The user looked at the recipe itself since.
    keep();
    std::fs::remove_file(place.dir.path().join("hi.ts")).unwrap();
    let preview = knox_types::protocol::turn::RecipePreviewGet { recipe_id: recipe.id.clone(), slot_values: None };
    assert!(place.window.messenger.request(preview).await.unwrap().unwrap().text.contains("+hi"));
    replay(request()).await;
    assert_eq!(place.read("hi.ts").as_deref(), Some("hi\n"));
}

#[tokio::test]
async fn the_workspace_says_what_a_precondition_asks() {
    let place = Place::new().await;
    let site = place.site().await;
    place.write("package.json", "{}");
    assert_eq!(site.root_entries().await.unwrap(), ["package.json"]);
    assert_eq!((site.kind(&["package.json".into()]).as_deref(), site.exists("package.json").await.unwrap()), (Some("node"), true));
    // Without a repository nobody knows.
    assert_eq!(site.dirty_paths(&["package.json"]).await.unwrap(), None);
    let init = std::process::Command::new("git").args(["init", "-q"]).current_dir(place.dir.path()).status().unwrap();
    assert!(init.success() && git::root(place.dir.path()).await.is_some());
    assert_eq!(site.dirty_paths(&["package.json", "other"]).await.unwrap(), Some(vec!["package.json".into()]));
    let missing = Precondition::new("file_exists", "gone.json");
    assert!(!site.exists(&missing.value).await.unwrap());
    assert_eq!(site.read_blob(&"0".repeat(64)).await.unwrap(), None);
}
