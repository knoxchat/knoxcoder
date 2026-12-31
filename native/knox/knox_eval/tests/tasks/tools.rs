// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Tools that need more than one crate: the memory (`tools/memoryCatalog.test.ts`) and the subagents
//! (`tools/subagent/runSubagent.test.ts`).

use knox_config::tool_names::{BUILD, MEMORY, READ_FILE, TASK};
use knox_core::testing::says;
use knox_eval::commands::exit;
use knox_eval::harness::{Model, Outcome, Task, files, step};
use knox_llm::testing::Reply;
use knox_types::protocol::events::StoppedReason;
use serde_json::{Value, json};

#[tokio::test]
async fn a_decision_is_stored_and_recalled() {
    let content = "The reports API validates JWT expiry on every request.";
    let script = [
        step([(MEMORY, json!({ "action": "store", "category": "decision", "title": "Auth uses JWT", "content": content }))]),
        step([(MEMORY, json!({ "action": "attribute", "id": 1, "helpful": true }))]),
        step([(MEMORY, json!({ "action": "recall", "query": "Auth uses JWT", "include_episodic": false }))]),
        step([(MEMORY, json!({ "action": "attribute", "id": 1, "helpful": true }))]),
        step([(MEMORY, json!({ "action": "attribute", "id": "[mem:semantic:1]", "helpful": false }))]),
        says("Noted."),
    ];
    let task = Task { memory: true, ..Task::scripted("How does auth work here?", files([]), script) };
    let outcome = task.run().await;
    assert_eq!(outcome.stopped, StoppedReason::Completed);
    let [stored, refused, recalled, helped, harmed] = &outcome.calls[..] else { panic!("{:?}", outcome.calls) };
    assert!(stored.output.contains("stored successfully") && stored.output.contains("ID: 1"), "{}", stored.output);
    // Nobody can credit a memory that no prompt and no recall has shown.
    assert!(refused.output.contains("was never shown"), "{}", refused.output);
    assert!(recalled.output.contains(content), "{} {}", stored.output, recalled.output);
    assert!(helped.output.contains("[mem:semantic:1]") && helped.output.contains("helpful"), "{}", helped.output);
    assert!(harmed.output.contains("unhelpful"), "{}", harmed.output);
}

/// The chat starts one child, which answers with `child` and is the only one that `task` tells something.
async fn with_child(task: Value, child: Vec<Reply>) -> Outcome {
    let answers = move |_: usize, request: &Value| {
        let messages = request["messages"].as_array().unwrap();
        let answered = messages.iter().filter(|message| message["role"] == "assistant").count();
        let is_child = messages.iter().any(|message| message["role"] == "user" && message["content"].to_string().contains("CHILD-TASK"));
        match answered {
            _ if is_child => child[answered].clone(),
            0 => step([(TASK, task.clone())]),
            _ => says("The child is done."),
        }
    };
    let workspace = files([("Cargo.toml", "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n"), ("src/lib.rs", "pub fn one() -> i32 { \"1\" }\n")]);
    let mut run = Task::new("Ask somebody.", workspace, Model::Answers(Box::new(answers)));
    run = run.with_commands(|_, _| {
        exit(101, "error[E0308]: mismatched types\n --> src/lib.rs:1:23\n\nerror: could not compile `demo` (lib) due to 1 previous error")
    });
    let outcome = run.run().await;
    assert_eq!((outcome.stopped, &*outcome.summary), (StoppedReason::Completed, "The child is done."));
    outcome
}

#[tokio::test]
async fn a_child_that_only_answers() {
    let outcome = with_child(json!({ "prompt": "CHILD-TASK What is the entry point?", "profile": "explore" }), vec![says("src/lib.rs is the entry.")]).await;
    let told = &outcome.calls[0].output;
    for part in ["src/lib.rs is the entry.", "profile: explore", "oracle: unverified"] {
        assert!(told.contains(part), "{part}: {told}");
    }
}

#[tokio::test]
async fn a_child_reads_and_then_answers() {
    let leaked = "Let me check the manifest.
<｜DSML｜tool_calls>
<｜DSML｜invoke name=\"builtin_read_file\">
<｜DSML｜parameter name=\"filepath\" string=\"true\">Cargo.toml</｜DSML｜parameter>
</｜DSML｜invoke>
</｜DSML｜tool_calls>";
    for read in [step([(READ_FILE, json!({ "filepath": "Cargo.toml" }))]), says(leaked)] {
        let task = json!({ "prompt": "CHILD-TASK Read Cargo.toml", "profile": "explore" });
        let outcome = with_child(task, vec![read, says("Cargo.toml names the crate demo.")]).await;
        let told = &outcome.calls[0].output;
        assert!(told.contains("Cargo.toml names the crate demo.") && told.contains("  - Cargo.toml") && !told.contains("DSML"), "{told}");
        let was_told =
            |request: &Value| request["messages"].as_array().unwrap().last().unwrap()["content"].as_str().is_some_and(|text| text.contains("name = \"demo\""));
        assert!(outcome.requests.iter().any(was_told), "the child did not get the file");
    }
}

#[tokio::test]
async fn the_chat_is_told_that_the_build_of_a_child_failed() {
    let task = json!({ "prompt": "CHILD-TASK Build it", "profile": "general" });
    // It cannot end while the build is red, and gives up.
    let build = || step([(BUILD, json!({ "action": "clippy" }))]);
    let outcome = with_child(task, vec![build(), says("Still red."), says("Still red."), says("Still red."), says("Still red.")]).await;
    let told = &outcome.calls[0].output;
    assert!(told.contains("oracle: fail") && told.contains("Still red."), "{told}");
}
