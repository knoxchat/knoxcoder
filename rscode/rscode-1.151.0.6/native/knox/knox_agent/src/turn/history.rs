// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The transcript of a loop and its size. Each message is counted once, and searched once for text that the chat has already, so a round
//! costs what it adds and not what came before it.

use super::plan::Plan;
use super::window::calibration;
use crate::compaction::{CompactionConfig, Deduplicator, TurnCompaction, compact_with_model, history_budget};
use anyhow::Result;
use knox_brain::window::MemoryWindow;
use knox_llm::Jev;
use knox_llm::constants::TOKEN_BUFFER_FOR_SAFETY;
use knox_llm::messages::compile::Budget;
use knox_llm::messages::tokens::{count_message_tokens, count_tool_tokens};
use knox_types::protocol::events::CompactionApplied;
use knox_types::{CancellationToken, ChatMessage, Llm, Tool};
use std::collections::HashSet;

/// What a tool call without a result gets, because a provider refuses a transcript where one is missing.
pub const CANCELLED_CALL: &str = "This tool call was cancelled before it had a result.";

pub(super) struct History<'a> {
    pub messages: &'a mut Vec<ChatMessage>,
    /// Per message, as far as they are counted.
    tokens: Vec<usize>,
    total: usize,
    blocks: Deduplicator,
    /// So many messages went through `blocks`.
    deduplicated: usize,
    /// How many tokens the provider counts for one of ours.
    ratio: f64,
}

/// What a compaction uses.
pub(super) struct CompactWith<'a> {
    pub llm: &'a dyn Llm,
    pub jev: Option<&'a Jev>,
    pub plan: Option<&'a dyn Plan>,
    pub tools: &'a [Tool],
    pub turn: &'a TurnCompaction,
    pub cancel: &'a CancellationToken,
}

impl<'a> History<'a> {
    pub fn new(messages: &'a mut Vec<ChatMessage>) -> Self {
        Self { messages, tokens: Vec::new(), total: 0, blocks: Deduplicator::default(), deduplicated: 0, ratio: 1.0 }
    }

    fn count(&mut self) -> usize {
        for message in &self.messages[self.tokens.len()..] {
            let tokens = count_message_tokens(message);
            self.tokens.push(tokens);
            self.total += tokens;
        }
        self.total
    }

    /// The provider has told how many tokens the last request had.
    pub fn observe_usage(&mut self, reported: u64, tools: &[Tool]) {
        // It counts the schemas of the tools too. Without them in our number, the first round with tools would shrink the window to a third.
        self.ratio = calibration(reported, self.count() + count_tool_tokens(tools));
    }

    /// Makes room for the next round (HL-16, `createAgentLoopCompactor`). The transcript stays as it is when this fails or is dropped.
    pub async fn compact(&mut self, with: CompactWith<'_>) -> Result<()> {
        let window = MemoryWindow::of(with.llm);
        let context_length = (window.w as f64 / self.ratio) as u64;
        let budget = Budget {
            context_length,
            max_tokens: window.w_out.min(context_length / 4),
            tool_tokens: count_tool_tokens(with.tools) as u64,
            safety_buffer: TOKEN_BUFFER_FOR_SAFETY,
        };
        let config = CompactionConfig::default();

        let mut total = self.count();
        let mut shorter = Vec::new();
        let mut saved = 0;
        let last = self.messages.len().saturating_sub(1);
        for index in self.deduplicated..last {
            if let Some((message, saved_here)) = self.blocks.shorten_default(&self.messages[index]) {
                let tokens = count_message_tokens(&message);
                total = total - self.tokens[index] + tokens;
                saved += saved_here;
                shorter.push((index, message, tokens));
            }
        }
        self.deduplicated = last;
        if total <= history_budget(budget, config.max_history_ratio) {
            let event = CompactionApplied {
                tokens_saved: saved as u64,
                original_message_count: self.messages.len() as u32,
                compacted_message_count: self.messages.len() as u32,
                deduplicated: true,
                summarization_method: "none".into(),
                ..Default::default()
            };
            with.turn.own((saved > 0).then_some(event));
            for (index, message, tokens) in shorter {
                self.messages[index] = message;
                self.tokens[index] = tokens;
            }
            self.total = total;
            return Ok(());
        }

        let plan = with.plan.and_then(|plan| plan.prompt_text(self.messages));
        let config = CompactionConfig { plan, ..config };
        let compaction = compact_with_model(self.messages.clone(), budget, config, Some(with.llm), with.jev, with.cancel).await?;
        with.turn.record(&compaction);
        *self.messages = compaction.messages;
        self.tokens.clear();
        self.total = 0;
        self.blocks = Deduplicator::default();
        self.deduplicated = 0;
        Ok(())
    }

    /// Adds an instruction at the end, unless a system message has it already. At the start it would change the part of the prompt that the
    /// provider has cached.
    pub fn instruct(&mut self, text: &str) {
        inject_instruction(self.messages, text);
    }
}

/// See [`History::instruct`] (`injectSystemInstruction`).
pub fn inject_instruction(messages: &mut Vec<ChatMessage>, text: &str) {
    let text = knox_util::js::trim(text);
    let marker = knox_util::js::truncate(text, 48);
    let has_it = |message: &ChatMessage| matches!(message, ChatMessage::System { content } if content.contains(marker));
    if !text.is_empty() && !messages.iter().any(has_it) {
        messages.push(ChatMessage::system(text));
    }
}

impl Drop for History<'_> {
    /// Also when the turn itself is dropped in the middle of a call.
    fn drop(&mut self) {
        answer_open_calls(self.messages);
    }
}

/// Gives each call of the last answer a result.
fn answer_open_calls(messages: &mut Vec<ChatMessage>) {
    let Some(at) = messages.iter().rposition(|message| !matches!(message, ChatMessage::Tool(_))) else { return };
    let ChatMessage::Assistant(assistant) = &messages[at] else { return };
    let answered: HashSet<&str> = messages[at + 1..]
        .iter()
        .filter_map(|message| if let ChatMessage::Tool(result) = message { Some(result.tool_call_id.as_str()) } else { None })
        .collect();
    let ids = assistant.tool_calls.iter().flatten().filter_map(|call| call.id.as_deref());
    let missing: Vec<ChatMessage> = ids.filter(|id| !answered.contains(id)).map(|id| ChatMessage::tool(id, CANCELLED_CALL)).collect();
    messages.extend(missing);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::ScriptedLlm;
    use knox_llm::messages::content::render;
    use knox_util::js;

    fn big(words: usize) -> String {
        "word ".repeat(words)
    }

    fn chat(turns: usize, words: usize) -> Vec<ChatMessage> {
        let turn = |index| [ChatMessage::user(format!("q{index} {}", big(words))), ChatMessage::assistant(format!("a{index} {}", big(words)))];
        let system = ["You are Knox.", "## Task Execution Plan\n1. do the thing"].map(ChatMessage::system);
        system.into_iter().chain((0..turns).flat_map(turn)).collect()
    }

    fn model(context_length: u64) -> ScriptedLlm {
        ScriptedLlm::new([""; 0]).with_context_length(context_length)
    }

    async fn compact(history: &mut History<'_>, llm: &dyn Llm) {
        let with = CompactWith { llm, jev: None, plan: None, tools: &[], turn: &TurnCompaction::default(), cancel: &CancellationToken::new() };
        history.compact(with).await.unwrap();
    }

    /// A rough count that is not our own.
    fn quarter(messages: &[ChatMessage]) -> usize {
        messages.iter().map(|message| js::len(&render(message)) / 4).sum()
    }

    fn has(messages: &[ChatMessage], text: &str) -> bool {
        messages.iter().any(|message| render(message).contains(text))
    }

    #[tokio::test]
    async fn fits_a_window_of_any_size() {
        for context_length in [8_000_usize, 32_000, 200_000, 1_000_000] {
            let mut messages = chat(400.min((context_length * 2).div_ceil(300)), 150);
            compact(&mut History::new(&mut messages), &model(context_length as u64)).await;
            assert!(has(&messages, "Task Execution Plan") && has(&messages, "You are Knox."));
            assert!(quarter(&messages) < context_length, "{context_length}");
        }
    }

    #[tokio::test]
    async fn never_grows_over_the_window() {
        for context_length in [8_000_usize, 32_000, 200_000] {
            let llm = model(context_length as u64);
            let mut messages = chat(0, 0);
            let mut history = History::new(&mut messages);
            for round in 0..300 {
                history.messages.push(ChatMessage::user(format!("q{round} {}", big(120))));
                history.messages.push(ChatMessage::assistant(format!("a{round} {}", big(120))));
                compact(&mut history, &llm).await;
                assert!(quarter(history.messages) < context_length, "{context_length}, round {round}");
            }
            assert!(has(history.messages, "Task Execution Plan"));
        }
    }

    #[tokio::test]
    async fn a_higher_count_of_the_provider_makes_the_window_smaller() {
        let llm = model(32_000);
        let mut messages = chat(40, 150);
        let mut history = History::new(&mut messages);
        compact(&mut history, &llm).await;
        let before = history.messages.len();
        history.observe_usage(500_000, &[]);
        compact(&mut history, &llm).await;
        assert!(history.messages.len() < before, "{before}");
    }

    /// The sizes that are kept from round to round are those of the messages, also after a text was shortened or a compaction.
    #[tokio::test]
    async fn counts_each_message_once_and_right() {
        let code = format!("```ts\n{}```", "export const value = 1;\n".repeat(60));
        let llm = model(8_000);
        let mut messages = chat(1, 10);
        let mut history = History::new(&mut messages);
        let mut shortened = false;
        for round in 0..30 {
            history.messages.push(ChatMessage::user(format!("q{round} {code}")));
            history.messages.push(ChatMessage::assistant(big(100)));
            compact(&mut history, &llm).await;
            let total = history.count();
            assert_eq!(total, history.messages.iter().map(count_message_tokens).sum::<usize>());
            assert_eq!(history.tokens.len(), history.messages.len());
            shortened |= history.messages.iter().rev().skip(1).any(|message| matches!(message, ChatMessage::User { .. }) && !render(message).contains(&code));
        }
        assert!(shortened);
    }

    #[test]
    fn an_instruction_is_added_once_and_at_the_end() {
        let mut messages = chat(1, 1);
        inject_instruction(&mut messages, " [Agent max steps] Stop now. ");
        inject_instruction(&mut messages, "[Agent max steps] Stop now.");
        inject_instruction(&mut messages, "  ");
        assert_eq!(messages.len(), 5);
        assert_eq!(messages[4], ChatMessage::system("[Agent max steps] Stop now."));
    }
}
