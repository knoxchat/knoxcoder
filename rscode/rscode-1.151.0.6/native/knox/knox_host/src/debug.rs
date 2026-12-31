// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The debugger for the agent's `debug` tool and the `@debugger` context (`debugControl`, `getDebugLocals` and
//! `getTopLevelCallStackSources` of `host/util/ideUtils.ts`).

use crate::Editor;
use crate::editor::{DebugSession, show};
use crate::ide::read_lines;
use anyhow::{Context, Result};
use knox_types::{DebugControlRequest, DebugControlResult, DebugStackFrame, Position, Range, ToastType};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

const NO_SESSION: &str = "No active debug session. Use op=launch with a launch.json name, or op=attach target=:1234 (QEMU -s -S).";
/// Lines around the frame's line when the adapter gives no end.
const CONTEXT_BEFORE: u32 = 3;
const CONTEXT_AFTER: u32 = 2;

fn answer(ok: bool, content: impl Into<String>, session_active: bool) -> DebugControlResult {
    DebugControlResult { ok, content: content.into(), session_active: Some(session_active), frames: None }
}

/// A failure is an answer too: the model reads it.
pub async fn control(editor: &dyn Editor, request: DebugControlRequest) -> Result<DebugControlResult> {
    let session = editor.debug_session().await?;
    let result = match (request.op.as_str(), &session) {
        ("status" | "launch" | "attach" | "breakpoint", _) => without_session(editor, &request, session.as_ref()).await,
        ("disconnect", None) => Ok(answer(true, "no session", false)),
        ("continue" | "step" | "backtrace" | "locals" | "evaluate", None) => Ok(answer(false, NO_SESSION, false)),
        ("continue" | "step" | "backtrace" | "locals" | "evaluate" | "disconnect", Some(session)) => in_session(editor, &request, session).await,
        (op, _) => Ok(answer(false, format!("Unknown debug op: {op}"), session.is_some())),
    };
    match result {
        Ok(result) => Ok(result),
        Err(error) => Ok(answer(false, format!("DAP error: {error}"), editor.debug_session().await?.is_some())),
    }
}

fn trimmed(text: &Option<String>) -> Option<&str> {
    text.as_deref().map(str::trim).filter(|text| !text.is_empty())
}

async fn without_session(editor: &dyn Editor, request: &DebugControlRequest, session: Option<&DebugSession>) -> Result<DebugControlResult> {
    let active = session.is_some();
    let name = trimmed(&request.name);
    match request.op.as_str() {
        "status" => Ok(answer(true, session.map_or("no debug session".into(), |session| format!("session {} ({})", session.name, session.kind)), active)),
        "launch" => {
            let program = trimmed(&request.program);
            let Some(what) = name.or(program) else { return Ok(answer(false, "launch needs name= (launch.json) or program=.", active)) };
            let configuration = match name {
                Some(name) => json!(name),
                None => json!({ "type": "gdb", "request": "launch", "name": "Knox Agent", "program": program, "cwd": request.cwd, "args": request.args }),
            };
            let ok = editor.start_debugging(configuration).await?;
            let failed = || format!("Failed to launch {what}. Check launch.json / Native Debug / CodeLLDB.");
            Ok(answer(ok, if ok { format!("Launched {what}") } else { failed() }, ok))
        }
        "attach" => {
            let target = trimmed(&request.target).map_or_else(|| format!(":{}", request.port.unwrap_or(1234)), str::to_string);
            let what = name.unwrap_or(&target);
            let configuration = match name {
                Some(name) => json!(name),
                None => {
                    let host = if target.starts_with(':') { "localhost" } else { "" };
                    json!({ "type": "gdb", "request": "attach", "name": "Knox gdbstub", "target": format!("{host}{target}"), "cwd": request.cwd, "remote": true })
                }
            };
            let ok = editor.start_debugging(configuration).await?;
            Ok(answer(ok, if ok { format!("Attached {what}") } else { format!("Failed to attach {what}. Prefer a launch.json attach config.") }, ok))
        }
        _ => {
            let (Some(path), Some(line @ 1..)) = (trimmed(&request.file_path), request.line) else {
                return Ok(answer(false, "breakpoint needs filePath and a 1-based line.", active));
            };
            if request.enabled == Some(false) {
                editor.remove_breakpoints(Path::new(path), line).await?;
                return Ok(answer(true, format!("Removed breakpoint {path}:{line}"), active));
            }
            editor.add_breakpoint(Path::new(path), line).await?;
            Ok(answer(true, format!("Breakpoint {path}:{line}"), active))
        }
    }
}

async fn in_session(editor: &dyn Editor, request: &DebugControlRequest, session: &DebugSession) -> Result<DebugControlResult> {
    let thread = request.thread_id.unwrap_or(1);
    let ask = |command: &'static str, arguments: Value| editor.debug_request(&session.id, command, arguments);
    match request.op.as_str() {
        "continue" => {
            ask("continue", json!({ "threadId": thread })).await?;
            Ok(answer(true, "continue", true))
        }
        "step" => {
            let step = request.step.as_deref().unwrap_or("over");
            let command = match step {
                "into" => "stepIn",
                "out" => "stepOut",
                _ => "next",
            };
            ask(command, json!({ "threadId": thread })).await?;
            Ok(answer(true, format!("step {step}"), true))
        }
        "backtrace" => {
            let trace = ask("stackTrace", json!({ "threadId": thread, "startFrame": 0, "levels": 32 })).await?;
            let number = |value: &Value| value.as_u64().and_then(|number| u32::try_from(number).ok());
            let frame = |frame: &Value| DebugStackFrame {
                id: frame["id"].as_i64().unwrap_or_default(),
                name: frame["name"].as_str().unwrap_or("?").into(),
                file: frame["source"]["path"].as_str().map(str::to_string),
                line: number(&frame["line"]),
                column: number(&frame["column"]),
            };
            let frames: Vec<_> = trace["stackFrames"].as_array().into_iter().flatten().map(frame).collect();
            Ok(DebugControlResult { frames: Some(frames.clone()), ..answer(true, format_backtrace(&frames), true) })
        }
        "locals" => {
            let locals = locals(editor, thread).await?;
            Ok(answer(true, if locals.trim().is_empty() { "(no locals)" } else { locals.trim() }, true))
        }
        "evaluate" => {
            let Some(expression) = trimmed(&request.expression) else { return Ok(answer(false, "evaluate needs expression.", true)) };
            let frame = match request.frame_id {
                Some(frame) => json!(frame),
                None => ask("stackTrace", json!({ "threadId": thread, "startFrame": 0, "levels": 1 })).await?["stackFrames"][0]["id"].clone(),
            };
            let mut arguments = json!({ "expression": expression, "context": "repl" });
            if !frame.is_null() {
                arguments["frameId"] = frame;
            }
            let evaluated = ask("evaluate", arguments).await?;
            Ok(answer(true, format!("{expression} = {}", evaluated["result"].as_str().unwrap_or("(no result)")), true))
        }
        _ => {
            editor.stop_debugging(&session.id).await?;
            Ok(answer(true, "disconnected", false))
        }
    }
}

/// `formatBacktrace` (`core/tools/debug/types.ts`).
fn format_backtrace(frames: &[DebugStackFrame]) -> String {
    if frames.is_empty() {
        return "(empty backtrace)".into();
    }
    let line = |(index, frame): (usize, &DebugStackFrame)| match (&frame.file, frame.line) {
        (Some(file), Some(line @ 1..)) => format!("#{index}  {} at {file}:{line}", frame.name),
        (Some(file), _) if !file.is_empty() => format!("#{index}  {} at {file}", frame.name),
        _ => format!("#{index}  {}", frame.name),
    };
    frames.iter().enumerate().map(line).collect::<Vec<_>>().join("\n")
}

/// As [`locals`], for a mention of the debugger: the user is told when there is no session.
pub async fn mentioned_locals(editor: &Arc<dyn Editor>, thread: i64) -> Result<String> {
    if editor.debug_session().await?.is_none() {
        let message = "No active debug session found, therefore no debug context will be provided for the llm.";
        show(editor, ToastType::Warning, message.into()).await?;
    }
    locals(&**editor, thread).await
}

/// The variables of the top frame's first scope, empty when the thread runs or the adapter gives none.
pub async fn locals(editor: &dyn Editor, thread: i64) -> Result<String> {
    let Some(session) = editor.debug_session().await? else { return Ok(String::new()) };
    let variables = async {
        let trace = editor.debug_request(&session.id, "stackTrace", json!({ "threadId": thread, "startFrame": 0 })).await.ok()?;
        let frame = trace["stackFrames"].get(0)?;
        let scopes = editor.debug_request(&session.id, "scopes", json!({ "frameId": frame["id"] })).await.ok()?;
        let scope = scopes["scopes"].get(0)?;
        editor.debug_request(&session.id, "variables", json!({ "variablesReference": scope["variablesReference"] })).await.ok()
    };
    let variables = variables.await.unwrap_or_default();
    let field = |variable: &Value, key: &str| variable[key].as_str().unwrap_or("undefined").to_string();
    let shown = variables["variables"].as_array().into_iter().flatten().filter(|variable| variable["type"] != "global");
    Ok(shown.map(|variable| format!("\nname: {}, type: {}, value: {}", field(variable, "name"), field(variable, "type"), field(variable, "value"))).collect())
}

/// The source of the thread's top frames.
pub async fn call_stack_sources(editor: &dyn Editor, thread: i64, depth: usize) -> Vec<String> {
    let sources = async {
        let Some(session) = editor.debug_session().await? else { return Ok(Vec::new()) };
        let trace = editor.debug_request(&session.id, "stackTrace", json!({ "threadId": thread, "startFrame": 0 })).await?;
        let mut sources = Vec::new();
        for frame in trace["stackFrames"].as_array().into_iter().flatten().take(depth) {
            let scopes = editor.debug_request(&session.id, "scopes", json!({ "frameId": frame["id"] })).await?;
            let scope = &scopes["scopes"][0];
            let has_source = scope["source"].as_object().is_some_and(|source| !source.is_empty());
            sources.push(source(editor, &session, if has_source { scope } else { frame }).await?);
        }
        anyhow::Ok(sources)
    };
    sources.await.unwrap_or_default()
}

async fn source(editor: &dyn Editor, session: &DebugSession, container: &Value) -> Result<String> {
    let source = &container["source"];
    if source.is_null() {
        return Ok(String::new());
    }
    if let Some(reference @ 1..) = source["sourceReference"].as_i64() {
        // The adapter has the text; there may be no file.
        let body = editor.debug_request(&session.id, "source", json!({ "source": source, "sourceReference": reference })).await?;
        return Ok(body["content"].as_str().unwrap_or_default().into());
    }
    let number = |key: &str| container[key].as_u64().and_then(|number| u32::try_from(number).ok()).filter(|number| *number > 0);
    let Some(line) = number("line") else { return Ok("unavailable".into()) };
    let path = Path::new(source["path"].as_str().context("The source has no path")?);
    let at = |line, character| Position { line, character };
    let range = match number("endLine") {
        Some(end) => Range { start: at(line - 1, number("column").unwrap_or(0)), end: at(end - 1, number("endColumn").unwrap_or(0)) },
        None => Range { start: at(line.saturating_sub(CONTEXT_BEFORE), 0), end: at(line + CONTEXT_AFTER, 0) },
    };
    read_lines(path, range).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakeEditor;

    fn request(op: &str) -> DebugControlRequest {
        DebugControlRequest { op: op.into(), ..Default::default() }
    }

    async fn content(editor: &FakeEditor, request: DebugControlRequest) -> (bool, String, Option<bool>) {
        let result = control(editor, request).await.unwrap();
        (result.ok, result.content, result.session_active)
    }

    #[tokio::test]
    async fn says_what_is_missing() {
        let editor = FakeEditor::default();
        assert_eq!(content(&editor, request("status")).await, (true, "no debug session".into(), Some(false)));
        assert_eq!(content(&editor, request("disconnect")).await, (true, "no session".into(), Some(false)));
        assert_eq!(content(&editor, request("step")).await, (false, NO_SESSION.into(), Some(false)));
        assert_eq!(content(&editor, request("launch")).await.1, "launch needs name= (launch.json) or program=.");
        assert_eq!(content(&editor, request("breakpoint")).await.1, "breakpoint needs filePath and a 1-based line.");
        assert_eq!(content(&editor, request("fly")).await, (false, "Unknown debug op: fly".into(), Some(false)));
    }

    #[tokio::test]
    async fn launches_and_attaches() {
        let editor = FakeEditor::default();
        let launch = DebugControlRequest { program: Some("/w/a.out".into()), args: Some(vec!["-v".into()]), ..request("launch") };
        assert_eq!(content(&editor, launch).await, (true, "Launched /w/a.out".into(), Some(true)));
        assert_eq!(content(&editor, DebugControlRequest { name: Some(" Kernel ".into()), ..request("launch") }).await.1, "Launched Kernel");
        assert_eq!(content(&editor, request("attach")).await.1, "Attached :1234");
        assert_eq!(content(&editor, DebugControlRequest { target: Some("board:99".into()), ..request("attach") }).await.1, "Attached board:99");
        let started = editor.started.lock().unwrap();
        assert_eq!(started[0], json!({ "type": "gdb", "request": "launch", "name": "Knox Agent", "program": "/w/a.out", "cwd": null, "args": ["-v"] }));
        assert_eq!(started[1], json!("Kernel"));
        assert_eq!((&started[2]["target"], &started[3]["target"]), (&json!("localhost:1234"), &json!("board:99")));
    }

    #[tokio::test]
    async fn sets_and_removes_breakpoints() {
        let editor = FakeEditor::default();
        let breakpoint = |enabled| DebugControlRequest { file_path: Some("/w/a.rs".into()), line: Some(7), enabled, ..request("breakpoint") };
        assert_eq!(content(&editor, breakpoint(None)).await.1, "Breakpoint /w/a.rs:7");
        assert_eq!(content(&editor, breakpoint(Some(false))).await.1, "Removed breakpoint /w/a.rs:7");
        assert_eq!(*editor.breakpoints.lock().unwrap(), ["+/w/a.rs:7", "-/w/a.rs:7"]);
    }

    #[tokio::test]
    async fn drives_a_session() {
        let dir = knox_util::testing::TempDir::new("debug");
        let file = dir.path().join("a.c");
        std::fs::write(&file, "1\n2\n3\n4\n5\n6\n7\n8\n").unwrap();
        let editor = FakeEditor::with_session([
            ("stackTrace", json!({ "stackFrames": [{ "id": 9, "name": "main", "line": 4, "column": 1, "source": { "path": file } }, { "id": 10 }] })),
            ("scopes", json!({ "scopes": [{ "variablesReference": 5 }] })),
            ("variables", json!({ "variables": [{ "name": "x", "type": "int", "value": "3" }, { "name": "g", "type": "global" }] })),
            ("evaluate", json!({ "result": "6" })),
            ("next", json!({})),
        ]);
        assert_eq!(content(&editor, request("status")).await.1, "session app (gdb)");
        assert_eq!(content(&editor, request("step")).await.1, "step over");
        assert_eq!(content(&editor, request("backtrace")).await.1, format!("#0  main at {}:4\n#1  ?", file.display()));
        assert_eq!(content(&editor, request("locals")).await.1, "name: x, type: int, value: 3");
        assert_eq!(content(&editor, DebugControlRequest { expression: Some("x*2".into()), ..request("evaluate") }).await.1, "x*2 = 6");
        assert_eq!(content(&editor, request("continue")).await, (false, "DAP error: continue is not supported".into(), Some(true)));
        assert_eq!(call_stack_sources(&editor, 1, 1).await, ["2\n3\n4\n5\n6\n"]);
        assert_eq!(content(&editor, request("disconnect")).await, (true, "disconnected".into(), Some(false)));
    }

    #[tokio::test]
    async fn locals_without_a_session_warn() {
        let editor = Arc::new(FakeEditor::default());
        assert_eq!(mentioned_locals(&(editor.clone() as Arc<dyn Editor>), 1).await.unwrap(), "");
        assert_eq!(editor.toasts.lock().unwrap().len(), 1);
    }
}
