// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_build` (`implementations/build.ts`).

use crate::context::ToolContext;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Effect, Spec};
use crate::tools::not_ported;
use anyhow::Result;
use async_trait::async_trait;
use knox_config::tool_names;
use knox_types::ContextItem;
use serde_json::json;
use std::time::Duration;

pub struct Build;

#[async_trait]
impl BuiltinTool for Build {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::BUILD,
            titles: ["build", "wouldLikeToBuild", "isBuilding", "hasBuilt"],
            readonly: false,
            group: BUILT_IN_GROUP,
            description: r#"Run an incremental project build (cargo check / make / ninja / verifyCommand) and return parsed compiler errors — not a raw CC or first-compile log.

Prefer this over shell `cargo` / `make` when checking whether edits compile.

Unit tests: set `action: "test"`. The runner is auto-detected (cargo test; package.json test script or vitest / jest / mocha / node --test; pytest / unittest; go test), always runs once (never watch mode), and returns "Test results" with pass / fail counts and each failing test with file:line. Use `target` (file, directory, package or test id) and `filter` (test-name pattern) to run a subset; `cwd` for a sub-project; `command` to override (e.g. `make test`). Never edit, skip or delete a failing test to make it pass unless the user asked; "0 tests ran" is not a pass.

Never uses `cargo clean`, `cargo publish`, `make clean`, `mrproper`, or `distclean`. Default command: root Cargo.toml → cargo check --workspace --all-targets (pure crates; kernel/QEMU still use make/ninja), else Makefile → make, else build.ninja → ninja, else the configured verifyCommand."#.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "target": {
                        "type": "string",
                        "description": "Make/ninja target (e.g. net/ipv4/ or src/foo.o), or cargo package name (-p). With action=test: a test file / directory / package / test id. Omit for the default all/first target.",
                    },
                    "jobs": {"type": "number", "description": "Parallel jobs for -jN (make/ninja/cargo). Omit to use the tool default."},
                    "cwd": {"type": "string", "description": "Build directory (workspace-relative or absolute)."},
                    "extraArgs": {
                        "type": "string",
                        "description": "Extra make/ninja/cargo arguments (e.g. --features foo). Do not pass clean/mrproper/publish. Do not default --all-features on huge workspaces.",
                    },
                    "env": {
                        "type": "object",
                        "description": "Optional ARCH / CROSS_COMPILE for kbuild.",
                        "properties": {"ARCH": {"type": "string"}, "CROSS_COMPILE": {"type": "string"}},
                    },
                    "command": {
                        "type": "string",
                        "description": "Override the full command (e.g. cargo check -p foo, make -j8 net/ipv4/). Ignored if it contains clean/mrproper/publish.",
                    },
                    "explain": {
                        "type": "string",
                        "description": "Rustc error code to explain (e.g. E0502). Runs `rustc --explain` instead of a compile. Call on the first occurrence of a code in the turn.",
                    },
                    "action": {
                        "type": "string",
                        "enum": ["doc", "clippy", "fmt", "test", "fix", "expand", "miri", "deny", "audit", "tree", "gate", "gate_init"],
                        "description": "Cargo helper. `doc` = rustdoc JSON / registry source (no docs.rs). `clippy` / `fmt` are outer Rust gates. `test` runs the project's unit tests for any supported language (see above); for Rust, check stays the inner loop. `fix` is cargo fix --allow-dirty (never --broken-code). `expand` / `miri` / `deny` / `audit` require optional binaries; missing → install hint. `tree` is cargo tree. `gate` runs the whole Rust quality gate once (fmt → check → clippy -D warnings → test, every crate) via the project's scripts/pre-commit.sh, or an inline cargo chain if absent — run it before claiming a Rust task done; pick `mode`. `gate_init` installs the reusable scripts/pre-commit.sh into the project (never installs a git hook).",
                    },
                    "mode": {
                        "type": "string",
                        "enum": ["quick", "full", "strict"],
                        "description": "With action=gate. quick = fmt+check+clippy (no tests); full (default) = + tests incl. doc tests; strict = + extra clippy lints, todo!/unimplemented! fail, cargo doc -D warnings, audit/deny when installed.",
                    },
                    "force": {
                        "type": "boolean",
                        "description": "With action=gate_init: overwrite an existing scripts/pre-commit.sh. Only when the user asked.",
                    },
                    "filter": {
                        "type": "string",
                        "description": "With action=test: only run tests whose name matches this pattern (vitest/jest -t, pytest -k, go -run, cargo test <filter>, ...).",
                    },
                    "doc": {
                        "type": "string",
                        "description": "Symbol to look up when action=doc (e.g. tokio::sync::Mutex). Prefer rust-analyzer hover when it is live.",
                    },
                },
            }),
        }
    }

    fn effect(&self) -> Effect {
        Effect::RunsPrograms
    }

    fn timeout(&self, _args: &Args) -> Option<Duration> {
        // `test` and `gate` wait as long as `builtin_await_shell`: the first build of a crate takes minutes.
        Some(Duration::from_secs(600))
    }

    async fn run(&self, _args: Args, _cx: &ToolContext) -> Result<Vec<ContextItem>> {
        Err(not_ported(self.spec().name))
    }
}
