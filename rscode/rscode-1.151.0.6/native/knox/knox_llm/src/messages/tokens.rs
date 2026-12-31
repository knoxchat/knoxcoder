// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The local estimate of context use, four characters a token, and cutting a history to it (`core/llm/countTokens.ts`).
//! KnoxChat counts what is billed at the provider; there is no tokenizer here.

use super::content::{parts, render, set_text};
use super::heal::{is_atomic, shift_oldest, summary};
use super::markers;
use crate::constants::TOKEN_BUFFER_FOR_SAFETY;
use knox_types::{ChatMessage, MessageContent, MessagePart, Tool};
use knox_util::js;
use std::cmp::Ordering;

const CHARS_PER_TOKEN: usize = 4;
const IMAGE_TOKENS: usize = 85;
/// Every message is wrapped in `<|im_start|>{role}\n…<|end|>\n`.
const TOKENS_PER_MESSAGE: usize = 4;

pub fn count_tokens(text: &str) -> usize {
    js::len(text).div_ceil(CHARS_PER_TOKEN)
}

fn count_parts(parts: &[MessagePart]) -> usize {
    parts
        .iter()
        .map(|part| match part {
            MessagePart::Text { text } => count_tokens(text),
            MessagePart::ImageUrl { .. } => IMAGE_TOKENS,
        })
        .sum()
}

pub fn count_content_tokens(content: &MessageContent) -> usize {
    match content {
        MessageContent::Text(text) => count_tokens(text),
        MessageContent::Parts(parts) => count_parts(parts),
    }
}

/// The content of a message without its wrapping.
fn content_tokens(message: &ChatMessage) -> usize {
    parts(message).map_or_else(|| count_tokens(&render(message)), count_parts)
}

/// `countChatMessageTokens`.
pub fn count_message_tokens(message: &ChatMessage) -> usize {
    let calls = match message {
        ChatMessage::Assistant(assistant) => assistant.tool_calls.as_deref().unwrap_or_default(),
        _ => &[],
    };
    let call_tokens = if calls.is_empty() { 0 } else { js::stringify(calls).map_or(0, |json| count_tokens(&json)) };
    content_tokens(message) + TOKENS_PER_MESSAGE + call_tokens
}

/// Tokens of the tool schemas a request carries (`countFunctionTokens`).
pub fn count_tool_tokens(tools: &[Tool]) -> usize {
    tools.iter().map(|tool| js::stringify(tool).map_or(0, |json| count_tokens(&json))).sum()
}

/// The end of `text` that fits `max_tokens`, which may be a fraction (`pruneStringFromTop`).
fn prune_from_top(text: &str, max_tokens: f64) -> &str {
    let max_chars = (max_tokens * 4.0).max(0.0);
    let length = js::len(text);
    if length as f64 <= max_chars { text } else { js::slice(text, (length as f64 - max_chars) as isize, None) }
}

/// Cuts a prompt for a completion to what the context leaves (`pruneRawPromptFromTop`).
pub fn prune_prompt_from_top(prompt: &str, context_length: u64, completion_tokens: u64) -> &str {
    prune_from_top(prompt, context_length as f64 - completion_tokens as f64 - TOKEN_BUFFER_FOR_SAFETY as f64)
}

/// Drops whole lines from the top until the rest fits.
pub fn prune_lines_from_top(text: &str, max_tokens: usize) -> &str {
    // The estimate rounds up per text, so it does not add up line by line: count each remainder as a whole.
    let starts: Vec<usize> = std::iter::once(0).chain(text.match_indices('\n').map(|(at, _)| at + 1)).collect();
    let dropped = starts.partition_point(|start| count_tokens(&text[*start..]) > max_tokens);
    starts.get(dropped).map_or("", |start| &text[*start..])
}

/// Drops whole lines from the bottom until the rest fits.
pub fn prune_lines_from_bottom(text: &str, max_tokens: usize) -> &str {
    let ends: Vec<usize> = text.match_indices('\n').map(|(at, _)| at).chain([text.len()]).collect();
    let kept = ends.partition_point(|end| count_tokens(&text[..*end]) <= max_tokens);
    kept.checked_sub(1).map_or("", |last| &text[..ends[last]])
}

/// System prompt, plan, loop state, memory and conversation summary survive the last resort of cutting messages.
pub fn is_prune_protected(message: &ChatMessage) -> bool {
    let text = render(message);
    matches!(message, ChatMessage::System { .. }) || markers::is_protected(&text) || markers::is_conversation_summary(&text)
}

/// `pruneChatHistory`: the history cut so that it and `completion_tokens` fit the context.
pub(crate) fn prune_history(history: Vec<ChatMessage>, context_length: u64, completion_tokens: u64) -> Vec<ChatMessage> {
    let protected: Vec<bool> = history.iter().map(is_prune_protected).collect();
    if !protected.contains(&true) || !protected.contains(&false) {
        return prune_unprotected(history, context_length as f64, completion_tokens);
    }
    let protected_tokens: usize = history.iter().zip(&protected).filter(|(_, protected)| **protected).map(|(message, _)| count_message_tokens(message)).sum();
    // Protected content must not leave the conversation without any room.
    let remaining = ((context_length / 2) as f64).max(context_length as f64 - protected_tokens as f64);
    let mut rest: Vec<(usize, ChatMessage)> = Vec::new();
    let mut kept: Vec<(usize, ChatMessage)> = Vec::new();
    for (at, (message, protected)) in history.into_iter().zip(protected).enumerate() {
        if protected { kept.push((at, message)) } else { rest.push((at, message)) }
    }
    let (positions, rest): (Vec<usize>, Vec<ChatMessage>) = rest.into_iter().unzip();
    // Messages are only ever removed from the front, so the ones left are the last ones.
    let rest = prune_unprotected(rest, remaining, completion_tokens);
    kept.extend(positions[positions.len() - rest.len()..].iter().copied().zip(rest));
    kept.sort_by_key(|(at, _)| *at);
    kept.into_iter().map(|(_, message)| message).collect()
}

/// `pruneChatHistoryUnprotected`.
fn prune_unprotected(mut history: Vec<ChatMessage>, context_length: f64, completion_tokens: u64) -> Vec<ChatMessage> {
    let mut total = completion_tokens as f64 + history.iter().map(|message| count_message_tokens(message) as f64).sum::<f64>();

    // 0. Cut messages that take more than a third of the context, the longest first.
    if total > context_length {
        let third = context_length / 3.0;
        let mut long: Vec<(usize, f64)> =
            history.iter().enumerate().map(|(at, message)| (at, content_tokens(message) as f64)).filter(|(_, tokens)| *tokens > third).collect();
        long.sort_by(|(_, a), (_, b)| b.partial_cmp(a).unwrap_or(Ordering::Equal));
        for (at, tokens) in long {
            let needed = total - context_length;
            if needed <= 0.0 {
                break;
            }
            let delta = needed.min(tokens - third);
            let cut = prune_from_top(&render(&history[at]), tokens - delta).to_string();
            set_text(&mut history[at], cut);
            total -= delta;
        }
    }

    // 1. Summarize what is older than the last five messages. 2. Remove it.
    summarize_oldest(&mut history, 5, &mut total, context_length);
    while history.len() > 5 && total > context_length {
        total -= shift_oldest(&mut history).iter().map(|message| content_tokens(message) as f64).sum::<f64>();
    }
    // 3. and 4. The same for all but the last message.
    summarize_oldest(&mut history, 1, &mut total, context_length);
    while history.len() > 1 && total > context_length {
        total -= shift_oldest(&mut history).iter().map(|message| content_tokens(message) as f64).sum::<f64>();
    }
    // 5. Cut the last message.
    if total > context_length
        && let Some(last) = history.first_mut()
    {
        let room = context_length - completion_tokens as f64 - TOKEN_BUFFER_FOR_SAFETY as f64;
        let cut = prune_from_top(&render(last), room).to_string();
        set_text(last, cut);
    }
    history
}

/// Shortens messages from the oldest until the total fits, all but the last `keep`. Tool calls and results stay whole.
fn summarize_oldest(history: &mut [ChatMessage], keep: usize, total: &mut f64, context_length: f64) {
    let end = history.len().saturating_sub(keep);
    for message in &mut history[..end] {
        if *total <= context_length {
            break;
        }
        if is_atomic(message) {
            continue;
        }
        let short = summary(message);
        *total += count_tokens(&short) as f64 - content_tokens(message) as f64;
        set_text(message, short);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_types::{FunctionCallDelta, FunctionTag, ToolCallDelta};
    use serde_json::Value;

    fn pad(tag: &str, chars: usize) -> String {
        format!("{tag}:{}", "x".repeat(chars.saturating_sub(tag.len() + 1)))
    }

    fn calling() -> ChatMessage {
        let mut message = ChatMessage::assistant("calling");
        if let ChatMessage::Assistant(assistant) = &mut message {
            let function = FunctionCallDelta { name: Some("builtin_read_file".into()), arguments: Some("{}".into()) };
            assistant.tool_calls =
                Some(vec![ToolCallDelta { id: Some("c1".into()), kind: Some(FunctionTag::Function), index: None, function: Some(function) }]);
        }
        message
    }

    /// Counts the TypeScript version gave for the same texts.
    #[test]
    fn counts_are_those_of_the_typescript_version() {
        let fixture: Value = serde_json::from_str(include_str!("../../fixtures/tokens.json")).unwrap();
        for case in fixture["texts"].as_array().unwrap() {
            assert_eq!(count_tokens(case["text"].as_str().unwrap()), case["tokens"].as_u64().unwrap() as usize, "{case}");
        }
        for case in fixture["messages"].as_array().unwrap() {
            let message: ChatMessage = serde_json::from_value(case["message"].clone()).unwrap();
            assert_eq!(count_message_tokens(&message), case["tokens"].as_u64().unwrap() as usize, "{case}");
        }
        for case in fixture["tools"].as_array().unwrap() {
            let tools: Vec<Tool> = serde_json::from_value(case["tools"].clone()).unwrap();
            assert_eq!(count_tool_tokens(&tools), case["tokens"].as_u64().unwrap() as usize, "{case}");
        }
    }

    #[test]
    fn a_history_that_fits_stays() {
        let history = vec![ChatMessage::user(pad("keep", 2000))];
        assert_eq!(prune_unprotected(history.clone(), 10_000.0, 0), history);
    }

    #[test]
    fn the_longest_message_is_cut_by_tokens_not_by_parts() {
        let parts = MessageContent::Parts((0..40).map(|i| MessagePart::Text { text: format!("p{i}") }).collect());
        let history = vec![ChatMessage::user(parts.clone()), ChatMessage::user(pad("huge", 8000)), ChatMessage::user("tail")];
        let out = prune_unprotected(history, 1200.0, 0);
        let huge = render(&out[1]);
        assert!(huge.len() < 8000 && huge.ends_with(&"x".repeat(20)));
        assert_eq!(out[0], ChatMessage::user(parts));
    }

    #[test]
    fn early_messages_are_summarized_one_after_another() {
        let originals: Vec<String> = (0..8).map(|i| pad(&format!("m{i}"), 400)).collect();
        let out = prune_unprotected(originals.iter().map(|text| ChatMessage::user(text.as_str())).collect(), 700.0, 0);
        assert_eq!(out.len(), 8);
        assert_eq!(render(&out[0]), format!("{}...", &originals[0][..100]));
        assert_eq!(render(&out[1]), format!("{}...", &originals[1][..100]));
        assert_eq!(render(&out[7]), originals[7]);
    }

    #[test]
    fn a_tool_call_and_its_result_are_not_summarized() {
        let mut first = vec![calling(), ChatMessage::tool("c1", pad("tool", 400))];
        first.extend((0..8).map(|i| ChatMessage::user(pad(&format!("u{i}"), 400))));
        let last = vec![
            ChatMessage::user(pad("u0", 1200)),
            calling(),
            ChatMessage::tool("c1", pad("tool", 1200)),
            ChatMessage::assistant(pad("a1", 1200)),
            ChatMessage::user(pad("u1", 1200)),
        ];
        for (history, context, tool) in [(first, 900.0, 400), (last, 1000.0, 1200)] {
            let out = prune_unprotected(history, context, 0);
            assert!(out.contains(&calling()));
            assert!(out.contains(&ChatMessage::tool("c1", pad("tool", tool))));
        }
    }

    #[test]
    fn lines_are_dropped_until_the_rest_fits() {
        assert_eq!((prune_lines_from_top("a\nb", 100), prune_lines_from_bottom("a\nb", 100)), ("a\nb", "a\nb"));
        assert_eq!((prune_lines_from_top(&"x".repeat(400), 5), prune_lines_from_bottom(&"x".repeat(400), 5)), ("", ""));
        let lines: Vec<String> = (0..20_000).map(|i| format!("packages/pkg/src/dir-{}/file-{i}.ts", i % 10)).collect();
        let text = lines.join("\n");
        for budget in [50, 1000, 50_000] {
            let (top, bottom) = (prune_lines_from_top(&text, budget), prune_lines_from_bottom(&text, budget));
            assert!(count_tokens(top) <= budget && count_tokens(bottom) <= budget);
            assert!(count_tokens(top) > budget - 30 && count_tokens(bottom) > budget - 30);
            assert!(top.ends_with(lines.last().unwrap()) && bottom.starts_with(&lines[0]));
        }
    }
}
