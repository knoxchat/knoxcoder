// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Knox Department (`core/org`): standing agent roles that work through tickets, reviews and a merge queue. This half holds
//! its records, rules and planning, all that works without a running seat; the traits are for the running half. The invariants
//! are in `extensions/knox/docs/org/contract.md`.
#![forbid(unsafe_code)]

use knox_util::i18n::Dictionary;
use std::sync::LazyLock;

/// The texts of the settings of the Department.
pub static TEXTS: LazyLock<Dictionary> = LazyLock::new(|| Dictionary::new(&[include_str!("../locales/en.json")], &[include_str!("../locales/zh.json")]));

/// A constant pattern in JavaScript's syntax and meaning ([`knox_util::js::regex`]), compiled once.
macro_rules! re {
    ($pattern:expr) => {{
        static PATTERN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| knox_util::js::regex($pattern));
        &*PATTERN
    }};
}

pub mod audit;
pub mod bench;
pub mod board;
pub mod brain;
pub mod budget;
pub mod changes;
pub mod chart;
pub mod charter;
pub mod checkpoint_pins;
pub mod contracts;
pub mod crew;
pub mod department;
pub mod dependencies;
pub mod dispatcher;
pub mod docs_follow;
pub mod dossier;
pub mod drive;
pub mod epic;
mod files;
pub mod gc;
pub mod git_host;
pub mod handoff;
pub mod hiring;
pub mod hooks;
pub mod host;
pub mod human_seats;
pub mod jobs;
pub mod kill_switch;
pub mod landing;
pub mod lease;
pub mod memory;
pub mod on_call;
pub mod org_config;
pub mod org_files;
pub mod org_report;
pub mod org_tools;
pub mod outputs;
pub mod overlap;
pub mod ownership;
pub mod patch;
pub mod policy;
pub mod ports;
pub mod preflight;
pub mod queue;
pub mod recipes;
pub mod release;
pub mod reorg;
pub mod replay;
pub mod repos;
pub mod resume;
pub mod risk;
pub mod rituals;
pub mod roadmap;
pub mod rounds;
pub mod runner;
pub mod sanitize;
pub mod scope_changes;
pub mod scorecard;
pub mod seat;
pub mod security;
pub mod session;
pub mod settings;
pub mod shape;
pub mod staffing;
pub mod stages;
pub mod store;
pub mod trees;
pub mod types;
pub mod work;
pub mod workflow;

#[cfg(test)]
mod eval;
#[cfg(test)]
mod parity;
#[cfg(test)]
mod testing;
