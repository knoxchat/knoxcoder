// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Anthropic's Messages API (`core/llm/llms/Anthropic.ts`).

use super::body::{Body, set};
use super::{Chunks, Inner, Provider, read_json};
use crate::http::sse::{self, Reading};
use crate::http::{Request, truthy};
use crate::messages::content::{anthropic_image_source, parts, render};
use crate::messages::markers::is_memory_block;
use anyhow::{Result, anyhow, bail};
use async_stream::try_stream;
use futures::StreamExt;
use knox_types::{
    AssistantMessage, CancellationToken, ChatMessage, CompletionOptions, FunctionCallDelta, FunctionTag, MessageContent, MessagePart, ThinkingMessage,
    ToolCallDelta,
};
use knox_util::{i18n::t, js};
use serde_json::{Value, json};

pub(super) const DEFAULT_MAX_TOKENS: u64 = 50_000;

fn cached(mut block: Value, caches: bool) -> Value {
    if caches {
        block["cache_control"] = json!({"type": "ephemeral"});
    }
    block
}

fn text_block(text: &str) -> Value {
    json!({"type": "text", "text": text})
}

/// The content of a user or assistant message without tool calls.
fn blocks(message: &ChatMessage, caches: bool) -> Value {
    let Some(parts) = parts(message) else { return json!([cached(text_block(&render(message)), caches)]) };
    let last = parts.len().saturating_sub(1);
    parts
        .iter()
        .enumerate()
        .map(|(at, part)| match part {
            MessagePart::Text { text } => cached(text_block(text), caches && at == last),
            MessagePart::ImageUrl { image_url } => json!({"type": "image", "source": anthropic_image_source(&image_url.url)}),
        })
        .collect()
}

fn convert(message: &ChatMessage, caches: bool) -> Value {
    match message {
        ChatMessage::Tool(result) => {
            let mut block = json!({"type": "tool_result", "tool_use_id": result.tool_call_id});
            if !result.content.is_empty() {
                block["content"] = result.content.clone().into();
            }
            json!({"role": "user", "content": [block]})
        }
        ChatMessage::Assistant(assistant) if !message.tool_calls().is_empty() => {
            // The text beside the calls is not sent, as in the TypeScript version.
            let calls: Vec<Value> = assistant.tool_calls.iter().flatten().map(tool_use).collect();
            json!({"role": "assistant", "content": calls})
        }
        ChatMessage::Thinking(thinking) => {
            let mut block = match thinking.redacted_thinking.as_deref().filter(|data| !data.is_empty()) {
                Some(data) => json!({"type": "redacted_thinking", "data": data}),
                None => json!({"type": "thinking", "thinking": render(message)}),
            };
            if let (Some(signature), None) = (&thinking.signature, &thinking.redacted_thinking) {
                block["signature"] = signature.clone().into();
            }
            json!({"role": "assistant", "content": [block]})
        }
        ChatMessage::User { .. } => json!({"role": "user", "content": blocks(message, caches)}),
        ChatMessage::Assistant(_) | ChatMessage::System { .. } => json!({"role": "assistant", "content": blocks(message, caches)}),
    }
}

fn tool_use(call: &ToolCallDelta) -> Value {
    let function = call.function.clone().unwrap_or_default();
    let arguments = function.arguments.unwrap_or_default();
    // Arguments that a model cut off must not fail every later request of the chat; their result says what was wrong.
    let input: Value = serde_json::from_str(&arguments).ok().filter(Value::is_object).unwrap_or_else(|| json!({}));
    json!({"type": "tool_use", "id": call.id, "name": function.name, "input": input})
}

/// The version in a name like `claude-opus-5-5`, `claude-opus-5.5` or `claude-opus-4-20250514`; `None` for other names.
fn version(model: &str) -> Option<(u32, u32)> {
    let mut parts = js::trim(model).strip_prefix("claude-")?.split(['-', '.']);
    // Names of before 4 begin with the version: `claude-3-5-sonnet`.
    parts.next().filter(|family| family.starts_with(|first: char| first.is_ascii_alphabetic()))?;
    // A number this long is a date.
    let mut number = || parts.next().filter(|part| part.len() < 3)?.parse().ok();
    Some((number()?, number().unwrap_or(0)))
}

/// Since 4.7 a model decides itself how much it thinks. It refuses a budget for that, a temperature, and to be told which tool to call
/// (<https://platform.claude.com/docs/en/build-with-claude/adaptive-thinking>). Its thoughts are bound to the messages before them, which
/// Knox shortens, so none of them are sent back.
fn thinks_adaptively(model: &str) -> bool {
    version(model).is_some_and(|version| version >= (4, 7))
}

/// Anthropic has no dots in its names; those of the catalogs and of 2.x have them. Another server may name its models as it likes.
fn name_for(api_base: Option<&str>, model: &str) -> String {
    if api_base == Provider::Anthropic.api_base() { model.replace('.', "-") } else { model.into() }
}

const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// An answer this short has no room for much thinking before it.
const SHORT_ANSWER: u64 = 1024;

/// A system text after an answer tells the model to go on. The API has no place for it but a question, and it takes no messages that end with
/// an answer.
fn split_reason_to_go_on(messages: &[ChatMessage]) -> (&[ChatMessage], Option<&str>) {
    match messages {
        [before @ .., ChatMessage::System { content }] if matches!(before.last(), Some(ChatMessage::Assistant(_))) => (before, Some(content)),
        _ => (messages, None),
    }
}

impl Inner {
    fn anthropic_messages(&self, messages: &[ChatMessage], with_thoughts: bool) -> Vec<Value> {
        let sent: Vec<&ChatMessage> = messages
            .iter()
            .filter(|message| !matches!(message, ChatMessage::System { .. }) && (with_thoughts || !matches!(message, ChatMessage::Thinking(_))))
            .filter(|message| parts(message).is_some() || !render(message).is_empty() || !message.tool_calls().is_empty() || is_redacted(message))
            .collect();
        let caches = self.description.cache_behavior.as_ref().and_then(|cache| cache.cache_conversation) == Some(true);
        // The last question is written to the cache, and the one before it reads what an earlier request wrote. FIX-10: not
        // the quoted memory block, which is new on every turn.
        let is_question = |message: &ChatMessage| matches!(message, ChatMessage::User { .. }) && !is_memory_block(&render(message));
        let questions: Vec<usize> = sent.iter().enumerate().filter(|(_, message)| is_question(message)).map(|(at, _)| at).rev().take(2).collect();
        sent.iter().enumerate().map(|(at, message)| convert(message, caches && questions.contains(&at))).collect()
    }

    fn anthropic_body(&self, messages: &[ChatMessage], options: &CompletionOptions) -> Result<(Body, bool)> {
        let mut body = Body::new();
        let is_adaptive = options.model.as_deref().is_some_and(thinks_adaptively);
        let max_tokens = options.max_tokens.unwrap_or(crate::constants::DEFAULT_MAX_TOKENS);
        if !is_adaptive {
            set(&mut body, "top_k", options.top_k)?;
            set(&mut body, "top_p", options.top_p)?;
            set(&mut body, "temperature", options.temperature)?;
        }
        set(&mut body, "max_tokens", Some(max_tokens))?;
        set(&mut body, "model", options.model.as_deref().map(|model| name_for(self.description.api_base.as_deref(), model)))?;
        let stop = options.stop.as_ref().map(|stop| stop.iter().filter(|word| !js::trim(word).is_empty()).collect::<Vec<_>>());
        set(&mut body, "stop_sequences", stop)?;
        set(&mut body, "stream", Some(options.stream.unwrap_or(true)))?;
        if let Some(tools) = &options.tools {
            let mut schemas = Vec::with_capacity(tools.len());
            for tool in tools {
                let mut schema = Body::new();
                set(&mut schema, "name", Some(tool.name()))?;
                set(&mut schema, "description", tool.function.description.as_ref())?;
                set(&mut schema, "input_schema", tool.function.parameters.as_ref())?;
                schemas.push(Value::Object(schema));
            }
            body.insert("tools".into(), schemas.into());
        }
        if is_adaptive {
            let effort = options.reasoning_effort.as_deref().map(|effort| js::trim(effort).to_lowercase());
            let effort = effort.as_deref().and_then(|effort| EFFORTS.into_iter().find(|level| *level == effort));
            if let Some(effort) = effort.or_else(|| (max_tokens <= SHORT_ANSWER).then_some("low")) {
                body.insert("output_config".into(), json!({"effort": effort}));
            }
            if options.reasoning == Some(true) {
                body.insert("thinking".into(), json!({"type": "adaptive", "display": "summarized"}));
            }
        } else if options.reasoning == Some(true) {
            let mut thinking = Body::new();
            set(&mut thinking, "type", Some("enabled"))?;
            set(&mut thinking, "budget_tokens", options.reasoning_budget_tokens)?;
            body.insert("thinking".into(), thinking.into());
        }
        let tool_choice = options.tool_choice.as_ref().filter(|_| !is_adaptive);
        set(&mut body, "tool_choice", tool_choice.map(|choice| json!({"type": "tool", "name": choice.function.name})))?;
        let (messages, go_on) = split_reason_to_go_on(messages);
        let mut sent = self.anthropic_messages(messages, !is_adaptive);
        sent.extend(go_on.map(|text| json!({"role": "user", "content": text})));
        body.insert("messages".into(), sent.into());

        // The first system message is the same on every turn; the second one holds what changes with the turn.
        let system: Vec<&str> = messages
            .iter()
            .filter_map(|message| match message {
                ChatMessage::System { content } => Some(content.as_str()),
                _ => None,
            })
            .collect();
        let behavior = self.description.cache_behavior.clone().unwrap_or_default();
        let caches_system = behavior.cache_system_message == Some(true) && self.system_message().is_some() && !system.is_empty();
        let system = if caches_system {
            system.iter().enumerate().map(|(at, text)| cached(text_block(text), at == 0)).collect()
        } else {
            Value::from(system.join("\n\n"))
        };
        body.insert("system".into(), system);
        Ok((body, caches_system || behavior.cache_conversation == Some(true)))
    }

    pub(super) async fn anthropic_chat(&self, messages: Vec<ChatMessage>, options: &CompletionOptions, cancel: CancellationToken) -> Result<Chunks> {
        let Some(key) = &self.description.api_key else {
            bail!("Request not sent. You have an Anthropic model configured in your config.json, but the API key is not set.");
        };
        let (body, caches) = self.anthropic_body(&messages, options)?;
        let mut request = Request::post(self.url("messages")?, js::stringify(&body)?)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json")
            .header("anthropic-version", "2023-06-01")
            .header("x-api-key", key);
        if caches {
            request = request.header("anthropic-beta", "prompt-caching-2024-07-31");
        }
        let response = self.fetch(request, &cancel).await?;
        if options.stream == Some(false) {
            let answer = read_json(response, &cancel).await?;
            // Thinking may come first.
            let text = answer["content"]
                .as_array()
                .into_iter()
                .flatten()
                .find_map(|block| block["text"].as_str())
                .ok_or_else(|| anyhow!("The model sent no message."))?;
            return Ok(futures::stream::iter([Ok(ChatMessage::assistant(text))]).boxed());
        }
        let mut events = sse::stream(response, Reading::Lines, cancel);
        Ok(try_stream! {
            let mut reader = Events::default();
            while let Some(event) = events.next().await {
                if let Some(message) = reader.read(&event?)? {
                    yield message;
                }
            }
        }
        .boxed())
    }
}

fn is_redacted(message: &ChatMessage) -> bool {
    matches!(message, ChatMessage::Thinking(ThinkingMessage { redacted_thinking: Some(_), .. }))
}

/// Turns the events of a stream into messages (<https://docs.anthropic.com/en/api/messages-streaming#event-types>).
#[derive(Default)]
struct Events {
    /// The tool call whose arguments are coming.
    call: Option<ToolCallDelta>,
}

impl Events {
    fn read(&mut self, event: &Value) -> Result<Option<ChatMessage>> {
        let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
        let thinking = |thinking: ThinkingMessage| Some(ChatMessage::Thinking(thinking));
        let (block, delta) = (&event["content_block"], &event["delta"]);
        Ok(match (event["type"].as_str(), block["type"].as_str(), delta["type"].as_str()) {
            (Some("content_block_start"), Some("tool_use"), _) => {
                self.call = Some(ToolCallDelta {
                    id: block["id"].as_str().map(str::to_string),
                    kind: Some(FunctionTag::Function),
                    index: event["index"].as_u64().and_then(|index| u32::try_from(index).ok()),
                    function: Some(FunctionCallDelta { name: block["name"].as_str().map(str::to_string), arguments: None }),
                });
                None
            }
            (Some("content_block_start"), Some("redacted_thinking"), _) if truthy(&block["data"]) => {
                thinking(ThinkingMessage { redacted_thinking: Some(text(&block["data"])), ..Default::default() })
            }
            (Some("content_block_stop"), ..) => {
                self.call = None;
                None
            }
            (Some("content_block_delta"), _, Some("text_delta")) => Some(ChatMessage::assistant(text(&delta["text"]))),
            (Some("content_block_delta"), _, Some("thinking_delta")) => {
                thinking(ThinkingMessage { content: MessageContent::Text(text(&delta["thinking"])), ..Default::default() })
            }
            (Some("content_block_delta"), _, Some("signature_delta")) => {
                thinking(ThinkingMessage { signature: Some(text(&delta["signature"])), ..Default::default() })
            }
            (Some("content_block_delta"), _, Some("input_json_delta")) => {
                let mut call = self.call.clone().ok_or_else(|| anyhow!(t("noToolUseFound")))?;
                call.function.get_or_insert_default().arguments = Some(text(&delta["partial_json"]));
                Some(ChatMessage::Assistant(AssistantMessage { tool_calls: Some(vec![call]), ..Default::default() }))
            }
            _ => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_since_4_7_think_adaptively() {
        for model in ["claude-opus-4-7", "claude-sonnet-5", "claude-haiku-5.5", "claude-opus-5-6", "claude-fable-5-2", "claude-sonnet-6-20270101"] {
            assert!(thinks_adaptively(model), "{model}");
        }
        for model in ["claude-opus-4-6", "claude-haiku-4-5-20251001", "claude-sonnet-4-20250514", "claude-3-5-sonnet-20241022", "claude-x", "other-5-5"] {
            assert!(!thinks_adaptively(model), "{model}");
        }
    }

    #[test]
    fn a_name_has_dots_only_for_other_servers() {
        assert_eq!(name_for(Some("https://api.anthropic.com/v1/"), "claude-opus-5.5"), "claude-opus-5-5");
        assert_eq!(name_for(Some("https://models.example/v1/"), "claude-opus-5.5"), "claude-opus-5.5");
    }
}
