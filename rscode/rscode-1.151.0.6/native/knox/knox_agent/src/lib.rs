// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Knox's agent: code edits, syntax trees, the repo map and the compaction of long chats (`core/edit`, `core/diff`,
//! `core/compaction`, `core/util/treeSitter.ts`, `core/util/generateRepoMap.ts`), what a message can bring along from the project and
//! elsewhere (`core/context`), the slash commands (`core/commands`), and the loop that it all runs on (`core/agent`).
#![forbid(unsafe_code)]

/// A constant pattern in JavaScript's syntax and meaning ([`knox_util::js::regex`]), compiled once.
macro_rules! re {
    ($pattern:expr) => {{
        static PATTERN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| knox_util::js::regex($pattern));
        &*PATTERN
    }};
}

pub mod ast;
pub mod autonomous;
pub mod commands;
pub mod compaction;
pub mod context;
pub mod edit;
pub mod language_info;
pub mod memory;
pub mod repo_map;
#[cfg(test)]
mod testing;
pub mod turn;
