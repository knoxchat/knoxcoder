// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The short rules that a prompt has for Rust projects (RL-19, `core/context/rustPolicy.ts`). What checks a write against them is in
//! `knox_tools::guards`.

use knox_config::agent_profile::WorkspaceKind;
use knox_llm::messages::markers::RUST_POLICY;
use knox_tools::rust_defaults::{EDITION, VERSION};
use knox_types::AgentProfile;

/// What tells that a workspace is a Rust project.
#[derive(Clone, Copy, Debug, Default)]
pub struct Signs<'a> {
    pub profile: Option<AgentProfile>,
    pub workspace: Option<WorkspaceKind>,
    pub verify_command: &'a str,
    pub codebase_card: &'a str,
}

/// `rustPolicyShouldEnable`.
pub fn applies(signs: &Signs<'_>) -> bool {
    signs.profile == Some(AgentProfile::Rust)
        || signs.workspace == Some(WorkspaceKind::Cargo)
        || re!(r"(?i)^\s*cargo\b").is_match(signs.verify_command)
        || ["Cargo crate / workspace", "cargo check --workspace", "Pinned crates"].iter().any(|sign| signs.codebase_card.contains(sign))
}

/// The same bytes in every turn, because it is in the cached start of the prompt (`buildRustPolicy`).
pub fn text() -> String {
    format!(
        r#"## {RUST_POLICY}
New crate: edition {EDITION}, rust-version {VERSION}, rust-toolchain.toml channel {VERSION}. Never write edition = "2021" on a new Cargo.toml. Existing crates: MSRV / edition from rust-toolchain.toml or package.edition — never newer syntax. Pinned crate versions come from Cargo.lock.
`#![forbid(unsafe_code)]` unless the task authorizes unsafe. Every `unsafe` needs `// SAFETY:`.
No new dependency without justification.
Keep `target/` git-ignored (Knox appends `/target/` to .gitignore on cargo runs). Never commit, `git add -f`, or edit files under target/.
Zero clippy warnings at `-D warnings`. No `#[allow]` without an inline reason.
Process: read → rust-analyzer hover → ownership in prose on borrow errors → failing test first → smallest change → cargo check / clippy / test.
Before claiming a Rust task done run `builtin_build action=gate` (fmt → check → clippy -D warnings → test, every crate); no scripts/pre-commit.sh yet → `action=gate_init`. Never install the git hook.
If a fix needs >2 compile attempts, stop mutating types and reconsider design.
Forbidden: test edits to pass, todo!/unimplemented! as done, perf claims without criterion.
Roles (do not auto-spawn): rust-borrowck after 1 failed borrowck attempt; rust-review before claiming done; rust-architect for new public APIs."#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_a_rust_project() {
        let command = |verify_command| applies(&Signs { verify_command, ..Default::default() });
        let card = |codebase_card| applies(&Signs { codebase_card, ..Default::default() });
        assert!(applies(&Signs { profile: Some(AgentProfile::Rust), ..Default::default() }));
        assert!(applies(&Signs { workspace: Some(WorkspaceKind::Cargo), ..Default::default() }));
        assert!(command("cargo test --workspace"));
        assert!(!command("make"));
        assert!(card("## Codebase Card\nThis workspace looks like a Cargo crate / workspace: demo.\nPinned crates: (none)"));
        assert!(!card("## Codebase Card\nThis workspace looks like a Linux kernel."));
        assert!(!applies(&Signs::default()));
    }

    #[test]
    fn has_the_words_of_2x() {
        assert_eq!(crate::testing::fixture::<serde_json::Value>("turn.json")["rust_policy"], text());
    }
}
