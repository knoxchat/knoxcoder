// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `composite_health_check`.

use super::list;
use crate::context::ToolContext;
use crate::tool::{Args, BuiltinTool, Spec};
use anyhow::Result;
use async_trait::async_trait;
use knox_types::ContextItem;
use regex::Regex;
use serde_json::json;

pub struct HealthCheck;

#[async_trait]
impl BuiltinTool for HealthCheck {
    fn spec(&self) -> Spec {
        Spec {
            name: "composite_health_check",
            titles: ["compositeHealthCheckToolTitle", "compositeHealthCheckToolWants", "compositeHealthCheckToolRuns", "compositeHealthCheckToolRan"],
            readonly: true,
            group: "Composite",
            description: r#"Workspace fact check (not a scored audit):
Looks at the repo root for README, manifest/lockfiles, test files, CI, and lint config.
Does not run tests, compute coverage, or invent quality scores."#
                .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "checks": {
                        "type": "array",
                        "items": {
                            "type": "string",
                            "enum": ["code-quality", "dependencies", "tests", "documentation", "security", "performance", "tech-debt"],
                        },
                        "description": "Specific checks to run (all if not specified)",
                    },
                    "reportFormat": {"type": "string", "enum": ["summary", "detailed", "json"], "description": "Format of the health report"},
                    "compareWith": {"type": "string", "description": "Compare with previous report or baseline"},
                },
            }),
        }
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let checks = list(&args, "checks").unwrap_or_else(|| ["code-quality", "dependencies", "documentation", "tests"].map(str::to_string).into());
        let names = match cx.ide.workspace_dirs().await?.first() {
            Some(root) => {
                let entries = cx.ide.list_dir(root).await;
                Some(entries.map(|entries| entries.into_iter().map(|(name, _)| name.strip_suffix('/').unwrap_or(&name).to_string()).collect::<Vec<_>>()))
            }
            None => None,
        };
        let mut items: Vec<ContextItem> = checks
            .iter()
            .map(|check| {
                let (description, content) = match &names {
                    None => ("Workspace facts", "No workspace folder is open.".to_string()),
                    Some(Ok(names)) => ("Workspace facts", facts(check, names)),
                    Some(Err(error)) => ("Check failed", format!("Error: {error}")),
                };
                ContextItem::new(format!("Health: {check}"), description, content)
            })
            .collect();
        let summary = "These checks only report files found at the workspace root. They do not run tests, compute coverage, or assign quality scores.";
        items.push(ContextItem::new("Health Summary", "Fact list — not a scored audit", summary));
        Ok(items)
    }
}

/// `names` are those in the root of the workspace.
fn facts(check: &str, names: &[String]) -> String {
    let found = |pattern: &Regex| names.iter().filter(|name| pattern.is_match(name)).map(String::as_str).collect::<Vec<_>>().join(", ");
    let has = |name: &str| names.iter().any(|other| other == name);
    let or = |list: String, some: &dyn Fn(&str) -> String, none: &str| if list.is_empty() { none.to_string() } else { some(&list) };
    match check {
        "documentation" if found(re!(r"(?i)^readme(\.|$)")).is_empty() => "No README found at the workspace root.".into(),
        "documentation" => format!("Found a README at the workspace root ({}).", found(re!(r"(?i)^readme"))),
        "dependencies" => {
            let manifests =
                re!(r"(?i)^(package\.json|package-lock\.json|pnpm-lock\.yaml|yarn\.lock|bun\.lockb|pyproject\.toml|requirements\.txt|go\.mod|Cargo\.toml)$");
            let none = "No package/lock manifest found at the workspace root.";
            or(found(manifests), &|list| format!("Found dependency manifests: {list}."), none)
        }
        "tests" => {
            let none = "No test directory or *test*/*spec* file at the workspace root. Search the tree if needed.";
            let some = |list: &str| format!("Found test-related names at the root: {list}. This is not coverage.");
            or(found(re!(r"(?i)(^test$|^tests$|^spec$|\.test\.|\.spec\.)")), &some, none)
        }
        "code-quality" if has("Cargo.toml") => {
            let none = "Cargo.toml present. No rustfmt.toml / clippy.toml / Cargo.lock / rust-toolchain.toml at the root. Do not run eslint on this crate.";
            let some = |list: &str| format!("Found Cargo health files: {list}. Prefer rustfmt/clippy over eslint.");
            or(found(re!(r"(?i)^(rustfmt\.toml|clippy\.toml|Cargo\.lock|rust-toolchain\.toml|rust-toolchain)$")), &some, none)
        }
        "code-quality" => {
            let configs = re!(r"(?i)(\.eslintrc|eslint\.config|prettier|\.prettierrc|biome\.json|ruff\.toml|pyproject\.toml)$");
            let none = "No eslint/prettier/biome/ruff config at the workspace root.";
            or(found(configs), &|list| format!("Found lint/format config: {list}."), none)
        }
        "security" if has(".env") => "`.env` is present at the workspace root — confirm it is gitignored.".into(),
        "security" => "No `.env` file at the workspace root. This is not a security audit.".into(),
        "performance" | "tech-debt" => {
            format!("No automated {check} measurement. Inspect profiles, TODOs, or CI separately — do not treat this as a score.")
        }
        _ => format!("Unknown check: {check}"),
    }
}
