// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! From the history of a chat to the messages for a model (`core/llm/constructMessages.ts`). The rules of the configuration
//! come in later, in [`compile`](super::compile).

use super::content::{join_text, set_text};
use super::system_prompt::SystemPrompt;
use crate::text_tools::hydrate;
use knox_types::{AssistantMessage, ChatHistoryItem, ChatMessage, MessageContent, MessagePart, ToolStatus};

const CANCELED: &str = "This tool call was cancelled by the user. You should clarify next steps, as they don't wish for you to use this tool.";

/// What the agent adds to a turn, already cut to its budget (`applyTurnBudget`).
#[derive(Clone, Debug, Default)]
pub struct Injects {
    /// The same bytes on every turn (codebase card, language policy): in front, where the provider caches them.
    pub stable: Vec<String>,
    /// New on every turn (turn context, plan, serial output): last, so that they do not invalidate that prefix (K-030).
    pub volatile: Vec<String>,
}

pub fn construct_messages(history: &[ChatHistoryItem], prompt: &SystemPrompt, injects: Injects) -> Vec<ChatMessage> {
    let history = history.iter().filter(|item| !matches!(item.message, ChatMessage::System { .. })).map(message);
    let stable = injects.stable.into_iter().map(ChatMessage::system);
    let volatile = injects.volatile.into_iter().map(ChatMessage::system);
    [ChatMessage::system(prompt.build())].into_iter().chain(stable).chain(history).chain(volatile).collect()
}

fn message(item: &ChatHistoryItem) -> ChatMessage {
    match &item.message {
        ChatMessage::User { content } => {
            let mut parts: Vec<MessagePart> = item.context_items.iter().map(|context| MessagePart::Text { text: format!("{}\n", context.content) }).collect();
            match content {
                MessageContent::Text(text) => parts.push(MessagePart::Text { text: text.clone() }),
                MessageContent::Parts(own) => parts.extend(own.iter().cloned()),
            }
            ChatMessage::User { content: MessageContent::Parts(parts) }
        }
        message if is_canceled(item) => {
            let mut message = message.clone();
            set_text(&mut message, CANCELED.into());
            message
        }
        ChatMessage::Assistant(assistant) => {
            // Markup that a model wrote as text must not be shown to it again as an example.
            let text = match &assistant.content {
                MessageContent::Text(text) => text.clone(),
                MessageContent::Parts(parts) => join_text(parts, ""),
            };
            let (content, calls) = hydrate(&text, assistant.tool_calls.clone().unwrap_or_default());
            ChatMessage::Assistant(AssistantMessage { content: content.into(), tool_calls: (!calls.is_empty()).then_some(calls), ..assistant.clone() })
        }
        message => message.clone(),
    }
}

/// Every tool call of the turn was canceled, not just one of several.
fn is_canceled(item: &ChatHistoryItem) -> bool {
    let states = item.tool_call_states.as_deref().filter(|states| !states.is_empty()).or(item.tool_call_state.as_slice().get(..));
    states.is_some_and(|states| !states.is_empty() && states.iter().all(|state| state.status == ToolStatus::Canceled))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messages::content::render;
    use serde_json::{Value, json};

    fn construct(history: Value, injects: Injects) -> Vec<ChatMessage> {
        let history: Vec<ChatHistoryItem> = serde_json::from_value(history).unwrap();
        construct_messages(&history, &SystemPrompt::default(), injects)
    }

    fn assistant(content: &str) -> ChatMessage {
        construct(json!([{"message": {"role": "assistant", "content": content}, "contextItems": []}]), Injects::default()).remove(1)
    }

    #[test]
    fn what_changes_with_the_turn_comes_last() {
        let history = json!([
            {"message": {"role": "system", "content": "old"}, "contextItems": []},
            {"message": {"role": "user", "content": "hello"}, "contextItems": [{"name": "a.rs", "description": "", "content": "fn a() {}"}]},
        ]);
        let messages = construct(history, Injects { stable: vec!["card".into()], volatile: vec!["turn".into(), "plan".into()] });
        let texts: Vec<_> = messages[1..].iter().map(|message| render(message).into_owned()).collect();
        assert_eq!(texts, ["card", "fn a() {}\n\nhello", "turn", "plan"]);
        let ChatMessage::User { content: MessageContent::Parts(parts) } = &messages[2] else { panic!("{messages:?}") };
        assert_eq!(parts.len(), 2);
    }

    #[test]
    fn markup_that_leaked_into_an_answer_is_not_shown_again() {
        assert_eq!(
            assistant("Let me inspect the runner first.\n<budget:token_budget>200000</budget:token_budget>"),
            ChatMessage::assistant("Let me inspect the runner first.")
        );
        for bar in ["| | DSML | |", "\u{ff5c}DSML\u{ff5c}", "| DSML |"] {
            let leaked = format!(
                "Let me look:\n<{bar}tool_calls>\n<{bar}invoke name=\"builtin_glob\">\n<{bar}parameter name=\"pattern\" string=\"true\">**/Cargo.toml</{bar}parameter>\n</{bar}invoke>\n</{bar}tool_calls>"
            );
            let message = assistant(&leaked);
            assert_eq!(render(&message), "Let me look:", "{bar}");
            assert_eq!(message.tool_calls()[0].function.as_ref().unwrap().name.as_deref(), Some("builtin_glob"));
        }
    }

    #[test]
    fn a_turn_is_canceled_when_all_its_calls_are() {
        let state = |id: &str, status: &str| json!({"toolCallId": id, "status": status, "parsedArgs": {}, "toolCall": {"id": id, "type": "function", "function": {"name": "builtin_read_file", "arguments": "{}"}}});
        let turn = |states: Value, primary: Value| {
            let item = json!({"message": {"role": "assistant", "content": "working", "toolCalls": []}, "contextItems": [], "toolCallState": primary, "toolCallStates": states});
            render(&construct(json!([item]), Injects::default())[1]).into_owned()
        };
        let (canceled, done) = (state("a", "canceled"), state("b", "done"));
        assert_eq!(turn(json!([canceled, done]), canceled.clone()), "working");
        assert_eq!(turn(json!([canceled]), canceled.clone()), CANCELED);
        assert_eq!(turn(Value::Null, canceled), CANCELED);
        assert_eq!(turn(json!([]), Value::Null), "working");
    }
}
