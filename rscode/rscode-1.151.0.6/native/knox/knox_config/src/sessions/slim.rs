// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Makes a loaded session small enough for the UI (CSLD-18, CSLD-21). What the model sees, `message.content`, stays whole.

use knox_types::{ChatHistoryItem, ChatMessage, ContextItem, MessageContent, MessagePart, Session, ToolCallState};
use knox_util::js;
use std::collections::HashSet;

/// Characters the UI shows of the output of a tool, from its end.
const MAX_SHOWN: usize = 32_000;
/// The UI warns about a session that needs more memory.
const MAX_BYTES: usize = 8_000_000;

/// Without prompt logs and without output that a tool message repeats, and with long output cut to its end.
pub fn for_ui(mut session: Session) -> Session {
    let before = size_of(&session);
    let answered: HashSet<String> = session.history.iter().filter_map(|item| tool_call_id(&item.message)).map(str::to_string).collect();
    let mut is_cut = false;
    for item in &mut session.history {
        item.prompt_logs = None;
        for state in item.tool_call_states.iter_mut().flatten().chain(&mut item.tool_call_state) {
            let id = if state.tool_call_id.is_empty() { &state.tool_call.id } else { &state.tool_call_id };
            if answered.contains(id) {
                state.output = None;
            } else {
                state.output.iter_mut().flatten().for_each(shorten);
            }
        }
        if matches!(item.message, ChatMessage::Tool(_)) {
            item.context_items.iter_mut().for_each(shorten);
        }
        is_cut |= item.context_items.iter().any(|context| context.description.contains("truncated"));
    }
    session.gui_hydrate_slimmed = (is_cut || before.max(size_of(&session)) > MAX_BYTES).then_some(true);
    session
}

fn tool_call_id(message: &ChatMessage) -> Option<&str> {
    match message {
        ChatMessage::Tool(result) if !result.tool_call_id.is_empty() => Some(&result.tool_call_id),
        _ => None,
    }
}

fn shorten(item: &mut ContextItem) {
    let length = js::len(&item.content);
    if length <= MAX_SHOWN {
        return;
    }
    let tail = js::slice(&item.content, -(MAX_SHOWN as isize), None);
    // From the start of a line.
    let tail = tail.split_once('\n').map(|(_, rest)| rest).filter(|rest| !rest.is_empty()).unwrap_or(tail);
    item.content = tail.to_string();
    let hint = format!("truncated {length} chars");
    let has_hint = item.description.is_empty() || item.description.contains("truncated");
    item.description = if has_hint { hint } else { format!("{} ({hint})", item.description) };
}

/// About the bytes the texts take in memory.
fn size_of(session: &Session) -> usize {
    let text = |text: &str| text.len();
    let states = |item: &ChatHistoryItem| -> usize {
        let state = |state: &ToolCallState| {
            text(&state.tool_call.function.arguments) + state.output.iter().flatten().map(|output| text(&output.content)).sum::<usize>()
        };
        item.tool_call_states.iter().flatten().chain(&item.tool_call_state).map(state).sum()
    };
    let content = |content: &MessageContent| match content {
        MessageContent::Text(content) => text(content),
        MessageContent::Parts(parts) => parts.iter().map(|part| if let MessagePart::Text { text } = part { text.len() } else { 0 }).sum(),
    };
    let item = |item: &ChatHistoryItem| -> usize {
        let message = match &item.message {
            ChatMessage::User { content: message } => content(message),
            ChatMessage::Assistant(message) => content(&message.content),
            ChatMessage::Thinking(message) => content(&message.content),
            ChatMessage::System { content } => text(content),
            ChatMessage::Tool(message) => text(&message.content),
        };
        let context: usize = item.context_items.iter().map(|context| text(&context.content) + text(&context.description)).sum();
        let logs: usize = item.prompt_logs.iter().flatten().map(|log| text(&log.prompt) + text(&log.completion)).sum();
        message + context + logs + states(item) + item.reasoning.as_ref().map_or(0, |reasoning| text(&reasoning.text))
    };
    session.history.iter().map(item).sum()
}
