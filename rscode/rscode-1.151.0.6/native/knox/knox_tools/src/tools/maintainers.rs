// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_maintainers` (`implementations/maintainers.ts`).

use crate::context::ToolContext;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Spec};
use crate::tools::not_ported;
use anyhow::Result;
use async_trait::async_trait;
use knox_config::tool_names;
use knox_types::ContextItem;
use serde_json::json;

pub struct Maintainers;

#[async_trait]
impl BuiltinTool for Maintainers {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::MAINTAINERS,
            titles: ["maintainers", "wouldLikeToMaintainers", "isReadingMaintainers", "hasReadMaintainers"],
            readonly: true,
            group: BUILT_IN_GROUP,
            description: r#"Look up Linux/QEMU MAINTAINERS without dumping the file.

Ops:
- lookup: who owns a path (F:/X: glob match, most specific first). path=mm/filemap.c
- search: subsystem title / M: / L: / F: substring (query=mm or "MEMORY MANAGEMENT")
- list: subsystem titles (optional query prefix, cap 40)

Do not read MAINTAINERS with builtin_read_file. scripts/get_maintainer.pl is mentioned when present."#
                .into(),
            parameters: json!({
                "type": "object",
                "required": [],
                "properties": {
                    "op": {
                        "type": "string",
                        "enum": ["lookup", "search", "list"],
                        "description": "lookup (path), search (query), or list. Inferred from path/query when omitted.",
                    },
                    "path": {"type": "string", "description": "Workspace-relative file or directory (lookup)."},
                    "query": {"type": "string", "description": "Substring for search, or title prefix for list."},
                    "file": {"type": "string", "description": "Optional MAINTAINERS path (default workspace root)."},
                },
            }),
        }
    }

    async fn run(&self, _args: Args, _cx: &ToolContext) -> Result<Vec<ContextItem>> {
        Err(not_ported(self.spec().name))
    }
}
