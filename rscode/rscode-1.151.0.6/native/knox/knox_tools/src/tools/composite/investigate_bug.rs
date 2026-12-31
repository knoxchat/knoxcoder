// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `composite_investigate_bug`.

use crate::context::ToolContext;
use crate::tool::{Args, BuiltinTool, Spec};
use crate::tools::not_ported;
use anyhow::Result;
use async_trait::async_trait;
use knox_types::ContextItem;
use serde_json::json;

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

    async fn run(&self, _args: Args, _cx: &ToolContext) -> Result<Vec<ContextItem>> {
        Err(not_ported(self.spec().name))
    }
}
