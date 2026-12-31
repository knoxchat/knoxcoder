// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The memory of earlier turns stays where it was in the prompt (FIX-10, `core/context/memoryBlockHistory.ts`).
//!
//! The notes for a turn are not part of the saved chat. In the next turn they would be gone from the middle of the prompt, and the provider
//! could reuse its cache only up to there. So each block is remembered with the message that it stood before, and put back.

use indexmap::IndexMap;
use knox_llm::messages::content::render;
use knox_llm::messages::markers::is_memory_block;
use knox_types::ChatMessage;
use sha1::{Digest, Sha1};
use std::collections::HashMap;

pub const MAX_BLOCKS: usize = 16;
/// Past the limit the older half goes at once: one cache miss, and not one in every turn.
const BLOCKS_AFTER_TRIM: usize = 8;
const MAX_SESSIONS: usize = 32;

/// A message of the user: its text, and how often the same text came before it.
type Anchor = ([u8; 20], usize);

/// The blocks of the chats of one window. After a restart, the first request of a chat goes without its old blocks.
#[derive(Clone, Debug, Default)]
pub struct MemoryBlocks {
    sessions: IndexMap<String, IndexMap<Anchor, String>>,
}

fn is_memory(message: &ChatMessage) -> bool {
    matches!(message, ChatMessage::User { .. }) && is_memory_block(&render(message))
}

impl MemoryBlocks {
    /// Remembers the memory in this request, and puts back that of earlier turns (`stabilizeMemoryBlocks`).
    pub fn stabilize(&mut self, session_id: &str, messages: Vec<ChatMessage>) -> Vec<ChatMessage> {
        let mut seen = HashMap::<[u8; 20], usize>::new();
        let anchors: Vec<Option<Anchor>> = messages
            .iter()
            .map(|message| {
                if !matches!(message, ChatMessage::User { .. }) || is_memory(message) {
                    return None;
                }
                let text = Sha1::digest(render(message).as_bytes()).into();
                let count = seen.entry(text).or_default();
                *count += 1;
                Some((text, *count))
            })
            .collect();

        for (message, anchor) in messages.iter().zip(anchors.iter().skip(1)) {
            if let Some(anchor) = anchor
                && is_memory(message)
            {
                let blocks = self.sessions.entry(session_id.into()).or_default();
                blocks.shift_remove(anchor);
                blocks.insert(*anchor, render(message).into_owned());
            }
        }
        if self.sessions.len() > MAX_SESSIONS {
            self.sessions.shift_remove_index(0);
        }
        let Some(blocks) = self.sessions.get_mut(session_id) else { return messages };
        if blocks.len() > MAX_BLOCKS {
            blocks.drain(..blocks.len() - BLOCKS_AFTER_TRIM);
        }

        let mut out: Vec<ChatMessage> = Vec::with_capacity(messages.len() + blocks.len());
        for (message, anchor) in messages.into_iter().zip(anchors) {
            if let Some(block) = anchor.and_then(|anchor| blocks.get(&anchor))
                && !out.last().is_some_and(is_memory)
            {
                out.push(ChatMessage::user(block.clone()));
            }
            out.push(message);
        }
        out
    }

    /// For a chat that was deleted, or compacted by the user.
    pub fn forget(&mut self, session_id: &str) {
        self.sessions.shift_remove(session_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn::budget::{DEFAULT_CAP, pack, split_injected};

    fn system() -> ChatMessage {
        ChatMessage::system("You are Knox.")
    }

    fn memory(note: &str) -> String {
        format!("<memory-context>\n=== Relevant Knowledge from Memory ===\n[mem:semantic:1] [fact] {note}\n</memory-context>")
    }

    /// What a request is made of: the chat, the notes for this turn, then the notes of earlier turns.
    fn request(blocks: &mut MemoryBlocks, session: &str, chat: &[ChatMessage], notes: &str) -> Vec<ChatMessage> {
        let messages = [system()].into_iter().chain(chat.iter().cloned()).collect();
        blocks.stabilize(session, pack(messages, split_injected(notes), DEFAULT_CAP))
    }

    fn blocks_of(messages: &[ChatMessage]) -> Vec<(usize, String)> {
        messages.iter().enumerate().filter(|(_, message)| is_memory(message)).map(|(index, message)| (index, render(message).into_owned())).collect()
    }

    fn user(text: &str) -> ChatMessage {
        ChatMessage::user(text)
    }

    fn knox(text: &str) -> ChatMessage {
        ChatMessage::assistant(text)
    }

    #[test]
    fn a_turn_starts_with_what_the_last_one_sent() {
        let mut blocks = MemoryBlocks::default();
        let deploy = memory("deploys go through helm");
        let first = request(&mut blocks, "s", &[user("how do we deploy")], &deploy);
        assert_eq!(blocks_of(&first).iter().map(|(index, _)| *index).collect::<Vec<_>>(), [1]);
        assert_eq!(first.len(), 3);

        // After a round of tools, nothing before the new messages moves.
        let later = request(&mut blocks, "s", &[user("how do we deploy"), knox("checking")], &deploy);
        assert_eq!(later[..first.len()], first);

        let chat = [user("how do we deploy"), knox("checking"), knox("with helm"), user("and rollback?")];
        let second = request(&mut blocks, "s", &chat, &memory("rollback is helm rollback"));
        assert_eq!(second[..later.len()], later);
        let found = blocks_of(&second);
        assert_eq!(found.len(), 2);
        assert!(found[0].1.contains("deploys go through helm") && found[1].1.contains("rollback is helm rollback"));
        assert_eq!(found[1].0, second.len() - 2);
        assert_eq!(second.last(), Some(&user("and rollback?")));

        assert_eq!(pack(second.clone(), Vec::new(), DEFAULT_CAP), second, "packing again moves nothing");
    }

    #[test]
    fn a_turn_without_notes_keeps_the_old_ones() {
        let mut blocks = MemoryBlocks::default();
        request(&mut blocks, "s", &[user("how do we deploy")], &memory("deploys go through helm"));
        let second = request(&mut blocks, "s", &[user("how do we deploy"), knox("with helm"), user("thanks")], "");
        assert_eq!(blocks_of(&second).iter().map(|(index, _)| *index).collect::<Vec<_>>(), [1]);
    }

    #[test]
    fn chats_do_not_share_notes() {
        let mut blocks = MemoryBlocks::default();
        request(&mut blocks, "a", &[user("status?")], &memory("note for a"));
        assert_eq!(blocks_of(&request(&mut blocks, "b", &[user("status?")], "")), []);

        let again = request(&mut blocks, "a", &[user("status?"), knox("fine"), user("status?")], &memory("second note"));
        assert_eq!(blocks_of(&again).iter().map(|(_, text)| text.contains("second note")).collect::<Vec<_>>(), [false, true]);

        blocks.forget("a");
        assert_eq!(blocks_of(&request(&mut blocks, "a", &[user("status?")], "")), []);
    }

    #[test]
    fn past_the_limit_the_older_half_goes() {
        let mut blocks = MemoryBlocks::default();
        let mut chat = Vec::new();
        let mut kept = Vec::new();
        for i in 0..=MAX_BLOCKS {
            chat.push(user(&format!("question {i}")));
            kept = blocks_of(&request(&mut blocks, "long", &chat, &memory(&format!("note {i}"))));
            chat.push(knox(&format!("answer {i}")));
        }
        assert_eq!(kept.len(), BLOCKS_AFTER_TRIM);
        assert!(kept.last().unwrap().1.contains(&format!("note {MAX_BLOCKS}")));
        assert!(!kept.iter().any(|(_, text)| text.contains("note 0\n")));
    }

    #[test]
    fn forgets_the_oldest_chat() {
        let mut blocks = MemoryBlocks::default();
        for i in 0..=MAX_SESSIONS {
            request(&mut blocks, &i.to_string(), &[user("status?")], &memory("note"));
        }
        assert_eq!(blocks.sessions.len(), MAX_SESSIONS);
        assert!(!blocks.sessions.contains_key("0"));
    }

    #[test]
    fn keeps_the_same_blocks_as_2x() {
        let steps = crate::testing::fixture::<serde_json::Value>("turn.json")["stable"].take();
        let steps: Vec<(String, Vec<ChatMessage>, Vec<ChatMessage>)> = serde_json::from_value(steps).unwrap();
        let mut blocks = MemoryBlocks::default();
        for (session, packed, stable) in steps {
            assert_eq!(blocks.stabilize(&session, packed), stable);
        }
    }
}
