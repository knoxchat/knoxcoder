// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Finds the command that checks a workspace when no setting names one (P1.2, `verifyDiscovery.ts`): the one in `AGENTS.md`, or the
//! usual one for this kind of project.

use super::agents_md;
use crate::agent_profile::{RUST_VERIFY_COMMAND, SYSTEMS_VERIFY_COMMAND, WorkspaceKind, root_entries};
use knox_types::Ide;
use knox_util::log::Logger;
use knox_util::oracle::{self, Probe};
use knox_util::uri;
use serde_json::{Map, Value};

const LOG: Logger = Logger("Verify");

/// `scripts` of a package.json.
pub(super) fn scripts(package_json: Option<&str>) -> Map<String, Value> {
    let package = package_json.and_then(|text| serde_json::from_str::<Value>(text).ok()).unwrap_or_default();
    package.get("scripts").and_then(Value::as_object).cloned().unwrap_or_default()
}

/// The quiet test command of the package manager that wrote the lock file.
fn node_test_command(entries: &[String]) -> &'static str {
    let has = |name: &str| entries.iter().any(|entry| entry.trim_end_matches('/') == name);
    if has("pnpm-lock.yaml") {
        "pnpm test --silent"
    } else if has("yarn.lock") {
        "yarn test --silent"
    } else if has("bun.lock") || has("bun.lockb") {
        "bun run test --silent"
    } else {
        "npm test --silent"
    }
}

fn python_command(probe: Probe) -> &'static str {
    let has = |name: &str| probe.entries.iter().any(|entry| entry == name);
    let project = probe.pyproject.unwrap_or_default();
    if has("pytest.ini") || has("tests") || has("test") || re!(r"\[tool\.pytest\b").is_match(project) {
        "python -m pytest -q"
    } else if has("ruff.toml") || re!(r"\[tool\.ruff\b").is_match(project) {
        "ruff check ."
    } else {
        "python -m compileall -q ."
    }
}

/// The usual command for a kind of project.
pub fn default_command(kind: Option<WorkspaceKind>, probe: Probe) -> Option<&'static str> {
    Some(match kind {
        Some(WorkspaceKind::Kernel) => SYSTEMS_VERIFY_COMMAND,
        Some(WorkspaceKind::Qemu) => "ninja -C build",
        Some(WorkspaceKind::Cargo) => RUST_VERIFY_COMMAND,
        Some(WorkspaceKind::Go) => "go test ./...",
        Some(WorkspaceKind::Cmake) => "cmake --build build",
        Some(WorkspaceKind::Python) => python_command(probe),
        // Its build is too heavy to run after every edit.
        Some(WorkspaceKind::Editor) => return None,
        Some(WorkspaceKind::Node) if scripts(probe.package_json).get("test").is_some_and(Value::is_string) => node_test_command(probe.entries),
        Some(WorkspaceKind::Node) | None => return oracle::detect(probe).map(|choice| choice.command),
    })
}

/// The command for a workspace. None = the diagnostics of the editor.
pub async fn discover(ide: &dyn Ide) -> Option<String> {
    let (root, entries) = root_entries(ide).await?;
    let read = async |name: &str| {
        let read = async {
            let uri = uri::join(&root, &[name])?;
            anyhow::Ok(if ide.file_exists(&uri).await? { Some(ide.read_file(&uri).await?) } else { None })
        };
        read.await.unwrap_or_else(|error| {
            LOG.debug(format_args!("{name} cannot be read: {error}"));
            None
        })
    };
    let own = read(".knoxcoder/AGENTS.md").await.filter(|text| !text.is_empty());
    let agents = if own.is_some() { own } else { read("AGENTS.md").await };
    if let Some(command) = agents.as_deref().and_then(agents_md::verify_command) {
        return Some(command.into());
    }
    let (package_json, pyproject) = (read("package.json").await, read("pyproject.toml").await);
    let probe = Probe { entries: &entries, package_json: package_json.as_deref(), pyproject: pyproject.as_deref() };
    default_command(WorkspaceKind::detect(&entries), probe).map(str::to_string)
}
