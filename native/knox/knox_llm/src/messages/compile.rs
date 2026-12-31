// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The messages of a request from the messages of a chat: system texts in a stable order, compaction, the last cut to
//! the context, tool calls with their results (`compileChatMessages` in `core/llm/countTokens.ts`).

use super::content::{content_mut, render, set_text};
use super::heal::{heal_tool_calls, is_atomic};
use super::markers::{is_stable_prefix, is_volatile};
use super::tokens::{count_tool_tokens, prune_history};
use crate::constants::TOKEN_BUFFER_FOR_SAFETY;
use anyhow::{Result, bail};
use knox_types::{ChatMessage, MessageContent, MessagePart, Tool};
use knox_util::js;

/// What a request has to fit in, in tokens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    pub context_length: u64,
    /// Kept free for the answer.
    pub max_tokens: u64,
    pub tool_tokens: u64,
    pub safety_buffer: u64,
}

/// Shortens a history before it is cut. The agent's compaction implements it.
pub trait Compactor: Send + Sync {
    /// The shorter history, or `None` when there is nothing to save. One compaction owns a turn: an implementation
    /// returns `None` when the agent loop has compacted already, or it would strip what the summary kept.
    fn compact(&self, messages: &[ChatMessage], budget: Budget) -> Option<Vec<ChatMessage>>;
}

#[derive(Clone, Copy, Default)]
pub struct CompileOptions<'a> {
    pub context_length: u64,
    pub max_tokens: u64,
    pub supports_images: bool,
    pub tools: &'a [Tool],
    /// The merged rules of the configuration, which go behind the system prompt.
    pub system_message: Option<&'a str>,
    pub compactor: Option<&'a dyn Compactor>,
}

fn is_blank(content: &MessageContent) -> bool {
    match content {
        MessageContent::Text(text) => js::trim(text).is_empty(),
        MessageContent::Parts(parts) => parts.iter().all(|part| matches!(part, MessagePart::Text { text } if js::trim(text).is_empty())),
    }
}

/// `chatMessageIsEmpty`: such a message is left out.
fn is_empty(message: &ChatMessage) -> bool {
    let blank_text = |content: &MessageContent| matches!(content, MessageContent::Text(text) if js::trim(text).is_empty());
    match message {
        ChatMessage::System { content } => js::trim(content).is_empty(),
        ChatMessage::User { content } => blank_text(content),
        ChatMessage::Assistant(message) => blank_text(&message.content) && message.tool_calls.is_none(),
        ChatMessage::Thinking(_) | ChatMessage::Tool(_) => false,
    }
}

/// The place for what changes with the turn: before the last question, or before the answer whose calls the last results belong to, with its
/// thinking. After an answer it is the end, because there it is a reason to go on, such as steps of the plan that are open.
///
/// 2.x put it before the last message, whatever that was. The model then read that a call had no result, and got the result as a question.
fn place_of_volatile(messages: &[ChatMessage]) -> usize {
    let is_result = |message: &ChatMessage| matches!(message, ChatMessage::Tool(_));
    let mut at = match messages.last() {
        Some(ChatMessage::Assistant(_)) | None => return messages.len(),
        Some(last) if !is_result(last) => return messages.len() - 1,
        Some(_) => messages.iter().rposition(|message| !is_result(message)).unwrap_or(0),
    };
    while at > 0 && matches!(messages[at - 1], ChatMessage::Thinking(_)) {
        at -= 1;
    }
    at
}

pub fn compile_chat_messages(messages: Vec<ChatMessage>, options: CompileOptions) -> Result<Vec<ChatMessage>> {
    // The provider caches a prompt by its prefix, so what is the same on every turn comes first: system prompt, rules,
    // codebase card and Rust policy. What changes with the turn goes to the end.
    let (mut prompt, mut cards, mut volatile) = (Vec::new(), Vec::new(), Vec::new());
    let mut compiled = Vec::with_capacity(messages.len() + 2);
    for mut message in messages {
        if is_empty(&message) {
            continue;
        }
        if let ChatMessage::System { content } = &message {
            let part = js::trim(content).to_string();
            if is_volatile(&part) {
                volatile.push(part);
            } else if is_stable_prefix(&part) {
                cards.push(part);
            } else {
                prompt.push(part);
            }
            continue;
        }
        // Providers refuse empty messages.
        let blank = match &message {
            ChatMessage::Tool(result) => js::trim(&result.content).is_empty(),
            _ => content_mut(&mut message).is_some_and(|content| is_blank(content)),
        };
        if blank {
            set_text(&mut message, " ".into());
        }
        compiled.push(message);
    }
    let rules = options.system_message.map(js::trim).filter(|rules| !rules.is_empty()).map(str::to_string);
    let stable: Vec<String> = prompt.into_iter().chain(rules).chain(cards).collect();
    if !stable.is_empty() {
        compiled.insert(0, ChatMessage::system(stable.join("\n\n")));
    }
    if !volatile.is_empty() {
        compiled.insert(place_of_volatile(&compiled), ChatMessage::system(volatile.join("\n\n")));
    }

    let budget = Budget {
        context_length: options.context_length,
        max_tokens: options.max_tokens,
        tool_tokens: count_tool_tokens(options.tools) as u64,
        safety_buffer: TOKEN_BUFFER_FOR_SAFETY,
    };
    let reserved = budget.max_tokens.saturating_add(budget.tool_tokens).saturating_add(budget.safety_buffer);
    if reserved >= budget.context_length {
        bail!(
            "maxTokens ({}) is too close to contextLength ({}), which doesn't leave room for response. Try increasing the contextLength parameter of the model in your config.json.",
            budget.max_tokens,
            budget.context_length
        );
    }

    if !options.supports_images {
        for message in &mut compiled {
            if super::content::parts(message).is_some() {
                let text = render(message).into_owned();
                set_text(message, text);
            }
        }
    }
    if let Some(shorter) = options.compactor.and_then(|compactor| compactor.compact(&compiled, budget)) {
        compiled = shorter;
    }
    let history = prune_history(compiled, budget.context_length, reserved);
    Ok(heal_tool_calls(flatten_messages(history)))
}

/// Joins neighbours of the same role, but not tool calls and results, which would lose their ids.
pub fn flatten_messages(messages: Vec<ChatMessage>) -> Vec<ChatMessage> {
    let mut flat: Vec<ChatMessage> = Vec::with_capacity(messages.len());
    for mut message in messages {
        let previous = flat.last_mut().filter(|previous| previous.role() == message.role() && !is_atomic(previous) && !is_atomic(&message));
        let Some(previous) = previous else {
            flat.push(message);
            continue;
        };
        match (&mut *previous, &mut message) {
            (ChatMessage::System { content }, ChatMessage::System { content: next }) => {
                content.push_str("\n\n");
                content.push_str(next);
            }
            (previous, message) => {
                if let (Some(content), Some(next)) = (content_mut(previous), content_mut(message)) {
                    *content = join(std::mem::take(content), std::mem::take(next));
                }
            }
        }
    }
    flat
}

fn join(first: MessageContent, second: MessageContent) -> MessageContent {
    let into_parts = |content| match content {
        MessageContent::Text(text) => vec![MessagePart::Text { text }],
        MessageContent::Parts(parts) => parts,
    };
    match (first, second) {
        (MessageContent::Text(first), MessageContent::Text(second)) => format!("{first}\n\n{second}").into(),
        (first, second) => {
            let mut parts = into_parts(first);
            parts.push(MessagePart::Text { text: "\n\n".into() });
            parts.extend(into_parts(second));
            MessageContent::Parts(parts)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_types::ChatRole;
    use serde_json::{Value, json};
    use std::sync::Mutex;

    fn messages(json: Value) -> Vec<ChatMessage> {
        serde_json::from_value(json).unwrap()
    }

    fn compile(json: Value, context_length: u64, max_tokens: u64) -> Vec<ChatMessage> {
        compile_chat_messages(messages(json), CompileOptions { context_length, max_tokens, ..Default::default() }).unwrap()
    }

    fn system(message: &ChatMessage) -> &str {
        match message {
            ChatMessage::System { content } => content,
            other => panic!("not a system message: {other:?}"),
        }
    }

    #[test]
    fn system_messages_from_anywhere_become_one_prefix() {
        let compiled = compile(
            json!([
                {"role": "system", "content": "Default rules"},
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": "hello"},
                {"role": "system", "content": "## Relevant Memory Context\n<memory-context>\npinned fact about auth\n</memory-context>"},
                {"role": "user", "content": "How does auth work?"},
            ]),
            128_000,
            2048,
        );
        assert_eq!(system(&compiled[0]), "Default rules\n\n## Relevant Memory Context\n<memory-context>\npinned fact about auth\n</memory-context>");
        assert_eq!(compiled.len(), 4);
    }

    #[test]
    fn a_call_and_its_results_stay_together() {
        let call = |id: &str| json!({"id": id, "type": "function", "function": {"name": "read", "arguments": "{}"}});
        let input = json!([
            {"role": "user", "content": "go"},
            {"role": "system", "content": "## Turn Context\nActive: foo.ts:1"},
            {"role": "thinking", "content": "two files"},
            {"role": "assistant", "content": "Both.", "toolCalls": [call("a"), call("b")]},
            {"role": "tool", "content": "A", "toolCallId": "a"},
            {"role": "tool", "content": "B", "toolCallId": "b"},
        ]);
        let compiled = compile(input.clone(), 128_000, 2048);
        let roles: Vec<_> = compiled.iter().map(ChatMessage::role).collect();
        assert_eq!(roles, [ChatRole::User, ChatRole::System, ChatRole::Thinking, ChatRole::Assistant, ChatRole::Tool, ChatRole::Tool]);
        assert_eq!(compiled[2..], messages(input)[2..], "each call has its own result");
        assert_eq!([&[][..], &[ChatMessage::user("only")]].map(place_of_volatile), [0, 0]);
    }

    #[test]
    fn a_reason_to_go_on_comes_after_the_answer() {
        let input = json!([
            {"role": "user", "content": "go"},
            {"role": "assistant", "content": "Done."},
            {"role": "system", "content": "[Task plan] 1 of 2 steps still open. You are not done."},
        ]);
        assert_eq!(compile(input.clone(), 128_000, 2048), messages(input));
    }

    #[test]
    fn what_changes_with_the_turn_stays_off_the_prefix() {
        let input = json!([
            {"role": "system", "content": "Default rules"},
            {"role": "system", "content": "## Codebase Card\nBuild: make"},
            {"role": "system", "content": "## Turn Context\nActive: foo.ts:1"},
            {"role": "system", "content": "## Task Execution Plan\n1. do it"},
            {"role": "user", "content": "hello"},
            {"role": "assistant", "content": "hi"},
            {"role": "user", "content": "again"},
        ]);
        let options = CompileOptions { context_length: 128_000, max_tokens: 2048, system_message: Some(" my rules "), ..Default::default() };
        let compiled = compile_chat_messages(messages(input), options).unwrap();
        assert_eq!(system(&compiled[0]), "Default rules\n\nmy rules\n\n## Codebase Card\nBuild: make");
        assert_eq!(system(&compiled[3]), "## Turn Context\nActive: foo.ts:1\n\n## Task Execution Plan\n1. do it");
        assert_eq!(compiled[4], ChatMessage::user("again"));
    }

    #[test]
    fn tool_calls_are_paired_before_the_request() {
        let call = |id: &str, name: &str| json!({"id": id, "type": "function", "function": {"name": name, "arguments": "{}"}});
        let compiled = compile(
            json!([
                {"role": "system", "content": "rules"},
                {"role": "user", "content": "go"},
                {"role": "assistant", "content": "calling", "toolCalls": [call("c1", "builtin_glob"), call("c2", "builtin_read_file")]},
                {"role": "tool", "toolCallId": "c1", "content": "Cargo.toml"},
            ]),
            128_000,
            2048,
        );
        assert_eq!(compiled[3], ChatMessage::tool("c1", "Cargo.toml"));
        assert!(matches!(&compiled[4], ChatMessage::Tool(result) if result.tool_call_id == "c2"));
    }

    #[test]
    fn tool_results_are_not_joined_and_parts_stay_parts() {
        let call = |id: &str| json!({"id": id, "type": "function", "function": {"name": "a", "arguments": "{}"}});
        let input = messages(json!([
            {"role": "assistant", "content": "", "toolCalls": [call("c1"), call("c2")]},
            {"role": "tool", "toolCallId": "c1", "content": "one"},
            {"role": "tool", "toolCallId": "c2", "content": "two"},
        ]));
        assert_eq!(flatten_messages(input.clone()), input);
        let flat = flatten_messages(messages(json!([
            {"role": "user", "content": [{"type": "text", "text": "memory"}]},
            {"role": "user", "content": [{"type": "text", "text": "real question"}]},
            {"role": "user", "content": "plain"},
        ])));
        assert_eq!(flat.len(), 1);
        assert_eq!(render(&flat[0]), "memory\n\n\n\nreal question\n\n\n\nplain");
    }

    #[test]
    fn empty_messages_are_dropped_or_filled() {
        let compiled = compile(
            json!([
                {"role": "user", "content": " \n"},
                {"role": "assistant", "content": ""},
                {"role": "user", "content": [{"type": "text", "text": ""}]},
                {"role": "tool", "toolCallId": "x", "content": ""},
            ]),
            128_000,
            2048,
        );
        assert_eq!(compiled, [ChatMessage::user(" "), ChatMessage::user("[tool_result x]")]);
    }

    struct Keep(usize, Mutex<Vec<Budget>>);
    impl Compactor for Keep {
        fn compact(&self, messages: &[ChatMessage], budget: Budget) -> Option<Vec<ChatMessage>> {
            self.1.lock().unwrap().push(budget);
            (self.0 < messages.len()).then(|| messages[messages.len() - self.0..].to_vec())
        }
    }

    #[test]
    fn a_compactor_may_shorten_the_history() {
        let compactor = Keep(1, Mutex::default());
        let options = CompileOptions { context_length: 128_000, max_tokens: 2048, compactor: Some(&compactor), ..Default::default() };
        let input = messages(json!([{"role": "user", "content": "a"}, {"role": "assistant", "content": "b"}, {"role": "user", "content": "c"}]));
        assert_eq!(compile_chat_messages(input, options).unwrap(), [ChatMessage::user("c")]);
        let budget = Budget { context_length: 128_000, max_tokens: 2048, tool_tokens: 0, safety_buffer: 350 };
        assert_eq!(*compactor.1.lock().unwrap(), [budget]);
    }

    #[test]
    fn protected_text_survives_the_last_cut() {
        let mut input = vec![
            json!({"role": "system", "content": "Default rules\nverifyCommand: make"}),
            json!({"role": "user", "content": "## Last Build Errors\nmm/filemap.c:42:5: error: implicit declaration of function 'copy_to_user'"}),
        ];
        for i in 0..14 {
            input.push(json!({"role": "user", "content": format!("filler {i} ").repeat(40)}));
            input.push(json!({"role": "assistant", "content": format!("ack {i} ").repeat(40)}));
        }
        input.push(json!({"role": "user", "content": "what failed?"}));
        let compiled = compile(Value::Array(input), 1500, 500);
        let joined: String = compiled.iter().map(|message| render(message).into_owned()).collect();
        assert!(joined.contains("copy_to_user") && joined.contains("verifyCommand: make") && joined.contains("what failed?"));
    }

    /// Histories compiled by the TypeScript version, with compaction left out.
    #[test]
    fn histories_compile_as_in_the_typescript_version() {
        let fixture: Vec<Value> = serde_json::from_str(include_str!("../../fixtures/compile.json")).unwrap();
        for (at, case) in fixture.iter().enumerate() {
            let tools: Vec<Tool> = serde_json::from_value(case["tools"].clone()).unwrap();
            let options = CompileOptions {
                context_length: case["contextLength"].as_u64().unwrap(),
                max_tokens: case["maxTokens"].as_u64().unwrap(),
                supports_images: case["images"].as_bool().unwrap(),
                tools: &tools,
                system_message: case["systemMessage"].as_str(),
                compactor: None,
            };
            match compile_chat_messages(messages(case["messages"].clone()), options) {
                Ok(compiled) => assert_eq!(serde_json::to_value(compiled).unwrap(), case["compiled"], "case {at}"),
                Err(error) => assert_eq!(case["error"], error.to_string(), "case {at}"),
            }
        }
    }

    #[test]
    fn an_answer_needs_room() {
        let error = compile_chat_messages(Vec::new(), CompileOptions { context_length: 2000, max_tokens: 1800, ..Default::default() }).unwrap_err();
        assert!(error.to_string().starts_with("maxTokens (1800) is too close to contextLength (2000)"));
        let unlimited = CompileOptions { context_length: crate::constants::UNLIMITED_CONTEXT, max_tokens: 1800, ..Default::default() };
        assert_eq!(compile_chat_messages(vec![ChatMessage::user("x")], unlimited).unwrap(), [ChatMessage::user("x")]);
    }
}
