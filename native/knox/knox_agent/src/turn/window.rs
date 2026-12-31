// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The window of the model that a turn runs on (`core/agent/contextBudget.ts`, `fitWindowForCall` in `brain/TaskRouter.ts`).

use anyhow::{Result, bail};
use knox_brain::config::MemoryConfig;
use knox_brain::window::{self, MemoryWindow};
use knox_llm::messages::content::render;
use knox_types::{ChatMessage, Llm};
use std::sync::Arc;

/// How many tokens the provider counts for one of ours. Compaction uses it, so that our estimate comes near to the real use.
pub fn calibration(reported: u64, estimated: usize) -> f64 {
    if reported == 0 || estimated == 0 { 1.0 } else { (reported as f64 / estimated as f64).clamp(0.5, 3.0) }
}

/// The tokens that a turn needs before the chat itself: the system messages, the answer, and the least that memory gets.
fn needed(messages: &[ChatMessage], llm: &dyn Llm, window: &MemoryWindow, config: &MemoryConfig) -> u64 {
    let system: Vec<_> = messages.iter().filter(|message| matches!(message, ChatMessage::System { .. })).map(render).collect();
    window::count_tokens(&system.join("\n"), Some(llm), config.tokenizer_margin) + window.w_out + window::floor(window.w, config)
}

/// The model for a turn: `llm`, or `fallback` when only its window is large enough. When none is, the turn fails instead of losing a part
/// of its instructions (MEM-70).
pub fn fit(llm: Arc<dyn Llm>, fallback: Option<&Arc<dyn Llm>>, messages: &[ChatMessage], config: &MemoryConfig) -> Result<Arc<dyn Llm>> {
    let window = MemoryWindow::of(&*llm);
    let needed = needed(messages, &*llm, &window, config);
    if needed <= window.w {
        return Ok(llm);
    }
    match fallback.filter(|fallback| MemoryWindow::of(&***fallback).w >= needed) {
        Some(fallback) => Ok(Arc::clone(fallback)),
        None => bail!(
            "Memory window too small: need {needed} tokens (C_system + C_goal + W_out + W_mem^min), W={}. Route to a larger-window model or shorten system/goal. The request was not truncated.",
            window.w
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::ScriptedLlm;

    fn model(name: &str, context_length: u64) -> Arc<dyn Llm> {
        Arc::new(ScriptedLlm::new([""; 0]).with_model(name).with_context_length(context_length).with_token_count(str::len))
    }

    #[test]
    fn the_reported_use_counts_within_limits() {
        assert_eq!(calibration(1000, 100), 3.0);
        assert_eq!(calibration(10, 100), 0.5);
        assert_eq!(calibration(120, 100), 1.2);
        assert_eq!(calibration(0, 100), 1.0);
        assert_eq!(calibration(100, 0), 1.0);
    }

    #[test]
    fn a_turn_that_does_not_fit_takes_the_larger_model_or_fails() {
        let config = MemoryConfig::default();
        let messages = [ChatMessage::system("s".repeat(9_000)), ChatMessage::user("u".repeat(90_000))];
        let pick = |fallback: Option<Arc<dyn Llm>>, context_length| {
            fit(model("small", context_length), fallback.as_ref(), &messages, &config).map(|llm| llm.model().to_string()).map_err(|error| error.to_string())
        };
        assert_eq!(pick(None, 32_000), Ok("small".into()));
        assert_eq!(pick(Some(model("large", 200_000)), 32_000), Ok("small".into()), "it fits");
        assert_eq!(pick(Some(model("large", 200_000)), 8_000), Ok("large".into()));
        // 9,000 characters and 5 %, 2,000 for the answer and 1,000 for memory.
        let error = "Memory window too small: need 12450 tokens (C_system + C_goal + W_out + W_mem^min), W=8000. Route to a larger-window model or shorten system/goal. The request was not truncated.";
        assert_eq!(pick(None, 8_000), Err(error.into()));
        assert_eq!(pick(Some(model("other", 9_000)), 8_000), Err(error.into()));
    }
}
