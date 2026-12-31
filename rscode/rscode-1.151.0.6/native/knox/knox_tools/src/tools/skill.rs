// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_skill` (`implementations/skill.ts`). The agent loop replaces the description with the list of skills.

use crate::context::ToolContext;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Spec};
use crate::tools::not_ported;
use anyhow::Result;
use async_trait::async_trait;
use knox_config::tool_names;
use knox_types::ContextItem;
use serde_json::json;

pub struct Skill;

#[async_trait]
impl BuiltinTool for Skill {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::SKILL,
            titles: ["skillToolTitle", "skillToolWants", "skillToolRuns", "skillToolRan"],
            readonly: true,
            group: BUILT_IN_GROUP,
            description: r#"Load a specialized skill that provides domain-specific instructions and workflows. When you recognize that a task matches one of the available skills, use this tool to load the full skill instructions into the conversation context. The skill will inject detailed instructions, workflows, and access to bundled resources (scripts, references, templates). Tool output includes a `<skill_content name="...">` block with the loaded content."#.into(),
            parameters: json!({
                "type": "object",
                "required": ["name"],
                "properties": {
                    "name": {
                        "type": "string",
                        "description": "The name of the skill to load. Must match one of the available skills listed in the tool description's <available_skills> block.",
                    },
                },
            }),
        }
    }

    async fn run(&self, _args: Args, _cx: &ToolContext) -> Result<Vec<ContextItem>> {
        Err(not_ported(self.spec().name))
    }
}
