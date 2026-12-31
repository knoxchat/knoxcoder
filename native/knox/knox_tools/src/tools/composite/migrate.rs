// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `composite_migrate`.

use super::{WRITES_ANY_FILE, capped, expand, given, list, pattern, read, replace_all};
use crate::context::ToolContext;
use crate::ripgrep;
use crate::tool::{Args, BuiltinTool, Effect, Spec, flag, required};
use crate::write::{self, Change, Failure, Writer, Written};
use anyhow::{Result, bail};
use async_trait::async_trait;
use indexmap::IndexMap;
use knox_config::tool_names;
use knox_types::{ContextItem, SearchOptions, ToolCallErrorCode};
use knox_util::{clock, js, uri};
use regex::Regex;
use serde_json::json;

pub struct Migrate;

#[async_trait]
impl BuiltinTool for Migrate {
    fn spec(&self) -> Spec {
        Spec {
            name: "composite_migrate",
            titles: ["compositeMigrateToolTitle", "compositeMigrateToolWants", "compositeMigrateToolRuns", "compositeMigrateToolRan"],
            readonly: false,
            group: "Composite",
            description: r#"Regex-based pattern migration across files:
1. Search for fromPattern matches
2. Optional .bak backups
3. Replace with toPattern (unless dryRun)
4. Show diff + summary report

Best for simple string/API renames — not semantic refactors."#
                .into(),
            parameters: json!({
                "type": "object",
                "required": ["migrationType"],
                "properties": {
                    "migrationType": {
                        "type": "string",
                        "enum": ["callback-to-async", "api-version", "dependency-upgrade", "to-typescript", "pattern-change", "custom"],
                        "description": "Type of migration",
                    },
                    "description": {"type": "string", "description": "Detailed description of migration"},
                    "fromPattern": {"type": "string", "description": "Pattern to migrate from"},
                    "toPattern": {"type": "string", "description": "Pattern to migrate to"},
                    "targetFiles": {"type": "array", "items": {"type": "string"}, "description": "Files to migrate (or glob pattern)"},
                    "dryRun": {"type": "boolean", "description": "Preview changes without applying"},
                    "createBackup": {"type": "boolean", "description": "Create backup of affected files"},
                },
            }),
        }
    }

    fn effect(&self) -> Effect {
        WRITES_ANY_FILE
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let kind = required(&args, "migrationType")?;
        let (from, to) = (required(&args, "fromPattern")?, given(&args, "toPattern")?);
        let from_pattern = pattern(from)?;
        // `targetFiles` is the name in the schema, which 2.x did not read.
        let targets = list(&args, "targetPaths").or_else(|| list(&args, "targetFiles")).filter(|targets| !targets.is_empty());
        let targets = targets.unwrap_or_else(|| vec![".".into()]);
        let dry_run = flag(&args, "dryRun") != Some(false);
        let started = format!("Scanning for: {from} → {to}\nTarget paths: {}\nDry run: {dry_run}", targets.join(", "));
        let mut items = vec![ContextItem::new("Migration Started", format!("Type: {kind}"), started)];

        let mut files: IndexMap<String, FileChange> = IndexMap::new();
        for target in &targets {
            match scan(target, from, cx).await {
                Ok(paths) => {
                    for path in paths.into_iter().filter(|path| !files.contains_key(path)).collect::<Vec<_>>() {
                        let change = FileChange::of(&path, &from_pattern, to, cx).await;
                        // Targets may overlap and name one file in two ways, such as relative and absolute.
                        if change.error.is_some() || files.values().all(|file| file.uri != change.uri) {
                            files.insert(path, change);
                        }
                    }
                }
                Err(error) => items.push(ContextItem::new(format!("Scan Error: {target}"), "Could not scan path", format!("Error: {error}"))),
            }
        }
        let places: Vec<String> = files.iter().flat_map(|(path, file)| file.places.iter().map(move |place| format!("{path}:{}", place.line))).collect();
        items.push(capped("Scan Complete", format!("Found {} locations", places.len()), &places.join("\n")));

        if !dry_run {
            items.extend(apply(&mut files, flag(&args, "createBackup") != Some(false), cx).await?);
            let diff = cx.ide.diff(true).await?.join("\n");
            items.push(capped("Migration Diff", "Changes applied", &diff));
        }
        let summary = if dry_run { "Dry run summary" } else { "Migration summary" };
        items.push(capped("Migration Report", summary, &report(kind, from, to, &files, dry_run)));
        Ok(items)
    }
}

/// The files in a folder, or that fit a glob, in which the pattern matches.
async fn scan(target: &str, pattern: &str, cx: &ToolContext) -> Result<Vec<String>> {
    let folders: Vec<_> = cx.ide.workspace_dirs().await?.iter().map(|dir| uri::to_path(dir)).collect();
    let is_glob = target.contains(['*', '?', '{', '[']);
    let options = SearchOptions {
        path: Some(target.to_string()).filter(|_| !is_glob),
        file_glob: Some(target.to_string()).filter(|_| is_glob),
        fixed_strings: Some(false),
        case_sensitive: Some(true),
        output_mode: Some("files_with_matches".into()),
        max_results: Some(ripgrep::UNLIMITED),
        ..SearchOptions::default()
    };
    let found = ripgrep::search(&cx.services.ripgrep, &folders, &js::translate(pattern), &options, ripgrep::time_limit()).await?;
    if found.starts_with("Search error:") || found.starts_with("Error:") || ripgrep::is_timeout(&found) {
        bail!("{}", js::trim(&found));
    }
    // A search with a glob starts each path with `./`.
    let paths = found.lines().filter(|line| !line.is_empty() && *line != ripgrep::NO_MATCHES);
    Ok(paths.map(|path| path.strip_prefix("./").unwrap_or(path).to_string()).collect())
}

/// One match, with a little of the text around it.
struct Place {
    line: usize,
    before: String,
    after: String,
}

struct FileChange {
    places: Vec<Place>,
    uri: String,
    before: String,
    after: String,
    is_applied: bool,
    error: Option<String>,
}

impl FileChange {
    /// Reads what the editor has, so changes that are not saved or wait for a review are in it.
    async fn of(path: &str, pattern: &Regex, to: &str, cx: &ToolContext) -> Self {
        let (uri, before, error) = match read(cx, tool_names::EDIT_FILE, path).await {
            Ok((uri, text)) => (uri, text, None),
            Err(error) => (String::new(), String::new(), Some(error.to_string())),
        };
        let mut places = Vec::new();
        let (mut line, mut from) = (1, 0);
        for found in pattern.captures_iter(&before) {
            let Some(whole) = found.get(0) else { continue };
            line += before[from..whole.start()].matches('\n').count();
            from = whole.start();
            let head = last_chars(&before[..whole.start()], 30);
            let tail = js::truncate(&before[whole.end()..], 30);
            places.push(Place { line, before: format!("{head}{}{tail}", whole.as_str()), after: format!("{head}{}{tail}", expand(&found, to)) });
        }
        if error.is_some() {
            places.push(Place { line: 1, before: String::new(), after: String::new() });
        }
        Self { places, uri, after: replace_all(&before, pattern, to), before, is_applied: false, error }
    }
}

fn last_chars(text: &str, count: usize) -> &str {
    let start = text.char_indices().rev().nth(count - 1).map_or(0, |(at, _)| at);
    &text[start..]
}

/// Writes the files that changed, all or none, with their backups beside them.
async fn apply(files: &mut IndexMap<String, FileChange>, with_backups: bool, cx: &ToolContext) -> Result<Vec<ContextItem>> {
    let (now, mut items, mut changes) = (clock::now_ms(), Vec::new(), Vec::new());
    for (path, file) in files.iter().filter(|(_, file)| file.error.is_none() && file.after != file.before) {
        if with_backups {
            let backup = format!("{path}.bak.{now}");
            items.push(ContextItem::new(format!("Backup: {path}"), "Backup created", format!("Saved to: {backup}")));
            changes.push(Change { uri: format!("{}.bak.{now}", file.uri), path: backup, before: None, after: Some(file.before.clone()), move_to: None });
        }
        let (before, after) = (Some(file.before.clone()), Some(file.after.clone()));
        changes.push(Change { path: path.clone(), uri: file.uri.clone(), before, after, move_to: None });
    }
    let writer = Writer { tool: tool_names::EDIT_FILE, action: "Migration" };
    let error = match write::commit(cx, writer, changes).await {
        Ok(Written::Done(warnings)) => {
            items.extend(warnings);
            None
        }
        Ok(Written::Blocked(item)) => Some(item.content),
        Err(Failure::Refused(error)) if error.code == ToolCallErrorCode::Cancelled => return Err(error.into()),
        Err(failure) => Some(failure.explained(str::to_string).to_string()),
    };
    if error.is_some() {
        items.clear();
    }
    for file in files.values_mut().filter(|file| file.error.is_none()) {
        file.is_applied = error.is_none();
        file.error.clone_from(&error);
    }
    Ok(items)
}

fn report(kind: &str, from: &str, to: &str, files: &IndexMap<String, FileChange>, dry_run: bool) -> String {
    let count = |of: &dyn Fn(&FileChange) -> bool| files.values().filter(|file| of(file)).map(|file| file.places.len()).sum::<usize>();
    let (total, applied, failed) = (count(&|_| true), count(&|file| file.is_applied), count(&|file| file.error.is_some()));
    let pending = total - applied - failed;
    let mut sections = Vec::new();
    for (path, file) in files {
        let status = if file.is_applied {
            "applied"
        } else if file.error.is_some() {
            "failed"
        } else {
            "pending"
        };
        let error = file.error.as_ref().map(|error| format!("- **Error:** {error}")).unwrap_or_default();
        for Place { line, before, after } in &file.places {
            let (before, after) = (js::truncate(before, 50), js::truncate(after, 50));
            sections.push(format!("### {path}:{line}\n- **Status:** {status}\n- **Before:** `{before}...`\n- **After:** `{after}...`\n{error}"));
        }
    }
    let (note, next) = if dry_run {
        let next = "\n1. Review the changes above\n2. Run again with `dryRun: false` to apply changes\n3. Run tests to verify the migration\n";
        ("\n⚠️ **This was a dry run. No changes were made.**", next)
    } else {
        ("", "\n1. Review the applied changes\n2. Run the test suite\n3. Commit the changes with a descriptive message\n")
    };
    format!(
        "# Migration Report

## Migration Type
{kind}

## Pattern
`{from}` → `{to}`

## Summary
- **Total locations found:** {total}
- **Applied:** {applied}
- **Failed:** {failed}
- **Pending:** {pending}
{note}

## Changes by File

{}

## Next Steps
{next}
",
        sections.join("\n\n")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::{CallOptions, Services};
    use crate::ripgrep::tests::binary;
    use crate::testing::{TestRepo, context, run};
    use knox_types::{AgentPolicy, PolicyAction, PolicyRule};
    use serde::Deserialize;
    use serde_json::Value;
    use std::sync::Arc;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Row {
        dry_run: bool,
        places: Vec<(String, usize, String, String)>,
        items: Vec<[String; 3]>,
    }

    #[test]
    fn reports_read_as_before() {
        let rows: Vec<Row> = serde_json::from_str(include_str!("../../../fixtures/migration_reports.json")).unwrap();
        for Row { dry_run, places, items } in rows {
            let mut files: IndexMap<String, FileChange> = IndexMap::new();
            for (path, line, before, after) in places {
                let is_gone = path == "gone.ts" && !dry_run;
                let file = files.entry(path).or_insert_with(|| FileChange {
                    places: Vec::new(),
                    uri: String::new(),
                    before: String::new(),
                    after: String::new(),
                    is_applied: !dry_run && !is_gone,
                    error: is_gone.then(|| "no such file".into()),
                });
                file.places.push(Place { line, before, after });
            }
            assert_eq!(report("custom", "foo", "bar", &files, dry_run), items.last().unwrap()[2]);
        }
    }

    fn repo_context(repo: &TestRepo) -> Option<ToolContext> {
        let services = Services { ripgrep: binary()?, ..Services::default() };
        Some(ToolContext { services: Arc::new(services), ..context(repo.ide()) })
    }

    fn calls(count: usize) -> String {
        "x\n".repeat(count) + "old(1); old(2);\n"
    }

    #[tokio::test]
    async fn files_are_found_changed_and_backed_up() {
        let repo = TestRepo::new([("src/a.ts", &calls(2)), ("src/b.js", "old(3)"), ("lib/c.ts", "OLD(4)"), ("lib/d.ts", "old(5)")]);
        let Some(cx) = repo_context(&repo) else { return };
        let call = |more: Value| {
            let mut call = json!({"migrationType": "custom", "fromPattern": r"old\((\d)\)", "toPattern": "fresh($1)"});
            call.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            call
        };
        let items = run(&Migrate, call(json!({"targetFiles": ["src", "**/d.ts", "nowhere"]})), &cx).await.unwrap();
        let mut found: Vec<&str> = items[2].content.lines().collect();
        found.sort_unstable();
        assert_eq!((items[1].name.as_str(), items[2].description.as_str()), ("Scan Error: nowhere", "Found 4 locations"));
        assert_eq!(found, ["lib/d.ts:1", "src/a.ts:3", "src/a.ts:3", "src/b.js:1"]);
        let report = &items[3].content;
        assert!(report.contains("- **Pending:** 4\n") && report.contains("- **Before:** `old(3)...`\n- **After:** `fresh(3)...`"), "{report}");
        assert_eq!(repo.git(&["status", "--porcelain"]), "", "a dry run is the default");

        let absolute = repo.path().join("src").to_string_lossy().into_owned();
        let targets = json!(["src", "./src", "src/*.ts", absolute]);
        let items = run(&Migrate, call(json!({"dryRun": false, "targetPaths": targets})), &cx).await.unwrap();
        assert!(items.last().unwrap().content.contains("- **Applied:** 3\n"), "{}", items.last().unwrap().content);
        assert_eq!(repo.read("src/a.ts").unwrap(), "x\nx\nfresh(1); fresh(2);\n");
        let backup = items.iter().find(|item| item.name == "Backup: src/a.ts").unwrap().content.strip_prefix("Saved to: ").unwrap();
        assert_eq!(repo.read(backup).unwrap(), calls(2));
        assert_eq!(repo.read("lib/d.ts").as_deref(), Some("old(5)"));
    }

    #[tokio::test]
    async fn a_file_that_is_denied_stops_nothing_else() {
        let repo = TestRepo::new([("a.ts", "old"), ("secret/b.ts", "old")]);
        let Some(mut cx) = repo_context(&repo) else { return };
        let paths = Some(vec![PolicyRule { pattern: "secret/**".into(), action: PolicyAction::Deny }]);
        cx.options = Arc::new(CallOptions { policy: Some(AgentPolicy { paths, ..AgentPolicy::default() }), ..CallOptions::default() });
        let call = json!({"migrationType": "custom", "fromPattern": "old", "toPattern": "", "dryRun": false, "createBackup": false});
        let report = run(&Migrate, call, &cx).await.unwrap().pop().unwrap().content;
        assert!(report.contains("- **Applied:** 1\n- **Failed:** 1\n") && report.contains("secret/**"), "{report}");
        assert_eq!((repo.read("a.ts").as_deref(), repo.read("secret/b.ts").as_deref()), (Some(""), Some("old")));
        let error = run(&Migrate, json!({"migrationType": "custom", "fromPattern": "old"}), &cx).await.unwrap_err();
        assert_eq!(error.to_string(), "Missing or invalid required parameter: toPattern");
    }
}
