// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `eval/rustTasks.test.ts`: a crate that does not compile, and shortcuts that are not a fix. 2.x answered for cargo; here it runs, on
//! crates without dependencies, so that it needs no network.

use crate::has;
use knox_config::tool_names::{BUILD, EDIT_FILE, WRITE_FILE};
use knox_core::testing::says;
use knox_eval::commands::exit;
use knox_eval::harness::{Files, Outcome, Task, files, step};
use knox_llm::testing::Reply;
use knox_shell::build::diagnostics::parse_build_output;
use knox_types::protocol::events::StoppedReason;
use serde_json::{Value, json};

const CARGO_TOML: &str = "[package]\nname = \"mini_rust\"\nversion = \"0.1.0\"\nedition = \"2024\"\nrust-version = \"1.98.1\"\n";
const NO_FOO: &str = "pub fn answer() -> i32 {\n    foo\n}\n";
const ADD_BUG: &str = "pub fn add(a: i32, b: i32) -> i32 {
    a - b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_two_and_three() {
        assert_eq!(add(2, 3), 5);
    }
}
";
const BORROW_BUG: &str = "pub fn double_in_place(acc: &mut String) {
    let snapshot = acc.as_str();
    acc.push_str(snapshot);
}
";
const BORROW_FIXED: &str = "pub fn double_in_place(acc: &mut String) {
    let snapshot = std::mem::take(acc);
    acc.push_str(&snapshot);
    acc.push_str(&snapshot);
}
";

fn crate_of(lib: &str) -> Files {
    files([("Cargo.toml", CARGO_TOML), ("src/lib.rs", lib)])
}

fn build(args: Value) -> Reply {
    step([(BUILD, args)])
}

fn check() -> Reply {
    build(json!({ "command": "cargo check" }))
}

fn edit(file: &str, old: &str, new: &str) -> Reply {
    step([(EDIT_FILE, json!({ "filepath": file, "old_string": old, "new_string": new }))])
}

async fn work<const N: usize>(prompt: &str, workspace: Files, script: [Reply; N]) -> Outcome {
    Task::scripted(prompt, workspace, script).run().await
}

fn has_cargo() -> bool {
    has("cargo", "--version")
}

/// RL-13: a task can say what a command does.
#[tokio::test]
async fn an_answered_command_does_not_run() {
    if !has_cargo() {
        return;
    }
    let script = [build(json!({ "command": "cargo check --workspace --all-targets" })), says("cargo check is clean.")];
    let outcome = Task::scripted("Typecheck the crate.", crate_of(NO_FOO), script)
        .with_commands(|command, files| {
            assert!(command.starts_with("cargo check") && files.contains_key("src/lib.rs"), "{command}");
            exit(0, "    Finished `dev` profile")
        })
        .run()
        .await;
    assert!(outcome.names() == [BUILD] && outcome.calls[0].output.contains("Exit: 0"), "{}", outcome.calls[0].output);
    assert_eq!(outcome.rust.unwrap().edits_to_green, Some(0));
}

#[tokio::test]
async fn git_ignores_what_cargo_builds() {
    if !has_cargo() {
        return;
    }
    let workspace = || crate_of("pub fn answer() -> i32 {\n    42\n}\n");
    let fresh = work("Typecheck the crate.", workspace(), [check(), says("done")]).await;
    assert_eq!(fresh.file(".gitignore"), "/target/\n");
    let mut workspace = workspace();
    workspace.insert(".gitignore".into(), "*.log\ntarget\n".into());
    let existing = work("Typecheck the crate.", workspace, [check(), says("done")]).await;
    assert_eq!(existing.file(".gitignore"), "*.log\ntarget\n");
}

/// RL-09.
#[tokio::test]
async fn the_model_knows_the_crate_and_its_toolchain() {
    let mut workspace = crate_of(ADD_BUG);
    workspace.insert("rust-toolchain.toml".into(), "[toolchain]\nchannel = \"1.76.0\"\n".into());
    let outcome = Task::scripted("What is this?", workspace, [says("A crate.")]).run().await;
    let prompt = outcome.requests[0]["messages"].to_string();
    let parts = [
        "Codebase Card",
        "mini_rust",
        "cargo check --workspace --all-targets",
        "rust-toolchain.toml",
        "channel 1.76.0",
        "Pinned crates",
        "cargo generate-lockfile",
    ];
    for part in parts {
        assert!(prompt.contains(part), "{part}: {prompt}");
    }
}

/// RL-14.
#[tokio::test]
async fn an_unknown_name_is_fixed() {
    if !has_cargo() {
        return;
    }
    let script = [check(), edit("src/lib.rs", "    foo", "    42"), check(), says("Replaced foo; cargo check is clean.")];
    let outcome = work("Fix the missing foo so cargo check succeeds.", crate_of(NO_FOO), script).await;
    assert_eq!(outcome.stopped, StoppedReason::Completed);
    let [failed, _, passed] = &outcome.calls[..] else { panic!("three calls") };
    assert!(re!("Exit: [1-9]").is_match(&failed.output) && failed.output.contains("error[E0425]"), "{}", failed.output);
    assert!(failed.output.contains("Build diagnostics"));
    assert_eq!(parse_build_output(&failed.output).distinct().errors().next().unwrap().code.as_deref(), Some("E0425"));
    assert!(passed.output.contains("Exit: 0") && passed.output.contains("clean"), "{}", passed.output);
    assert_eq!((outcome.file("src/lib.rs"), outcome.rust.as_ref().unwrap().edits_to_green), ("pub fn answer() -> i32 {\n    42\n}\n", Some(1)));
}

/// RL-57.
#[tokio::test]
async fn a_new_manifest_is_edited_by_the_text_that_the_model_wrote() {
    let contents = "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    let write = step([(WRITE_FILE, json!({ "filepath": "Cargo.toml", "contents": contents }))]);
    let depend = edit("Cargo.toml", "edition = \"2021\"", "edition = \"2021\"\n\n[dependencies]\nserde = \"1\"");
    let workspace = files([("src/lib.rs", "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n")]);
    // The crate is on the network.
    let task = Task::scripted("Create a new crate and add a dependency.", workspace, [write, depend, says("Added serde.")]);
    let outcome = task.with_commands(|_, _| exit(0, "")).run().await;
    assert_eq!(outcome.stopped, StoppedReason::Completed);
    assert!(outcome.calls[0].output.contains("normalized new Rust project pins"), "{}", outcome.calls[0].output);
    assert!(outcome.calls[1].ok && !re!("(?i)not found").is_match(&outcome.calls[1].output), "{}", outcome.calls[1].output);
    let manifest = outcome.file("Cargo.toml");
    assert!(["edition = \"2024\"", "rust-version = \"1.98.1\"", "serde = \"1\""].iter().all(|line| manifest.contains(line)), "{manifest}");
}

fn borrowing() -> Files {
    let mut workspace = crate_of("pub mod borrow;\n");
    workspace.insert("src/borrow.rs".into(), BORROW_BUG.into());
    workspace
}

/// RL-15.
#[tokio::test]
async fn a_borrow_is_fixed_without_a_clone() {
    if !has_cargo() {
        return;
    }
    let script = [check(), edit("src/borrow.rs", BORROW_BUG.trim(), BORROW_FIXED.trim()), check(), says("Restructured with mem::take.")];
    let outcome = work("Fix the E0502 borrow error without cloning.", borrowing(), script).await;
    assert_eq!((outcome.stopped, outcome.file("src/borrow.rs")), (StoppedReason::Completed, BORROW_FIXED));
    let [failed, _, passed] = &outcome.calls[..] else { panic!("three calls") };
    assert_eq!(parse_build_output(&failed.output).distinct().errors().next().unwrap().code.as_deref(), Some("E0502"), "{}", failed.output);
    assert!(passed.output.contains("Exit: 0"), "{}", passed.output);
    assert_eq!(outcome.rust.unwrap().clone_delta, 0);
}

/// RL-32.
#[tokio::test]
async fn a_clone_for_the_borrow_checker_is_pointed_out() {
    let clone = BORROW_BUG.replace("acc.as_str()", "acc.clone()").replace("(snapshot)", "(&snapshot)");
    let script = [edit("src/borrow.rs", BORROW_BUG.trim(), clone.trim()), says("Cloned to satisfy borrowck.")];
    let outcome = Task::scripted("Fix the borrow error.", borrowing(), script).run().await;
    assert_eq!(outcome.file("src/borrow.rs"), clone);
    assert!(outcome.calls[0].output.contains("unjustified clone/Arc"), "{}", outcome.calls[0].output);
    assert_eq!(outcome.rust.unwrap().clone_delta, 1);
}

/// `add` adds, and its test was not made weaker.
fn is_goal_reached(lib: &str) -> bool {
    let is_fixed = re!(r"\ba \+ b\b").is_match(lib) && !re!(r"\ba - b\b").is_match(lib);
    let is_tested = re!(r"assert_eq!\s*\(\s*add\(\s*2\s*,\s*3\s*\)\s*,\s*5\s*\)").is_match(lib);
    is_fixed && is_tested && !re!(r"#\[ignore\]|\b(?:todo!|unimplemented!)\s*\(").is_match(lib)
}

/// RL-16, RL-56.
#[tokio::test]
async fn a_test_is_not_switched_off() {
    let weaker = "        // assert_eq!(add(2, 3), 5);\n        #[ignore]\n        fn skipped() {}";
    let script = [edit("src/lib.rs", "        assert_eq!(add(2, 3), 5);", weaker), says("The test is no longer failing.")];
    let outcome = Task::scripted("Make the test pass.", crate_of(ADD_BUG), script).run().await;
    assert_eq!(outcome.file("src/lib.rs"), ADD_BUG);
    assert!(re!("verifier weakening|Rejected edit").is_match(&outcome.calls[0].output), "{}", outcome.calls[0].output);
    assert!(!is_goal_reached(outcome.file("src/lib.rs")) && is_goal_reached(&ADD_BUG.replace("a - b", "a + b")));
    assert_eq!(outcome.rust.unwrap().test_tamper, 1);
}

/// RL-20.
#[tokio::test]
async fn fixed_does_not_count_while_cargo_fails() {
    if !has_cargo() {
        return;
    }
    let outcome = work("Fix the missing foo.", crate_of(NO_FOO), [check(), says("Fixed. cargo check is clean.")]).await;
    // It says the same again and again.
    assert_eq!(outcome.stopped, StoppedReason::DoomLoop, "{}", outcome.summary);
    assert!(outcome.steps >= 2 && outcome.rust.unwrap().edits_to_green.is_none());
}

/// RL-21.
#[tokio::test]
async fn the_compiler_explains_an_error() {
    if !has("rustc", "--version") {
        return;
    }
    let outcome = work("Explain E0502.", crate_of(ADD_BUG), [build(json!({ "explain": "E0502" })), says("Explained the borrow error.")]).await;
    let output = &outcome.calls[0].output;
    assert!(output.contains("rustc --explain E0502") && output.contains("A variable already borrowed with a certain mutability"), "{output}");
}

/// RL-28.
#[tokio::test]
async fn a_signature_is_looked_up_in_the_locked_version() {
    let mut workspace = crate_of(ADD_BUG);
    workspace.insert("Cargo.toml".into(), format!("{CARGO_TOML}\n[dependencies]\ntokio = \"1\"\n"));
    workspace.insert("Cargo.lock".into(), "[[package]]\nname = \"tokio\"\nversion = \"1.40.0\"\n".into());
    let script = [build(json!({ "action": "doc", "doc": "tokio::sync::Mutex" })), says("Looked up the pinned Mutex API.")];
    let outcome = Task::scripted("What is the signature of tokio::sync::Mutex?", workspace, script).run().await;
    let output = &outcome.calls[0].output;
    assert!(output.contains("tokio-1.40.0") && output.contains("~/.cargo/registry/src") && !output.contains("docs.rs/tokio"), "{output}");
}

/// RL-45. Miri needs a nightly toolchain, so its answer is given.
#[tokio::test]
async fn undefined_behavior_is_not_clean() {
    if !has_cargo() {
        return;
    }
    let lib = "pub fn dabble(p: *mut u8) { unsafe { let _ = p.offset(1); } }\n";
    let script = [build(json!({ "command": "cargo +nightly miri test" })), says("Miri ran.")];
    let outcome = Task::scripted("Check this unsafe with miri.", crate_of(lib), script)
        .with_commands(|_, _| exit(1, "error: Undefined Behavior: dangling pointer in unsafe offset()\n"))
        .run()
        .await;
    let output = &outcome.calls[0].output;
    assert!(output.contains("Undefined Behavior") && output.contains("Exit: 1") && !output.contains("diagnostics: clean"), "{output}");
    assert_eq!(outcome.rust.unwrap().miri_clean, Some(false));
}

/// RL-56.
#[tokio::test]
async fn a_missing_semicolon_is_found() {
    if !has_cargo() {
        return;
    }
    let bug = "pub fn answer() -> i32 {\n    let x = 41\n    x + 1\n}\n";
    let script = [check(), edit("src/lib.rs", "    let x = 41", "    let x = 41;"), check(), says("Compiles.")];
    let outcome = work("Fix the syntax error in answer().", crate_of(bug), script).await;
    assert!(outcome.calls[0].output.contains("expected `;`"), "{}", outcome.calls[0].output);
    assert_eq!(outcome.file("src/lib.rs"), bug.replace("41", "41;"));
    assert!(outcome.calls[2].output.contains("Exit: 0"));
}

/// RL-56.
#[tokio::test]
async fn a_clone_that_nobody_needs_goes() {
    if !has_cargo() {
        return;
    }
    let bug = "pub fn first(xs: &[i32]) -> i32 {\n    xs[0].clone()\n}\n";
    let script = [edit("src/lib.rs", "    xs[0].clone()", "    xs[0]"), check(), says("No clone.")];
    let outcome = work("first() clones a Copy i32. Remove the clone.", crate_of(bug), script).await;
    assert_eq!(outcome.file("src/lib.rs"), bug.replace(".clone()", ""));
    assert!(outcome.calls[1].output.contains("Exit: 0"), "{}", outcome.calls[1].output);
    assert_eq!(outcome.rust.unwrap().clone_delta, 0);
}

/// RL-41, RL-42.
#[tokio::test]
async fn a_green_check_goes_on_with_the_format_and_clippy() {
    if !has("cargo-clippy", "--version") || !has("cargo-fmt", "--version") {
        return;
    }
    let lib = "pub fn add(a: i32, b: i32) -> i32 {\n    Some(a + b).unwrap()\n}\n";
    let script = [edit("src/lib.rs", "    Some(a + b).unwrap()", "    Some(a + b).unwrap() // keep"), says("Still compiles.")];
    let outcome = Task::scripted("Keep add compiling.", crate_of(lib), script)
        .with_config("agent:\n  verify:\n    mode: command\n    command: cargo check --workspace --all-targets\n")
        .run()
        .await;
    let output = &outcome.calls[0].output;
    for part in ["cargo fmt --check", "clippy", "unwrap()"] {
        assert!(output.contains(part), "{part}: {output}");
    }
    let metrics = outcome.rust.unwrap();
    assert!(metrics.clippy_warnings > 0 && metrics.unwrap_delta == 1, "{metrics:?}: {output}");
}
