// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The transcript of the chat.

use std::sync::Arc;

use knox_gui::testing::{item, reply, user};
use knox_types::protocol::events::ApplyState;
use knox_types::protocol::turn::{RecipeDecision, RecipeFilePrompt, RecipeRef, RecipeSlotPrompt};
use knox_types::{ChatRole, ModelDescription, PermissionMode, Tool, ToolFunction, ToolStatus};
use knox_util::clock::now_ms;
use knox_view::State;
use knox_view::state::recipes::{RecipeSource, TurnRecipe};
use knox_view::state::{AttachedContext, HistoryItem, ToolCall, ToolOutputItem};
use knox_view::stream_error::StreamError;
use serde_json::{Value, json};

use super::Scene;

pub const SCENES: &[Scene] = &[
    Scene { name: "chat", route: None, set: |state| show(state, answer()), draw: None },
    Scene { name: "chat-code", route: None, set: code, draw: None },
    Scene { name: "chat-tools", route: None, set: |state| show(state, tools()), draw: None },
    Scene { name: "chat-results", route: None, set: |state| show(state, results()), draw: None },
    Scene { name: "chat-agents", route: None, set: agents, draw: None },
    Scene { name: "chat-ask", route: None, set: ask, draw: None },
    Scene { name: "chat-live", route: None, set: live, draw: None },
    Scene { name: "chat-empty", route: None, set: empty, draw: None },
    Scene { name: "chat-error", route: None, set: failed, draw: None },
    Scene { name: "chat-find", route: None, set: find, draw: None },
    Scene { name: "chat-recipe", route: None, set: recipe, draw: None },
];

fn show(state: &mut State, history: Vec<HistoryItem>) {
    state.chat.history = history.into();
    state.models.models = vec![ModelDescription { title: "Knox Large".into(), ..ModelDescription::default() }];
    let tool = |name: &str, title: &str, would: &str, is: &str, has: &str| {
        Arc::new(Tool {
            function: ToolFunction { name: name.into(), ..ToolFunction::default() },
            display_title: title.into(),
            would_like_to: Some(would.into()),
            is_currently: Some(is.into()),
            has_already: Some(has.into()),
            ..Tool::default()
        })
    };
    let tools = [
        tool("builtin_read_file", "Read File", "read {{{ filepath }}}", "Reading {{{ filepath }}}", "has read {{{ filepath }}}"),
        tool(
            "builtin_edit_file",
            "Edit File",
            "edit <code class=\"filepath-badge\">{{{ filepath }}}</code>",
            "Editing <code class=\"filepath-badge\">{{{ filepath }}}</code>",
            "edited <code class=\"filepath-badge\">{{{ filepath }}}</code>",
        ),
        tool("builtin_run_terminal_command", "Terminal", "run {{{ command }}}", "Running {{{ command }}}", "has run {{{ command }}}"),
    ];
    state.tools.tools = tools.iter().map(|tool| (**tool).clone()).collect();
}

fn call(id: &str, name: &str, args: Value, status: ToolStatus, output: &str) -> ToolCall {
    let mut call = ToolCall::new(id, name, args.to_string(), status);
    call.parsed_args = args.as_object().cloned().unwrap_or_default();
    if !output.is_empty() {
        call.output_items = vec![ToolOutputItem { name: Some("Terminal".into()), description: Some("Terminal command".into()), content: output.into() }];
    }
    call
}

fn with(calls: Vec<ToolCall>, id: &str, text: &str) -> HistoryItem {
    HistoryItem { tool_calls: calls, ..reply(id, text) }
}

const ANSWER: &str = "The parser drops the last line when the file has no line end at its end.\n\n- `lines()` treats an open line as unfinished.\n- The fix in `parser.rs` keeps it.\n\n\
### In `parser.rs`\n\nIt is `parser.rs` that splits, 所以要改 `parser.rs` 这个文件。\n\n| Step | Result |\n|---|---|\n| Read `parser.rs` | done |\n| 修改 `parser.rs` | 完成 |\n\n\
Run the tests:\n\n```bash\ncargo test -p parser\n```\n\nSee [the notes](https://example.com/notes) for the other cases.";

fn answer() -> Vec<HistoryItem> {
    let now = now_ms();
    let mut question = user("u1", "Why does the parser lose the last line?");
    question.context_items =
        vec![AttachedContext { name: "parser.rs".into(), uri: Some("file:///tmp/knox-fixture/src/parser.rs".into()), ..Default::default() }];
    let read = call("c1", "builtin_read_file", json!({ "filepath": "src/parser.rs" }), ToolStatus::Done, "fn lines() {}\nfn parse() {}");
    let read = HistoryItem { thinking: Some("The user asks about the last line. I read the parser.".into()), ..with(vec![read], "a1", "") };
    let mut results = item("t1", ChatRole::Tool, "");
    results.tool_calls = read.tool_calls.clone();
    let last = HistoryItem {
        thinking: Some("Now I know **why**.".into()),
        thinking_collapsed: Some(false),
        thinking_start_at: Some(now - 4200),
        thinking_end_at: Some(now),
        checkpoint_id: Some("0123456789ab".into()),
        ..reply("a2", ANSWER)
    };
    vec![question, read, results, last, user("u2", "Thanks. Now fix it, and add a test for a file without a line end."), reply("a3", "Done.")]
}

fn code(state: &mut State) {
    let text = "Two files change.\n\n```rust src/parser.rs (10-14)\nfn lines(text: &str) -> Vec<&str> {\n    // Keeps an open last line.\n    text.split('\\n').collect()\n}\n```\n\n\
        ```diff\n*** Begin Patch\n*** Update File: src/tests/parser_with_a_long_name.rs\n@@\n-    assert_eq!(lines(\"a\"), []);\n+    assert_eq!(lines(\"a\"), [\"a\"]);\n+    assert_eq!(lines(\"\"), [\"\"]);\n*** End Patch\n```\n\n\
        Without a file:\n\n```rust\nlet count = 12;\n```\n\nand in a terminal:\n\n```bash src/run.sh\ncargo test\n```";
    show(state, vec![user("u", "Show me the change"), reply("a", text)]);
    state.chat.apply_states = vec![ApplyState { stream_id: "a:fence:0".into(), status: Some("done".into()), num_diffs: Some(3), ..ApplyState::default() }];
}

const PRINTED: &str = "\u{1b}[32m   Compiling\u{1b}[0m parser v0.1.0 (/tmp/knox-fixture/parser)\n\u{1b}[33mwarning\u{1b}[0m: unused variable: `x`\n    Finished `test` profile\nrunning 3 tests\n\u{1b}[31mtest lines ... FAILED\u{1b}[0m\ntest parse ... ok";

fn tools() -> Vec<HistoryItem> {
    use ToolStatus::*;
    let run = json!({ "command": "cargo test -p parser" });
    let edit = json!({ "filepath": "src/parser.rs", "old_string": "fn a() {\n    one();\n}", "new_string": "fn a() {\n    two();\n    three();\n}" });
    let new = json!({ "filepath": "src/new.rs", "contents": "fn main() {\n    println!(\"hello\");\n}\n" });
    let calls = vec![
        call("c1", "builtin_run_terminal_command", run.clone(), Done, PRINTED),
        call("c2", "builtin_run_terminal_command", run, Calling, "   Compiling parser v0.1.0"),
        call("c3", "builtin_edit_file", edit, Done, ""),
        call("c4", "builtin_create_new_file", new, Done, ""),
        call("c5", "builtin_read_file", json!({ "filepath": "src/a/long/path/to/some/file/that/does/not/fit.rs" }), Errored, "The file does not exist."),
        call("c6", "github_search_issues", json!({ "query": "last line" }), Canceled, ""),
    ];
    vec![user("u", "Run the tests"), with(calls, "a", "I run them first.")]
}

fn results() -> Vec<HistoryItem> {
    use ToolStatus::Done;
    let output = |mut call: ToolCall, items: &[(&str, &str)]| {
        let item = |(name, content): &(&str, &str)| ToolOutputItem { name: Some((*name).into()), description: None, content: (*content).into() };
        call.output_items = items.iter().map(item).collect();
        call
    };
    let found = "src/parser.rs\n9-/// The lines of a text.\n10:fn lines(text: &str) -> Vec<&str> {\n11-    text.lines().collect()\nsrc/tests.rs\n4:    assert_eq!(lines(\"a\\n\"), [\"a\"]);";
    let tree = "src/\n├── parser.rs (2 KB)\n├── tests/\n│   ├── lines.rs [M]\n│   └── data.json\n└── main.rs";
    let calls = vec![
        output(call("c1", "builtin_exact_search", json!({ "query": "lines(" }), Done, ""), &[("Search Results", found)]),
        output(
            call("c2", "builtin_view_subdirectory", json!({ "directory_path": "crates/parser", "depth": 2 }), Done, ""),
            &[("Summary", "📁 Directory Analysis Summary\nTotal Files: 4\nTotal Directories: 2\nTotal Size: 12 KB"), ("Structure", tree)],
        ),
        output(call("c3", "builtin_view_repo_map", json!({}), Done, ""), &[("Repo Map", "src/parser.rs\nsrc/main.rs\nREADME.md")]),
        output(call("c4", "builtin_exact_search", json!({ "query": "nothing" }), Done, ""), &[("Search Results", "No matches found")]),
    ];
    vec![user("u", "Where is it?"), with(calls, "a", "")]
}

fn agents(state: &mut State) {
    let args = json!({ "profile": "implement", "prompt": "Fix the parser and write a test for a file without a line end." });
    let running = call("c1", "builtin_task", args.clone(), ToolStatus::Calling, "Reading src/parser.rs\nEditing src/parser.rs");
    let done = "## Child 1\nMerge: applied (src/parser.rs)\n\nThe last line is kept now.";
    let search = call(
        "c3",
        "builtin_tool_search",
        json!({ "query": "git" }),
        ToolStatus::Done,
        "Loaded: builtin_git_status, builtin_git_diff. Call them on your next step.",
    );
    let calls = vec![call("c2", "builtin_task", args, ToolStatus::Done, done), search, running];
    show(state, vec![user("u", "Fix it with two agents"), with(calls, "a", "")]);
    state.chat.is_streaming = true;
    state.chat.child_calls = vec![call("n1", "builtin_run_terminal_command", json!({ "command": "rm -r target" }), ToolStatus::Generated, "")];
}

fn ask(state: &mut State) {
    let questions = json!({ "questions": [
        { "id": "store", "prompt": "Where should the data go?", "options": ["SQLite — one file, no server", "PostgreSQL — for several users", "A plain file"], "allow_freeform": true },
        { "id": "tests", "prompt": "Which tests?", "options": ["Unit", "Integration"], "allow_multiple": true },
    ] });
    let mut write = call("c2", "builtin_run_terminal_command", json!({ "command": "cargo add rusqlite" }), ToolStatus::Generated, "");
    write.awaiting_approval = true;
    let calls = vec![call("c1", "builtin_ask_user", questions, ToolStatus::Generated, ""), write];
    show(state, vec![user("u", "Store the results"), with(calls, "a", "Two things before I start.")]);
}

fn live(state: &mut State) {
    let mut last = reply("a2", "I change the parser:\n\n```rust src/parser.rs\nfn lines(text: &str) -> Vec<&str> {\n    text.split('\\n')");
    (last.thinking, last.thinking_active) = (Some("First the parser, then its tests.".into()), false);
    let long = "Fix the parser, please. It loses the last line of a file without a line end, and I want a test for it.\nThen look at the writer.\nAnd tell me what else you see.";
    show(state, vec![user("u1", "Hi"), reply("a1", "Hello!"), user("u2", long), last]);
    state.chat.is_streaming = true;
}

fn empty(state: &mut State) {
    show(state, Vec::new());
    state.models.models.clear();
    state.chat.permission_mode = PermissionMode::FullAuto;
    state.chat.is_large = true;
}

fn failed(state: &mut State) {
    let broken = HistoryItem { error: Some("The model is overloaded. Try again.".into()), ..reply("a", "") };
    show(state, vec![user("u", "Hi"), broken]);
    state.models.models.push(ModelDescription { title: "Knox Small".into(), ..ModelDescription::default() });
    state.chat.stream_error = Some(StreamError::in_chat("429 Too many requests: the limit of this model is 20 in a minute.", state));
}

fn find(state: &mut State) {
    let mut history = answer();
    let steps = [("builtin_read_file", "src/a.rs"), ("builtin_edit_file", "src/b.rs"), ("builtin_run_terminal_command", ""), ("builtin_exact_search", "")];
    let calls = steps.iter().enumerate().map(|(index, (name, path))| {
        let args = json!({ "filepath": path, "command": "cargo test", "query": "lines" });
        call(&format!("s{index}"), name, args, ToolStatus::Done, "")
    });
    history.insert(1, with(calls.collect(), "a0", ""));
    show(state, history);
    let find = &mut state.chat.find;
    (find.open, find.query, find.total, find.matches) = (true, "parser".into(), 2, vec![0, 4]);
}

fn recipe(state: &mut State) {
    show(state, vec![user("u", "Add a lint script")]);
    let used = RecipeRef { id: "r1".into(), title: "Add lint script".into(), uses: 5, skill_eligible: Some(true), ..RecipeRef::default() };
    let file = |path: &str, extra| RecipeFilePrompt { path: path.into(), action: "create".into(), extra };
    let decision = RecipeDecision {
        mode: "adapt".into(),
        recipe: Some(used),
        preview: Some("2 file(s), +3 -0\n--- a/package.json\n+++ b/package.json\n@@ -1 +1,2 @@\n+  \"lint\": \"eslint .\"".into()),
        files: Some(vec![file("package.json", None), file(".eslintrc.json", Some(true))]),
        slots: Some(vec![RecipeSlotPrompt { name: "script".into(), examples: Some(vec!["lint".into()]), ..RecipeSlotPrompt::default() }]),
        ..RecipeDecision::default()
    };
    let mut recipe = TurnRecipe::new(decision, RecipeSource::Turn);
    recipe.awaiting_choice = true;
    state.recipes.current = Some(recipe);
}
