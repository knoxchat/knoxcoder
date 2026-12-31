// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Keeps tool calls and their results in pairs. OpenAI-compatible APIs reject an assistant `tool_calls` message unless
//! every id has a following `role: tool` result; compaction, cancelling and stream errors can break the pairs.

use super::content::render;
use knox_types::{AssistantMessage, ChatMessage, FunctionCallDelta, FunctionTag, ToolCallDelta, ToolResultMessage};
use knox_util::js;

pub const MISSING_TOOL_RESULT: &str = "This tool call did not produce a result. Continue with another approach.";

/// The first `max` characters of a tool name with everything but ASCII letters, digits and `_` replaced.
pub(crate) fn id_part(name: &str, max: usize) -> String {
    name.encode_utf16().take(max).map(|unit| char::from_u32(unit.into()).filter(|c| c.is_ascii_alphanumeric()).unwrap_or('_')).collect()
}

fn trimmed_id(call: &ToolCallDelta) -> Option<&str> {
    call.id.as_deref().map(js::trim).filter(|id| !id.is_empty())
}

/// Fills in missing results and rewrites results without a call as user messages. When the assistant left out the ids,
/// the results that follow are paired in order, so that no new id is made that the stored results do not have.
pub fn heal_tool_calls(messages: Vec<ChatMessage>) -> Vec<ChatMessage> {
    let mut out = Vec::with_capacity(messages.len());
    let mut messages = messages.into_iter().peekable();
    while let Some(message) = messages.next() {
        match message {
            ChatMessage::Assistant(assistant) if assistant.tool_calls.as_ref().is_some_and(|calls| !calls.is_empty()) => {
                let (mut results, mut skipped) = (Vec::new(), Vec::new());
                while let Some(next) = messages.next_if(|next| matches!(next, ChatMessage::Tool(_) | ChatMessage::Thinking(_))) {
                    match next {
                        ChatMessage::Tool(result) => results.push(Some(result)),
                        other => skipped.push(other),
                    }
                }
                pair(assistant, results, skipped, &mut out);
            }
            ChatMessage::Tool(result) => out.push(result_as_user(&result)),
            other => out.push(other),
        }
    }
    out
}

fn pair(mut assistant: AssistantMessage, mut results: Vec<Option<ToolResultMessage>>, skipped: Vec<ChatMessage>, out: &mut Vec<ChatMessage>) {
    let calls: Vec<(usize, String, ToolCallDelta)> = assistant
        .tool_calls
        .take()
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .filter_map(|(index, call)| {
            let name = js::trim(call.function.as_ref()?.name.as_deref()?).to_string();
            (!name.is_empty()).then_some((index, name, call))
        })
        .collect();
    if calls.is_empty() {
        out.push(ChatMessage::Assistant(assistant));
        out.extend(results.iter().flatten().map(result_as_user));
        out.extend(skipped);
        return;
    }

    // Results that name their call first, so that a call without an id cannot take one of them.
    let mut matched: Vec<Option<ToolResultMessage>> = calls
        .iter()
        .map(|(_, _, call)| {
            let id = trimmed_id(call)?;
            results.iter_mut().find(|result| result.as_ref().is_some_and(|result| result.tool_call_id == id))?.take()
        })
        .collect();
    let mut paired = Vec::with_capacity(calls.len());
    let mut normalized = Vec::with_capacity(calls.len());
    for ((index, name, call), matched) in calls.into_iter().zip(&mut matched) {
        let own = trimmed_id(&call).map(str::to_string);
        let result = matched.take().or_else(|| if own.is_none() { results.iter_mut().find(|result| result.is_some())?.take() } else { None });
        let id = own
            .or_else(|| result.as_ref().map(|result| result.tool_call_id.clone()).filter(|id| !id.is_empty()))
            .unwrap_or_else(|| format!("call_heal_{index}_{}", id_part(&name, 32)));
        let arguments = call.function.and_then(|function| function.arguments).filter(|arguments| !arguments.is_empty()).unwrap_or_else(|| "{}".into());
        normalized.push(ToolCallDelta {
            id: Some(id.clone()),
            kind: Some(FunctionTag::Function),
            index: call.index,
            function: Some(FunctionCallDelta { name: Some(name), arguments: Some(arguments) }),
        });
        paired.push(ChatMessage::tool(id, result.map_or_else(|| MISSING_TOOL_RESULT.into(), |result| result.content)));
    }
    assistant.tool_calls = Some(normalized);
    out.push(ChatMessage::Assistant(assistant));
    out.extend(paired);
    out.extend(skipped);
    out.extend(results.iter().flatten().map(result_as_user));
}

fn result_as_user(result: &ToolResultMessage) -> ChatMessage {
    let id = if result.tool_call_id.is_empty() { String::new() } else { format!(" {}", result.tool_call_id) };
    ChatMessage::user(js::trim(&format!("[tool_result{id}]\n{}", result.content)))
}

/// Removes the oldest message, an assistant's tool calls together with their results (`shiftChatHistoryMessage`).
pub fn shift_oldest(history: &mut Vec<ChatMessage>) -> Vec<ChatMessage> {
    let Some(first) = history.first() else { return Vec::new() };
    let mut count = 1;
    if let ChatMessage::Assistant(assistant) = first {
        let ids: Vec<&str> = assistant.tool_calls.iter().flatten().filter_map(|call| call.id.as_deref()).filter(|id| !id.is_empty()).collect();
        count += history[1..].iter().take_while(|message| matches!(message, ChatMessage::Tool(result) if ids.contains(&result.tool_call_id.as_str()))).count();
    }
    history.drain(..count).collect()
}

/// Whether two messages must stay as they are: tool calls and their results.
pub(crate) fn is_atomic(message: &ChatMessage) -> bool {
    matches!(message, ChatMessage::Tool(_)) || matches!(message, ChatMessage::Assistant(AssistantMessage { tool_calls: Some(_), .. }))
}

/// The first 100 characters of a message, for a history that does not fit.
pub(crate) fn summary(message: &ChatMessage) -> String {
    format!("{}...", js::truncate(&render(message), 100))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn heal(messages: Value) -> Value {
        serde_json::to_value(heal_tool_calls(serde_json::from_value(messages).unwrap())).unwrap()
    }

    fn call(id: Option<&str>, name: &str) -> Value {
        let mut call = json!({"type": "function", "function": {"name": name, "arguments": "{}"}});
        if let Some(id) = id {
            call["id"] = json!(id);
        }
        call
    }

    #[test]
    fn every_call_gets_a_result() {
        let healed = heal(json!([
            {"role": "user", "content": "read it"},
            {"role": "assistant", "content": "working", "toolCalls": [call(Some("c1"), "builtin_read_file"), call(Some("c2"), "builtin_read_file")]},
            {"role": "tool", "toolCallId": "c1", "content": "file body"},
        ]));
        assert_eq!(healed[2], json!({"role": "tool", "toolCallId": "c1", "content": "file body"}));
        assert_eq!(healed[3], json!({"role": "tool", "toolCallId": "c2", "content": MISSING_TOOL_RESULT}));
    }

    #[test]
    fn a_result_without_a_call_becomes_a_user_message() {
        let healed = heal(json!([{"role": "user", "content": "hi"}, {"role": "tool", "toolCallId": "orphan", "content": "error: copy_to_user"}]));
        assert_eq!(healed[1], json!({"role": "user", "content": "[tool_result orphan]\nerror: copy_to_user"}));
    }

    #[test]
    fn missing_ids_are_made_or_taken_from_the_results() {
        let assistant = json!({"role": "assistant", "content": "", "toolCalls": [call(None, "builtin_glob")]});
        let healed = heal(json!([assistant]));
        assert_eq!(healed[0]["toolCalls"][0]["id"], "call_heal_0_builtin_glob");
        assert_eq!(healed[1]["toolCallId"], "call_heal_0_builtin_glob");

        let healed = heal(json!([assistant, {"role": "tool", "toolCallId": "stored-id", "content": "Cargo.toml"}]));
        assert_eq!(healed[0]["toolCalls"][0]["id"], "stored-id");
        assert_eq!(healed[1], json!({"role": "tool", "toolCallId": "stored-id", "content": "Cargo.toml"}));
    }

    #[test]
    fn a_call_goes_with_its_results() {
        let mut history: Vec<ChatMessage> = serde_json::from_value(json!([
            {"role": "assistant", "content": "working", "toolCalls": [call(Some("c1"), "builtin_read_file")]},
            {"role": "tool", "toolCallId": "c1", "content": "ok"},
            {"role": "user", "content": "next"},
        ]))
        .unwrap();
        assert_eq!(shift_oldest(&mut history).len(), 2);
        assert_eq!(history, [ChatMessage::user("next")]);
        assert_eq!(shift_oldest(&mut history).len(), 1);
        assert!(shift_oldest(&mut history).is_empty());
    }
}
