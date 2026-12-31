// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_memory` (`implementations/memory.ts`). Administrative actions stay callable and are not in the schema (K-070).

use crate::context::ToolContext;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Spec};
use crate::tools::not_ported;
use anyhow::Result;
use async_trait::async_trait;
use knox_config::tool_names;
use knox_types::ContextItem;
use serde_json::json;

pub struct Memory;

#[async_trait]
impl BuiltinTool for Memory {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::MEMORY,
            titles: ["memoryToolTitle", "memoryToolWants", "memoryToolRuns", "memoryToolRan"],
            readonly: false,
            group: BUILT_IN_GROUP,
            description: "Durable facts and decisions only; do not store file contents. Actions: store, recall, read, recent, search, delete, archive, build_context, pin, unpin, attribute.".into(),
            parameters: json!({
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["store", "recall", "read", "recent", "search", "delete", "archive", "build_context", "pin", "unpin", "attribute"],
                        "description": "store / recall / read / recent / search / delete / archive / build_context / pin / unpin / attribute",
                    },
                    "category": {
                        "type": "string",
                        "enum": ["fact", "preference", "decision", "summary", "insight", "code_pattern", "error_fix", "project_context", "workflow"],
                        "description": "[store] Category of the memory",
                    },
                    "title": {"type": "string", "description": "[store] Short title"},
                    "content": {"type": "string", "description": "[store] Fact or decision text — not file contents"},
                    "keywords": {"type": "string", "description": "[store] Comma-separated keywords"},
                    "importance": {"type": "number", "description": "[store] 0.0–1.0 (default 0.5)"},
                    "ttl_days": {"type": "number", "description": "[store] Days to keep (omit = permanent)"},
                    "query": {"type": "string", "description": "[recall/search/build_context] Query text"},
                    "include_episodic": {"type": "boolean", "description": "[recall] Include conversation snippets (default true)"},
                    "session_id": {"type": "string", "description": "[recall/build_context/attribute] Session id"},
                    "id": {
                        "type": ["number", "string"],
                        "description": "[read/delete/archive/pin/unpin/attribute] Memory id. read returns the whole memory behind a passage or snippet. delete erases; archive is reversible. read and attribute also accept a [mem:type:id] cite.",
                    },
                    "memory_id": {"type": ["number", "string"], "description": "[pin/unpin/attribute] Alias for id"},
                    "helpful": {"type": "boolean", "description": "[attribute] true if the memory helped; false if it was wrong or unused"},
                    "limit": {
                        "type": "number",
                        "description": "[recall/search/build_context/recent] Max results. recent lists the project's latest conversations.",
                    },
                },
            }),
        }
    }

    async fn run(&self, _args: Args, _cx: &ToolContext) -> Result<Vec<ContextItem>> {
        Err(not_ported(self.spec().name))
    }
}
