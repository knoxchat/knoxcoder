// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `composite_implement_feature`.

use crate::context::ToolContext;
use crate::tool::{Args, BuiltinTool, Spec};
use crate::tools::not_ported;
use anyhow::Result;
use async_trait::async_trait;
use knox_types::ContextItem;
use serde_json::json;

pub struct ImplementFeature;

#[async_trait]
impl BuiltinTool for ImplementFeature {
    fn spec(&self) -> Spec {
        Spec {
            name: "composite_implement_feature",
            titles: [
                "compositeImplementFeatureToolTitle",
                "compositeImplementFeatureToolWants",
                "compositeImplementFeatureToolRuns",
                "compositeImplementFeatureToolRan",
            ],
            readonly: false,
            group: "Composite",
            description: r#"Scaffold a new feature (structural stubs only):
1. Inspect directory layout / conventions
2. Plan files to create
3. Write scaffold source/types (execute() throws NotImplemented until filled in)
4. Optionally add test scaffolds and markdown docs

Does not implement real business logic or create git commits."#
                .into(),
            parameters: json!({
                "type": "object",
                "required": ["featureName", "description"],
                "properties": {
                    "featureName": {"type": "string", "description": "Name of the feature to implement"},
                    "description": {"type": "string", "description": "Detailed description of the feature"},
                    "targetFiles": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "Specific files to modify (optional, auto-detect if not specified)",
                    },
                    "generateTests": {"type": "boolean", "description": "Generate tests for the feature"},
                    "generateDocs": {"type": "boolean", "description": "Generate documentation"},
                    "commitChanges": {"type": "boolean", "description": "Automatically commit changes"},
                    "dryRun": {"type": "boolean", "description": "Preview changes without applying them"},
                },
            }),
        }
    }

    async fn run(&self, _args: Args, _cx: &ToolContext) -> Result<Vec<ContextItem>> {
        Err(not_ported(self.spec().name))
    }
}
