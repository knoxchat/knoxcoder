// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The types, traits and messages that every Knox crate shares. Ported from `extensions/knox/src/core/index.d.ts`,
//! `core/tools/errors.ts` and `core/protocol/*`.
//!
//! Nothing here does I/O. The JSON shape of a type is the TypeScript one (camelCase, absent = `undefined`), because
//! sessions, configs and exports written by KnoxCoder 2.x must still load.
#![forbid(unsafe_code)]

pub mod chat;
pub mod checkpoint;
pub mod config;
pub mod error;
pub mod ide;
pub mod llm;
pub mod protocol;
pub mod tool;

pub use chat::*;
pub use checkpoint::*;
pub use config::*;
pub use error::*;
pub use ide::*;
pub use llm::*;
pub use tool::*;

/// Cooperative cancellation: the role of `AbortSignal`.
pub use tokio_util::sync::CancellationToken;

#[cfg(test)]
mod tests;
