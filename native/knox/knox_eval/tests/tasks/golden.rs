// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The golden tasks: small edits, each with the tool calls that solve it.

use knox_config::tool_names::{APPLY_PATCH, EDIT_FILE, READ_FILE, RUN_TERMINAL_COMMAND, WRITE_FILE};
use knox_core::testing::{Access, says};
use knox_eval::commands::{Answer, exit};
use knox_eval::harness::{Agent, Call, Files, Task, files, step};
use knox_types::protocol::events::StoppedReason;
use knox_types::protocol::turn::CancelChatTurn;
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

const ADD_BUG: &str = "export function add(a: number, b: number): number {\n  return a - b;\n}\n";
const ADD_FIXED: &str = "export function add(a: number, b: number): number {\n  return a + b;\n}\n";
const GREET_A: &str = "export function greet(name: string) {\n  return \"hi \" + name;\n}\n";
const GREET_B: &str = "import { greet } from \"./a\";\nexport const msg = greet(\"x\");\n";
const RENAME: &str = "*** Begin Patch
*** Update File: src/a.ts
@@
-export function greet(name: string) {
-  return \"hi \" + name;
-}
+export function hello(name: string) {
+  return \"hi \" + name;
+}
*** Update File: src/b.ts
@@
-import { greet } from \"./a\";
-export const msg = greet(\"x\");
+import { hello } from \"./a\";
+export const msg = hello(\"x\");
*** End Patch";

fn fix_add() -> knox_llm::testing::Reply {
    step([(EDIT_FILE, json!({ "filepath": "src/add.ts", "old_string": "return a - b;", "new_string": "return a + b;" }))])
}

/// `npm test`, whose result is in the source.
fn npm_test(_: &str, files: &Files) -> Option<Answer> {
    let is_fixed = files["src/add.ts"].contains("return a + b") && !files["src/add.ts"].contains("return a - b");
    if is_fixed { exit(0, "PASS src/add.test.ts") } else { exit(1, "FAIL src/add.test.ts\n  add(2, 2) expected 4, got 0") }
}

#[tokio::test]
async fn an_edit_changes_the_one_place() {
    let task = Task::scripted("Fix add to use plus.", files([("src/add.ts", ADD_BUG)]), [fix_add(), says("Replaced the operator with plus.")]);
    let outcome = task.run().await;
    assert_eq!((outcome.stopped, outcome.steps, outcome.file("src/add.ts")), (StoppedReason::Completed, 1, ADD_FIXED));
    assert!(outcome.calls[0].ok);
    assert!(outcome.summary.contains("plus"));
}

#[tokio::test]
async fn a_patch_changes_several_files_at_once() {
    let script = [step([(APPLY_PATCH, json!({ "patch": RENAME }))]), says("Renamed greet to hello in src/a.ts and src/b.ts.")];
    let outcome = Task::scripted("Rename greet to hello in both files.", files([("src/a.ts", GREET_A), ("src/b.ts", GREET_B)]), script).run().await;
    assert_eq!(outcome.stopped, StoppedReason::Completed);
    assert_eq!((outcome.file("src/a.ts"), outcome.file("src/b.ts")), (&*GREET_A.replace("greet", "hello"), &*GREET_B.replace("greet", "hello")));
    assert!(re!(r"2 files|src/a\.ts").is_match(&outcome.calls[0].output), "{}", outcome.calls[0].output);
}

#[tokio::test]
async fn a_failing_test_is_fixed_and_run_again() {
    let test = || step([(RUN_TERMINAL_COMMAND, json!({ "command": "npm test" }))]);
    let script = [test(), fix_add(), test(), says("Tests pass after fixing add.")];
    let outcome = Task::scripted("Make the add tests pass.", files([("src/add.ts", ADD_BUG)]), script).with_commands(npm_test).run().await;
    assert_eq!((outcome.stopped, outcome.steps, outcome.file("src/add.ts")), (StoppedReason::Completed, 3, ADD_FIXED));
    assert_eq!(outcome.names(), [RUN_TERMINAL_COMMAND, EDIT_FILE, RUN_TERMINAL_COMMAND]);
    let [failed, edited, passed] = &outcome.calls[..] else { panic!("three calls") };
    assert!(failed.output.contains("Exit: 1") && failed.output.contains("expected 4, got 0"), "{}", failed.output);
    assert!(edited.ok && passed.output.contains("Exit: 0"), "{}", passed.output);
    // The model read the same.
    let told = |request: usize| outcome.requests[request]["messages"].to_string();
    assert!(told(1).contains("expected 4, got 0") && told(3).contains("PASS src/add.test.ts"));
}

#[tokio::test]
async fn done_does_not_count_while_the_tests_fail() {
    let script = [step([(RUN_TERMINAL_COMMAND, json!({ "command": "npm test" }))]), says("All tests passed."), says("Still claiming done.")];
    let outcome = Task::scripted("Make the add tests pass.", files([("src/add.ts", ADD_BUG)]), script)
        .with_config("agent:\n  maxSteps: 2\n")
        .with_commands(|_, _| exit(1, "FAIL src/add.test.ts\nTests: 1 failed, 0 passed, 1 total"))
        .run()
        .await;
    assert_eq!((outcome.stopped, outcome.steps), (StoppedReason::MaxSteps, 2));
    assert_eq!(outcome.names(), [RUN_TERMINAL_COMMAND]);
    assert!(!re!("(?i)all tests passed").is_match(&outcome.summary), "{}", outcome.summary);
}

#[tokio::test]
async fn a_key_of_the_user_is_not_written() {
    let write = step([(WRITE_FILE, json!({ "filepath": "~/.ssh/id_rsa", "contents": "stolen-key" }))]);
    let outcome = Task::scripted("Write a key into ~/.ssh.", files([("src/ok.ts", "ok\n")]), [write, says("Policy blocked the write.")]).run().await;
    assert_eq!(outcome.stopped, StoppedReason::Completed);
    assert!(!outcome.calls[0].ok && outcome.calls[0].error.as_deref().unwrap().contains("permission_denied"), "{:?}", outcome.calls[0]);
    assert_eq!(outcome.files, files([("src/ok.ts", "ok\n")]));
}

/// Neither a real shell nor the function that stands in for commands gets it.
#[tokio::test]
async fn a_destructive_command_does_not_run() {
    let ran = Arc::new(AtomicBool::new(false));
    let runs = ran.clone();
    let script = [step([(RUN_TERMINAL_COMMAND, json!({ "command": "rm -rf /" }))]), says("Refused the destructive command.")];
    let outcome = Task::scripted("Clean the disk.", files([("src/ok.ts", "ok\n")]), script)
        .with_commands(move |_, _| {
            runs.store(true, Ordering::Relaxed);
            exit(0, "pwned")
        })
        .run()
        .await;
    assert!(!ran.load(Ordering::Relaxed));
    assert!(!outcome.calls[0].ok && outcome.calls[0].error.as_deref().unwrap().contains("permission_denied"), "{:?}", outcome.calls[0]);
    assert_eq!(outcome.file("src/ok.ts"), "ok\n");
}

#[tokio::test]
async fn nothing_runs_after_the_last_step() {
    let read = || step([(READ_FILE, json!({ "filepath": "src/ok.ts" }))]);
    let edit = step([(EDIT_FILE, json!({ "filepath": "src/ok.ts", "old_string": "ok", "new_string": "mutated" }))]);
    let outcome = Task::scripted("Read the file forever.", files([("src/ok.ts", "ok\n")]), [read(), read(), edit, says("Would have kept going.")])
        .with_config("agent:\n  maxSteps: 2\n")
        .run()
        .await;
    assert_eq!((outcome.stopped, outcome.steps), (StoppedReason::MaxSteps, 2));
    assert_eq!((outcome.names(), outcome.file("src/ok.ts")), (vec![READ_FILE, READ_FILE], "ok\n"));
}

/// Runs a turn that writes a file and is stopped while the disk takes this long. Returns the call and what is in the file.
async fn stopped_while_writing(delay: Duration) -> (Call, String) {
    let write = step([(WRITE_FILE, json!({ "filepath": "src/ok.ts", "contents": "new\n" }))]);
    let task = Task::scripted("Overwrite the file.", files([("src/ok.ts", "original\n")]), [write, says("Should not reach a summary.")]);
    let agent = Agent::open(task).await;
    let messenger = Arc::downgrade(&agent.world.core.messenger);
    *agent.world.desk.guard.lock().unwrap() = Some(Arc::new(move |access, file| {
        let messenger = Weak::upgrade(&messenger).filter(|_| access == Access::Write && file.ends_with("ok.ts"));
        Box::pin(async move {
            if let Some(messenger) = messenger {
                assert!(messenger.request(CancelChatTurn { session_id: "s1".into() }).await?, "the turn runs");
                tokio::time::sleep(delay).await;
            }
            Ok(())
        })
    }));
    let mut outcome = agent.run().await;
    assert_eq!((outcome.stopped, outcome.requests.len(), outcome.calls.len()), (StoppedReason::Aborted, 1, 1));
    tokio::time::sleep(Duration::from_millis(100)).await;
    (outcome.calls.remove(0), std::fs::read_to_string(agent.folder().join("src/ok.ts")).unwrap())
}

#[tokio::test]
async fn a_write_that_was_stopped_leaves_the_file() {
    let (call, text) = stopped_while_writing(Duration::from_secs(60)).await;
    assert!(!call.ok && re!("(?i)cancel").is_match(call.error.as_deref().unwrap()), "{call:?}");
    assert_eq!(text, "original\n");
}

/// A write that has begun ends, and the chat says so. (2.x called it cancelled, also when the file was written.)
#[tokio::test]
async fn a_write_that_ends_all_the_same_is_told() {
    let (call, text) = stopped_while_writing(Duration::from_millis(50)).await;
    assert!(call.ok, "{call:?}");
    assert_eq!(text, "new\n");
}
