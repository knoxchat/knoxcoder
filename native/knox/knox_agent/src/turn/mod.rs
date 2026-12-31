// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A turn of an agent (`core/agent`, and the parts of `core/context` that decide what a turn is told).
//!
//! - [`agent_loop`] is what every agent runs on, and [`chat`] is a turn of the chat on it, with the user's permissions and hooks. [`child`]
//!   runs the agents that a tool starts, with the [`rights`] of their parent.
//! - [`scope`] is what a turn knows of the project, and [`budget`] decides how much of that goes into the prompt.
//! - [`recipes`] and [`decision`] decide before a turn whether it follows a verified recipe.
//!
//! Nothing here is shared between turns but what the caller passes to both.

pub mod agent_loop;
pub mod budget;
mod calls;
pub mod chat;
pub mod child;
pub mod decision;
pub mod doom;
mod history;
pub mod memory_blocks;
pub mod oracle;
pub mod plan;
pub mod recipes;
pub mod retry;
pub mod rights;
pub mod rust_policy;
pub mod scope;
mod stream;
#[cfg(test)]
pub(crate) mod testing;
pub mod turn_context;
pub mod window;

pub use calls::{CallPieces, can_run_in_parallel};
pub use history::{CANCELLED_CALL, inject_instruction};
