// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Several lines of checkpoints: branches, checkouts, stashes, merges and picks (`checkpointBranching.test.ts`,
//! `checkout.vitest.ts`, `stash.vitest.ts`, `cherryPick.vitest.ts`, `whatIf.vitest.ts`).

use crate::engine::branches::{Refusal, what_if_name};
use crate::engine::create::CreateOptions;
use crate::engine::merge_state::{FILENAME, MergeState, Operation};
use crate::engine::restore::RestoreOptions;
use crate::engine::{Engine, journal};
use crate::model::{Branch, Checkpoint};
use crate::settings::Settings;
use crate::store::audit;
use crate::testing::Workspace;
use knox_types::checkpoint::ApplyResult;
use serde_json::{Value, json};
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::PoisonError;
use std::sync::atomic::Ordering;

/// A workspace with a first checkpoint on `main`, and the branch `feature` from there.
struct Lines {
    ws: Workspace,
    base: String,
    main: Branch,
    feature: Branch,
}

impl Lines {
    fn new(files: &[(&str, &str)]) -> Self {
        Self::with(files, |_| {})
    }

    fn with(files: &[(&str, &str)], change: impl FnOnce(&mut Settings)) -> Self {
        let ws = Workspace::with(files, change);
        let base = ws.checkpoint("base");
        let main = ws.engine.main_branch().unwrap();
        let feature = ws.engine.create_branch("feature", &base, "").unwrap();
        Self { ws, base, main, feature }
    }

    /// `feature` and `main` changed `a.ts` each; the workspace is on `main`.
    fn conflicting() -> (Self, String, String) {
        let lines = Self::new(&[("a.ts", "A0\n")]);
        let feature = lines.save(&[("a.ts", "A-feature\n")], "feature");
        lines.switch(&lines.main);
        let main = lines.save(&[("a.ts", "A-main\n")], "main");
        (lines, feature, main)
    }

    fn save(&self, files: &[(&str, &str)], description: &str) -> String {
        files.iter().for_each(|(path, text)| self.ws.write(path, text));
        self.ws.checkpoint(description)
    }

    fn switch(&self, branch: &Branch) {
        let gone = self.engine().switch_branch(&branch.id, None).unwrap();
        assert!(gone.success(), "{gone:?}");
    }

    fn engine(&self) -> &Engine {
        &self.ws.engine
    }

    fn head(&self) -> String {
        self.engine().head().unwrap()
    }

    fn info(&self, id: &str) -> Checkpoint {
        self.engine().find(id).unwrap()
    }

    /// The text of a file at a checkpoint.
    fn at(&self, id: &str, path: &str) -> Option<String> {
        let tree = self.engine().state_at(id).unwrap().unwrap();
        tree.get(path).map(|file| String::from_utf8(file.bytes(&self.engine().store, None).unwrap()).unwrap())
    }
}

/// The paths of the conflicts of a merge that waits.
fn waiting(result: &ApplyResult) -> Vec<&str> {
    assert_eq!((result.success, result.merge_in_progress), (false, Some(true)), "{result:?}");
    result.conflicts.iter().map(|conflict| conflict.path.as_str()).collect()
}

fn done(result: ApplyResult) -> String {
    assert!(result.success && result.conflicts.is_empty() && result.empty.is_none(), "{result:?}");
    result.checkpoint_id.unwrap()
}

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

#[test]
fn a_branch_is_there_after_a_restart_and_takes_new_checkpoints() {
    let lines = Lines::new(&[("a.ts", "A0\n")]);
    let engine = lines.ws.reopen();
    assert_eq!(engine.branches().iter().map(|branch| branch.name.as_str()).collect::<Vec<_>>(), ["main", "feature"]);
    assert_eq!(engine.state().active_branch.as_ref(), Some(&lines.feature.id));
    assert_eq!(lines.feature.parent_branch_id.as_ref(), Some(&lines.main.id));
    let id = lines.save(&[("a.ts", "A1\n")], "on the feature");
    let info = lines.info(&id);
    assert_eq!((info.branch_id.as_ref(), info.parent_checkpoint_id.as_ref()), (Some(&lines.feature.id), Some(&lines.base)));
    assert_eq!(lines.engine().main_branch().unwrap().head_checkpoint_id, lines.base);

    for (name, base, error) in [("  ", &lines.base, "name is required"), ("x", &"cp_x".to_owned(), "not found"), (" Feature", &lines.base, "already exists")] {
        assert!(lines.engine().create_branch(name, base, "").unwrap_err().to_string().contains(error));
    }
}

#[test]
fn branches_are_renamed_and_deleted() {
    let lines = Lines::new(&[("a.ts", "A0\n")]);
    let engine = lines.engine();
    let error = |result: anyhow::Result<bool>| result.unwrap_err().to_string();
    assert_eq!(error(engine.delete_branch(&lines.feature.id)), "Cannot delete the current branch. The working tree is unchanged.");
    assert_eq!(error(engine.delete_branch(&lines.main.id)), "Cannot delete the default main branch.");
    engine.rename_branch(&lines.feature.id, " topic ").unwrap();
    assert!(engine.rename_branch(&lines.feature.id, "MAIN").is_err() && engine.rename_branch(&lines.feature.id, " ").is_err());
    assert!(engine.rename_branch("br_x", "y").is_err());
    lines.save(&[("a.ts", "A1\n")], "topic");
    lines.switch(&lines.main);
    assert_eq!(error(engine.delete_branch(&lines.feature.id)), "Cannot delete a branch that has checkpoints after the fork.");
    let empty = engine.create_branch("empty", &lines.base, "").unwrap();
    lines.switch(&lines.main);
    // Another window still has it.
    let other = lines.ws.reopen();
    assert!(engine.delete_branch(&empty.id).unwrap() && !engine.delete_branch(&empty.id).unwrap());
    lines.save(&[("a.ts", "A2\n")], "more");
    assert_eq!(engine.branches().iter().map(|branch| branch.name.as_str()).collect::<Vec<_>>(), ["main", "topic"]);
    drop(other);
}

#[test]
fn a_checkout_brings_the_files_of_each_line() {
    let lines = Lines::new(&[("a.ts", "A0\n"), ("b.ts", "B0\n")]);
    let feature = lines.save(&[("a.ts", "A-feature\n"), ("only/feature.ts", "only\n")], "feature edit");
    lines.switch(&lines.main);
    assert_eq!((lines.ws.read("a.ts").as_str(), lines.ws.exists("only")), ("A0\n", false));
    let main = lines.save(&[("b.ts", "B-main\n")], "main edit");
    assert_eq!(lines.info(&main).parent_checkpoint_id, Some(lines.base.clone()));

    lines.switch(&lines.feature);
    let files = ["a.ts", "b.ts", "only/feature.ts"].map(|path| lines.ws.read(path));
    assert_eq!(files, ["A-feature\n", "B0\n", "only\n"]);
    lines.switch(&lines.main);
    assert_eq!((lines.ws.read("a.ts").as_str(), lines.ws.read("b.ts").as_str(), lines.ws.exists("only")), ("A0\n", "B-main\n", false));
    // No safety checkpoints, and nothing to save after a checkout.
    assert_eq!(lines.ws.ids().len(), 3);
    assert_eq!(lines.ws.create(CreateOptions::default()), None);

    // 2.x compared with the checkpoint before in time, which is on the other line.
    let diff = lines.engine().diff(&main, None).unwrap().unwrap();
    assert_eq!(diff.files.iter().map(|file| file.path.as_str()).collect::<Vec<_>>(), ["b.ts"]);
    let diff = lines.engine().diff(&main, Some(&feature)).unwrap().unwrap();
    assert_eq!(diff.files.iter().map(|file| file.path.as_str()).collect::<Vec<_>>(), ["a.ts", "b.ts", "only/feature.ts"]);
}

#[test]
fn a_checkout_stashes_what_is_not_saved() {
    let (lines, ..) = Lines::conflicting();
    lines.ws.write("a.ts", "not saved\n");
    let refused = lines.engine().switch_branch(&lines.feature.id, Some(false)).unwrap();
    assert_eq!((refused.refused, lines.ws.read("a.ts").as_str()), (Some(Refusal::Dirty), "not saved\n"));
    assert_eq!(lines.engine().state().active_branch.as_ref(), Some(&lines.main.id));

    let gone = lines.engine().switch_branch(&lines.feature.id, None).unwrap();
    let stashes = lines.engine().stashes();
    assert_eq!((gone.stash_id.as_ref(), stashes.len()), (Some(&stashes[0].id), 1));
    assert_eq!((stashes[0].message.as_deref(), lines.ws.read("a.ts").as_str()), (Some("WIP before checkout of feature"), "A-feature\n"));
    lines.switch(&lines.main);
    assert!(lines.engine().pop_stash(None).unwrap().success);
    assert_eq!(lines.ws.read("a.ts"), "not saved\n");

    // Like git, going to the branch that is checked out changes nothing.
    lines.switch(&lines.main);
    assert_eq!(lines.ws.read("a.ts"), "not saved\n");
    lines.ws.host.set("knox.checkpoints.autoStashOnCheckout", json!(false));
    assert_eq!(lines.engine().switch_branch(&lines.feature.id, None).unwrap().refused, Some(Refusal::Dirty));
    assert_eq!(lines.engine().switch_branch("br_x", None).unwrap().refused, Some(Refusal::Missing));
}

#[test]
fn a_checkout_loses_no_file_that_no_checkpoint_can_hold() {
    let lines = Lines::with(&[("a.ts", "A0\n")], |settings| settings.max_file_size = 20);
    lines.save(&[("a.ts", "A1\n"), ("data.txt", "small\n")], "feature");
    lines.switch(&lines.main);
    // New, and larger than a checkpoint takes: it stays where nobody needs its place.
    lines.ws.write("large.txt", "x".repeat(50));
    lines.ws.write("data.txt", "y".repeat(50));
    let refused = lines.engine().switch_branch(&lines.feature.id, None).unwrap();
    assert_eq!(refused.refused, Some(Refusal::Dirty));
    assert!(refused.message.unwrap().contains("data.txt") && lines.ws.read("data.txt").starts_with("yy"));
    lines.ws.remove("data.txt");
    lines.switch(&lines.feature);
    assert_eq!((lines.ws.read("data.txt").as_str(), lines.ws.read("large.txt").len()), ("small\n", 50));
}

#[test]
fn a_checked_out_checkpoint_starts_a_line_of_its_own() {
    let ws = Workspace::new(&[("a.ts", "A0\n")]);
    let first = ws.checkpoint("base");
    ws.write("a.ts", "A1\n");
    let middle = ws.checkpoint("mid");
    ws.write("a.ts", "A2\n");
    let last = ws.checkpoint("tip");
    let gone = ws.engine.checkout(&middle, None).unwrap();
    assert!(gone.success() && gone.detached);
    assert_eq!(ws.read("a.ts"), "A1\n");
    assert_eq!(ws.reopen().state().detached.as_ref().map(|detached| detached.checkpoint_id.clone()), Some(middle.clone()));

    ws.write("a.ts", "A-detached\n");
    let after = ws.engine.find(&ws.checkpoint("after detached")).unwrap();
    assert_eq!((after.parent_checkpoint_id, after.branch_id), (Some(middle), None));
    assert_eq!(ws.engine.main_branch().unwrap().head_checkpoint_id, last);
    // The head of a branch is that branch.
    let gone = ws.engine.checkout(&last, None).unwrap();
    assert!(gone.success() && !gone.detached && ws.engine.state().detached.is_none());
    assert_eq!(ws.read("a.ts"), "A2\n");
    assert!(ws.engine.checkout(&first, None).unwrap().detached);
    assert_eq!(ws.engine.checkout("cp_x", None).unwrap().refused, Some(Refusal::Missing));
}

/// Stops the thread when a checkout is about to write `path`.
fn die_at(ws: &Workspace, path: &'static str) {
    let hook = move |message: &str| assert!(!(message.contains("Restoring") && message.contains(path)), "cut off");
    *ws.host.on_progress.lock().unwrap_or_else(PoisonError::into_inner) = Some(Box::new(hook));
}

#[test]
fn the_next_start_undoes_a_checkout_that_was_cut_off() {
    let lines = Lines::new(&[("a.ts", "A0\n"), ("b.ts", "B0\n")]);
    lines.save(&[("a.ts", "A-feature\n"), ("b.ts", "B-feature\n"), ("new.ts", "new\n")], "feature");
    lines.switch(&lines.main);
    lines.ws.write("ignored.log", "stays\n");
    die_at(&lines.ws, "b.ts");
    assert!(catch_unwind(AssertUnwindSafe(|| lines.engine().switch_branch(&lines.feature.id, None))).is_err());
    *lines.ws.host.on_progress.lock().unwrap_or_else(PoisonError::into_inner) = None;
    assert_eq!(lines.ws.read("a.ts"), "A-feature\n");
    assert_eq!(serde_json::from_slice::<Value>(&fs::read(lines.engine().store.join(journal::FILENAME)).unwrap()).unwrap()["checkout"], true);

    let engine = lines.ws.reopen();
    engine.recover_restore();
    assert_eq!((lines.ws.read("a.ts").as_str(), lines.ws.read("b.ts").as_str(), lines.ws.exists("new.ts")), ("A0\n", "B0\n", false));
    assert_eq!(engine.state().active_branch.as_ref(), Some(&lines.main.id));
    assert_eq!(engine.head().as_ref(), Some(&lines.base));
    assert!(lines.ws.exists("ignored.log") && engine.journal().is_none());
}

#[test]
fn a_checkout_that_fails_changes_nothing() {
    let lines = Lines::new(&[("a.ts", "A0\n"), ("b.ts", "B0\n")]);
    lines.save(&[("a.ts", "A-feature\n"), ("b.ts", "B-feature\n")], "feature");
    lines.switch(&lines.main);
    lines.ws.write("a.ts", "not saved\n");
    let blocked = lines.ws.root.join("b.ts");
    let hook = move |message: &str| {
        if message.contains("Restoring") && message.contains("b.ts") && blocked.is_file() {
            fs::remove_file(&blocked).unwrap();
            fs::create_dir_all(blocked.join("in the way")).unwrap();
        }
    };
    // Cancelled at the second file: everything is as it was, also what was not saved.
    let cancelled = lines.ws.host.cancelled.clone();
    let cancel = move |message: &str| {
        if message.contains("Restoring") {
            cancelled.store(true, Ordering::Relaxed);
        }
    };
    *lines.ws.host.on_progress.lock().unwrap() = Some(Box::new(cancel));
    let gone = lines.engine().switch_branch(&lines.feature.id, None).unwrap();
    assert_eq!((gone.refused, gone.stash_id, lines.engine().stashes().len()), (Some(Refusal::RestoreFailed), None, 0));
    assert_eq!((lines.ws.read("a.ts").as_str(), lines.ws.read("b.ts").as_str()), ("not saved\n", "B0\n"));
    lines.ws.host.cancelled.store(false, Ordering::Relaxed);

    *lines.ws.host.on_progress.lock().unwrap() = Some(Box::new(hook));
    let failed = lines.engine().switch_branch(&lines.feature.id, None);
    // The folder is still in the way when it goes back, so the journal waits for the next start.
    assert!(failed.unwrap().refused == Some(Refusal::RestoreFailed) && lines.engine().journal().is_some());
    assert_eq!(lines.engine().state().active_branch.as_ref(), Some(&lines.main.id));
    assert_eq!(lines.engine().stashes().len(), 1);
}

#[test]
fn a_stash_brings_back_changed_and_new_files() {
    let ws = Workspace::new(&[("a.ts", "A0\n"), ("gone.ts", "G\n")]);
    ws.checkpoint("base");
    assert_eq!(ws.engine.push_stash(None).unwrap().empty, Some(true));
    ws.write("a.ts", "A1\n");
    ws.write("b.ts", "B-new\n");
    ws.remove("gone.ts");
    let pushed = ws.engine.push_stash(Some(" wip ")).unwrap();
    assert_eq!((pushed.success, pushed.empty, pushed.file_count), (true, Some(false), Some(3)));
    assert!(pushed.stash_id.as_ref().unwrap().starts_with("st_"));
    assert_eq!((ws.read("a.ts").as_str(), ws.exists("b.ts"), ws.read("gone.ts").as_str()), ("A0\n", false, "G\n"));

    let entries = ws.reopen().stashes();
    assert_eq!((entries.len(), &entries[0].id, entries[0].message.as_deref()), (1, pushed.stash_id.as_ref().unwrap(), Some("wip")));
    let popped = ws.engine.pop_stash(None).unwrap();
    assert!(popped.success && popped.conflicts.is_empty());
    assert_eq!((popped.restored_files, popped.removed_files), (strings(&["a.ts", "b.ts"]), strings(&["gone.ts"])));
    assert_eq!((ws.read("a.ts").as_str(), ws.read("b.ts").as_str(), ws.exists("gone.ts")), ("A1\n", "B-new\n", false));
    assert_eq!(ws.engine.pop_stash(None).unwrap().empty, Some(true));
    assert_eq!(ws.engine.pop_stash(Some("st_x")).unwrap().message.as_deref(), Some("Stash st_x not found"));
}

#[test]
fn a_stash_with_a_conflict_changes_nothing() {
    let ws = Workspace::new(&[("a.ts", "A0\n"), ("c.ts", "C0\n")]);
    ws.checkpoint("base");
    ws.write("a.ts", "A1\n");
    ws.write("c.ts", "C1\n");
    let first = ws.engine.push_stash(None).unwrap().stash_id.unwrap();
    ws.write("a.ts", "A2\n");
    let popped = ws.engine.pop_stash(None).unwrap();
    assert!(!popped.success);
    assert_eq!(popped.conflicts.iter().map(|conflict| conflict.path.as_str()).collect::<Vec<_>>(), ["a.ts"]);
    assert_eq!((ws.read("a.ts").as_str(), ws.read("c.ts").as_str(), ws.engine.stashes().len()), ("A2\n", "C0\n", 1));
    // The newest is the first one.
    ws.engine.push_stash(Some("second")).unwrap();
    assert_eq!(ws.engine.stashes()[1].id, first);
    assert!(ws.engine.drop_stash(None).unwrap().success && ws.engine.stashes()[0].id == first);
    assert!(!ws.engine.drop_stash(Some("st_x")).unwrap().success);
}

#[test]
fn stashed_files_are_kept_until_they_are_back() {
    let ws = Workspace::new(&[("a.ts", "A0\n")]);
    assert!(ws.engine.push_stash(None).unwrap().message.unwrap().contains("Create a checkpoint first"), "2.x left the files as they were");
    let base = ws.checkpoint("base");
    ws.write("a.ts", "A-stashed\n");
    ws.engine.push_stash(None).unwrap();
    ws.engine.collect_garbage();
    assert!(ws.engine.delete(&base).unwrap_err().to_string().ends_with("is the base of a stash"));
    assert!(ws.engine.pop_stash(None).unwrap().success);
    assert_eq!(ws.read("a.ts"), "A-stashed\n");
    assert_eq!(audit::trail(&ws.engine.store, 10, Some(audit::Action::Stash)).unwrap().len(), 4);
}

#[test]
fn a_pick_brings_one_change_to_another_line() {
    let lines = Lines::new(&[("a.ts", "A0\n"), ("b.ts", "B0\n")]);
    lines.ws.write("a.ts", "A-feature\n");
    let options = CreateOptions { description: Some("feature a".into()), intent: Some("add feature a".into()), ..CreateOptions::default() };
    let feature = lines.ws.create(options).unwrap();
    assert!(lines.engine().set_label(&feature, Some("Add feature a")).is_ok());
    lines.switch(&lines.main);
    let main = lines.save(&[("b.ts", "B-main\n")], "main b");
    let picked = lines.engine().cherry_pick(&feature).unwrap();
    assert_eq!(picked.restored_files, ["a.ts"]);
    let picked = done(picked);
    assert_eq!((lines.ws.read("a.ts").as_str(), lines.ws.read("b.ts").as_str()), ("A-feature\n", "B-main\n"));
    let info = lines.info(&picked);
    assert_eq!((info.parent_checkpoint_id, info.tags), (Some(main), Some(vec!["cherry-pick".into(), feature.clone()])));
    assert_eq!((info.label.as_deref(), info.intent.as_deref(), info.description.as_str()), (Some("Add feature a"), Some("add feature a"), "feature a"));
    assert_eq!((lines.at(&picked, "a.ts").as_deref(), lines.at(&picked, "b.ts").as_deref()), (Some("A-feature\n"), Some("B-main\n")));

    // It is there already.
    let again = lines.engine().cherry_pick(&feature).unwrap();
    assert_eq!((again.success, again.empty, again.checkpoint_id, lines.head()), (true, Some(true), None, picked));
    for (id, message) in [("cp_x", "Checkpoint cp_x not found"), (&lines.base, "Cannot cherry-pick a root checkpoint (no parent delta)")] {
        assert_eq!(lines.engine().cherry_pick(id).unwrap().message.as_deref(), Some(message));
    }
}

#[test]
fn a_conflict_waits_for_the_user() {
    let (lines, feature, main) = Lines::conflicting();
    let engine = lines.engine();
    assert_eq!(waiting(&engine.cherry_pick(&feature).unwrap()), ["a.ts"]);
    assert_eq!((lines.head(), lines.ws.ids().len()), (main.clone(), 3));
    assert_eq!(lines.ws.read("a.ts"), "<<<<<<< HEAD\nA-main\n=======\nA-feature\n>>>>>>> feature\n");
    let refused = engine.continue_merge().unwrap();
    assert_eq!((refused.success, refused.message.as_deref()), (false, Some("Unresolved conflict markers in a.ts")));
    for message in
        [engine.cherry_pick(&feature).unwrap().message, engine.push_stash(None).unwrap().message, engine.checkout(&lines.base, None).unwrap().message]
    {
        assert_eq!(message.as_deref(), Some("A cherry-pick is already in progress. Continue or abort it first."));
    }
    assert!(engine.create_branch("x", &lines.base, "").is_err());
    assert!(lines.ws.read("a.ts").contains("<<<<<<<"));

    // What was changed elsewhere stays. 2.x put the whole workspace back.
    lines.ws.write("other.ts", "not saved\n");
    assert!(engine.abort_merge().unwrap().success);
    assert_eq!((lines.ws.read("a.ts").as_str(), lines.ws.read("other.ts").as_str()), ("A-main\n", "not saved\n"));
    assert!(engine.merge_state().is_none() && !engine.store.join(FILENAME).exists());
    assert_eq!(engine.continue_merge().unwrap().message.as_deref(), Some("No merge in progress"));

    engine.cherry_pick(&feature).unwrap();
    lines.ws.write("a.ts", "A-resolved\n");
    let id = done(lines.ws.reopen().continue_merge().unwrap());
    let engine = lines.ws.reopen();
    assert_eq!((engine.head().as_ref(), engine.merge_state()), (Some(&id), None));
    let info = engine.find(&id).unwrap();
    assert_eq!((info.parent_checkpoint_id, info.tags, info.description.as_str()), (Some(main), Some(vec!["cherry-pick".into(), feature]), "feature"));
    let saved = engine.load(&id).unwrap().file_snapshots;
    assert_eq!(saved.iter().map(|file| file.relative_path.as_str()).collect::<Vec<_>>(), ["a.ts"]);
}

#[test]
fn a_pick_renames_files() {
    let lines = Lines::new(&[("a.ts", "hello\n"), ("k.ts", "k\n")]);
    fs::rename(lines.ws.root.join("a.ts"), lines.ws.root.join("b.ts")).unwrap();
    let feature = lines.ws.checkpoint("rename");
    lines.switch(&lines.main);
    assert_eq!(lines.ws.read("a.ts"), "hello\n");
    lines.save(&[("k.ts", "k2\n")], "main");
    let id = done(lines.engine().cherry_pick(&feature).unwrap());
    assert_eq!((lines.ws.exists("a.ts"), lines.ws.read("b.ts").as_str()), (false, "hello\n"));
    let file = lines.engine().load(&id).unwrap().file_snapshots.into_iter().find(|file| file.relative_path == "b.ts").unwrap();
    assert_eq!(file.renamed_from.as_deref(), Some("a.ts"));

    let id = done(lines.engine().revert(&id, None).unwrap());
    assert_eq!((lines.ws.read("a.ts").as_str(), lines.ws.exists("b.ts"), lines.ws.tree(&id)), ("hello\n", false, strings(&["a.ts", "k.ts"])));
}

#[test]
fn a_renamed_file_keeps_what_the_other_line_changed() {
    let text = |edit: &str| (0..12).map(|line| format!("line {line}\n")).collect::<String>() + edit;
    let lines = Lines::new(&[("a.ts", &text(""))]);
    fs::rename(lines.ws.root.join("a.ts"), lines.ws.root.join("b.ts")).unwrap();
    let feature = lines.ws.checkpoint("rename");
    lines.switch(&lines.main);
    lines.save(&[("a.ts", &text("main\n"))], "main");
    lines.ws.write("a.ts", text("not saved\n"));
    // 2.x looked at the new name only, and lost this.
    assert!(lines.engine().cherry_pick(&feature).unwrap().message.unwrap().contains("uncheckpointed"));
    lines.ws.write("a.ts", text("main\n"));
    done(lines.engine().cherry_pick(&feature).unwrap());
    assert_eq!((lines.ws.exists("a.ts"), lines.ws.read("b.ts")), (false, text("main\n")));
}

#[test]
fn a_revert_undoes_one_checkpoint_and_keeps_later_ones() {
    let ws = Workspace::new(&[("a.ts", "A0\n")]);
    ws.checkpoint("A");
    ws.write("a.ts", "A-bad\n");
    ws.write("b-only.ts", "B-only\n");
    let bad = ws.checkpoint("B bad turn");
    ws.write("c.ts", "C-only\n");
    let later = ws.checkpoint("C later");
    let reverted = ws.engine.revert(&bad, None).unwrap();
    assert_eq!(reverted.removed_files, ["b-only.ts"]);
    let info = ws.engine.find(&done(reverted)).unwrap();
    assert_eq!((ws.read("a.ts").as_str(), ws.exists("b-only.ts"), ws.read("c.ts").as_str()), ("A0\n", false, "C-only\n"));
    assert_eq!((info.parent_checkpoint_id, info.description.as_str()), (Some(later), "Revert \"B bad turn\""));
    assert_eq!(info.tags, Some(vec!["revert".into(), bad.clone()]));
    assert!(ws.engine.find(&bad).is_some());
}

#[test]
fn lines_without_conflicts_merge() {
    let lines = Lines::new(&[("a.ts", "A0\n"), ("b.ts", "B0\n"), ("s.ts", "1\n2\n3\n")]);
    let feature = lines.save(&[("a.ts", "A-feature\n"), ("s.ts", "one\n2\n3\n")], "feature a");
    lines.switch(&lines.main);
    let main = lines.save(&[("b.ts", "B-main\n"), ("s.ts", "1\n2\nthree\n")], "main b");
    // From the other branch: the target is checked out for it.
    lines.switch(&lines.feature);
    let merged = done(lines.engine().merge_branches(&lines.feature.id, &lines.main.id).unwrap());
    assert_eq!(["a.ts", "b.ts", "s.ts"].map(|path| lines.ws.read(path)), ["A-feature\n", "B-main\n", "one\n2\nthree\n"]);
    let info = lines.info(&merged);
    assert_eq!((info.description.as_str(), info.tags), ("Merge feature into main", Some(strings(&["merge", "feature", "main"]))));
    assert_eq!((info.parent_checkpoint_id.as_ref(), info.parent_checkpoint_ids), (Some(&main), Some(vec![main.clone(), feature.clone()])));
    assert_eq!(lines.engine().main_branch().unwrap().head_checkpoint_id, merged);
    assert_eq!(lines.engine().merge_branches(&lines.feature.id, &lines.main.id).unwrap().empty, Some(true));
    assert_eq!(lines.engine().merge_branches(&lines.main.id, &lines.main.id).unwrap().empty, Some(true));

    let refused = lines.engine().revert(&merged, None).unwrap();
    assert!(!refused.success && refused.message.unwrap().contains("mainline"));
    assert_eq!(lines.engine().revert(&merged, Some(3)).unwrap().message.as_deref(), Some("Merge checkpoint has no parent at mainline 3"));
    done(lines.engine().revert(&merged, Some(1)).unwrap());
    assert_eq!(["a.ts", "b.ts", "s.ts"].map(|path| lines.ws.read(path)), ["A0\n", "B-main\n", "1\n2\nthree\n"]);
}

#[test]
fn a_merge_with_conflicts_is_finished_by_hand() {
    let (lines, feature, _) = Lines::conflicting();
    let engine = lines.engine();
    let other = engine.create_branch("other", &lines.base, "").unwrap();
    // The files are still those of main, so this checkpoint has them.
    let other_head = lines.save(&[("a.ts", "A-other\n"), ("new.ts", "new\n")], "other");
    lines.switch(&lines.feature);
    let started = engine.merge_branches(&other.id, &lines.feature.id).unwrap();
    assert_eq!(waiting(&started), ["a.ts"]);
    let state: MergeState = engine.merge_state().unwrap();
    assert_eq!((state.operation, state.auto_merged_paths), (Operation::Merge, Some(strings(&["new.ts"]))));
    assert_eq!(lines.ws.read("a.ts"), "<<<<<<< feature\nA-feature\n=======\nA-other\n>>>>>>> other\n");
    assert_eq!(lines.ws.read("new.ts"), "new\n");
    // Neither cleaning up nor deleting takes what the merge needs.
    engine.collect_garbage();
    assert!(engine.delete(&other_head).unwrap_err().to_string().ends_with("is needed by the merge in progress"));

    lines.ws.write("a.ts", "A-resolved\n");
    let merged = done(engine.continue_merge().unwrap());
    let info = lines.info(&merged);
    assert_eq!((info.description.as_str(), info.tags), ("Merge other into feature", Some(strings(&["merge", "other", "feature"]))));
    assert_eq!((info.parent_checkpoint_id.as_ref(), info.parent_checkpoint_ids), (Some(&feature), Some(vec![feature.clone(), other_head])));
    assert_eq!((lines.at(&merged, "a.ts").as_deref(), lines.at(&merged, "new.ts").as_deref()), (Some("A-resolved\n"), Some("new\n")));

    // What is merged brings no conflict again. 2.x saw only the first parent.
    lines.switch(&other);
    lines.save(&[("more.ts", "more\n")], "more on other");
    done(engine.merge_branches(&other.id, &lines.feature.id).unwrap());
    assert_eq!((lines.ws.read("a.ts").as_str(), lines.ws.read("more.ts").as_str()), ("A-resolved\n", "more\n"));
}

#[test]
fn an_aborted_merge_leaves_the_files_of_before() {
    let lines = Lines::new(&[("a.ts", "A0\n"), ("old.ts", "old\n"), ("bin.dat", "b\0in")]);
    lines.ws.remove("old.ts");
    lines.save(&[("a.ts", "A-feature\n"), ("bin.dat", "b\0feature"), ("new.ts", "new\n")], "feature");
    lines.switch(&lines.main);
    lines.save(&[("a.ts", "A-main\n"), ("bin.dat", "b\0main")], "main");
    let before = lines.ws.tree(&lines.head());
    assert_eq!(waiting(&lines.engine().merge_branches(&lines.feature.id, &lines.main.id).unwrap()), ["a.ts", "bin.dat"]);
    assert_eq!((lines.ws.exists("old.ts"), lines.ws.exists("new.ts"), lines.ws.read("bin.dat").as_str()), (false, true, "b\0main"));
    assert!(lines.engine().abort_merge().unwrap().success && lines.engine().abort_merge().unwrap().success);
    assert_eq!((lines.ws.read("a.ts").as_str(), lines.ws.read("old.ts").as_str(), lines.ws.exists("new.ts")), ("A-main\n", "old\n", false));
    assert_eq!((lines.ws.create(CreateOptions::default()), lines.ws.tree(&lines.head())), (None, before));

    // Deleted files stay deleted when the merge goes on. 2.x forgot them.
    lines.engine().merge_branches(&lines.feature.id, &lines.main.id).unwrap();
    lines.ws.write("a.ts", "A-resolved\n");
    let merged = done(lines.engine().continue_merge().unwrap());
    assert_eq!((lines.ws.tree(&merged), lines.at(&merged, "bin.dat").as_deref()), (strings(&["a.ts", "bin.dat", "new.ts"]), Some("b\0main")));
}

#[test]
fn a_change_that_is_not_saved_stops_a_pick() {
    let (lines, feature, _) = Lines::conflicting();
    lines.ws.write("a.ts", "A-dirty\n");
    let refused = lines.engine().cherry_pick(&feature).unwrap();
    assert_eq!((refused.success, refused.merge_in_progress), (false, None));
    assert_eq!(refused.message.as_deref(), Some("Working tree has overlapping uncheckpointed changes"));
    assert_eq!((lines.ws.read("a.ts").as_str(), lines.engine().merge_state()), ("A-dirty\n", None));
}

#[test]
fn a_checkpoint_during_a_merge_stays_on_the_line() {
    let (lines, feature, main) = Lines::conflicting();
    waiting(&lines.engine().cherry_pick(&feature).unwrap());
    let between = lines.save(&[("a.ts", "A-resolved\n"), ("b.ts", "b\n")], "an automatic one");
    let id = done(lines.engine().continue_merge().unwrap());
    assert_eq!(lines.info(&id).parent_checkpoint_id, Some(between.clone()));
    assert_eq!((lines.ws.tree(&id), lines.info(&between).parent_checkpoint_id), (strings(&["a.ts", "b.ts"]), Some(main)));
}

#[test]
fn a_replay_gets_a_branch_with_a_free_name() {
    let branch = |name: &str| Branch { name: name.into(), ..Branch::default() };
    let recipe = "ab12-cd34-ef56";
    assert_eq!(what_if_name(&[], recipe), "what-if/ab12cd34");
    assert_eq!(what_if_name(&[branch("what-if/ab12cd34")], recipe), "what-if/ab12cd34-2");
    assert_eq!(what_if_name(&[branch("What-If/ab12cd34"), branch("what-if/ab12cd34-2")], recipe), "what-if/ab12cd34-3");
    assert_eq!(what_if_name(&[], "---"), "what-if/recipe");

    let lines = Lines::new(&[("a.ts", "A0\n")]);
    let made = lines.engine().create_what_if_branch(&lines.base, recipe, Some(" add a login page ")).unwrap();
    assert_eq!((made.name.as_str(), made.description.as_deref()), ("what-if/ab12cd34", Some("Recipe replay: add a login page")));
    assert_eq!(lines.engine().state().active_branch.as_ref(), Some(&made.id));
    let second = lines.engine().create_what_if_branch(&lines.base, recipe, None).unwrap();
    assert_eq!((second.name.as_str(), second.description.as_deref()), ("what-if/ab12cd34-2", Some("Recipe replay")));
    assert_eq!(lines.engine().create_what_if_branch("cp_x", recipe, None), None);
}

#[test]
fn a_restore_keeps_large_files_that_are_new() {
    let ws = Workspace::with(&[("a.ts", "1")], |settings| settings.max_file_size = 10);
    let id = ws.checkpoint("source");
    ws.write("a.ts", "2");
    ws.write("large.txt", "larger than ten");
    ws.write("small.txt", "s");
    let restored = ws.engine.restore(&id, &RestoreOptions::default()).unwrap();
    assert_eq!((restored.success, restored.removed), (true, strings(&["small.txt"])));
    assert!(ws.exists("large.txt"), "no checkpoint has it, and 2.x deleted it");
}

/// A checkpoint of before may have files that are left out by now, for example `.netrc`. A newer one lacks them, which must not
/// delete them from the workspace.
#[test]
fn a_file_that_is_left_out_by_now_is_never_deleted() {
    let ws = Workspace::new(&[("a.ts", "one\n"), (".netrc", "fake login\n")]);
    let global_ignore = knox_util::paths::global_knoxignore();
    std::fs::write(&global_ignore, "!.netrc\n").unwrap();
    let old = ws.checkpoint("with the login");
    assert_eq!(ws.tree(&old), [".netrc", "a.ts"]);
    std::fs::remove_file(&global_ignore).unwrap();
    ws.write("a.ts", "two\n");
    let new = ws.checkpoint("without it");
    assert_eq!(ws.tree(&new), ["a.ts"]);
    let (engine, main) = (&ws.engine, ws.engine.main_branch().unwrap());
    let login = || ws.read(".netrc");

    // On a line whose newest checkpoint has the file.
    let line = engine.create_branch("old", &old, "").unwrap();
    assert!(engine.switch_branch(&main.id, None).unwrap().success());
    assert!(engine.switch_branch(&line.id, None).unwrap().success());
    assert_eq!((ws.read("a.ts").as_str(), login().as_str()), ("one\n", "fake login\n"));
    let picked = engine.cherry_pick(&new).unwrap();
    assert!(picked.success && picked.removed_files.is_empty(), "{picked:?}");
    assert_eq!((ws.read("a.ts").as_str(), login().as_str()), ("two\n", "fake login\n"));
    assert!(engine.switch_branch(&main.id, None).unwrap().success());
    assert!(engine.switch_branch(&line.id, None).unwrap().success());
    assert_eq!(login(), "fake login\n");

    // A restore of a checkpoint without the file, and of the one with it, whose safety checkpoint brings the own text back.
    ws.write(".netrc", "my fake login\n");
    assert!(engine.restore(&new, &RestoreOptions::default()).unwrap().success);
    assert_eq!(login(), "my fake login\n");
    let before = ws.ids();
    let restored = engine.restore(&old, &RestoreOptions::default()).unwrap();
    assert_eq!((restored.success, login().as_str()), (true, "fake login\n"));
    let backup = ws.ids().into_iter().find(|id| !before.contains(id)).unwrap();
    assert!(engine.restore(&backup, &RestoreOptions::default()).unwrap().success);
    assert_eq!((ws.read("a.ts").as_str(), login().as_str()), ("two\n", "my fake login\n"));
}

#[test]
fn a_merge_that_is_given_up_keeps_a_file_that_is_left_out_by_now() {
    let ws = Workspace::new(&[("a.ts", "one\n")]);
    let global_ignore = knox_util::paths::global_knoxignore();
    let base = ws.checkpoint("base");
    let main = ws.engine.main_branch().unwrap();
    let line = ws.engine.create_branch("logins", &base, "").unwrap();
    assert!(ws.engine.switch_branch(&line.id, None).unwrap().success());
    std::fs::write(&global_ignore, "!.netrc\n").unwrap();
    ws.write(".netrc", "fake login\n");
    ws.write("a.ts", "theirs\n");
    let theirs = ws.checkpoint("with the login");
    std::fs::remove_file(&global_ignore).unwrap();
    assert!(ws.engine.switch_branch(&main.id, None).unwrap().success());
    ws.write(".netrc", "fake login\n");
    ws.write("a.ts", "ours\n");
    ws.checkpoint("ours");
    assert_eq!(ws.engine.cherry_pick(&theirs).unwrap().merge_in_progress, Some(true));
    assert!(ws.engine.abort_merge().unwrap().success);
    assert_eq!((ws.read("a.ts").as_str(), ws.read(".netrc").as_str()), ("ours\n", "fake login\n"));
}
