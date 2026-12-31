// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_kconfig` (`implementations/kconfig.ts`).

use crate::context::ToolContext;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Spec};
use crate::tools::not_ported;
use anyhow::Result;
use async_trait::async_trait;
use knox_config::tool_names;
use knox_types::ContextItem;
use serde_json::json;

pub struct Kconfig;

#[async_trait]
impl BuiltinTool for Kconfig {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::KCONFIG,
            titles: ["kconfig", "wouldLikeToKconfig", "isReadingKconfig", "hasReadKconfig"],
            readonly: true,
            group: BUILT_IN_GROUP,
            description: r#"Read Linux/.config symbols without dumping thousands of lines.

Ops:
- get: value of one CONFIG_* from .config (not the whole file)
- search: find a symbol in Kconfig files (rg)
- list: CONFIG_* names matching prefix (cap 40)

If scripts/config exists, the result mentions it. Do not run menuconfig."#
                .into(),
            parameters: json!({
                "type": "object",
                "required": ["op"],
                "properties": {
                    "op": {"type": "string", "enum": ["get", "search", "list"], "description": "get, search, or list"},
                    "symbol": {"type": "string", "description": "CONFIG_FOO or FOO (get/search)"},
                    "prefix": {"type": "string", "description": "Prefix for list (e.g. CONFIG_MMU or MMU)"},
                    "path": {"type": "string", "description": "Optional .config or Kconfig directory (default workspace root)"},
                },
            }),
        }
    }

    async fn run(&self, _args: Args, _cx: &ToolContext) -> Result<Vec<ContextItem>> {
        Err(not_ported(self.spec().name))
    }
}
