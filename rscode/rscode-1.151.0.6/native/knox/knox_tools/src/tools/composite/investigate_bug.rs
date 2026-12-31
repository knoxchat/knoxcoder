// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `composite_investigate_bug`.

use super::{capped, list, read};
use crate::call::call_builtin;
use crate::context::ToolContext;
use crate::ripgrep;
use crate::tool::{Args, BuiltinTool, Spec, flag, required};
use anyhow::Result;
use async_trait::async_trait;
use indexmap::IndexSet;
use knox_config::tool_names;
use knox_types::{ContextItem, SearchOptions};
use knox_util::{js, uri};
use serde_json::{Value, json};

pub struct InvestigateBug;

#[async_trait]
impl BuiltinTool for InvestigateBug {
    fn spec(&self) -> Spec {
        Spec {
            name: "composite_investigate_bug",
            titles: [
                "compositeInvestigateBugToolTitle",
                "compositeInvestigateBugToolWants",
                "compositeInvestigateBugToolRuns",
                "compositeInvestigateBugToolRan",
            ],
            readonly: true,
            group: "Composite",
            description: r#"Investigate a bug via search + optional web lookup:
1. Search the workspace for related symbols/errors
2. Optionally search the web for similar issues
3. Compile a heuristic report of candidate files/causes

Does not run git history analysis or deep static analysis."#
                .into(),
            parameters: json!({
                "type": "object",
                "required": ["bugDescription"],
                "properties": {
                    "bugDescription": {"type": "string", "description": "Description of the bug or error message"},
                    "errorStack": {"type": "string", "description": "Error stack trace if available"},
                    "affectedFiles": {"type": "array", "items": {"type": "string"}, "description": "Known affected files"},
                    "sinceCommit": {"type": "string", "description": "Check changes since this commit"},
                    "includeWebSearch": {"type": "boolean", "description": "Search web for similar issues"},
                },
            }),
        }
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let description = required(&args, "bugDescription")?;
        let stack = args.get("errorStack").and_then(Value::as_str).filter(|stack| !stack.is_empty());
        let mut items = vec![capped("Code Search Results", "Related code locations", &search(&search_terms(description, stack), cx).await)];

        let diff = cx.ide.diff(true).await?;
        if !diff.is_empty() {
            items.push(capped("Recent Changes", "Uncommitted changes that might be related", &diff.join("\n\n")));
        }
        for file in list(&args, "affectedFiles").unwrap_or_default() {
            let (description, findings) = match read(cx, tool_names::READ_FILE, &file).await {
                Ok((_, content)) => ("Potential bug locations", suspicious_lines(&content)),
                Err(error) => ("Could not analyze", format!("Error reading file: {error}")),
            };
            items.push(capped(format!("Analysis: {file}"), description, &findings));
        }
        let with_web = flag(&args, "includeWebSearch") == Some(true);
        if with_web {
            let query = json!({"query": web_query(description, stack)});
            match call_builtin(tool_names::SEARCH_WEB, &query, cx).await {
                Ok(found) if found.is_empty() => {}
                Ok(found) => {
                    let found: Vec<String> = found.iter().map(|item| format!("### {}\n{}", item.name, item.content)).collect();
                    items.push(capped("Web Search Results", "Similar issues found online", &found.join("\n\n")));
                }
                Err(error) => items.push(ContextItem::new("Web Search", "Search failed", format!("Could not perform web search: {}", error.message))),
            }
        }
        let report = report(description, stack, items.len(), with_web);
        items.push(ContextItem::new("Investigation Report", "Summary of bug investigation", report));
        Ok(items)
    }
}

/// Names like `parseConfig` in the description, and functions of the stack; at most five.
fn search_terms(description: &str, stack: Option<&str>) -> Vec<String> {
    let names = re!(r"\b[A-Z][a-zA-Z0-9]*|[a-z][a-zA-Z0-9]*[A-Z][a-zA-Z0-9]*").find_iter(description).map(|name| name.as_str().to_string());
    let frames = re!(r"at\s+([\w.]+)\s+\([^)]+\)").captures_iter(stack.unwrap_or_default()).map(|frame| frame[1].to_string());
    let terms: IndexSet<String> = names.chain(frames).collect();
    terms.into_iter().take(5).collect()
}

/// Lines with one of the terms. 2.x searched for the text `A OR B`, which no file has.
async fn search(terms: &[String], cx: &ToolContext) -> String {
    let query = terms.iter().map(|term| regex::escape(term)).collect::<Vec<_>>().join("|");
    let options = SearchOptions { fixed_strings: Some(false), ..SearchOptions::default() };
    let found = async {
        if query.is_empty() {
            return Ok(String::new());
        }
        let folders: Vec<_> = cx.ide.workspace_dirs().await?.iter().map(|dir| uri::to_path(dir)).collect();
        ripgrep::search(&cx.services.ripgrep, &folders, &query, &options, ripgrep::time_limit()).await
    };
    let found = found.await.unwrap_or_else(|error| format!("Search error: {error}"));
    if found.is_empty() { "No direct matches found".into() } else { found }
}

fn suspicious_lines(content: &str) -> String {
    let patterns = [
        (re!(r"throw\s+new\s+Error"), "Error throwing"),
        (re!(r"catch\s*\([^)]*\)\s*\{\s*\}"), "Empty catch block"),
        (re!(r"console\.(log|error|warn)"), "Console output"),
        (re!(r"TODO|FIXME|HACK|BUG"), "Code comments"),
        (re!(r"==\s*null|null\s*=="), "Null comparison"),
    ];
    let mut findings = Vec::new();
    for (pattern, name) in patterns {
        let (mut line, mut from) = (1, 0);
        for found in pattern.find_iter(content) {
            line += content[from..found.start()].matches('\n').count();
            from = found.start();
            findings.push(format!("Line {line}: {name} - \"{}\"", found.as_str()));
        }
    }
    if findings.is_empty() { "No obvious issues found in this file.".into() } else { findings.join("\n") }
}

fn web_query(description: &str, stack: Option<&str>) -> String {
    let words = re!(r"[^\w\s]").replace_all(description, " ");
    let mut parts: Vec<&str> = words.split(js::is_space).filter(|word| word.len() > 3).take(5).collect();
    let error = stack.and_then(|stack| re!(r"(\w+Error):|Error:\s*(.+?)(?:\n|$)").captures(stack));
    parts.extend(error.as_ref().and_then(|error| error.get(1).or(error.get(2))).map(|error| error.as_str()));
    parts.join(" ")
}

fn report(description: &str, stack: Option<&str>, areas: usize, with_web: bool) -> String {
    let stack = stack.map(|stack| format!("## Error Stack\n```\n{stack}\n```\n")).unwrap_or_default();
    let (web, online) = if with_web { ("- Web search results included", "5. Review online solutions from similar issues") } else { ("", "") };
    format!(
        "# Bug Investigation Report

## Description
{description}

{stack}

## Investigation Summary
- {areas} areas analyzed
{web}
- See individual analysis sections above for details

## Potential Causes
Based on the analysis, the bug might be related to:
1. Recent code changes (check git diff)
2. Edge cases in input handling
3. Async/await or promise handling issues
4. State management inconsistencies

## Recommended Actions
1. Review recent changes to affected files
2. Add logging around suspected code paths
3. Write a failing test case that reproduces the bug
4. Check for similar issues in the codebase
{online}
"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::Services;
    use crate::ripgrep::tests::binary;
    use crate::testing::context;
    use knox_util::fs_ide::FileSystemIde;
    use knox_util::testing::TempDir;
    use std::sync::Arc;

    #[tokio::test]
    async fn each_term_is_searched() {
        let Some(ripgrep) = binary() else { return };
        let temp = TempDir::new("investigate");
        std::fs::write(temp.path().join("a.ts"), "parseConfig()\nother\n\n\n\n\nnew HttpServer(1)\n").unwrap();
        let cx = context(Arc::new(FileSystemIde::new(uri::from_path(temp.path()))));
        let cx = ToolContext { services: Arc::new(Services { ripgrep, ..Services::default() }), ..cx };
        let found = search(&search_terms("the parseConfig of HttpServer fails", None), &cx).await;
        assert!(found.contains("parseConfig()") && found.contains("new HttpServer(1)"), "{found}");
        assert_eq!(search(&[], &cx).await, "No direct matches found");
    }
}
