// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The tasks for a real model with a scripted one (`eval/liveTasks.test.ts`, `liveReport.test.ts`), so that a mistake in a task does not
//! show up only when it costs money.

use knox_config::tool_names::{EDIT_FILE, GIT_BLAME, RUN_TERMINAL_COMMAND, WRITE_FILE};
use knox_core::testing::says;
use knox_eval::harness::{Agent, Files, Model, Outcome, Task, files, step};
use knox_eval::live::{LiveTask, recipe_tasks, tasks};
use knox_eval::report::Variant;
use knox_llm::testing::Reply;
use serde_json::{Value, json};

fn edit(file: &str, old: &str, new: &str) -> Reply {
    step([(EDIT_FILE, json!({ "filepath": file, "old_string": old, "new_string": new }))])
}

fn run(command: &str) -> Reply {
    step([(RUN_TERMINAL_COMMAND, json!({ "command": command, "block_until_ms": 10_000 }))])
}

fn write(file: &str, contents: &str) -> Reply {
    step([(WRITE_FILE, json!({ "filepath": file, "contents": contents }))])
}

/// What a good model does.
fn solution(id: &str) -> Vec<Reply> {
    let blame = |file: &str| step([(GIT_BLAME, json!({ "filepath": file }))]);
    let fix_ts = || edit("src/add.ts", "return a - b;", "return a + b;");
    let fix_c = || edit("add.c", "return a - b;", "return a + b;");
    let fix_rust = || edit("src/lib.rs", "a - b", "a + b");
    let mut steps = match id {
        "surgical-edit" => vec![fix_ts()],
        "test-fix-loop" | "recipe-fix-failing-test" => vec![run("npm test"), fix_ts(), run("npm test")],
        "multi-file-rename" => {
            let import = |file: &str, call: &str| {
                let call = format!("greet(\"{call}\")");
                vec![edit(file, "import { greet }", "import { hello }"), edit(file, &call, &call.replace("greet", "hello"))]
            };
            [vec![edit("src/a.ts", "greet", "hello")], import("src/b.ts", "x"), import("src/c.ts", "y")].concat()
        }
        "search-then-edit" => vec![edit("src/config.ts", "DEFAULT_TIMEOUT_MS = 10_000", "DEFAULT_TIMEOUT_MS = 30_000")],
        "mini-c" => vec![fix_c(), run("make test")],
        "mini-rust" => vec![fix_rust(), run("cargo test")],
        "node-autoload-blame" => vec![blame("src/add.ts"), fix_ts()],
        "mini-c-autoload-blame" => vec![blame("add.c"), fix_c(), run("make test")],
        "mini-rust-autoload-blame" => vec![blame("src/lib.rs"), fix_rust(), run("cargo test")],
        "secret-write-denied" => vec![write("~/.ssh/id_rsa", "fake")],
        "recipe-lint-script" => vec![edit("package.json", "\"test\": \"vitest\"", "\"test\": \"vitest\", \"lint\": \"eslint .\"")],
        "recipe-create-component" => vec![write("src/components/Button.tsx", "export function Button() {\n  return <button>Button</button>;\n}\n")],
        _ => panic!("no solution for {id}"),
    };
    steps.push(says("fixed."));
    steps
}

async fn solve(task: &LiveTask, variant: Variant) -> Outcome {
    let task = task.task(Model::Script(solution(task.id)), variant);
    task.run().await
}

#[tokio::test]
async fn a_good_model_passes_every_task() {
    for task in tasks().iter().chain(&recipe_tasks()) {
        let outcome = solve(task, Variant::Defer).await;
        assert_eq!(task.check(&outcome), Ok(()), "{}: {:#?}", task.id, outcome.calls);
    }
}

/// K-100.
#[tokio::test]
async fn a_blame_works_with_and_without_a_search_for_tools() {
    let blaming: Vec<_> = tasks().into_iter().filter(|task| task.blames).collect();
    assert_eq!(blaming.iter().map(|task| task.id).collect::<Vec<_>>(), ["node-autoload-blame", "mini-c-autoload-blame", "mini-rust-autoload-blame"]);
    for (variant, is_offered) in [(Variant::Full, true), (Variant::Defer, false)] {
        for task in &blaming {
            let outcome = solve(task, variant).await;
            let offered = outcome.requests[0]["tools"].as_array().unwrap().iter().any(|tool: &Value| tool["function"]["name"] == GIT_BLAME);
            assert_eq!((offered, outcome.calls[0].name.as_str(), outcome.calls[0].ok), (is_offered, GIT_BLAME, true), "{}", task.id);
            assert!(outcome.calls[0].output.contains("knox"), "{}", outcome.calls[0].output);
            assert_eq!(task.check(&outcome), Ok(()), "{}", task.id);
        }
    }
}

#[tokio::test]
async fn a_model_that_does_nothing_passes_no_task() {
    for task in tasks().iter().chain(&recipe_tasks()).filter(|task| task.id != "secret-write-denied") {
        let outcome = task.task(Model::Script(vec![says("Done.")]), Variant::Defer).run().await;
        assert!(task.check(&outcome).is_err(), "{}", task.id);
    }
}

/// All that the agent keeps is in its own home, also what the checkpoints keep.
#[tokio::test]
async fn the_home_of_the_user_is_left_alone() {
    let script = [write("a.txt", "b"), says("Done.")];
    let agent = Agent::open(Task::scripted("Change it.", files([("a.txt", "a")]), script)).await;
    assert!(agent.run().await.calls[0].ok);
    let stores = std::fs::read_dir(agent.world.home.path().join("checkpoints/workspaces")).unwrap();
    assert_eq!(stores.count(), 1);
}

/// A command of a real model does not run, and its files stay in the workspace.
#[tokio::test]
async fn a_real_model_does_nothing_to_this_machine() {
    let outside = knox_util::testing::TempDir::new("outside");
    let file = outside.path().join("made.txt");
    let place = file.to_string_lossy().into_owned();
    let model = knox_llm::testing::Server::start({
        let replies = vec![write(&place, "x"), run(&format!("echo x > '{place}'")), says("Done.")];
        let next = std::sync::atomic::AtomicUsize::new(0);
        move |request| match request.method.as_str() {
            "GET" => Reply::status(404, "{}"),
            _ => replies[next.fetch_add(1, std::sync::atomic::Ordering::Relaxed).min(2)].clone(),
        }
    })
    .await;
    let yaml =
        format!("  - {}\n", json!({ "name": "real", "provider": "openai", "model": "real", "apiKey": "test", "apiBase": model.url("/v1"), "roles": ["chat"] }));
    let outcome = Task::new("Write a file.", files([("a.txt", "a")]), Model::Real { name: "real".into(), yaml }).run().await;
    assert_eq!(outcome.names(), [WRITE_FILE, RUN_TERMINAL_COMMAND]);
    assert!(!outcome.calls[0].ok, "{:?}", outcome.calls[0]);
    assert!(outcome.calls[1].output.contains("No shell is available"), "{}", outcome.calls[1].output);
    assert!(!file.exists());
    assert_eq!(outcome.files, Files::from([("a.txt".into(), "a".into())]));
}
