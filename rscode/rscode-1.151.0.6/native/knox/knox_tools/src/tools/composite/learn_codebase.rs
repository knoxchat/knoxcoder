// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `composite_learn_codebase`.

use crate::context::ToolContext;
use crate::tool::{Args, BuiltinTool, Spec};
use crate::tools::not_ported;
use anyhow::Result;
use async_trait::async_trait;
use knox_types::ContextItem;
use serde_json::json;

pub struct LearnCodebase;

#[async_trait]
impl BuiltinTool for LearnCodebase {
    fn spec(&self) -> Spec {
        Spec {
            name: "composite_learn_codebase",
            titles: ["compositeLearnCodebaseToolTitle", "compositeLearnCodebaseToolWants", "compositeLearnCodebaseToolRuns", "compositeLearnCodebaseToolRan"],
            readonly: true,
            group: "Composite",
            description: r#"Generate learning materials for a codebase:
1. Create architecture overview
2. Map key components and their relationships
3. Identify entry points
4. Document important patterns used
5. Generate learning path
6. Create guided tour of important files

Perfect for onboarding or understanding new projects."#
                .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "focusArea": {"type": "string", "description": "Specific area to focus on (e.g., 'authentication', 'API')"},
                    "depth": {
                        "type": "string",
                        "enum": ["overview", "detailed", "deep-dive"],
                        "description": "How detailed the learning materials should be",
                    },
                    "outputFormat": {"type": "string", "enum": ["markdown", "interactive", "diagrams"], "description": "Format for learning materials"},
                    "includeExercises": {"type": "boolean", "description": "Include practice exercises"},
                },
            }),
        }
    }

    async fn run(&self, _args: Args, _cx: &ToolContext) -> Result<Vec<ContextItem>> {
        Err(not_ported(self.spec().name))
    }
}
