// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_debug` (`implementations/debug.ts`), offered for systems work and while a debug session runs (HL-46).

use crate::context::ToolContext;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Effect, Spec};
use crate::tools::not_ported;
use anyhow::Result;
use async_trait::async_trait;
use knox_config::tool_names;
use knox_types::ContextItem;
use serde_json::json;
use std::time::Duration;

pub struct Debug;

#[async_trait]
impl BuiltinTool for Debug {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::DEBUG,
            titles: ["debug", "wouldLikeToDebug", "isDebugging", "hasDebugged"],
            readonly: false,
            group: BUILT_IN_GROUP,
            description: r#"Control a DAP debug session (gdb / CodeLLDB / Native Debug via VS Code).

Ops:
- launch: start using launch.json name= or program=
- attach: attach (QEMU gdbstub: target=":1234" or port=1234)
- breakpoint: set/clear a source breakpoint (filePath + 1-based line)
- continue / step (over|into|out)
- backtrace / locals / evaluate
- status / disconnect

Requires an IDE debug adapter. Prefer this over inventing gdb commands when a session exists. Catalog is gated: systems profile or an active debug session (not listed for ordinary app chats)."#.into(),
            parameters: json!({
                "type": "object",
                "required": ["op"],
                "properties": {
                    "op": {
                        "type": "string",
                        "enum": ["launch", "attach", "breakpoint", "continue", "step", "backtrace", "locals", "evaluate", "status", "disconnect"],
                        "description": "DAP operation",
                    },
                    "name": {"type": "string", "description": "launch.json configuration name for launch/attach"},
                    "program": {"type": "string", "description": "Program path for launch when name is omitted"},
                    "cwd": {"type": "string", "description": "Working directory for launch"},
                    "target": {"type": "string", "description": "Attach target (e.g. :1234 for QEMU -s)"},
                    "port": {"type": "number", "description": "gdbstub TCP port (default 1234)"},
                    "filePath": {"type": "string", "description": "Source file for breakpoint"},
                    "line": {"type": "number", "description": "1-based line for breakpoint"},
                    "enabled": {"type": "boolean", "description": "false removes the breakpoint"},
                    "threadId": {"type": "number", "description": "Thread id (default 1)"},
                    "frameId": {"type": "number", "description": "Stack frame id for evaluate/locals"},
                    "expression": {"type": "string", "description": "Expression for evaluate"},
                    "step": {"type": "string", "enum": ["over", "into", "out"], "description": "Step kind (default over)"},
                },
            }),
        }
    }

    fn effect(&self) -> Effect {
        Effect::Acts
    }

    fn timeout(&self, _args: &Args) -> Option<Duration> {
        Some(Duration::from_secs(30))
    }

    async fn run(&self, _args: Args, _cx: &ToolContext) -> Result<Vec<ContextItem>> {
        Err(not_ported(self.spec().name))
    }
}
