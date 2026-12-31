// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_recipe` (`implementations/recipe.ts`).

use crate::context::ToolContext;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Spec};
use crate::tools::not_ported;
use anyhow::Result;
use async_trait::async_trait;
use knox_config::tool_names;
use knox_types::ContextItem;
use serde_json::json;

pub struct Recipe;

#[async_trait]
impl BuiltinTool for Recipe {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::RECIPE,
            titles: ["recipeToolTitle", "recipeToolWants", "recipeToolRuns", "recipeToolRan"],
            readonly: false,
            group: BUILT_IN_GROUP,
            description: "List, preview, or apply a verified recipe (replayable procedure). Apply needs confirm=true and uses the recipe replayer, permissions, and ask card — never rewrite those files yourself. import_skill parses a SKILL.md into a candidate (not replayable until verified locally).".into(),
            parameters: json!({
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["list", "preview", "apply", "import_skill"],
                        "description": "list / preview / apply / import_skill",
                    },
                    "query": {"type": "string", "description": "[list] Filter by title, intent, or path"},
                    "recipe_id": {"type": "string", "description": "[preview/apply] Recipe id from list"},
                    "confirm": {
                        "type": "boolean",
                        "description": "[apply] Must be true to run the replayer. Omit or false returns a preview and does not write.",
                    },
                    "slot_values": {
                        "type": "object",
                        "description": "[preview/apply] Slot name → value for parameterized exact",
                        "additionalProperties": {"type": "string"},
                    },
                    "skill_path": {"type": "string", "description": "[import_skill] Workspace path to SKILL.md"},
                    "skill_content": {"type": "string", "description": "[import_skill] Raw SKILL.md text when not reading a file"},
                },
            }),
        }
    }

    async fn run(&self, _args: Args, _cx: &ToolContext) -> Result<Vec<ContextItem>> {
        Err(not_ported(self.spec().name))
    }
}
