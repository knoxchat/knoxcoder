// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! M₂, the scratchpad of one conversation (MEM-33, REL-06).
//!
//! A few texts that matter right now, each with a relevance that fades. A question raises what it shares words with and lowers the
//! rest, so what is no longer talked about drops out. It is small by design: how many slots and tokens it has are settings, and
//! neither is the budget of the prompt.

use crate::config::MemoryConfig;
use crate::text::words::{content_words, word_set};
use crate::types::{MemoryKind, MemoryRef, text_enum};
use indexmap::IndexMap;
use knox_util::{clock, js};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashSet;

/// What the user just asked. Each turn replaces it.
pub const CURRENT_TURN: &str = "current-turn";
/// An item below this is dropped when a question passes it by.
const EVICT_BELOW: f64 = 0.2;
/// The share of the question's words that makes an item match.
const MATCH_MIN: f64 = 0.2;
const MATCH_BOOST: f64 = 0.3;
const HEADER: &str = "=== Active Working Memory ===";

text_enum! {
    Source { Semantic = "semantic", Episodic = "episodic", Graph = "graph", User = "user", Tool = "tool" } else User
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub content: String,
    pub source: Source,
    /// 0 to 1.
    pub relevance: f64,
    /// Milliseconds since 1970, like `last_refreshed`.
    pub added_at: i64,
    pub last_refreshed: i64,
    pub token_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<Map<String, Value>>,
}

/// The form in `brain_config` (IMP-18), which a window of 2.x reads as well.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Saved {
    pub items: Vec<Item>,
    #[serde(default)]
    max_slots: Option<f64>,
    #[serde(default)]
    token_budget: Option<f64>,
    #[serde(default)]
    decay_rate: Option<f64>,
    #[serde(default)]
    serialized_at: Option<i64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Stats {
    pub slot_count: usize,
    pub max_slots: f64,
    pub total_tokens: usize,
    pub token_budget: f64,
    pub oldest_item_age_ms: i64,
    pub average_relevance: f64,
    /// 0: no limit of the age.
    pub ttl_seconds: f64,
}

#[derive(Clone, Debug)]
pub struct WorkingMemory {
    items: IndexMap<String, Item>,
    max_slots: f64,
    token_budget: f64,
    /// Relevance lost per second.
    decay_rate: f64,
    ttl_ms: Option<f64>,
}

impl WorkingMemory {
    /// `w` is the window of the model, of which the scratchpad may hold a part.
    pub fn new(config: &MemoryConfig, w: u64) -> Self {
        Self {
            items: IndexMap::new(),
            max_slots: config.working_memory_max_slots,
            token_budget: config.working_memory_budget(w) as f64,
            decay_rate: config.working_memory_decay_rate,
            ttl_ms: config.working_memory_ttl().map(|seconds| seconds * 1000.0),
        }
    }

    pub fn restored(config: &MemoryConfig, w: u64, saved: Saved) -> Self {
        let mut memory = Self::new(config, w);
        memory.max_slots = saved.max_slots.unwrap_or(memory.max_slots);
        memory.token_budget = saved.token_budget.unwrap_or(memory.token_budget);
        memory.decay_rate = saved.decay_rate.unwrap_or(memory.decay_rate);
        let now = clock::now_ms();
        let faded = (now - saved.serialized_at.unwrap_or(now)) as f64 / 1000.0 * memory.decay_rate;
        for item in saved.items {
            let relevance = (item.relevance - faded).max(0.0);
            if relevance >= EVICT_BELOW {
                memory.items.insert(item.id.clone(), Item { relevance, last_refreshed: now, ..item });
            }
        }
        memory
    }

    pub fn saved(&mut self) -> Saved {
        self.fade();
        Saved {
            items: self.items.values().cloned().collect(),
            max_slots: Some(self.max_slots),
            token_budget: Some(self.token_budget),
            decay_rate: Some(self.decay_rate),
            serialized_at: Some(clock::now_ms()),
        }
    }

    /// Adds an item, or replaces the one with its id. The least relevant ones make room for a new one.
    pub fn add(&mut self, id: &str, content: &str, source: Source, relevance: f64, metadata: Option<Map<String, Value>>) {
        self.drop_expired();
        let now = clock::now_ms();
        let token_count = js::len(content).div_ceil(4);
        if let Some(item) = self.items.get_mut(id) {
            let added_at = if id == CURRENT_TURN { now } else { item.added_at };
            *item = Item { content: content.into(), relevance, last_refreshed: now, added_at, token_count, metadata, ..item.clone() };
            return;
        }
        if self.items.len() as f64 >= self.max_slots {
            self.drop_least_relevant();
        }
        while (self.tokens() + token_count) as f64 > self.token_budget && !self.items.is_empty() {
            self.drop_least_relevant();
        }
        let item = Item { id: id.into(), content: content.into(), source, relevance, added_at: now, last_refreshed: now, token_count, metadata };
        self.items.insert(id.into(), item);
    }

    /// The most relevant first.
    pub fn items(&mut self) -> Vec<Item> {
        self.drop_expired();
        self.fade();
        let mut items: Vec<Item> = self.items.values().cloned().collect();
        items.sort_by(|a, b| b.relevance.total_cmp(&a.relevance));
        items
    }

    /// Without a change to what is in it: the user may look as often as they like.
    pub fn stats(&self) -> Stats {
        let mut copy = self.clone();
        let items = copy.items();
        let count = items.len();
        Stats {
            slot_count: count,
            max_slots: self.max_slots,
            total_tokens: copy.tokens(),
            token_budget: self.token_budget,
            oldest_item_age_ms: items.iter().map(|item| clock::now_ms() - item.added_at).max().unwrap_or(0),
            average_relevance: if count == 0 { 0.0 } else { items.iter().map(|item| item.relevance).sum::<f64>() / count as f64 },
            ttl_seconds: self.ttl_ms.map_or(0.0, |ms| ms / 1000.0),
        }
    }

    /// REL-06: what belongs to the topic before must not ride into the new one.
    pub fn clear(&mut self) {
        self.items.clear();
    }

    /// The question and the results of tools are for one call; the rest stays for the conversation.
    pub fn end_call(&mut self) {
        self.items.retain(|id, item| id != CURRENT_TURN && item.source != Source::Tool);
    }

    /// Raises what shares words with `query` and lowers the rest. A message like "continue" has no such words and changes nothing.
    pub fn attend(&mut self, query: &str, config: &MemoryConfig) {
        self.drop_expired();
        let words = content_words(query);
        if words.is_empty() {
            return;
        }
        let decay = if config.wm_mismatch_decay.is_finite() { config.wm_mismatch_decay } else { 0.25 };
        for item in self.items.values_mut() {
            let has = word_set(&item.content);
            let shared = words.iter().filter(|word| has.contains(*word)).count() as f64 / words.len() as f64;
            if shared > MATCH_MIN {
                item.relevance = (item.relevance + shared * MATCH_BOOST).min(1.0);
                item.last_refreshed = clock::now_ms();
            } else {
                item.relevance = (item.relevance - decay).max(0.0);
            }
        }
        self.items.retain(|_, item| item.relevance >= EVICT_BELOW);
    }

    /// The part of the prompt with what is relevant to `query`. The question of this turn steers the search but is not said twice.
    pub fn context(&mut self, query: &str, config: &MemoryConfig) -> Option<String> {
        let words: HashSet<String> = word_set(query);
        let min = if config.wm_inject_min_relevance.is_finite() { config.wm_inject_min_relevance } else { 0.35 };
        let is_wanted = |item: &Item| {
            item.relevance >= min
                && !(item.id == CURRENT_TURN && item.source == Source::User)
                && (words.is_empty() || !words.is_disjoint(&word_set(&item.content)))
        };
        let lines: Vec<String> = self
            .items()
            .iter()
            .filter(|item| is_wanted(item))
            .map(|item| format!("[{}|rel:{}] {}", item.source, js::to_fixed(item.relevance, 2), item.content))
            .collect();
        (!lines.is_empty()).then(|| format!("{HEADER}\n{}", lines.join("\n")))
    }

    /// The memories among its texts.
    pub(super) fn refs(&self) -> HashSet<MemoryRef> {
        let parse = |id: &String| {
            let (kind, id) = id.split_once(':')?;
            Some(MemoryRef { kind: MemoryKind::parse(kind)?, id: id.parse().ok()? })
        };
        self.items.keys().filter_map(parse).collect()
    }

    /// Takes out the memories that were forgotten.
    pub fn forget(&mut self, gone: &[MemoryRef]) {
        for memory in gone {
            self.items.shift_remove(&format!("{}:{}", memory.kind, memory.id));
        }
    }

    fn fade(&mut self) {
        let (now, rate) = (clock::now_ms(), self.decay_rate);
        for item in self.items.values_mut() {
            item.relevance = (item.relevance - (now - item.last_refreshed) as f64 / 1000.0 * rate).max(0.0);
        }
    }

    fn tokens(&self) -> usize {
        self.items.values().map(|item| item.token_count).sum()
    }

    fn drop_least_relevant(&mut self) {
        self.fade();
        let mut least: Option<(usize, f64)> = None;
        for (at, item) in self.items.values().enumerate() {
            if least.is_none_or(|(_, relevance)| item.relevance < relevance) {
                least = Some((at, item.relevance));
            }
        }
        if let Some((at, _)) = least {
            self.items.shift_remove_index(at);
        }
    }

    fn drop_expired(&mut self) {
        if let Some(ttl) = self.ttl_ms {
            let now = clock::now_ms();
            self.items.retain(|_, item| (now - item.added_at) as f64 <= ttl);
        }
    }
}

#[cfg(test)]
mod tests;
