// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `composite_migrate`.

use crate::context::ToolContext;
use crate::tool::{Args, BuiltinTool, Spec};
use crate::tools::not_ported;
use anyhow::Result;
use async_trait::async_trait;
use knox_types::ContextItem;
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

    async fn run(&self, _args: Args, _cx: &ToolContext) -> Result<Vec<ContextItem>> {
        Err(not_ported(self.spec().name))
    }
}
