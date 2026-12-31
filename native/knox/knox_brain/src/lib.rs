// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Memory Brain, recipes and soul events (`core/context/memory`, `core/context/soul`). Retrieval is lexical: no embeddings, no neural or LLM reranking (AGENTS.md).
#![forbid(unsafe_code)]

pub mod anchors;
pub mod brain;
pub mod calibration;
pub mod channel_cost;
pub mod channel_refit;
pub mod cite;
pub mod config;
pub mod credit;
pub mod edits;
pub mod entity_names;
pub mod export_crypto;
pub mod extraction;
pub mod forgetting;
pub mod fsrs;
pub mod graph;
pub mod health;
pub mod inject_format;
pub mod invariants;
pub mod levels;
pub mod llm;
pub mod memory;
pub mod metrics;
pub mod pipeline;
pub mod post_turn;
pub mod project;
pub mod project_memory;
pub mod provenance;
pub mod published_window;
pub mod recipes;
pub mod refit;
pub mod reserved_slots;
pub mod retrieval;
pub mod routing;
pub mod self_improve;
pub mod session_end;
pub mod sleep;
pub mod slots;
pub mod soul;
pub mod store;
pub mod summary_tree;
pub mod text;
pub mod thompson;
pub mod tiers;
pub mod time;
pub mod types;
pub mod value;
pub mod window;

#[cfg(test)]
mod parity;
#[cfg(test)]
mod testing;
