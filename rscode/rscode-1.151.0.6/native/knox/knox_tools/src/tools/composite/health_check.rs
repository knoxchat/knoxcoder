// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `composite_health_check`.

use crate::context::ToolContext;
use crate::tool::{Args, BuiltinTool, Spec};
use crate::tools::not_ported;
use anyhow::Result;
use async_trait::async_trait;
use knox_types::ContextItem;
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

    async fn run(&self, _args: Args, _cx: &ToolContext) -> Result<Vec<ContextItem>> {
        Err(not_ported(self.spec().name))
    }
}
