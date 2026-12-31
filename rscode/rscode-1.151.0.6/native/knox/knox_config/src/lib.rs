// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Settings, rules, skills, hooks, sessions on disk, and the policy for tools and commands (`core/config`, `pkg/config-yaml`, `core/skills`, `core/promptFiles`, `core/hooks`, `core/data`, `core/util`, `core/tools/toolPolicy.ts`, `core/agent/permissions.ts`).
#![forbid(unsafe_code)]

/// A constant pattern in JavaScript's syntax and meaning ([`knox_util::js::regex`]), compiled once.
macro_rules! re {
    ($pattern:expr) => {{
        static PATTERN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| knox_util::js::regex($pattern));
        &*PATTERN
    }};
}

pub mod agent_profile;
pub mod clipboard;
pub mod config;
pub mod dev_data;
pub mod fetch;
pub mod hooks;
pub mod patch;
pub mod permissions;
pub mod policy;
pub mod project_path;
pub mod prompts;
pub mod rules;
pub mod schema;
pub mod sessions;
pub mod settings;
pub mod skills;
pub mod team_bundle;
pub mod text;
pub mod tool_names;
pub mod walk;
pub mod yaml;
