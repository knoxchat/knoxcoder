// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The messages of the chat as a session file has them and back (`historyFromRaw`).

use knox_types::{
    AssistantMessage, ChatHistoryItem, ChatMessage, ChatRole, ContextItem, ContextItemId, ContextItemUriType, FunctionCall, FunctionCallDelta, FunctionTag,
    MessageContent, MessagePart, Reasoning, ThinkingMessage, ToolCallDelta, ToolCallState, ToolStatus,
};
use knox_util::crypto::uuid;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::input::Doc;
use crate::state::{AttachedContext, HistoryItem, ToolCall, ToolOutputItem};
use crate::stream_text::message_text;
use crate::tools::ask_user;
use crate::tools::names::is_ask_user;
use crate::{json, tools, transcript};

fn arguments(call: &ToolCall) -> String {
    if call.arguments.is_empty() { "{}".into() } else { call.arguments.clone() }
}

/// The calls that can go to a model: those that have a name already.
pub(crate) fn named_calls(item: &HistoryItem) -> impl Iterator<Item = &ToolCall> {
    item.tool_calls.iter().filter(|call| !call.name.is_empty())
}

pub(crate) fn assistant(item: &HistoryItem) -> ChatMessage {
    let calls: Vec<_> = named_calls(item)
        .map(|call| ToolCallDelta {
            id: Some(call.id.clone()),
            kind: Some(FunctionTag::Function),
            index: None,
            function: Some(FunctionCallDelta { name: Some(call.name.clone()), arguments: Some(arguments(call)) }),
        })
        .collect();
    ChatMessage::Assistant(AssistantMessage {
        content: item.content.as_str().into(),
        tool_calls: Some(calls).filter(|calls| !calls.is_empty()),
        ..Default::default()
    })
}

pub(crate) fn call_state(call: &ToolCall) -> ToolCallState {
    ToolCallState {
        tool_call_id: call.id.clone(),
        tool_call: knox_types::ToolCall {
            id: call.id.clone(),
            kind: FunctionTag::Function,
            function: FunctionCall { name: call.name.clone(), arguments: arguments(call) },
        },
        status: call.status,
        parsed_args: Value::Object(call.parsed_args.clone()),
        output: None,
    }
}

pub(crate) fn context_items(item: &HistoryItem) -> Vec<ContextItem> {
    let items = item.context_items.iter().enumerate();
    items
        .map(|(index, context)| ContextItem {
            id: Some(ContextItemId { provider_title: context.provider.clone().unwrap_or_else(|| "context".into()), item_id: format!("{}:{index}", item.id) }),
            ..ContextItem::new(&context.name, context.description.as_ref().unwrap_or(&context.name), &context.content)
        })
        .collect()
}

/// For the session file.
pub fn to_session(item: &HistoryItem) -> ChatHistoryItem {
    let message = match item.role {
        ChatRole::User => ChatMessage::user(item.content.as_str()),
        ChatRole::Assistant | ChatRole::System => assistant(item),
        ChatRole::Thinking => {
            let thinking = item.thinking.as_ref().filter(|_| item.content.is_empty()).unwrap_or(&item.content);
            ChatMessage::Thinking(ThinkingMessage {
                content: thinking.as_str().into(),
                signature: item.thinking_signature.clone(),
                redacted_thinking: item.redacted_thinking.clone(),
                tool_calls: None,
            })
        }
        ChatRole::Tool => ChatMessage::tool("", &item.content),
    };
    let output = |call: &ToolCall| {
        let items = call.output_items.iter();
        items
            .map(|item| ContextItem::new(item.name.clone().unwrap_or_default(), item.description.clone().unwrap_or_default(), &item.content))
            .collect::<Vec<_>>()
    };
    let states: Vec<_> =
        named_calls(item).map(|call| ToolCallState { output: Some(output(call)).filter(|items| !items.is_empty()), ..call_state(call) }).collect();
    ChatHistoryItem {
        context_items: context_items(item),
        editor_state: item.input_doc.as_ref().and_then(|doc| serde_json::to_value(doc).ok()),
        prompt_logs: Some(item.prompt_logs.clone()).filter(|logs| !logs.is_empty()),
        tool_call_states: Some(states).filter(|states| !states.is_empty()),
        reasoning: item.thinking.as_ref().filter(|text| !text.is_empty()).map(|text| Reasoning {
            active: item.thinking_active,
            text: text.clone(),
            start_at: item.thinking_start_at.unwrap_or(0) as f64,
            end_at: item.thinking_end_at.map(|at| at as f64),
        }),
        // Else the reply has no Restore button the next time. 2.x reads it, but did not save it.
        extra: item.checkpoint_id.iter().map(|id| ("checkpointId".into(), id.as_str().into())).collect(),
        ..ChatHistoryItem::new(message)
    }
}

/// Output of a tool as the view keeps it.
pub fn output_item(item: ContextItem) -> ToolOutputItem {
    ToolOutputItem {
        name: Some(item.name).filter(|name| !name.is_empty()),
        description: Some(item.description).filter(|text| !text.is_empty()),
        content: item.content,
    }
}

/// A context item that a provider answered with, or that a session has.
pub fn attached(item: ContextItem) -> AttachedContext {
    let (uri, url) = match item.uri {
        Some(uri) if uri.kind == ContextItemUriType::Url => (None, Some(uri.value)),
        uri => (uri.map(|uri| uri.value), None),
    };
    AttachedContext {
        name: item.name,
        content: item.content,
        provider: item.id.map(|id| id.provider_title).filter(|provider| !provider.is_empty()),
        description: Some(item.description).filter(|text| !text.is_empty()),
        uri,
        url,
        icon: item.icon,
        hidden: item.hidden.unwrap_or(false),
    }
}

fn from_state(state: ToolCallState) -> ToolCall {
    let function = state.tool_call.function;
    let id = [state.tool_call_id, state.tool_call.id].into_iter().find(|id| !id.is_empty()).unwrap_or_else(uuid);
    let name = if function.name.is_empty() { "tool".to_string() } else { function.name };
    let parsed_args = match state.parsed_args {
        Value::Object(args) => args,
        _ => json::parse_args(&function.arguments),
    };
    let answers = parsed_args.get("answers").and_then(|answers| serde_json::from_value(answers.clone()).ok());
    let mut call = ToolCall {
        output_items: state.output.unwrap_or_default().into_iter().map(output_item).collect(),
        questions: if is_ask_user(&name) { ask_user::parse_args(&parsed_args) } else { Vec::new() },
        parsed_args,
        answers,
        ..ToolCall::new(id, name, function.arguments, state.status)
    };
    call.output = Some(transcript::cap_output(&tools::output::text(&call)).to_string()).filter(|text| !text.is_empty());
    call
}

/// A call of a message whose states are not saved: an old session.
fn from_delta(delta: ToolCallDelta) -> ToolCall {
    let function = delta.function.unwrap_or_default();
    let tool_call = knox_types::ToolCall {
        id: delta.id.unwrap_or_default(),
        kind: FunctionTag::Function,
        function: FunctionCall { name: function.name.unwrap_or_default(), arguments: function.arguments.unwrap_or_default() },
    };
    from_state(ToolCallState { tool_call_id: String::new(), tool_call, status: ToolStatus::Done, parsed_args: Value::Null, output: None })
}

fn images(content: &MessageContent) -> Vec<String> {
    let MessageContent::Parts(parts) = content else { return Vec::new() };
    let urls = parts.iter().filter_map(|part| match part {
        MessagePart::ImageUrl { image_url } => Some(image_url.url.clone()),
        MessagePart::Text { .. } => None,
    });
    urls.collect()
}

/// A field that some version of KnoxCoder wrote next to the message.
fn extra<T: DeserializeOwned>(extra: &mut Map<String, Value>, key: &str) -> Option<T> {
    extra.remove(key).and_then(|value| serde_json::from_value(value).ok())
}

/// A message of a session file, that has the place `index` in it.
pub fn from_session(mut item: ChatHistoryItem, index: usize) -> HistoryItem {
    let role = item.message.role();
    let (content, reasoning, signature, redacted) = match &item.message {
        ChatMessage::User { content } => (content.clone(), None, None, None),
        ChatMessage::Assistant(reply) => (reply.content.clone(), reply.reasoning.clone(), None, None),
        ChatMessage::Thinking(thinking) => (thinking.content.clone(), None, thinking.signature.clone(), thinking.redacted_thinking.clone()),
        ChatMessage::System { content } => (content.as_str().into(), None, None, None),
        ChatMessage::Tool(result) => (result.content.as_str().into(), None, None, None),
    };
    let states = item.tool_call_state.take().into_iter().chain(item.tool_call_states.take().unwrap_or_default());
    // The one that waits is in the list too.
    let mut calls: Vec<ToolCall> = Vec::new();
    for call in states.map(from_state) {
        if calls.iter().all(|other| other.id != call.id) {
            calls.push(call);
        }
    }
    if calls.is_empty() {
        calls = item.message.tool_calls().iter().cloned().map(from_delta).collect();
    }
    let text = message_text(&content);
    let saved_doc = item.editor_state.take().and_then(|state| serde_json::from_value::<Doc>(state).ok());
    let mut images = images(&content);
    if images.is_empty() {
        images = extra(&mut item.extra, "images").unwrap_or_default();
    }
    let more = &mut item.extra;
    HistoryItem {
        id: extra(more, "id").unwrap_or_else(|| format!("m-{index}")),
        thinking: item.reasoning.as_ref().map(|it| it.text.clone()).or_else(|| extra(more, "thinking")).or(reasoning).filter(|text| !text.is_empty()),
        thinking_start_at: extra(more, "thinkingStartAt").or(item.reasoning.as_ref().map(|it| it.start_at as i64)),
        thinking_end_at: extra(more, "thinkingEndAt").or(item.reasoning.as_ref().and_then(|it| it.end_at).map(|at| at as i64)),
        redacted_thinking: extra(more, "redactedThinking").or(redacted),
        thinking_signature: extra(more, "thinkingSignature").or(signature),
        tool_calls: calls,
        images,
        input_doc: saved_doc.or_else(|| (!text.is_empty()).then(|| Doc::from_text(&text))),
        context_items: std::mem::take(&mut item.context_items).into_iter().map(attached).collect(),
        created_at: extra(more, "createdAt"),
        checkpoint_id: extra(more, "checkpointId"),
        prompt_logs: item.prompt_logs.take().unwrap_or_default(),
        hold: extra(more, "hold"),
        ..HistoryItem::new(role, text)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn saved_like_a_session_of_2x() {
        let mut call = ToolCall::new("c1", "builtin_read_file", r#"{"filepath":"a.ts"}"#, ToolStatus::Done);
        call.parsed_args = json::parse_args(&call.arguments);
        call.output_items = vec![ToolOutputItem { name: Some("a.ts".into()), description: None, content: "file body".into() }];
        let nameless = ToolCall::new("c2", "", "", ToolStatus::Generating);
        let reply = HistoryItem {
            id: "a".into(),
            tool_calls: vec![call, nameless],
            thinking: Some("hm".into()),
            thinking_start_at: Some(5),
            ..HistoryItem::new(ChatRole::Assistant, "")
        };
        let context = AttachedContext { name: "a.ts".into(), content: "code".into(), provider: Some("file".into()), ..Default::default() };
        let user = HistoryItem { id: "u".into(), context_items: vec![context], ..HistoryItem::new(ChatRole::User, "hi") };
        assert_eq!(
            serde_json::to_value(to_session(&user)).unwrap(),
            json!({
                "message": {"role": "user", "content": "hi"},
                "contextItems": [{"content": "code", "name": "a.ts", "description": "a.ts", "id": {"providerTitle": "file", "itemId": "u:0"}}],
            })
        );
        let function = json!({"name": "builtin_read_file", "arguments": "{\"filepath\":\"a.ts\"}"});
        assert_eq!(
            serde_json::to_value(to_session(&reply)).unwrap(),
            json!({
                "message": {"role": "assistant", "content": "", "toolCalls": [{"id": "c1", "type": "function", "function": function}]},
                "contextItems": [],
                "toolCallStates": [{
                    "toolCallId": "c1", "status": "done", "toolCall": {"id": "c1", "type": "function", "function": function},
                    "parsedArgs": {"filepath": "a.ts"}, "output": [{"content": "file body", "name": "a.ts", "description": ""}],
                }],
                "reasoning": {"active": false, "text": "hm", "startAt": 5.0},
            })
        );
        let back = from_session(to_session(&reply), 3);
        assert_eq!((back.id.as_str(), back.thinking.as_deref(), back.tool_calls.len()), ("m-3", Some("hm"), 1));
        assert_eq!((back.tool_calls[0].output.as_deref(), back.tool_calls[0].status), (Some("file body"), ToolStatus::Done));
        let kept = HistoryItem { checkpoint_id: Some("cp-1".into()), ..reply };
        assert_eq!(from_session(to_session(&kept), 3).checkpoint_id.as_deref(), Some("cp-1"));
    }

    #[test]
    fn reads_older_sessions() {
        let read = |raw: Value| from_session(serde_json::from_value(raw).unwrap(), 0);
        let user = read(json!({
            "message": {"role": "user", "content": [{"type": "text", "text": "see"}, {"type": "imageUrl", "imageUrl": {"url": "data:x"}}]},
            "contextItems": [{"content": "", "name": "web", "description": "", "uri": {"type": "url", "value": "https://a"}}], "createdAt": "2026-01-01",
        }));
        assert_eq!((user.content.as_str(), user.images.as_slice(), user.created_at.as_deref()), ("see", ["data:x".to_string()].as_slice(), Some("2026-01-01")));
        assert_eq!((user.context_items[0].url.as_deref(), user.input_doc), (Some("https://a"), Some(Doc::from_text("see"))));
        let ask = json!({"id": "q", "type": "function", "function": {"name": "builtin_ask_user", "arguments": "{\"questions\":[{\"id\":\"q1\",\"prompt\":\"Pick?\",\"options\":[\"a\"]}]}"}});
        let reply = read(json!({"message": {"role": "assistant", "content": "", "toolCalls": [ask]}, "hold": {"kind": "plan", "remaining": 2}}));
        assert_eq!((reply.tool_calls[0].status, reply.tool_calls[0].questions[0].prompt.as_str()), (ToolStatus::Done, "Pick?"));
        assert_eq!(reply.hold, Some(knox_types::protocol::events::Hold::Plan { remaining: 2 }));
        // Both fields hold the call that was waiting.
        let state = json!({"toolCallId": "q", "toolCall": ask, "status": "generated", "parsedArgs": {}});
        let waiting = read(json!({"message": {"role": "assistant", "content": ""}, "toolCallState": state, "toolCallStates": [state]}));
        assert_eq!(waiting.tool_calls.len(), 1);
    }
}
