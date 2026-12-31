// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `composite_smart_edit`.

use crate::context::ToolContext;
use crate::tool::{Args, BuiltinTool, Effect, Spec};
use crate::tools::not_ported;
use anyhow::Result;
use async_trait::async_trait;
use knox_types::ContextItem;
use serde_json::json;

pub struct SmartEdit;

#[async_trait]
impl BuiltinTool for SmartEdit {
    fn spec(&self) -> Spec {
        Spec {
            name: "composite_smart_edit",
            titles: ["compositeSmartEditToolTitle", "compositeSmartEditToolWants", "compositeSmartEditToolRuns", "compositeSmartEditToolRan"],
            readonly: false,
            group: "Composite",
            description: r#"Edit a file with backup + optional validation:
1. Read current content (optional backup)
2. Apply the requested modification
3. Optionally validate and roll back on failure

Implementation: read → modify → optional validate (not full AST analysis)."#
                .into(),
            parameters: json!({
                "type": "object",
                "required": ["filepath", "modification"],
                "properties": {
                    "filepath": {"type": "string", "description": "Path to the file to edit"},
                    "modification": {
                        "type": "object",
                        "properties": {
                            "type": {
                                "type": "string",
                                "enum": ["insert", "replace", "delete", "refactor", "fix"],
                                "description": "Type of modification",
                            },
                            "target": {"type": "string", "description": "Target location (function name, line number, pattern)"},
                            "content": {"type": "string", "description": "New content for insert/replace operations"},
                            "description": {"type": "string", "description": "Description of what to change for intelligent operations"},
                        },
                    },
                    "validate": {"type": "boolean", "description": "Run validation after modification"},
                    "format": {"type": "boolean", "description": "Format the file after modification"},
                    "backup": {"type": "boolean", "description": "Create a backup before editing"},
                },
            }),
        }
    }

    fn effect(&self) -> Effect {
        Effect::Edits
    }

    async fn run(&self, _args: Args, _cx: &ToolContext) -> Result<Vec<ContextItem>> {
        Err(not_ported(self.spec().name))
    }
}
