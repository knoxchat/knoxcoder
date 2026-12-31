// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The first `AGENTS.md` of a project (K-027): `/init` writes it from what the project says about itself.

use super::verify::{default_command, scripts};
use crate::agent_profile::WorkspaceKind;
use knox_util::js;
use knox_util::oracle::{self, Probe};
use serde_json::Value;

/// What `/init` knows of a project.
#[derive(Clone, Copy, Debug, Default)]
pub struct Project<'a> {
    /// The name of the root folder.
    pub name: &'a str,
    pub probe: Probe<'a>,
    /// Folders in the root folder.
    pub folders: &'a [String],
    /// What the code says about the project (kernel, QEMU, Cargo).
    pub codebase_card: Option<&'a str>,
    /// Tests are in the root folder.
    pub has_tests: bool,
}

fn package_name(package_json: Option<&str>) -> Option<String> {
    let package: Value = serde_json::from_str(package_json?).ok()?;
    package.get("name")?.as_str().filter(|name| !name.is_empty()).map(str::to_string)
}

pub fn build(project: Project) -> String {
    let Project { name, probe, folders, codebase_card, has_tests } = project;
    let mut lines = vec![
        format!("# {}", package_name(probe.package_json).as_deref().unwrap_or(name)),
        String::new(),
        "Instructions for coding agents working in this repository. Keep this file short;".into(),
        "move long reference material into linked docs.".into(),
        String::new(),
    ];
    let mut section = |title: &str, content: Vec<String>| {
        lines.extend([format!("## {title}"), String::new()]);
        lines.extend(content);
        lines.push(String::new());
    };

    let folders = folders.iter().filter(|folder| !folder.is_empty() && !folder.starts_with('.') && *folder != "node_modules");
    let layout: Vec<String> = folders.take(20).map(|folder| format!("- `{folder}/`")).collect();
    if !layout.is_empty() {
        section("Layout", layout);
    }

    let scripts = scripts(probe.package_json);
    let script = |name: &&str| Some(format!("- {name}: `npm run {name}` ({})", scripts.get(*name)?.as_str()?));
    let mut commands: Vec<String> = ["build", "test", "lint", "typecheck", "dev", "start"].iter().filter_map(script).collect();
    if let Some(check) = oracle::detect(probe) {
        commands.push(format!("- check after edits: `{}` (from {})", check.command, check.reason));
    }
    if probe.entries.iter().any(|entry| entry == "Makefile") {
        commands.push("- build: `make`".into());
    }
    if commands.is_empty() {
        commands.push("- TODO: add build and test commands.".into());
    }
    section("Commands", commands);

    if let Some(command) = default_command(WorkspaceKind::detect(probe.entries), probe) {
        section("Test", vec!["```".into(), command.into(), "```".into()]);
    }
    if let Some(card) = codebase_card.map(js::trim).filter(|card| !card.is_empty()) {
        section("Project notes", vec![card.into()]);
    }
    let tests = if has_tests { "- Add or update a test for behavior you change." } else { "- TODO: describe how tests are run, if there are any." };
    let rules = [
        "- Read a file before editing it. Make the smallest change that solves the task.",
        "- Run the check command above after changes and fix what it reports.",
        tests,
        "- Do not commit secrets or edit generated files.",
    ];
    section("Working rules", rules.map(str::to_string).to_vec());
    lines.join("\n")
}

/// The first command in a code block under a heading about tests.
pub fn verify_command(text: &str) -> Option<&str> {
    let headings = re!(r"(?im)^(#{1,3})\s+(test|tests|testing|verify|verification)\b[^\n]*$");
    headings.find_iter(text).find_map(|heading| {
        let block = re!(r"```[\w-]*\s*\n([\s\S]*?)```").captures(&text[heading.end()..])?.get(1)?;
        block.as_str().split('\n').map(js::trim).find(|line| !line.is_empty() && !line.starts_with('#'))
    })
}
