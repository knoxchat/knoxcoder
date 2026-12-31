// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_debug` (`implementations/debug.ts`), offered for systems work and while a debug session runs (HL-46).

use crate::context::ToolContext;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Effect, Spec, flag, number, text};
use anyhow::{Result, bail};
use async_trait::async_trait;
use knox_config::tool_names;
use knox_types::{ContextItem, DebugControlRequest, DebugControlResult, Unsupported};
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

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let answer = |description: &str, content: &str| Ok(vec![ContextItem::new("Debug", description, content)]);
        let request = request(&args)?;
        if !OPS.contains(&&*request.op) {
            let ops = "launch, attach, breakpoint, continue, step, backtrace, locals, evaluate, status, or disconnect";
            return answer("invalid op", &format!("Missing or invalid op. Use {ops}."));
        }
        let op = request.op.clone();
        match cx.ide.debug_control(request).await {
            Ok(DebugControlResult { ok, content, .. }) => answer(if ok { &op } else { "error" }, &content),
            Err(error) if error.is::<Unsupported>() => answer("no adapter", NO_ADAPTER),
            Err(error) => Err(error),
        }
    }
}

const OPS: [&str; 10] = ["launch", "attach", "breakpoint", "continue", "step", "backtrace", "locals", "evaluate", "status", "disconnect"];
const NO_ADAPTER: &str =
    "No DAP backend. Start a VS Code debug session (Native Debug / CodeLLDB / gdb) or attach to QEMU gdbstub with builtin_debug op=attach target=:1234.";

/// Without an `op` it asks for the state.
fn request(args: &Args) -> Result<DebugControlRequest> {
    let first = |keys: &[&str]| keys.iter().find_map(|key| text(args, key)).map(str::to_string);
    let line = |line: f64| if line >= 1.0 { line as u32 } else { 0 };
    let port = match number(args, "port") {
        Some(port) if !(1.0..65536.0).contains(&port) => bail!("port has to be between 1 and 65535, and is {port}."),
        port => port.map(|port| port as u16),
    };
    Ok(DebugControlRequest {
        op: first(&["op", "action", "operation"]).map_or_else(|| "status".into(), |op| op.to_lowercase()),
        name: first(&["name"]),
        program: first(&["program"]),
        cwd: first(&["cwd", "working_directory"]),
        args: None,
        target: first(&["target"]),
        port,
        file_path: first(&["filePath", "filepath"]),
        line: number(args, "line").map(line),
        enabled: flag(args, "enabled"),
        thread_id: number(args, "threadId").map(|id| id as i64),
        frame_id: number(args, "frameId").map(|id| id as i64),
        expression: first(&["expression"]),
        step: first(&["step"]).map(|step| step.to_lowercase()).filter(|step| ["into", "out", "over"].contains(&&**step)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layer::{IdeLayer, Layered};
    use crate::testing::{self, context};
    use knox_types::Ide;
    use knox_util::fs_ide::FileSystemIde;
    use serde::Deserialize;
    use serde_json::Value;
    use std::sync::{Arc, Mutex};

    /// What 2.x asked the debugger for, and what the model read.
    #[derive(Deserialize)]
    struct Recorded {
        requests: Vec<Call>,
        none: Vec<[String; 3]>,
    }

    #[derive(Deserialize)]
    struct Call {
        args: Value,
        request: Value,
        items: Vec<[String; 3]>,
    }

    fn recorded() -> Recorded {
        serde_json::from_str(include_str!("../../fixtures/debug.json")).unwrap()
    }

    /// Remembers the last request; without one of its own the editor has no debugger.
    struct Debugger(Arc<dyn Ide>, Option<Mutex<Option<DebugControlRequest>>>);

    #[async_trait]
    impl IdeLayer for Debugger {
        fn inner(&self) -> &Arc<dyn Ide> {
            &self.0
        }
        async fn debug_control(&self, request: DebugControlRequest) -> Result<DebugControlResult> {
            let Some(last) = &self.1 else { return Err(Unsupported("debugControl").into()) };
            let ok = request.op != "disconnect";
            *last.lock().unwrap() = Some(request);
            Ok(DebugControlResult { ok, content: "answer".into(), ..DebugControlResult::default() })
        }
    }

    fn disk() -> Arc<dyn Ide> {
        Arc::new(FileSystemIde::new("file:///ws"))
    }

    fn texts(items: &[ContextItem]) -> Vec<[String; 3]> {
        items.iter().map(|item| [&item.name, &item.description, &item.content].map(Clone::clone)).collect()
    }

    #[tokio::test]
    async fn requests_and_answers() {
        let debugger = Arc::new(Layered(Debugger(disk(), Some(Mutex::default()))));
        let last = || debugger.0.1.as_ref().unwrap().lock().unwrap().take();
        let cx = context(debugger.clone());
        for Call { args, request, items } in recorded().requests {
            let answered = Debug.run(testing::args(args.clone()), &cx).await.unwrap();
            assert_eq!(texts(&answered), items, "{args}");
            assert_eq!(serde_json::to_value(last()).unwrap(), request, "{args}");
        }
        // 2.x answered with the state of the debugger, and took port 70000.
        let wrong = Debug.run(testing::args(json!({"op": "fly"})), &cx).await.unwrap();
        assert_eq!(wrong[0].description, "invalid op");
        assert!(Debug.run(testing::args(json!({"op": "attach", "port": 70000})), &cx).await.is_err());
        assert!(last().is_none());
    }

    #[tokio::test]
    async fn an_editor_without_a_debugger_says_so() {
        let answered = Debug.run(testing::args(json!({"op": "backtrace"})), &context(Arc::new(Layered(Debugger(disk(), None))))).await.unwrap();
        assert_eq!(texts(&answered), recorded().none);
    }
}
