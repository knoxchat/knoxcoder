// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The evaluation of the whole agent: tasks for a [`knox_core::Core`] on a small folder, with the loop, the tools and the checkpoints
//! of the product and no window. Nothing of the product depends on this crate.
//!
//! - [`harness`] runs a [`harness::Task`] and says what came of it. The model is a script on 127.0.0.1, or a real one.
//! - [`commands`] answers the commands of the agent, so that a task needs no program and a model runs nothing on this machine.
//! - [`rust_metrics`] counts what matters in a task on Rust code.
//! - [`live`] has the tasks for a real model, and [`report`] compares and keeps their results.
//! - [`score`] lets Jev judge what an agent did.
//!
//! The golden tasks are in `tests/`. The program `knox-eval` runs the tasks of [`live`]; no test starts it.
#![forbid(unsafe_code)]

/// A constant pattern in JavaScript's syntax and meaning ([`knox_util::js::regex`]), compiled once.
macro_rules! re {
    ($pattern:expr) => {{
        static PATTERN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| knox_util::js::regex($pattern));
        &*PATTERN
    }};
}

pub mod commands;
pub mod harness;
pub mod live;
pub mod report;
pub mod rust_metrics;
pub mod score;
