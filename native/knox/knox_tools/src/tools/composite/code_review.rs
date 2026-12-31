// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `composite_code_review`.

use super::list;
use crate::context::ToolContext;
use crate::tool::{Args, BuiltinTool, Spec, text};
use anyhow::Result;
use async_trait::async_trait;
use knox_types::ContextItem;
use knox_util::{clock, js};
use serde_json::json;

pub struct CodeReview;

#[async_trait]
impl BuiltinTool for CodeReview {
    fn spec(&self) -> Spec {
        Spec {
            name: "composite_code_review",
            titles: ["compositeCodeReviewToolTitle", "compositeCodeReviewToolWants", "compositeCodeReviewToolRuns", "compositeCodeReviewToolRan"],
            readonly: true,
            group: "Composite",
            description: r#"Heuristic code review of local diffs:
1. Load view_diff output
2. Pattern-scan for common quality/security smells
3. Emit a markdown review report

Not a substitute for human review or dedicated SAST/coverage tools."#
                .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "scope": {"type": "string", "enum": ["staged", "unstaged", "branch", "commit"], "description": "Scope of changes to review"},
                    "branch": {"type": "string", "description": "Branch to compare against (for branch scope)"},
                    "commitHash": {"type": "string", "description": "Specific commit to review"},
                    "checkCategories": {
                        "type": "array",
                        "items": {"type": "string", "enum": ["quality", "security", "performance", "style", "documentation", "tests"]},
                        "description": "Categories of checks to perform",
                    },
                    "severity": {"type": "string", "enum": ["all", "warnings-and-errors", "errors-only"], "description": "Minimum severity to report"},
                },
            }),
        }
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let scope = text(&args, "scope").unwrap_or("staged");
        let categories = list(&args, "checkCategories").unwrap_or_else(|| ["quality", "security", "style"].map(str::to_string).into());
        let diff = cx.ide.diff(matches!(scope, "unstaged" | "all")).await?;
        if diff.is_empty() {
            return Ok(vec![ContextItem::new("No Changes", "No code changes to review", "No changes found in the specified scope.")]);
        }
        let (files, changes) = (diff.len(), diff.join("\n---\n"));
        let mut items = vec![ContextItem::new("Changes to Review", format!("{files} file(s) changed"), js::truncate(&changes, 5000))];

        let text = diff.join("\n");
        let sections: Vec<String> = categories
            .iter()
            .map(|category| (category, findings(&text, category)))
            .filter(|(_, findings)| !findings.is_empty())
            .map(|(category, findings)| format!("## {} FINDINGS\n{}", category.to_uppercase(), findings.join("\n")))
            .collect();
        let sections = if sections.is_empty() { "✅ No issues found!".into() } else { sections.join("\n\n") };
        let report = format!(
            "# Code Review Report\n\n**Scope:** {scope}\n**Files Reviewed:** {files}\n**Categories:** {}\n\n{sections}\n\n---\n*Review generated at {}*\n",
            categories.join(", "),
            clock::now_iso()
        );
        items.push(ContextItem::new("Review Report", "Complete code review report", report));
        Ok(items)
    }
}

fn findings(diff: &str, category: &str) -> Vec<&'static str> {
    let checks: Vec<(bool, &str)> = match category {
        "quality" => vec![
            (diff.contains("any"), "⚠️ Use of `any` type detected"),
            (diff.contains("console.log"), "⚠️ Console.log statement detected"),
            (re!(r"function\s+\w+\([^)]{100,}\)").is_match(diff), "⚠️ Function with many parameters"),
        ],
        "security" => vec![
            (diff.contains("eval("), "🚨 Use of eval() detected"),
            (diff.contains("innerHTML"), "🚨 innerHTML usage (XSS risk)"),
            (re!(r"(?i)password|secret|api.?key").is_match(diff), "⚠️ Potential hardcoded secret"),
        ],
        "style" => vec![(diff.contains('\t'), "📝 Mixed tabs and spaces"), (re!(r";\s*\n\s*\n").is_match(diff), "📝 Inconsistent line spacing")],
        "performance" => vec![
            (re!(r"\.forEach\(.*await").is_match(diff), "⚡ Sequential awaits in forEach"),
            (diff.contains("JSON.parse") && diff.contains("JSON.stringify"), "⚡ Potential unnecessary JSON round-trip"),
        ],
        _ => Vec::new(),
    };
    checks.into_iter().filter(|(is_found, _)| *is_found).map(|(_, finding)| finding).collect()
}
