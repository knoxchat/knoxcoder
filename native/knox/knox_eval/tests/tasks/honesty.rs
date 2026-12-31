// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The agent is what it says it is, and so are these tests (`eval/honestyGate.test.ts`).

use knox_config::tool_names;
use knox_core::testing::says;
use knox_eval::harness::{Files, Model, Task};
use knox_eval::live::tasks;
use knox_eval::report::Variant;
use knox_tools::registry;
use std::collections::BTreeSet;
use std::path::Path;

/// Tools that 2.x once described to the model without having them.
const NEVER_THERE: [&str; 13] = [
    "builtin_analyze_code",
    "builtin_multi_file_search",
    "builtin_refactor",
    "builtin_generate_docs",
    "builtin_git_operations",
    "builtin_analyze_performance",
    "builtin_analyze_dependencies",
    "builtin_explain_code",
    "builtin_scaffold_project",
    "builtin_memory_graph",
    "builtin_memory_sessions",
    "builtin_memory_manage",
    "builtin_memory_learn",
];

#[tokio::test]
async fn every_tool_that_a_model_gets_is_there() {
    let outcome = tasks()[0].task(Model::Script(vec![says("Done.")]), Variant::Full).run().await;
    let offered: BTreeSet<_> = outcome.requests[0]["tools"].as_array().unwrap().iter().map(|tool| tool["function"]["name"].as_str().unwrap()).collect();
    assert!(offered.len() > 30 && offered.contains(tool_names::PLAN), "{offered:?}");
    for name in &offered {
        assert!(registry::find(name).is_some(), "nothing runs {name}");
    }
    for name in NEVER_THERE {
        assert!(!offered.contains(name) && registry::find(name).is_none() && !tool_names::ALL.contains(&name), "{name}");
    }
}

/// A model may call a tool by its name without having looked for it, so a prompt must not name one that is not there.
#[tokio::test]
async fn every_tool_that_a_prompt_names_is_there() {
    for variant in Variant::ALL {
        let task = Task {
            files: Files::from([("Cargo.toml".into(), "[package]\nname = \"a\"\n".into())]),
            ..tasks()[0].task(Model::Script(vec![says("Done.")]), variant)
        };
        let outcome = task.run().await;
        let request = outcome.requests[0].to_string();
        for name in re!(r"\bbuiltin_[a-z_]*[a-z]\b").find_iter(&request).map(|found| found.as_str()) {
            // The loop itself searches for tools.
            assert!(registry::find(name).is_some() || name == tool_names::TOOL_SEARCH, "{name} of the {} prompt is not there", variant.name());
        }
    }
}

/// No test here talks to a real model, and none needs an opinion of one to pass.
#[test]
fn no_task_of_a_test_uses_the_network() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut folders = vec![folder];
    let mut count = 0;
    while let Some(next) = folders.pop() {
        for entry in std::fs::read_dir(next).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let forbidden = re!(r"api\.(?:knoxstudio\.ai|openai\.com|anthropic\.com)|from_env\(|score_file\(|\.score\(");
            // This test names them.
            assert!(path.ends_with("honesty.rs") || !forbidden.is_match(&text), "{}", path.display());
            count += 1;
        }
    }
    assert!(count >= 8);
}
