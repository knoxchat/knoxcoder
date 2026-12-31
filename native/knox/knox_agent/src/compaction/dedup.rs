// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Replaces files and code blocks that a chat already contains, such as a file that the user attaches twice.

use knox_llm::messages::{content::render, markers, tokens::count_tokens};
use knox_types::{ChatMessage, MessageContent, MessagePart};
use knox_util::js;
use sha1::{Digest, Sha1};
use std::collections::HashSet;
use std::ops::Range;

const REPLACEMENT: &str = "[Previously shown content - see above]";
/// A shorter code block stays.
const MIN_BLOCK_LENGTH: usize = 200;
const MIN_BLOCK_TOKENS: usize = 100;

/// Knows the blocks that a chat has shown so far.
#[derive(Clone, Debug, Default)]
pub(crate) struct Deduplicator {
    seen: HashSet<[u8; 20]>,
}

impl Deduplicator {
    /// The next message with a note in place of the blocks that an earlier one has, but for their white space, and how many tokens that
    /// saves. `None`: it stays as it is, as system messages and memory (MEM-63) always do.
    pub fn shorten(&mut self, message: &ChatMessage, min_block_tokens: usize) -> Option<(ChatMessage, usize)> {
        let text = render(message);
        let is_memory = matches!(message, ChatMessage::User { .. }) && markers::is_memory_block(&text);
        if is_memory || matches!(message, ChatMessage::System { .. }) {
            return None;
        }
        let mut saved = 0;
        let mut shorter = String::new();
        let mut copied = 0;
        for block in blocks(&text) {
            let tokens = count_tokens(&text[block.clone()]);
            if tokens < min_block_tokens || self.seen.insert(key(&text[block.clone()])) {
                continue;
            }
            let saved_here = tokens.saturating_sub(count_tokens(REPLACEMENT));
            if saved_here > 20 {
                shorter.extend([&text[copied..block.start], REPLACEMENT]);
                copied = block.end;
                saved += saved_here;
            }
        }
        if copied == 0 {
            return None;
        }
        shorter += &text[copied..];
        let mut message = message.clone();
        set_text(&mut message, shorter);
        Some((message, saved))
    }

    pub fn shorten_default(&mut self, message: &ChatMessage) -> Option<(ChatMessage, usize)> {
        self.shorten(message, MIN_BLOCK_TOKENS)
    }
}

fn key(block: &str) -> [u8; 20] {
    Sha1::digest(re!(r"\s+").replace_all(block, " ").trim_matches(' ')).into()
}

/// Shortens all messages but the last one, and returns how many tokens that saves.
pub(super) fn deduplicate(messages: &mut [ChatMessage], min_block_tokens: usize) -> usize {
    let mut blocks = Deduplicator::default();
    let mut saved = 0;
    let Some((_, earlier)) = messages.split_last_mut() else { return 0 };
    for message in earlier {
        if let Some((shorter, saved_here)) = blocks.shorten(message, min_block_tokens) {
            *message = shorter;
            saved += saved_here;
        }
    }
    saved
}

pub(super) fn deduplicate_default(messages: &mut [ChatMessage]) -> usize {
    deduplicate(messages, MIN_BLOCK_TOKENS)
}

/// The long code blocks of a text, or all of it when it has none and is twice as long.
fn blocks(text: &str) -> Vec<Range<usize>> {
    let is_long = |range: &Range<usize>| js::len(&text[range.clone()]) >= MIN_BLOCK_LENGTH;
    let blocks: Vec<_> = re!(r"```[\s\S]*?```").find_iter(text).map(|found| found.range()).filter(is_long).collect();
    if blocks.is_empty() && js::len(text) >= MIN_BLOCK_LENGTH * 2 { vec![0..text.len()] } else { blocks }
}

/// Replaces the text and keeps the images.
fn set_text(message: &mut ChatMessage, text: String) {
    let content = match message {
        ChatMessage::User { content } => content,
        ChatMessage::Assistant(message) => &mut message.content,
        ChatMessage::Thinking(message) => &mut message.content,
        ChatMessage::System { content } => return *content = text,
        ChatMessage::Tool(message) => return message.content = text,
    };
    match content {
        MessageContent::Parts(parts) if parts.iter().any(|part| matches!(part, MessagePart::ImageUrl { .. })) => {
            parts.retain(|part| matches!(part, MessagePart::ImageUrl { .. }));
            parts.insert(0, MessagePart::Text { text });
        }
        _ => *content = text.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fence(label: &str) -> String {
        format!("```ts\n{}```", format!("export const {label} = \"{}\";\n", "x".repeat(80)).repeat(8))
    }

    #[test]
    fn replaces_later_copies_of_code_blocks() {
        let (a, b) = (fence("alpha"), fence("beta"));
        let first = ChatMessage::user(format!("first\n{a}\nthen\n{b}"));
        let mut messages = [first.clone(), ChatMessage::assistant(format!("echo\n{a}\nand\n{b}")), ChatMessage::user("thanks")];
        assert!(deduplicate(&mut messages, 20) > 0);
        assert_eq!(messages[0], first);
        assert_eq!(messages[1], ChatMessage::assistant(format!("echo\n{REPLACEMENT}\nand\n{REPLACEMENT}")));
    }

    #[test]
    fn leaves_memory_blocks() {
        let body = format!("```ts\n{}```", "const secret = 1;\n".repeat(40));
        let memory = ChatMessage::user(format!("{}\n> ## Relevant Memory Context\n{body}\n{}", markers::MEMORY_BLOCK_OPEN, markers::MEMORY_BLOCK_CLOSE));
        let mut messages = [ChatMessage::user(format!("shown\n{body}")), memory.clone(), ChatMessage::user("go")];
        assert_eq!(deduplicate(&mut messages, 20), 0);
        assert_eq!(messages[1], memory);
    }

    #[test]
    fn keeps_the_images_of_a_message() {
        // 2.x replaced the whole content by its text.
        let code = fence("alpha");
        let with_image = |text: &str| -> ChatMessage {
            let parts = json!([{"type": "text", "text": text}, {"type": "imageUrl", "imageUrl": {"url": "data:image/png;base64,AA=="}}]);
            serde_json::from_value(json!({"role": "user", "content": parts})).unwrap()
        };
        let mut messages = [ChatMessage::user(code.clone()), with_image(&format!("see\n{code}")), ChatMessage::user("go")];
        deduplicate(&mut messages, 20);
        assert_eq!(messages[1], with_image(&format!("see\n{REPLACEMENT}")));
    }
}
