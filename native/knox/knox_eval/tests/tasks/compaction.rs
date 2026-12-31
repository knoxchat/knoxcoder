// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A chat that is too long for the model still ends with the right edit (`eval/compactionQuality.test.ts`). 2.x gave the shortened chat to
//! the harness by hand; here the agent shortens it.

use knox_config::tool_names::{EDIT_FILE, EXACT_SEARCH};
use knox_core::testing::{says, user};
use knox_eval::harness::{Model, Outcome, Task, files, step};
use knox_llm::messages::markers::CONVERSATION_SUMMARY;
use knox_types::protocol::events::StoppedReason;
use knox_types::{AssistantMessage, ChatHistoryItem, ChatMessage};
use serde_json::{Value, json};

/// A task, much talk about other things, and "go on".
async fn go_on(start: Vec<ChatHistoryItem>, turns: usize, prompt: &str, file: &str, bug: &str, old: &str, new: &str) -> Outcome {
    let edit = json!({ "filepath": file, "old_string": old, "new_string": new });
    let mut history = start;
    for number in 0..turns {
        history.push(user(&format!("Side task {number}: tweak comments in notes{number}.md ").repeat(60)));
        history.push(assistant(&format!("Updated notes{number}.md without touching {file}. ").repeat(60)));
    }
    let outcome = Task {
        history,
        context_length: Some(40_000),
        ..Task::new(prompt, files([(file, bug)]), Model::Script(vec![step([(EDIT_FILE, edit)]), says("Fixed.")]))
    }
    .run()
    .await;
    assert_eq!(outcome.stopped, StoppedReason::Completed, "{}", outcome.summary);
    assert_eq!(outcome.file(file), bug.replace(old, new));
    assert_eq!(outcome.calls[0].args["filepath"], file);
    outcome
}

fn assistant(text: &str) -> ChatHistoryItem {
    ChatHistoryItem::new(ChatMessage::assistant(text))
}

/// What the model got of the chat, without the instructions.
fn chat(outcome: &Outcome) -> String {
    let messages = outcome.requests[0]["messages"].as_array().unwrap();
    messages
        .iter()
        .filter(|message| message["content"].to_string().contains("notes") || message["role"] != "system")
        .map(|message| format!("{message}\n"))
        .collect()
}

const NOISE: usize = 40;

#[tokio::test]
async fn the_task_survives_a_long_chat() {
    let start = vec![
        user("Fix add() in src/add.ts — it currently subtracts. TOKEN_BUCKET_CAPACITY is unrelated filler."),
        assistant("I will edit src/add.ts and change subtraction to addition."),
    ];
    let bug = "export function add(a: number, b: number): number {\n  return a - b;\n}\n";
    let prompt = "Continue: apply the add() fix we discussed";
    let outcome = go_on(start, NOISE, prompt, "src/add.ts", bug, "return a - b", "return a + b").await;
    let chat = chat(&outcome);
    for part in [CONVERSATION_SUMMARY, "Fix add() in src/add.ts", prompt] {
        assert!(chat.contains(part), "{part}: {chat}");
    }
    assert!(chat.matches("notes3.md").count() < 20, "nothing was left out");
}

/// K-063.
#[tokio::test]
async fn an_edit_survives_a_long_chat() {
    let args = json!({ "filepath": "src/auth.ts", "old_string": "return true;", "new_string": "return token.exp > Date.now();" });
    let call = json!({ "id": "e1", "type": "function", "function": { "name": EDIT_FILE, "arguments": args.to_string() } });
    let start = vec![
        user("Fix the JWT expiry check in src/auth.ts — tokens stay valid after logout."),
        ChatHistoryItem::new(ChatMessage::Assistant(AssistantMessage {
            content: "I will edit src/auth.ts so JWT expiry is enforced.".into(),
            tool_calls: Some(vec![serde_json::from_value(call).unwrap()]),
            ..Default::default()
        })),
        ChatHistoryItem::new(ChatMessage::tool("e1", "Updated \"src/auth.ts\" (1 replacement).\nPath: src/auth.ts")),
    ];
    let bug = "export function isTokenValid(token: { exp: number }): boolean {\n  return true;\n}\n";
    let outcome = go_on(start, NOISE, "Continue the JWT fix", "src/auth.ts", bug, "return true;", "return token.exp > Date.now();").await;
    let chat = chat(&outcome);
    assert!(chat.contains("JWT expiry check in src/auth.ts") && chat.contains(CONVERSATION_SUMMARY), "{chat}");
}

/// Why something was given up is far below the first sentence of a result, where only a model finds it.
#[tokio::test]
async fn a_model_sums_up_what_was_given_up() {
    let result = |id: &str, text: String| {
        let call = json!({ "id": id, "type": "function", "function": { "name": EXACT_SEARCH, "arguments": "{\"query\":\"parser\"}" } });
        let asked = AssistantMessage { tool_calls: Some(vec![serde_json::from_value(call).unwrap()]), ..Default::default() };
        [ChatHistoryItem::new(ChatMessage::Assistant(asked)), ChatHistoryItem::new(ChatMessage::tool(id, text))]
    };
    let given_up = "Tried rewriting via regex replace; abandoned because it clobbered comments.";
    let mut history = vec![user("Fix the parser."), assistant("Continuing the search.")];
    history.extend(result("search-1", format!("Search results for parser. {}\n{given_up}", "filler ".repeat(2000))));
    for number in 0..40 {
        history.extend(result(&format!("grep-{number}"), format!("grep hit {number}: filler ").repeat(160)));
    }
    for summary in ["Rejected regex rewrite because it clobbered comments. Continue with a structured parse.", ""] {
        // Only the request for a summary offers no tools. It comes before the second step.
        let answers = move |before: usize, request: &Value| match before {
            0 => step([(EDIT_FILE, json!({ "filepath": "parser.ts", "old_string": "regex", "new_string": "structured" }))]),
            _ if request["tools"].is_null() => says(summary),
            _ => says("Parsed."),
        };
        let task = Task::new("Continue with the structured parse.", files([("parser.ts", "regex\n")]), Model::Answers(Box::new(answers)));
        let outcome = Task { history: history.clone(), context_length: Some(40_000), ..task }.run().await;
        assert_eq!((outcome.stopped, &*outcome.summary), (StoppedReason::Completed, "Parsed."));
        let [_, asked, last] = &outcome.requests[..] else { panic!("{} requests", outcome.requests.len()) };
        assert!(asked["tools"].is_null() && last["tools"].is_array());
        let last = last["messages"].to_string();
        assert!(last.contains(CONVERSATION_SUMMARY));
        assert_eq!(last.contains("clobbered comments"), !summary.is_empty(), "{last}");
    }
}
