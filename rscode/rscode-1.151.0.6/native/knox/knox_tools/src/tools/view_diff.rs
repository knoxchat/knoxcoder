// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_view_diff` (`implementations/viewDiff.ts`).

use crate::context::ToolContext;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Spec};
use anyhow::Result;
use async_trait::async_trait;
use knox_config::tool_names;
use knox_types::ContextItem;
use serde_json::json;

pub struct ViewDiff;

#[async_trait]
impl BuiltinTool for ViewDiff {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::VIEW_DIFF,
            titles: ["viewDiff", "wouldLikeToViewDiff", "isGettingDiff", "hasViewedDiff"],
            readonly: true,
            group: BUILT_IN_GROUP,
            description: "View the differences of current workspace changes".into(),
            parameters: json!({"type": "object", "properties": {}}),
        }
    }

    async fn run(&self, _args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        Ok(vec![ContextItem::new("Git Diff", "Current Git Diff", cx.ide.diff(true).await?.join("\n"))])
    }
}
