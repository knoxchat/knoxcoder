// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `composite_code_review`.

use crate::context::ToolContext;
use crate::tool::{Args, BuiltinTool, Spec};
use crate::tools::not_ported;
use anyhow::Result;
use async_trait::async_trait;
use knox_types::ContextItem;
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

    async fn run(&self, _args: Args, _cx: &ToolContext) -> Result<Vec<ContextItem>> {
        Err(not_ported(self.spec().name))
    }
}
