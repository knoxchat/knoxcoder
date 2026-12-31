// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_read_currently_open_file` (`implementations/readCurrentlyOpenFile.ts`).

use crate::context::ToolContext;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Spec, file_item};
use anyhow::Result;
use async_trait::async_trait;
use knox_config::tool_names;
use knox_types::ContextItem;
use knox_util::uri;
use serde_json::json;

pub struct ReadOpenFile;

#[async_trait]
impl BuiltinTool for ReadOpenFile {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::READ_CURRENTLY_OPEN_FILE,
            titles: ["readCurrentlyOpenFile", "wouldLikeToReadCurrent", "isReadingCurrent", "hasReadCurrent"],
            readonly: true,
            group: BUILT_IN_GROUP,
            description:
                "Reads the currently open file in the IDE. If the user seems to be referring to a file that you cannot see, you can try using this function."
                    .into(),
            parameters: json!({"type": "object", "properties": {}}),
        }
    }

    async fn run(&self, _args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let Some(file) = cx.ide.current_file().await? else { return Ok(Vec::new()) };
        let about = uri::describe(&file.path, &cx.ide.workspace_dirs().await?)?;
        let content = format!("```{}\n{}\n```", about.found.relative_path_or_basename, file.contents);
        Ok(vec![file_item(format!("Active file: {}", about.basename), about.last_two_parts, content, &file.path)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{MemoryIde, context, run};

    #[tokio::test]
    async fn the_file_in_the_editor() {
        let ide = MemoryIde::with([("file:///ws/src/core/a.rs", "fn a() {}")]);
        let cx = context(ide.clone());
        assert!(run(&ReadOpenFile, json!({}), &cx).await.unwrap().is_empty());
        ide.0.show("file:///ws/src/core/a.rs");
        let item = run(&ReadOpenFile, json!({}), &cx).await.unwrap().remove(0);
        assert_eq!((item.name.as_str(), item.description.as_str()), ("Active file: a.rs", "core/a.rs"));
        assert_eq!(item.content, "```src/core/a.rs\nfn a() {}\n```");
    }
}
