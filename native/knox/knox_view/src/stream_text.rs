// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The text and the reasoning of a reply while it streams (`IKnoxGuiStreamText`).

use knox_types::{ChatMessage, MessageContent, MessagePart};

/// Stands for reasoning that the provider keeps to itself.
pub const REDACTED_THINKING_TEXT: &str = "internal reasoning is hidden due to safety reasons";

const OPEN: &str = "<think>";
const CLOSE: &str = "</think>";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StreamText {
    pub content: String,
    pub thinking: String,
    /// Between `<think>` and `</think>`.
    pub in_think_tag: bool,
    /// The end of the text so far, when it may be the start of a tag that the next chunk completes.
    pending: String,
    pub signature: Option<String>,
    pub redacted: Option<String>,
}

/// The text of a message, without its images.
pub fn message_text(content: &MessageContent) -> String {
    match content {
        MessageContent::Text(text) => text.clone(),
        MessageContent::Parts(parts) => parts
            .iter()
            .filter_map(|part| match part {
                MessagePart::Text { text } => Some(text.as_str()),
                MessagePart::ImageUrl { .. } => None,
            })
            .collect(),
    }
}

/// The length of the end of `text` that may be the start of `tag`.
fn partial_tag(text: &str, tag: &str) -> usize {
    (1..tag.len()).rev().find(|len| text.ends_with(&tag[..*len])).unwrap_or(0)
}

impl StreamText {
    /// Adds a chunk. `<think>…</think>` in the reply goes to the reasoning, wherever the chunks cut it.
    pub fn add(&mut self, chunk: &ChatMessage) {
        match chunk {
            ChatMessage::Thinking(thinking) => {
                if let Some(redacted) = thinking.redacted_thinking.as_ref().filter(|text| !text.is_empty()) {
                    self.redacted = Some(redacted.clone());
                    if !self.thinking.is_empty() {
                        self.thinking.push_str("\n\n");
                    }
                    self.thinking.push_str(REDACTED_THINKING_TEXT);
                    return;
                }
                if let Some(signature) = thinking.signature.as_ref().filter(|text| !text.is_empty()) {
                    self.signature = Some(signature.clone());
                }
                self.thinking.push_str(&message_text(&thinking.content));
            }
            ChatMessage::Assistant(reply) => {
                self.thinking.push_str(reply.reasoning.as_deref().unwrap_or_default());
                self.add_text(&message_text(&reply.content));
            }
            ChatMessage::User { content } => self.add_text(&message_text(content)),
            ChatMessage::System { content } => self.add_text(content),
            ChatMessage::Tool(result) => self.add_text(&result.content),
        }
    }

    fn add_text(&mut self, text: &str) {
        let text = std::mem::take(&mut self.pending) + text;
        let mut rest = text.as_str();
        while !rest.is_empty() {
            let (tag, target) = if self.in_think_tag { (CLOSE, &mut self.thinking) } else { (OPEN, &mut self.content) };
            let Some(at) = rest.find(tag) else {
                let (sure, pending) = rest.split_at(rest.len() - partial_tag(rest, tag));
                target.push_str(sure);
                self.pending = pending.into();
                return;
            };
            target.push_str(&rest[..at]);
            if self.in_think_tag {
                target.truncate(target.trim_end().len());
            }
            self.in_think_tag = !self.in_think_tag;
            rest = rest[at + tag.len()..].trim_start();
        }
    }

    /// The stream is over, so what looked like the start of a tag was none.
    pub fn finish(&mut self) {
        let pending = std::mem::take(&mut self.pending);
        if self.in_think_tag { &mut self.thinking } else { &mut self.content }.push_str(&pending);
    }

    /// The first tool call after text or reasoning starts a reply of its own, so that the model does not get the text as
    /// part of the message with the calls.
    pub fn splits_for_tools(&self, has_calls: bool, incoming: usize) -> bool {
        !has_calls && incoming > 0 && !(self.content.trim().is_empty() && self.thinking.trim().is_empty())
    }
}

#[cfg(test)]
mod tests {
    use knox_types::{AssistantMessage, ThinkingMessage};

    use super::*;

    fn stream(chunks: &[&str]) -> StreamText {
        let mut text = StreamText::default();
        chunks.iter().for_each(|chunk| text.add(&ChatMessage::assistant(*chunk)));
        text
    }

    #[test]
    fn think_tags_cut_by_chunks_go_to_the_reasoning() {
        let mut text = stream(&["Hi <th", "ink>", "plan it</thi", "nk> ", "answer <"]);
        assert_eq!((text.content.as_str(), text.thinking.as_str(), text.in_think_tag), ("Hi answer ", "plan it", false));
        text.finish();
        assert_eq!(text.content, "Hi answer <");
        assert_eq!(stream(&["Since", "Since", " this", " this"]).content, "SinceSince this this");
        let mut cut_off = stream(&["<think>a</th"]);
        cut_off.finish();
        assert_eq!((cut_off.content.as_str(), cut_off.thinking.as_str()), ("", "a</th"));
    }

    #[test]
    fn reasoning_keeps_its_signature_and_redacted_blocks() {
        let mut text = StreamText::default();
        text.add(&ChatMessage::Thinking(ThinkingMessage { content: "step".into(), signature: Some("sig".into()), ..Default::default() }));
        text.add(&ChatMessage::Thinking(ThinkingMessage { redacted_thinking: Some("opaque".into()), ..Default::default() }));
        assert_eq!((text.signature.as_deref(), text.redacted.as_deref()), (Some("sig"), Some("opaque")));
        assert_eq!((text.thinking, text.content), (format!("step\n\n{REDACTED_THINKING_TEXT}"), String::new()));
        let mut reply = StreamText::default();
        reply.add(&ChatMessage::Assistant(AssistantMessage { content: "a".into(), reasoning: Some("r".into()), ..Default::default() }));
        assert_eq!((reply.content.as_str(), reply.thinking.as_str()), ("a", "r"));
    }

    #[test]
    fn the_first_tool_call_after_text_starts_a_reply() {
        assert!(!StreamText::default().splits_for_tools(false, 1));
        let text = stream(&["Let me look."]);
        assert!(text.splits_for_tools(false, 2) && !text.splits_for_tools(true, 2) && !text.splits_for_tools(false, 0));
    }
}
