// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The providers `mock` and `test`, for tests of the whole program without a network (`llms/Mock.ts`, `llms/Test.ts`).

use super::Chunks;
use crate::messages::content::render;
use futures::StreamExt;
use futures::stream::iter;
use knox_types::{ChatMessage, RequestOptions};
use serde_json::Value;

pub(super) const COMPLETION: &str = "Test Completion";
pub(super) const TEST_CHAT: &str = "THIS IS A HARDCODED RESPONSE";

pub(super) fn once(text: &str) -> Chunks {
    iter([Ok(ChatMessage::assistant(text))]).boxed()
}

pub(super) fn letters(text: &'static str) -> Chunks {
    iter(text.chars().map(|letter| Ok(ChatMessage::assistant(letter.to_string())))).boxed()
}

/// `extraBodyProperties.chatStream` holds the messages for each turn of the user or a tool.
pub(super) fn chat(options: Option<&RequestOptions>, messages: &[ChatMessage]) -> Chunks {
    let Some(turns) = options.and_then(|options| options.extra_body_properties.as_ref()).and_then(|extra| extra.get("chatStream")) else {
        return letters(COMPLETION);
    };
    let turn = messages.iter().filter(|message| matches!(message, ChatMessage::User { .. } | ChatMessage::Tool(_))).count();
    let system = messages.iter().find(|message| matches!(message, ChatMessage::System { .. }));
    let script = turn.checked_sub(1).and_then(|turn| turns.get(turn)).and_then(Value::as_array).cloned().unwrap_or_default();
    let answers: Vec<_> = script
        .into_iter()
        .map(|step| match step.as_str() {
            Some("REPEAT_LAST_MSG") => Ok(ChatMessage::assistant(messages.last().map(render).unwrap_or_default().into_owned())),
            Some("REPEAT_SYSTEM_MSG") => Ok(ChatMessage::assistant(system.map(render).unwrap_or_default().into_owned())),
            _ => Ok(serde_json::from_value(step)?),
        })
        .collect();
    iter(answers).boxed()
}

pub(super) fn test_completion(prompt: &str) -> String {
    let last = re!(r"[^0-9]*TEST_USER_MESSAGE_(\d+)[^0-9]*").captures_iter(prompt).last();
    last.map_or_else(|| format!("PROMPT: {prompt}"), |found| format!("TEST_LLM_RESPONSE_{}", &found[1]))
}
