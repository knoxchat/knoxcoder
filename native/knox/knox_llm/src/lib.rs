// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Models and providers, streaming, token counts, Jev and sign-in (`core/llm`, `pkg/openai-adapters`, `pkg/fetch`, `core/jev`, `core/auth`, `host/oauth`).
#![forbid(unsafe_code)]

/// A constant pattern in JavaScript's syntax and meaning ([`knox_util::js::regex`]), compiled once.
macro_rules! re {
    ($pattern:expr) => {{
        static PATTERN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| knox_util::js::regex($pattern));
        &*PATTERN
    }};
}

pub mod catalog;
pub mod constants;
pub mod http;
pub mod jev;
pub mod messages;
pub mod model;
pub mod oauth;
pub mod templates;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod text_tools;

pub use http::{LlmError, LlmErrorKind, is_cancelled};
pub use jev::Jev;
pub use model::{Model, Models};
