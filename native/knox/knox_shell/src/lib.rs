// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Terminals, shell jobs, pseudo terminals and build logs: what KnoxCoder had in `core/tools/shellJobs.ts` and
//! `core/tools/build`.
#![forbid(unsafe_code)]

/// The [`js::regex`](knox_util::js::regex) of a constant pattern, compiled once.
macro_rules! pattern {
    ($pattern:expr) => {{
        static PATTERN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| knox_util::js::regex($pattern));
        &*PATTERN
    }};
}

pub mod build;
pub mod compile_commands;
pub mod job_board;
pub mod jobs;
pub mod maintainers;
pub mod process;
pub mod pty_session;
pub mod session;
