// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Limits and defaults for models without live metadata (`core/llm/constants.ts`, `llmInfo.ts`).

pub const DEFAULT_MAX_TOKENS: u64 = 32_000;
pub const DEFAULT_CONTEXT_LENGTH: u64 = 1_000_000;

/// The context length of a model that reports no limit.
pub const UNLIMITED_CONTEXT: u64 = u64::MAX;

pub const TOKEN_BUFFER_FOR_SAFETY: u64 = 350;

/// The model a description without one means.
pub const DEFAULT_MODEL: &str = "anthropic/claude-sonnet-5.5";

pub(crate) struct ModelInfo {
    pub context_length: u64,
    pub max_completion_tokens: u64,
}

/// Fallback for providers other than KnoxChat and for work offline; KnoxChat models get theirs from `/v1/models`.
pub(crate) fn known_model(model: &str) -> Option<ModelInfo> {
    // Anthropic writes its names with dashes, the catalogs with dots.
    let (context_length, max_completion_tokens) = match model.replace('.', "-").as_str() {
        "gpt-6-1-sol" | "gpt-6-luna" => (1_050_000, 128_000),
        "claude-fable-5-2" | "claude-opus-5-6" | "claude-opus-5-5" | "claude-sonnet-5-6" | "claude-sonnet-5-5" | "claude-haiku-5-5" => (1_000_000, 128_000),
        _ => return None,
    };
    Some(ModelInfo { context_length, max_completion_tokens })
}

/// The context and the longest answer of a model that this module knows by its name.
pub fn limits_of(model: &str) -> Option<(u64, u64)> {
    known_model(model).map(|known| (known.context_length, known.max_completion_tokens))
}

/// `CONTEXT_LENGTH_FOR_MODEL`: the context of a request that names another model than the configured one.
pub(crate) fn context_length_of_other_model(model: &str) -> Option<u64> {
    matches!(model, "gpt-6.1-sol" | "gpt-6-luna").then_some(1_050_000)
}
