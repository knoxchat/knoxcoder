// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Knox's tools: what the model may call, and the way from a call to its result (`core/tools`).
//!
//! - A tool is one [`BuiltinTool`] in one file of [`tools`]: its definition, the facts the pipeline needs, and `run`.
//! - [`registry`] lists them and picks those a session offers; [`deferred`] keeps rarely used ones off the list.
//! - [`run::run_tool`] is the way in for the agent loop: checkpoint, call, verification, events.
//! - [`call::call_tool`] is the way in for tools that call tools: arguments, hooks, policy, locks, time limit, retries.
//! - [`write::commit`] is the only way a tool changes files.
#![forbid(unsafe_code)]

/// A constant pattern in JavaScript's syntax and meaning ([`knox_util::js::regex`]), compiled once.
macro_rules! re {
    ($pattern:expr) => {{
        static PATTERN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| knox_util::js::regex($pattern));
        &*PATTERN
    }};
}

pub mod args;
pub mod call;
pub mod child;
pub mod context;
pub mod deferred;
pub mod edit;
pub mod events;
mod folders;
pub mod guards;
pub mod layer;
pub mod plan;
pub mod registry;
pub mod review;
pub mod ripgrep;
pub mod run;
pub mod rust_defaults;
pub mod rust_project;
pub mod staged;
pub mod subagent;
pub mod tags;
pub mod templates;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod tool;
pub mod tools;
pub mod truncate;
pub mod verify;
pub mod worktree;
pub mod write;

pub use context::{CallOptions, Services, ToolContext};
pub use tool::{Args, BuiltinTool, Effect, Spec};
