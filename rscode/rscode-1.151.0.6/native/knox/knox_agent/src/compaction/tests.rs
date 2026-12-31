// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::summary::{summarize_heuristically, summarize_message};
use super::*;
use crate::testing::{ScriptedLlm, assistant_with_call, fixture, gcc_log};
use knox_types::ChatMessage as Message;
use serde::Deserialize;

fn budget(context_length: u64, max_tokens: u64, tool_tokens: u64, safety_buffer: u64) -> Budget {
    Budget { context_length, max_tokens, tool_tokens, safety_buffer }
}

fn config(preserve_recent: usize, max_history_ratio: f64) -> CompactionConfig {
    CompactionConfig { preserve_recent, max_history_ratio, ..Default::default() }
}

fn joined(messages: &[Message]) -> String {
    messages.iter().map(|message| render(message)).collect::<Vec<_>>().join("\n")
}

#[track_caller]
fn assert_has(messages: &[Message], expected: &[&str]) {
    let text = joined(messages);
    for expected in expected {
        assert!(text.contains(expected), "{expected:?} is missing in:\n{text}");
    }
}

fn count_summaries(messages: &[Message]) -> usize {
    messages.iter().filter(|message| matches!(message, Message::System { content } if markers::is_conversation_summary(content))).count()
}

fn long_history() -> Vec<Message> {
    let mut messages = vec![
        Message::system("You are a helpful coding assistant."),
        Message::system("## Relevant Memory Context\n<memory-context>\n[pinned] auth uses JWT\n</memory-context>"),
    ];
    for i in 0..12 {
        messages.push(Message::user(format!("Please work on task {i}. Update file{i}.ts with details ").repeat(20)));
        let edit = format!("I will edit file{i}.ts now.\n```ts\nexport function f{i}() {{ return {i}; }}\n```\n");
        messages.push(Message::assistant(edit.repeat(5)));
    }
    messages.push(assistant_with_call("Calling read", "call-1", "read_file", r#"{"path":"a.ts"}"#));
    messages.push(Message::tool("call-1", "file contents of a.ts\n".repeat(30)));
    messages.push(Message::user("Continue from the tool result"));
    messages
}

/// `start`, then 14 rounds about nothing, then `question`.
fn with_filler(start: Vec<Message>, question: &str) -> Vec<Message> {
    let mut messages = start;
    for i in 0..14 {
        messages.push(Message::user(format!("Please continue filler task {i}. ").repeat(30)));
        messages.push(Message::assistant(format!("Working on filler {i}. ").repeat(40)));
    }
    messages.push(Message::user(question));
    messages
}

// What 2.x makes of the same chats.

#[derive(Deserialize)]
struct Fixture {
    compactions: Vec<Case>,
    messages: Vec<MessageCase>,
    states: Vec<StateCase>,
    recipes: Vec<RecipeCase>,
    models: Vec<ModelCase>,
}

#[derive(Deserialize)]
struct Expected {
    messages: Vec<Message>,
    total_tokens: usize,
    tokens_saved: usize,
    summarized: bool,
    deduplicated: bool,
    summary: Option<String>,
    method: String,
}

#[derive(Deserialize)]
struct Case {
    messages: Vec<Message>,
    context: u64,
    max_tokens: u64,
    tool_tokens: u64,
    preserve_recent: usize,
    ratio: f64,
    deduplicate: bool,
    summary_tokens: usize,
    result: Expected,
}

#[derive(Deserialize)]
struct MessageCase {
    message: Message,
    by_length: Vec<(usize, String)>,
}

#[derive(Deserialize)]
struct StateCase {
    messages: Vec<Message>,
    state: Option<String>,
}

#[derive(Deserialize)]
struct RecipeCase {
    mode: String,
    title: String,
    id: String,
    why: String,
    line: String,
}

#[derive(Deserialize)]
struct ModelCase {
    messages: Vec<Message>,
    answer: String,
    input_tokens: usize,
    prompts: Vec<String>,
    result: Expected,
}

#[track_caller]
fn check(name: &str, compaction: &Compaction, expected: &Expected) {
    for (at, (message, expected)) in compaction.messages.iter().zip(&expected.messages).enumerate() {
        assert_eq!(message, expected, "{name}, message {at}");
    }
    assert_eq!(compaction.messages.len(), expected.messages.len(), "{name}");
    assert_eq!(compaction.summary.as_ref().map(|summary| &summary.text), expected.summary.as_ref(), "{name}");
    let method = match compaction.summary.as_ref().map(|summary| summary.method) {
        None => "none",
        Some(SummaryMethod::Heuristic) => "heuristic",
        Some(SummaryMethod::Model) => "llm",
    };
    let result = (compaction.total_tokens, compaction.tokens_saved, compaction.summary.is_some(), compaction.deduplicated, method);
    assert_eq!(result, (expected.total_tokens, expected.tokens_saved, expected.summarized, expected.deduplicated, &*expected.method), "{name}");
}

#[test]
fn compacts_like_2x() {
    for (at, case) in fixture::<Fixture>("compaction.json").compactions.into_iter().enumerate() {
        let config = CompactionConfig { deduplicate: case.deduplicate, max_summary_tokens: case.summary_tokens, ..config(case.preserve_recent, case.ratio) };
        let compaction = compact(case.messages, budget(case.context, case.max_tokens, case.tool_tokens, 100), config);
        check(&format!("case {at}"), &compaction, &case.result);
    }
}

#[tokio::test]
async fn compacts_with_a_model_like_2x() {
    for (at, case) in fixture::<Fixture>("compaction.json").models.into_iter().enumerate() {
        let config = CompactionConfig { min_tool_results_for_model: 0, max_model_input_tokens: case.input_tokens, ..config(3, 0.75) };
        let llm = ScriptedLlm::new([case.answer]);
        let compaction = compact_with_model(case.messages, budget(2500, 300, 0, 100), config, Some(&llm), None, &CancellationToken::new()).await.unwrap();
        let prompts: Vec<String> = llm.requests().into_iter().filter_map(|request| request.prompt).collect();
        assert_eq!(prompts, case.prompts, "case {at}");
        check(&format!("case {at}"), &compaction, &case.result);
    }
}

#[test]
fn summarizes_messages_like_2x() {
    for case in fixture::<Fixture>("compaction.json").messages {
        for (length, expected) in case.by_length {
            assert_eq!(summarize_message(&case.message, length), expected, "{length}: {:?}", case.message);
        }
    }
}

#[test]
fn keeps_the_state_of_a_loop_like_2x() {
    for case in fixture::<Fixture>("compaction.json").states {
        assert_eq!(loop_state::describe(&case.messages, None), case.state, "{:?}", case.messages);
    }
}

#[test]
fn names_a_recipe_like_2x() {
    for case in fixture::<Fixture>("compaction.json").recipes {
        let mode = match case.mode.as_str() {
            "exact" => RecipeMode::Exact,
            "adapt" => RecipeMode::Adapt,
            "suggest" => RecipeMode::Suggest,
            "preview" => RecipeMode::Preview,
            _ => RecipeMode::Skip,
        };
        assert_eq!(recipe_line(mode, &case.title, Some(&case.id), Some(&case.why)), case.line);
    }
}

// The tests of 2.x.

#[test]
fn keeps_memory_and_tool_pairs() {
    let compaction = compact(long_history(), budget(4000, 500, 0, 100), config(4, 0.5));
    assert!(compaction.tokens_saved > 0);
    assert!(compaction.summary.unwrap().text.contains(markers::CONVERSATION_SUMMARY));
    let messages = compaction.messages;
    assert_has(&messages, &["Relevant Memory Context", "[pinned] auth uses JWT"]);
    let result = messages.iter().position(|message| matches!(message, Message::Tool(result) if result.tool_call_id == "call-1")).unwrap();
    assert_eq!(messages[result - 1].tool_calls()[0].id.as_deref(), Some("call-1"));
}

#[test]
fn replaces_an_earlier_summary() {
    let mut messages = vec![Message::system(format!("{}\n- prior work on auth", markers::CONVERSATION_SUMMARY))];
    for i in 0..16 {
        messages.push(Message::user(format!("follow up {i} {}", "detail ".repeat(40))));
        messages.push(Message::assistant(format!("handled {i} {}", "ok ".repeat(40))));
    }
    messages.push(Message::user("final"));
    let compaction = compact(messages, budget(3000, 500, 0, 50), config(2, 0.4));
    assert_eq!(count_summaries(&compaction.messages), 1);
    let summary = compaction.summary.unwrap().text;
    assert!(summary.contains("follow up") || summary.contains("handled"), "{summary}");
}

#[test]
fn does_not_summarize_twice() {
    let texts = ["ok ", "again ", "sure ", "and more ", "done "].map(|text| text.repeat(200));
    let mut messages = vec![Message::system(format!("{}\n- prior work", markers::CONVERSATION_SUMMARY)), Message::user("follow up ".repeat(200))];
    messages.extend(texts.into_iter().enumerate().map(|(at, text)| if at % 2 == 0 { Message::assistant(text) } else { Message::user(text) }));
    messages.push(Message::user("final"));
    assert!(count_summaries(&compact(messages, budget(3000, 500, 0, 50), config(2, 0.75)).messages) <= 1);
}

#[test]
fn keeps_the_system_messages_of_a_turn() {
    let start = vec![
        Message::system("You are a helpful coding assistant."),
        Message::system("## Codebase Card\nBuild: cargo test"),
        Message::system("## Rust Engineering Policy\nforbid(unsafe_code)"),
        Message::system("## Turn Context\nActive: src/main.rs:12"),
    ];
    let compaction = compact(with_filler(start, "Continue"), budget(4000, 500, 0, 100), config(2, 0.4));
    assert_has(&compaction.messages, &["Codebase Card", "Rust Engineering Policy", "Turn Context"]);
}

#[tokio::test]
async fn a_short_turn_asks_no_model() {
    let llm = ScriptedLlm::new(["should not run"]);
    let messages = vec![Message::system("hi"), Message::user("tiny"), Message::assistant("ok")];
    let cancel = CancellationToken::new();
    let short = compact_with_model(messages, budget(8000, 500, 0, 100), CompactionConfig::default(), Some(&llm), None, &cancel);
    assert_eq!(short.await.unwrap().summary, None);
    // Long, but with one tool result (K-063).
    let long = compact_with_model(long_history(), budget(4000, 500, 0, 100), config(2, 0.5), Some(&llm), None, &cancel);
    assert_eq!(long.await.unwrap().summary.unwrap().method, SummaryMethod::Heuristic);
    assert_eq!(llm.requests(), []);
}

#[tokio::test]
async fn summarizes_itself_when_the_model_fails() {
    for (answers, method) in [(vec!["Prior turns set up JWT auth and edits."], SummaryMethod::Model), (vec![], SummaryMethod::Heuristic)] {
        let llm = ScriptedLlm::new(answers);
        let config = CompactionConfig { min_tool_results_for_model: 0, ..config(4, 0.5) };
        let compaction = compact_with_model(long_history(), budget(4000, 500, 0, 100), config, Some(&llm), None, &CancellationToken::new()).await.unwrap();
        assert!(compaction.tokens_saved > 0);
        assert_eq!(compaction.summary.as_ref().unwrap().method, method);
        assert_eq!(llm.requests().len(), 1);
        assert_has(&compaction.messages, &["Relevant Memory Context", markers::CONVERSATION_SUMMARY, "JWT"]);
    }
}

#[tokio::test]
async fn is_the_same_without_a_model() {
    let alone = compact(long_history(), budget(4000, 500, 0, 100), config(4, 0.5));
    let compaction = compact_with_model(long_history(), budget(4000, 500, 0, 100), config(4, 0.5), None, None, &CancellationToken::new()).await;
    assert_eq!(compaction.unwrap(), alone);
}

#[test]
fn keeps_the_current_edit() {
    // K-063
    let edit = r#"{"filepath":"src/auth.ts","old_string":"return true;","new_string":"return !isExpired(token);"}"#;
    let mut messages = vec![
        Message::system("You are a helpful coding assistant."),
        Message::user("Fix the JWT expiry check in src/auth.ts — tokens stay valid after logout."),
        assistant_with_call("Editing src/auth.ts", "e1", "builtin_edit_file", edit),
        Message::tool("e1", "Updated \"src/auth.ts\" (1 replacement).\nPath: src/auth.ts"),
        Message::system(
            "<verified_recipe title=\"Fix JWT logout\" id=\"abc123def456\">\nrecipe_id: abc123def456\nA similar task was done before.\n</verified_recipe>",
        ),
    ];
    for i in 0..16 {
        messages.push(Message::user(format!("Note {i}: tweak comments in notes{i}.md ").repeat(20)));
        messages.push(Message::assistant(format!("Updated notes{i}.md only. ").repeat(20)));
    }
    messages.push(Message::user("Continue the JWT fix"));
    let compaction = compact(messages, budget(4000, 500, 0, 100), config(2, 0.4));
    assert_has(&compaction.messages, &["Last mutating file: src/auth.ts", "Last recipe decision: hinted \"Fix JWT logout\" id=abc123def456", "JWT"]);
}

#[test]
fn keeps_build_errors_and_the_verify_command() {
    // HL-16
    let rustc = format!(
        "{}error[E0502]: cannot borrow `x` as mutable because it is also borrowed as immutable\n --> src/borrow.rs:12:9",
        (0..40).map(|i| format!("   Compiling crate{i} v0.1.0\n")).collect::<String>()
    );
    for (command, log, expected) in [
        ("make -j8", gcc_log(), ["mm/filemap.c", "copy_to_user", "verifyCommand: make"]),
        ("cargo check --workspace --all-targets", rustc, ["E0502", "src/borrow.rs", "verifyCommand: cargo check"]),
    ] {
        let start = vec![
            Message::system("You are a helpful coding assistant."),
            Message::system(format!("Workspace oracle verifyCommand: {command}")),
            Message::user("Fix the build"),
            Message::assistant("Running it"),
            Message::tool("build-1", log),
        ];
        let compaction = compact(with_filler(start, "What was the compiler error?"), budget(4000, 500, 0, 100), config(2, 0.45));
        assert!(compaction.tokens_saved > 0);
        assert_has(&compaction.messages, &expected);
    }
}

#[test]
fn keeps_the_oops_of_a_kernel() {
    let serial = format!(
        "Booting Linux on physical CPU 0x0\n{}Kernel panic - not syncing: Fatal exception\nRIP: 0010:copy_to_user+0x10/0x20\nCall Trace:\n \
         do_fault+0x1c/0x40 mm/filemap.c:42\njob_id: pty_qemu1\n(qemu) info status\nVM status: running",
        (0..40).map(|i| format!("[    0.{i:06}] init\n")).collect::<String>()
    );
    let result = Message::tool("qemu-1", serial);
    let summary = summarize_message(&result, 500);
    for expected in ["copy_to_user", "mm/filemap.c:42", "pty_qemu1", "VM status: running"] {
        assert!(summary.contains(expected), "{summary}");
    }
    let start = vec![Message::system("You are a helpful coding assistant."), Message::user("Boot the kernel"), Message::assistant("Starting QEMU"), result];
    let compaction = compact(with_filler(start, "What was the panic?"), budget(4000, 500, 0, 100), config(2, 0.45));
    assert_has(&compaction.messages, &["copy_to_user", "mm/filemap.c", "pty_qemu1"]);
}

#[test]
fn keeps_the_plan() {
    // HL-17
    let steps = [
        "1. [ ] Read MAINTAINERS for mm",
        "2. [ ] Reproduce panic in QEMU",
        "3. [ ] Parse oops RIP",
        "4. [ ] Patch copy_to_user",
        "5. [ ] Rebuild vmlinux",
        "6. [ ] Boot qemu-system-x86_64",
        "7. [ ] Run kselftest",
        "8. [ ] Commit the fix",
    ];
    let plan = format!("Task Execution Plan\n[pinned]\nTitle: Boot panic in mm\n{}", steps.join("\n"));
    let start = |result: &str| {
        vec![
            Message::system("You are a helpful coding assistant."),
            Message::user("Plan the kernel panic work"),
            Message::assistant("Creating a plan"),
            Message::tool("plan-1", result),
        ]
    };
    // From the chat, and from the session.
    for (result, stored) in [(plan.as_str(), None), ("ok", Some(plan.clone()))] {
        let config = CompactionConfig { plan: stored, ..config(2, 0.45) };
        let compaction = compact(with_filler(start(result), "Continue with the plan"), budget(4000, 500, 0, 100), config);
        assert!(compaction.tokens_saved > 0);
        assert_has(&compaction.messages, &["Task Execution Plan"]);
        assert_has(&compaction.messages, &steps);
    }
}

// Without a counterpart in 2.x.

#[test]
fn does_nothing_when_it_is_off_or_the_chat_is_short() {
    let off = CompactionConfig { enabled: false, ..Default::default() };
    for (messages, config) in [(long_history(), off), (vec![Message::user("hi")], CompactionConfig::default()), (vec![], CompactionConfig::default())] {
        let compaction = compact(messages.clone(), budget(1000, 0, 0, 0), config);
        assert_eq!(compaction.messages, messages);
        assert_eq!(compaction.event(), None);
    }
}

#[test]
fn a_budget_is_never_negative() {
    assert_eq!(history_budget(budget(1000, 100, 100, 100), 0.75), 700);
    assert_eq!(history_budget(budget(1000, 0, 100, 0), 0.75), 750);
    assert_eq!(history_budget(budget(1000, 2000, 0, 0), 0.75), 0);
}

#[test]
fn tells_the_chat_what_it_did() {
    let compaction = compact(long_history(), budget(4000, 500, 0, 100), config(4, 0.5));
    let event = compaction.event().unwrap();
    assert_eq!((event.original_message_count, event.summarization_method.as_str()), (29, "heuristic"));
    assert_eq!(event.summary_text, compaction.summary.map(|summary| summary.text));
    assert_eq!(summarize_heuristically(&[], 100), markers::CONVERSATION_SUMMARY);
}
