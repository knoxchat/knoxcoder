// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Requests and answers in the shape of the OpenAI API (`core/llm/openaiTypeConverters.ts`), cache breakpoints and
//! reported usage (`core/llm/promptCache.ts`, K-030).

use crate::catalog::{effort, number};
use crate::http::truthy;
use crate::messages::content::{join_text, parts, text_of};
use crate::messages::heal::{heal_tool_calls, id_part};
use crate::messages::markers::is_memory_block;
use anyhow::{Result, anyhow};
use knox_types::{
    AssistantMessage, ChatMessage, CompletionOptions, FunctionCallDelta, FunctionTag, MessageContent, MessagePart, PromptUsage, Tool, ToolCallDelta,
};
use knox_util::js;
use serde_json::{Map, Value, json};

pub type Body = Map<String, Value>;

/// Sets a field that has a value; the others are left out, as `undefined` was.
pub(super) fn set(body: &mut Body, name: &str, value: Option<impl serde::Serialize>) -> Result<()> {
    if let Some(value) = value {
        body.insert(name.into(), serde_json::to_value(value)?);
    }
    Ok(())
}

fn text_part(text: &str) -> Value {
    json!({"type": "text", "text": text})
}

/// Empty text goes out as a space, because some providers refuse an empty message.
fn or_space(text: String) -> String {
    if text.is_empty() { " ".into() } else { text }
}

fn chat_message(message: &ChatMessage) -> Value {
    match message {
        ChatMessage::Tool(result) => json!({"role": "tool", "content": result.content, "tool_call_id": result.tool_call_id}),
        ChatMessage::System { content } => json!({"role": "system", "content": content}),
        ChatMessage::Assistant(assistant) => {
            let content = match &assistant.content {
                MessageContent::Text(text) => or_space(text.clone()).into(),
                MessageContent::Parts(parts) => parts
                    .iter()
                    .filter_map(|part| match part {
                        MessagePart::Text { text } => Some(text_part(text)),
                        MessagePart::ImageUrl { .. } => None,
                    })
                    .collect::<Value>(),
            };
            let mut out = json!({"role": "assistant", "content": content});
            let calls: Vec<Value> =
                message.tool_calls().iter().filter_map(named).enumerate().map(|(index, (call, name))| tool_call(call, name, index)).collect();
            if !calls.is_empty() {
                out["tool_calls"] = calls.into();
            }
            out
        }
        ChatMessage::User { .. } | ChatMessage::Thinking(_) => json!({"role": "user", "content": user_content(message)}),
    }
}

fn named(call: &ToolCallDelta) -> Option<(&ToolCallDelta, &str)> {
    let name = call.function.as_ref()?.name.as_deref().filter(|name| !name.is_empty())?;
    Some((call, name))
}

fn tool_call(call: &ToolCallDelta, name: &str, index: usize) -> Value {
    let id = call.id.as_deref().map(js::trim).filter(|id| !id.is_empty()).map_or_else(|| format!("call_{index}_{}", id_part(name, 24)), str::to_string);
    let arguments = call.function.as_ref().and_then(|function| function.arguments.as_deref()).filter(|arguments| !arguments.is_empty()).unwrap_or("{}");
    json!({"id": id, "type": "function", "function": {"name": name, "arguments": arguments}})
}

/// Parts only where there is an image: servers that are merely compatible with OpenAI may not know them.
fn user_content(message: &ChatMessage) -> Value {
    let Some(parts) = parts(message) else {
        return match message {
            ChatMessage::User { content } => text_of(content).into(),
            ChatMessage::Thinking(thinking) => text_of(&thinking.content).into(),
            _ => Value::Null,
        };
    };
    if !parts.iter().any(|part| matches!(part, MessagePart::ImageUrl { .. })) {
        return or_space(join_text(parts, "")).into();
    }
    parts
        .iter()
        .map(|part| match part {
            MessagePart::Text { text } => text_part(text),
            MessagePart::ImageUrl { image_url } => json!({"type": "image_url", "image_url": {"url": image_url.url, "detail": "auto"}}),
        })
        .collect()
}

fn tool(tool: &Tool) -> Result<Value> {
    Ok(json!({"type": "function", "function": serde_json::to_value(&tool.function)?}))
}

/// `toChatBody`.
pub fn chat_body(messages: Vec<ChatMessage>, options: &CompletionOptions) -> Result<Body> {
    let mut body = Body::new();
    body.insert("messages".into(), heal_tool_calls(messages).iter().map(chat_message).collect());
    set(&mut body, "model", options.model.as_ref())?;
    set(&mut body, "max_tokens", options.max_tokens)?;
    set(&mut body, "temperature", options.temperature)?;
    set(&mut body, "top_p", options.top_p)?;
    set(&mut body, "frequency_penalty", options.frequency_penalty)?;
    set(&mut body, "presence_penalty", options.presence_penalty)?;
    body.insert("stream".into(), options.stream.unwrap_or(true).into());
    set(&mut body, "stop", options.stop.as_ref())?;
    set(&mut body, "prediction", options.prediction.as_ref())?;
    set(&mut body, "tool_choice", options.tool_choice.as_ref())?;
    body.extend(effort::request_params(options.reasoning_effort.as_deref()).into_iter().map(|(name, value)| (name.into(), value.into())));
    set(&mut body, "web_search", options.web_search)?;
    if options.web_search == Some(true) {
        body.insert("web_search_options".into(), json!({"search_context_size": "medium"}));
    }
    if let Some(tools) = options.tools.as_ref().filter(|tools| !tools.is_empty()) {
        body.insert("tools".into(), tools.iter().map(tool).collect::<Result<_>>()?);
    }
    Ok(body)
}

fn string(value: &Value) -> Option<String> {
    value.as_str().map(str::to_string)
}

fn tool_calls(calls: &Value) -> Option<Vec<ToolCallDelta>> {
    let calls = calls.as_array().filter(|calls| !calls.is_empty())?;
    Some(
        calls
            .iter()
            .map(|call| ToolCallDelta {
                id: string(&call["id"]),
                kind: (call["type"] == "function").then_some(FunctionTag::Function),
                index: call["index"].as_u64().and_then(|index| u32::try_from(index).ok()),
                function: Some(FunctionCallDelta { name: string(&call["function"]["name"]), arguments: string(&call["function"]["arguments"]) }),
            })
            .collect(),
    )
}

/// `fromChatResponse`: the message of an answer that was not streamed.
pub fn from_response(response: &Value) -> Result<ChatMessage> {
    let message = response["choices"].get(0).and_then(|choice| choice.get("message")).ok_or_else(|| anyhow!("The model sent no message."))?;
    let mut calls = tool_calls(&message["tool_calls"]).unwrap_or_default();
    calls.retain(|call| call.kind.is_some());
    let content = message["content"].as_str().unwrap_or_default().into();
    Ok(ChatMessage::Assistant(AssistantMessage { content, tool_calls: (!calls.is_empty()).then_some(calls), ..Default::default() }))
}

/// `fromChatCompletionChunk`. Reasoning comes as `reasoning`, or `reasoning_content` from DeepSeek.
pub fn from_chunk(chunk: &Value) -> Option<ChatMessage> {
    let delta = &chunk["choices"][0]["delta"];
    let reasoning = if delta["reasoning"].is_null() { &delta["reasoning_content"] } else { &delta["reasoning"] };
    let message = AssistantMessage {
        content: delta["content"].as_str().unwrap_or_default().into(),
        reasoning: string(reasoning).filter(|text| !text.is_empty() && text != "null"),
        tool_calls: tool_calls(&delta["tool_calls"]),
        knox_ms_meta: chunk.get("knox_ms_meta").filter(|meta| truthy(meta)).cloned(),
    };
    (message != AssistantMessage::default()).then_some(ChatMessage::Assistant(message))
}

/// Models behind OpenRouter that cache only up to a `cache_control` breakpoint; the others cache a stable prefix.
pub fn needs_cache_breakpoints(model: &str) -> bool {
    let model = model.to_lowercase();
    model.starts_with("anthropic/") || model.starts_with("google/gemini")
}

/// Marks the first system message and the last two user messages, which is below the limit of four.
pub fn apply_cache_breakpoints(messages: &mut [Value]) {
    if let Some(first) = messages.iter_mut().find(|message| message["role"] == "system") {
        add_breakpoint(first);
    }
    // FIX-10: not on a memory block, which is new on every turn: nobody asks for a prefix that ends on it again.
    messages
        .iter_mut()
        .rev()
        .filter(|message| message["role"] == "user" && !is_memory_block(&text_of_json(&message["content"])))
        .take(2)
        .for_each(add_breakpoint);
}

fn text_of_json(content: &Value) -> String {
    match content {
        Value::Array(parts) => parts.iter().map(|part| part["text"].as_str().unwrap_or_default()).collect::<Vec<_>>().join("\n"),
        content => content.as_str().unwrap_or_default().into(),
    }
}

fn add_breakpoint(message: &mut Value) {
    let marker = json!({"type": "ephemeral"});
    match &mut message["content"] {
        Value::String(text) if !text.is_empty() => {
            let part = json!({"type": "text", "text": std::mem::take(text), "cache_control": marker});
            message["content"] = Value::Array(vec![part]);
        }
        Value::Array(parts) => {
            if let Some(part) = parts.iter_mut().rev().find(|part| part["type"] == "text") {
                part["cache_control"] = marker;
            }
        }
        _ => {}
    }
}

/// `extractUsage`: the counts of a `usage` object of OpenAI, OpenRouter, DeepSeek or Anthropic.
pub fn usage(reported: &Value) -> Option<PromptUsage> {
    let count = |paths: &[&str]| {
        let value = paths.iter().filter_map(|path| reported.pointer(path)).find(|value| !value.is_null())?;
        number(value).filter(|count| *count > 0.0).map(|count| count as u64)
    };
    let usage = PromptUsage {
        prompt_tokens: count(&["/prompt_tokens", "/input_tokens"]),
        completion_tokens: count(&["/completion_tokens", "/output_tokens"]),
        cache_read_tokens: count(&["/prompt_tokens_details/cached_tokens", "/cache_read_input_tokens", "/prompt_cache_hit_tokens"]),
        cache_write_tokens: count(&["/prompt_tokens_details/cache_write_tokens", "/cache_creation_input_tokens"]),
    };
    (usage.prompt_tokens.is_some() || usage.completion_tokens.is_some()).then_some(usage)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(messages: Value, options: Value) -> Value {
        Value::Object(chat_body(serde_json::from_value(messages).unwrap(), &serde_json::from_value(options).unwrap()).unwrap())
    }

    /// Bodies of the TypeScript version for the same messages and options, compared as text because the order counts.
    #[test]
    fn bodies_are_those_of_the_typescript_version() {
        let cases: Vec<Value> = serde_json::from_str(include_str!("../../fixtures/bodies.json")).unwrap();
        for case in &cases {
            assert_eq!(js::stringify(&body(case["messages"].clone(), case["options"].clone())).unwrap(), js::stringify(&case["body"]).unwrap());
        }
    }

    #[test]
    fn a_chunk_may_have_text_reasoning_and_calls_at_once() {
        let call = json!({"index": 0, "id": "call_1", "type": "function", "function": {"name": "builtin_glob", "arguments": "{}"}});
        let chunk = |delta: Value| from_chunk(&json!({"choices": [{"index": 0, "delta": delta, "finish_reason": null}]}));
        let message = chunk(json!({"content": "Let me run that.", "reasoning": "why", "tool_calls": [call]})).unwrap();
        assert_eq!(
            serde_json::to_value(&message).unwrap(),
            json!({"role": "assistant", "content": "Let me run that.", "toolCalls": [{"id": "call_1", "type": "function", "index": 0, "function": {"name": "builtin_glob", "arguments": "{}"}}], "reasoning": "why"})
        );
        assert_eq!(
            chunk(json!({"content": null, "reasoning_content": "r1"})).map(|message| serde_json::to_value(message).unwrap()["reasoning"].clone()),
            Some("r1".into())
        );
        for nothing in [json!({}), json!({"content": ""}), json!({"reasoning": "null"}), json!({"tool_calls": []})] {
            assert_eq!(chunk(nothing), None);
        }
        assert!(from_chunk(&json!({"choices": [], "usage": {}})).is_none());
        assert!(from_chunk(&json!({"knox_ms_meta": {"a": 1}})).is_some());
    }

    #[test]
    fn an_answer_in_one_piece_keeps_text_and_calls() {
        let call = json!({"id": "call_1", "type": "function", "function": {"name": "builtin_read_file", "arguments": "{}"}});
        let other = json!({"id": "x", "type": "custom", "custom": {}});
        let message = from_response(&json!({"choices": [{"message": {"content": "Working.", "tool_calls": [call, other]}}]})).unwrap();
        assert_eq!((message.tool_calls().len(), message.tool_calls()[0].id.as_deref()), (1, Some("call_1")));
        assert_eq!(from_response(&json!({"choices": [{"message": {"content": null}}]})).unwrap(), ChatMessage::assistant(""));
        assert!(from_response(&json!({"choices": []})).is_err());
    }

    #[test]
    fn breakpoints_go_on_the_stable_prefix_and_the_last_questions() {
        assert!(needs_cache_breakpoints("anthropic/claude-sonnet-5.5") && needs_cache_breakpoints("Google/Gemini-4-argon"));
        assert!(!needs_cache_breakpoints("openai/gpt-6-luna"));
        let memory = format!("{}\nnote\n{}", crate::messages::markers::MEMORY_BLOCK_OPEN, crate::messages::markers::MEMORY_BLOCK_CLOSE);
        let mut messages = [
            json!({"role": "system", "content": "stable"}),
            json!({"role": "system", "content": "plan"}),
            json!({"role": "user", "content": "u1"}),
            json!({"role": "assistant", "content": "a1"}),
            json!({"role": "user", "content": [{"type": "text", "text": "u2a"}, {"type": "text", "text": "u2b"}, {"type": "image_url", "image_url": {}}]}),
            json!({"role": "user", "content": memory}),
            json!({"role": "user", "content": "u3"}),
        ];
        let before = messages.clone();
        apply_cache_breakpoints(&mut messages);
        let marker = json!({"type": "ephemeral"});
        assert_eq!(messages[0], json!({"role": "system", "content": [{"type": "text", "text": "stable", "cache_control": marker}]}));
        assert_eq!((&messages[1..4], &messages[5]), (&before[1..4], &before[5]));
        assert_eq!(messages[4]["content"][1], json!({"type": "text", "text": "u2b", "cache_control": marker}));
        assert!(messages[4]["content"][0].get("cache_control").is_none());
        assert_eq!(messages[6]["content"][0]["cache_control"], marker);
    }

    #[test]
    fn usage_of_each_provider() {
        let counts = |prompt, completion, read, write| {
            Some(PromptUsage { prompt_tokens: prompt, completion_tokens: completion, cache_read_tokens: read, cache_write_tokens: write })
        };
        let openai = json!({"prompt_tokens": 1000, "completion_tokens": 50, "prompt_tokens_details": {"cached_tokens": 800, "cache_write_tokens": 100}});
        assert_eq!(usage(&openai), counts(Some(1000), Some(50), Some(800), Some(100)));
        let anthropic = json!({"input_tokens": 10, "output_tokens": 5, "cache_read_input_tokens": 7, "cache_creation_input_tokens": 3});
        assert_eq!(usage(&anthropic), counts(Some(10), Some(5), Some(7), Some(3)));
        assert_eq!(usage(&json!({"prompt_tokens": 4, "completion_tokens": 0, "prompt_cache_hit_tokens": 2})), counts(Some(4), None, Some(2), None));
        assert_eq!((usage(&json!({})), usage(&Value::Null)), (None, None));
    }
}
