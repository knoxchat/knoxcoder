// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Shortens a chat that does not fit the context of the model (`core/compaction`).
//!
//! Four steps, each only when the one before was not enough: repeated files go, the older messages become a summary, the least
//! relevant messages go, and long ones are cut. System messages, memory, plans, the last messages and pairs of a tool call and
//! its result stay.

mod dedup;
mod loop_state;
mod relevance;
mod summary;
mod tool_pairs;
mod turn;

pub(crate) use dedup::Deduplicator;
pub use loop_state::{RecipeMode, recipe_line};
pub use turn::{HistoryCompactor, TurnCompaction};

use anyhow::Result;
use knox_llm::Jev;
use knox_llm::messages::compile::Budget;
use knox_llm::messages::{content::render, markers, tokens::count_message_tokens};
use knox_types::protocol::events::CompactionApplied;
use knox_types::{CancellationToken, ChatMessage, Llm};
use relevance::Scored;
use std::time::Duration;
use summary::SummaryLimits;
use tokio::task::spawn_blocking;

/// A history over this part of the context is compacted.
pub const COMPACT_TRIGGER_RATIO: f64 = 0.75;
/// How many tool results can go before a model writes the summary. A short turn gets no extra request (K-063).
pub const MIN_TOOL_RESULTS_FOR_MODEL: usize = 5;
const PRESERVED_WHEN_PRUNING: usize = 4;
const CUT_CHARS: usize = 200;

#[derive(Clone, Debug, PartialEq)]
pub struct CompactionConfig {
    pub enabled: bool,
    pub max_history_ratio: f64,
    /// The last messages, which stay as they are.
    pub preserve_recent: usize,
    /// Only a message with more tokens is cut.
    pub cut_threshold: usize,
    pub deduplicate: bool,
    pub max_summary_tokens: usize,
    pub min_tool_results_for_model: usize,
    pub model_time_limit: Duration,
    pub max_model_input_tokens: usize,
    /// The text of the session's plan, which stays in the chat.
    pub plan: Option<String>,
}

impl Default for CompactionConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_history_ratio: COMPACT_TRIGGER_RATIO,
            preserve_recent: 6,
            cut_threshold: 200,
            deduplicate: true,
            max_summary_tokens: 300,
            min_tool_results_for_model: MIN_TOOL_RESULTS_FOR_MODEL,
            model_time_limit: Duration::from_secs(8),
            max_model_input_tokens: 6000,
            plan: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SummaryMethod {
    Heuristic,
    Model,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Summary {
    pub text: String,
    pub method: SummaryMethod,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Compaction {
    pub messages: Vec<ChatMessage>,
    pub total_tokens: usize,
    pub tokens_saved: usize,
    pub deduplicated: bool,
    pub summary: Option<Summary>,
    pub original_message_count: usize,
}

impl Compaction {
    /// What the chat shows about it; `None` when nothing got shorter.
    pub fn event(&self) -> Option<CompactionApplied> {
        if self.tokens_saved == 0 && self.original_message_count <= self.messages.len() {
            return None;
        }
        let method = match self.summary.as_ref().map(|summary| summary.method) {
            Some(SummaryMethod::Heuristic) => "heuristic",
            Some(SummaryMethod::Model) => "llm",
            None => "none",
        };
        Some(CompactionApplied {
            tokens_saved: self.tokens_saved as u64,
            original_message_count: self.original_message_count as u32,
            compacted_message_count: self.messages.len() as u32,
            summarized: self.summary.is_some(),
            deduplicated: self.deduplicated,
            summarization_method: method.into(),
            summary_text: self.summary.as_ref().map(|summary| summary.text.clone()),
        })
    }
}

/// Compacts without a model (`compactMessages`). This reads all of the chat, so call it on a thread that may block.
pub fn compact(messages: Vec<ChatMessage>, budget: Budget, config: CompactionConfig) -> Compaction {
    let mut work = Work::new(messages, budget, config);
    if work.is_done {
        return work.finish();
    }
    let old = work.old_messages();
    if old > 0 {
        work.summarize(old, None);
    }
    if !work.fits() {
        let scores = work.score();
        work.shorten(&scores);
    }
    work.finish()
}

/// Compacts with `llm` for the summary, when enough tool results can go, and with Jev to judge what is relevant. Without them, or
/// when they fail, it works like [`compact`]; only with `failOpen: false` a failure of Jev is an error (`compactMessagesAsync`).
pub async fn compact_with_model(
    messages: Vec<ChatMessage>,
    budget: Budget,
    config: CompactionConfig,
    llm: Option<&dyn Llm>,
    jev: Option<&Jev>,
    cancel: &CancellationToken,
) -> Result<Compaction> {
    let removable = messages.len().saturating_sub(config.preserve_recent);
    let tool_results = messages[..removable].iter().filter(|message| matches!(message, ChatMessage::Tool(_))).count();
    let llm = llm.filter(|_| tool_results >= config.min_tool_results_for_model);

    let (mut work, old) = spawn_blocking(move || {
        let work = Work::new(messages, budget, config);
        let old = if work.is_done { 0 } else { work.old_messages() };
        (work, old)
    })
    .await?;
    if work.is_done {
        return Ok(work.finish());
    }
    let mut text = None;
    if let Some(llm) = llm.filter(|_| old > 0) {
        let limits = SummaryLimits {
            summary_tokens: work.config.max_summary_tokens,
            input_tokens: work.config.max_model_input_tokens,
            time: work.config.model_time_limit,
        };
        text = summary::summarize_with_model(llm, &work.current[..old], &limits, cancel).await;
    }
    let (mut work, mut scores) = spawn_blocking(move || {
        if old > 0 {
            work.summarize(old, text);
        }
        let scores = if work.fits() { Vec::new() } else { work.score() };
        (work, scores)
    })
    .await?;
    if work.fits() {
        return Ok(work.finish());
    }
    if let Some(jev) = jev {
        relevance::ask_jev(jev, &work.current, &mut scores, cancel).await?;
    }
    Ok(spawn_blocking(move || {
        work.shorten(&scores);
        work.finish()
    })
    .await?)
}

/// Tokens that a history may have: what the context leaves, but no more than its part of it (`calculateHistoryBudget`).
pub fn history_budget(budget: Budget, max_history_ratio: f64) -> usize {
    let left = [budget.max_tokens, budget.tool_tokens, budget.safety_buffer].into_iter().fold(budget.context_length, u64::saturating_sub);
    left.min((budget.context_length as f64 * max_history_ratio) as u64) as usize
}

pub fn count_tokens(messages: &[ChatMessage]) -> usize {
    messages.iter().map(count_message_tokens).sum()
}

struct Work {
    config: CompactionConfig,
    budget: usize,
    current: Vec<ChatMessage>,
    /// Of the history before it was shortened. `None` when there is nothing to remember or to do.
    loop_state: Option<String>,
    is_done: bool,
    original_count: usize,
    saved: usize,
    deduplicated: bool,
    summary: Option<Summary>,
}

impl Work {
    fn new(messages: Vec<ChatMessage>, budget: Budget, config: CompactionConfig) -> Self {
        let mut work = Self {
            budget: history_budget(budget, config.max_history_ratio),
            original_count: messages.len(),
            current: messages,
            loop_state: None,
            is_done: false,
            saved: 0,
            deduplicated: false,
            summary: None,
            config,
        };
        if !work.config.enabled {
            work.is_done = true;
            return work;
        }
        let original = work.current.clone();
        if work.config.deduplicate {
            work.saved = dedup::deduplicate_default(&mut work.current);
            work.deduplicated = work.saved > 0;
        }
        work.is_done = work.fits();
        if !work.is_done {
            work.loop_state = loop_state::describe(&original, work.config.plan.as_deref());
            work.keep_loop_state();
        }
        work
    }

    fn fits(&self) -> bool {
        count_tokens(&self.current) <= self.budget
    }

    fn keep_loop_state(&mut self) {
        if let Some(state) = &self.loop_state {
            loop_state::insert(&mut self.current, state);
        }
    }

    /// How many messages at the start a summary can replace; 0 when it is not worth it.
    fn old_messages(&self) -> usize {
        let boundary = tool_pairs::adjust_boundary(&self.current, self.current.len().saturating_sub(self.config.preserve_recent));
        if boundary > 2 { boundary } else { 0 }
    }

    /// Replaces the first `old` messages by a summary, `text` or one without a model, when that saves anything.
    fn summarize(&mut self, old: usize, text: Option<String>) {
        let method = if text.is_some() { SummaryMethod::Model } else { SummaryMethod::Heuristic };
        let text = text.unwrap_or_else(|| summary::summarize_heuristically(&self.current[..old], self.config.max_summary_tokens * 4));
        let message = ChatMessage::system(text.clone());
        let before = count_tokens(&self.current[..old]);
        let Some(saved) = before.checked_sub(count_message_tokens(&message)).filter(|saved| *saved > 0) else { return };
        self.saved += saved;
        self.summary = Some(Summary { text, method });

        // The system prompt and all injected system messages stay, wherever they are. An earlier summary is part of the new one.
        let is_kept = |message: &&ChatMessage| matches!(message, ChatMessage::System { content } if !markers::is_conversation_summary(content));
        let (injected, other): (Vec<&ChatMessage>, Vec<&ChatMessage>) = self.current.iter().filter(is_kept).partition(|message| is_injected(&render(message)));
        let mut head: Vec<ChatMessage> = other.into_iter().take(1).chain(injected).cloned().collect();
        head.push(message);
        let is_in_head = |message: &ChatMessage| matches!(message, ChatMessage::System { .. }) && head.contains(message);
        let recent: Vec<ChatMessage> = self.current[old..].iter().filter(|message| !is_in_head(message)).cloned().collect();
        head.extend(recent);
        self.current = head;
        self.keep_loop_state();
    }

    fn score(&self) -> Vec<Scored> {
        relevance::score(&self.current, self.config.preserve_recent.min(PRESERVED_WHEN_PRUNING))
    }

    /// Removes the least relevant messages, then cuts long ones, until the history fits.
    fn shorten(&mut self, scores: &[Scored]) {
        self.saved += relevance::prune(&mut self.current, scores, self.budget);
        let mut tokens = count_tokens(&self.current);
        if self.current.len() <= 2 {
            return;
        }
        let last = self.current.len() - 1;
        for message in &mut self.current[..last] {
            if tokens <= self.budget {
                break;
            }
            let text = render(message);
            if matches!(message, ChatMessage::System { .. }) || markers::is_protected(&text) || markers::is_conversation_summary(&text) {
                continue;
            }
            let message_tokens = count_message_tokens(message);
            if message_tokens > self.config.cut_threshold
                && let Some((shorter, saved)) = summary::cut_message(message, message_tokens, CUT_CHARS)
            {
                *message = shorter;
                self.saved += saved;
                tokens = tokens.saturating_sub(saved);
            }
        }
    }

    fn finish(self) -> Compaction {
        Compaction {
            total_tokens: count_tokens(&self.current),
            messages: self.current,
            tokens_saved: self.saved,
            deduplicated: self.deduplicated,
            summary: self.summary,
            original_message_count: self.original_count,
        }
    }
}

/// System messages that Knox adds to a turn, unlike the system prompt.
fn is_injected(text: &str) -> bool {
    markers::is_protected(text) || markers::is_stable_prefix(text) || text.contains(markers::TURN_CONTEXT)
}

#[cfg(test)]
mod tests;
