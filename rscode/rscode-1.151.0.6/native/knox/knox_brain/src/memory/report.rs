// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! How much memory there is, how much of it the prompts use, and where the cycle is (`getEffectiveContext`, `getPhaseStatus`,
//! `routeTask`).

use super::Memory;
use crate::levels::Stored;
use crate::published_window;
use crate::routing;
use crate::store::{attribution, sessions};
use crate::types::MemoryTier;
use anyhow::Result;
use knox_types::protocol::brain::{EffectiveContext, MemoryCycle};
use knox_types::protocol::core::RoutedTask;
use knox_util::clock;
use serde_json::Value;

/// The newest shown memories, whose share of cited ones stands for the recall.
const CITE_RATE_ROWS: i64 = 50;
/// How long "there is nothing to remember" holds before it is looked at again (`MEMORY_ACTIVE_TTL_MS`).
const EMPTY_FOR_MS: i64 = 60_000;

/// What the prompts used since the app started.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Usage {
    last_tokens: u64,
    last_max: u64,
    saved: u64,
    /// The brain has a fact, or had none at that time.
    has_facts: bool,
    was_empty_at: Option<i64>,
}

impl Usage {
    pub fn built(&mut self, tokens: u64, window: u64) {
        (self.last_tokens, self.last_max) = (tokens, window);
    }

    pub fn saved(&mut self, tokens: u64) {
        self.saved += tokens;
    }
}

impl Memory {
    /// Sizes for the Memory page (`getEffectiveContext`). Figures of a published bench come before those of this brain.
    pub fn effective_context(&self) -> Result<EffectiveContext> {
        let (config, window) = (self.inner.brain.config(), self.inner.window());
        let ((working, budget), buffered) = match self.active_session() {
            Some(id) => self.inner.with_session(&id, |session| {
                let stats = session.memory.stats();
                session.settle_buffer(&config);
                ((stats.total_tokens, stats.token_budget), session.buffered_tokens())
            })?,
            None => ((0, config.working_memory_budget(window.w) as f64), 0),
        };
        let usage = *self.inner.usage.lock();
        let db = self.inner.db()?;
        let stored = Stored::measure(&db)?;
        let ratios = [MemoryTier::Warm, MemoryTier::Cold, MemoryTier::Frozen].map(|tier| config.compression_ratio(tier));
        let entities = db.count("SELECT COUNT(*) FROM brain_entities", [])? as u64;
        let published = published_window::load(db.dir()).unwrap_or_default();
        let rec_rolling = match published.rec_rolling {
            Some(share) => Some(share),
            None => attribution::recent_cite_rate(&db, CITE_RATE_ROWS)?,
        };
        Ok(EffectiveContext {
            c_addr: stored.addressable() as f64,
            c_use: Some(usage.last_tokens as f64),
            w: Some(window.w as f64),
            w_out: Some(window.w_out as f64),
            routed_model: Some(window.model),
            rec_rolling,
            h_0_85: published.h_0_85,
            sigma: published.sigma,
            epsilon_b: published.epsilon_b,
            epsilon_b_note: published.epsilon_b_note,
            epsilon_s: published.epsilon_s,
            epsilon_omega: published.epsilon_omega,
            rec_w: published.rec_w,
            theorem_held: published.theorem_held,
            last_context_max_tokens: Some(usage.last_max as f64),
            window_utilization: Some(if usage.last_max > 0 { usage.last_tokens as f64 / usage.last_max as f64 } else { 0.0 }),
            tier_tokens: sessions::tier_tokens(&db)?.into_iter().map(|(tier, tokens)| (tier.to_string(), tokens as f64)).collect(),
            memory_levels: stored.levels(buffered, working, ratios),
            working_memory_tokens: Some(working as f64),
            working_memory_budget: Some(budget),
            sensory_buffer_tokens: Some(buffered as f64),
            graph_entity_count: Some(entities),
            graph_channel_size: Some(entities),
            graph_max_depth: Some(config.graph_max_depth as u32),
            graph_ppr_alpha: Some(config.ppr_alpha),
            graph_ppr_epsilon: Some(config.ppr_epsilon),
            compression_ratios: MemoryTier::ALL.iter().map(|tier| (tier.to_string(), config.compression_ratio(*tier))).collect(),
            memory_tokens_saved: Some(usage.saved as f64),
        })
    }

    /// Where the cycle of memory is, and whether its rules hold (MEM-32).
    pub fn phase_status(&self) -> MemoryCycle {
        let is_scheduled = self.is_enabled() && self.inner.brain.config().consolidation_interval_hours > 0.0;
        self.inner.progress.lock().status(&self.inner.brain.cycle(), is_scheduled)
    }

    /// The model for a task (`routeTask`, IMP-17). `blocks` of code are counted when they are not known.
    pub fn route_task(&self, message: &str, blocks: Option<u32>, tools: u32) -> RoutedTask {
        let config = self.inner.brain.config();
        routing::route(&config, routing::score(message, blocks, tools), self.inner.brain.window(), &|model| self.inner.host.window_of(model))
    }

    /// What the last prompt was given (`lastInjectPayload`).
    pub fn last_prompt(&self) -> Option<Value> {
        self.inner.prompts.lock().last().map(crate::pipeline::shown::Shown::to_json)
    }

    /// Is there a fact yet? Until then the model is not offered the memory tool (`memoryToolActive`). Once there was one, the answer
    /// stays yes: tools that come and go cost the provider's cache of the prompt.
    pub fn is_worth_offering(&self) -> bool {
        if !self.is_enabled() {
            return false;
        }
        let now = clock::now_ms();
        let usage = *self.inner.usage.lock();
        if usage.has_facts || usage.was_empty_at.is_some_and(|at| now - at < EMPTY_FOR_MS) {
            return usage.has_facts;
        }
        let has_facts = self
            .inner
            .db()
            .and_then(|db| db.exists("SELECT 1 FROM brain_semantic WHERE tombstoned_at IS NULL AND valid_to IS NULL LIMIT 1", []))
            .inspect_err(|error| super::LOG.warn(format_args!("memory cannot be read: {error:#}")))
            .unwrap_or(false);
        let mut usage = self.inner.usage.lock();
        (usage.has_facts, usage.was_empty_at) = (has_facts, (!has_facts).then_some(now));
        has_facts
    }
}
