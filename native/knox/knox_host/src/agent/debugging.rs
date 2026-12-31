// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a model makes of a paused debug session, and where it would stop (KN-353, `debugIntegration.ts`). The agent's own
//! debugger is [`crate::debug`].

use super::{Busy, LOG, file_argument, json_object, title_argument};
use crate::Window;
use crate::editor::{Breakpoint, DebugSession};
use anyhow::{Context, Result, bail};
use indexmap::IndexMap;
use knox_types::{CancellationToken, Location, Position};
use knox_util::{js, uri};
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const MAX_ANSWER_TOKENS: u64 = 2048;
/// An adapter that hangs does not answer at all.
const ADAPTER_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Default)]
pub(crate) struct Debugging {
    analyzing: Busy<()>,
    /// The error a fix was asked for, and the session it was in.
    last_error: Mutex<Option<(String, ErrorSnapshot)>>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
struct ErrorSnapshot {
    name: String,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    stack: Option<String>,
}

impl ErrorSnapshot {
    fn new(argument: Option<&Value>) -> Self {
        let text = |value: &Value| value.as_str().filter(|text| !text.is_empty()).map(str::to_owned);
        let message = argument.and_then(|argument| text(argument).or_else(|| text(&argument["message"])));
        Self {
            name: argument.and_then(|argument| argument["name"].as_str()).unwrap_or("Error").into(),
            message: message.unwrap_or_else(|| "Unknown error".into()),
            stack: argument.and_then(|argument| argument["stack"].as_str()).map(str::to_owned),
        }
    }
}

/// Where a session is paused. Frames and variables are as the prompts have them.
#[derive(Clone, Debug, Default, PartialEq)]
struct Paused {
    call_stack: Vec<Value>,
    variables: Map<String, Value>,
}

#[derive(Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Fix {
    file_path: String,
    change: String,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ErrorAnalysis {
    error_type: String,
    error_message: String,
    probable_cause: String,
    suggested_solution: String,
}

/// The answer of the commands.
#[derive(Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Analysis {
    insights: String,
    suggested_fixes: Vec<Fix>,
    variable_values: IndexMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error_analysis: Option<ErrorAnalysis>,
}

#[derive(Debug, Default, PartialEq)]
struct Suggestion {
    /// They count from 1.
    lines: Vec<u32>,
    condition: Option<String>,
    hit_condition: Option<String>,
    log_message: Option<String>,
}

/// The keys of `value` that it has, in this order.
fn part(value: &Value, keys: &[&str]) -> Value {
    keys.iter().filter_map(|key| Some((key.to_string(), value.get(key).filter(|value| !value.is_null())?.clone()))).collect::<Map<_, _>>().into()
}

/// `String(value)`.
fn text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        value => js::stringify(value).unwrap_or_default(),
    }
}

fn variable_values(variables: &Map<String, Value>) -> IndexMap<String, String> {
    variables.iter().map(|(name, variable)| (name.clone(), text(variable.get("value").unwrap_or(variable)))).collect()
}

fn session_prompt(paused: &Paused, breakpoints: &[Breakpoint], error: Option<&ErrorSnapshot>) -> Result<String> {
    let breakpoint = |breakpoint: &Breakpoint| match &breakpoint.location {
        Some(Location { filepath, position }) => {
            json!({ "enabled": breakpoint.enabled, "location": { "uri": filepath, "range": { "start": position, "end": position } } })
        }
        None => json!({ "enabled": breakpoint.enabled, "id": breakpoint.id }),
    };
    let mut snapshot = json!({
        "callStack": paused.call_stack,
        "variables": paused.variables,
        "breakpoints": breakpoints.iter().map(breakpoint).collect::<Vec<_>>(),
    });
    if let Some(error) = error {
        snapshot["error"] = json!(error);
    }
    Ok([
        "Analyze this VS Code debug session. Respond with JSON only:",
        "{",
        r#"  "insights": string,"#,
        r#"  "suggestedFixes": [{ "filePath": string, "change": string }],"#,
        r#"  "variableValues": { [name: string]: string },"#,
        r#"  "errorAnalysis"?: { "errorType": string, "errorMessage": string, "probableCause": string, "suggestedSolution": string }"#,
        "}",
        "",
        "Session snapshot:",
        &js::stringify_pretty(&snapshot)?,
    ]
    .join("\n"))
}

fn error_prompt(error: &ErrorSnapshot, paused: &Paused) -> Result<String> {
    let mut snapshot = json!({ "error_message": error.message });
    if let Some(stack) = &error.stack {
        snapshot["error_stack"] = json!(stack);
    }
    snapshot["error_name"] = json!(error.name);
    snapshot["call_stack"] = json!(paused.call_stack);
    snapshot["variables"] = json!(paused.variables);
    Ok([
        "Analyze this runtime error in a paused debug session. Respond with JSON only:",
        "{",
        r#"  "insights": string,"#,
        r#"  "suggestedFixes": [{ "filePath": string, "change": string }],"#,
        r#"  "variableValues": { [name: string]: string },"#,
        r#"  "errorAnalysis": { "errorType": string, "errorMessage": string, "probableCause": string, "suggestedSolution": string }"#,
        "}",
        "",
        &js::stringify_pretty(&snapshot)?,
    ]
    .join("\n"))
}

fn breakpoint_prompt(path: &str, language: &str, existing: &[u32], content: &str) -> Result<String> {
    let file = json!({ "file_path": path, "language": language, "existing_breakpoints": existing, "file_content": content });
    Ok([
        "Suggest useful debugger breakpoint lines for this file. Respond with JSON only:",
        "{",
        r#"  "suggestedLines": number[],"#,
        r#"  "condition"?: string,"#,
        r#"  "hitCondition"?: string,"#,
        r#"  "logMessage"?: string"#,
        "}",
        "Lines are 1-based. Do not repeat existing breakpoints. Prefer early-return, error paths, and loop heads.",
        "",
        &js::stringify_pretty(&file)?,
    ]
    .join("\n"))
}

/// Without an answer of the model.
fn unanalyzed(insights: impl Into<String>, variables: &Map<String, Value>, error: Option<&ErrorSnapshot>) -> Analysis {
    let error_analysis = error.map(|error| ErrorAnalysis {
        error_type: error.name.clone(),
        error_message: error.message.clone(),
        probable_cause: "Unknown".into(),
        suggested_solution: "Review your code logic".into(),
    });
    Analysis { insights: insights.into(), variable_values: variable_values(variables), error_analysis, ..Default::default() }
}

fn analysis(answer: &str, variables: &Map<String, Value>, error: Option<&ErrorSnapshot>) -> Analysis {
    if js::trim(answer).is_empty() {
        let insights = if error.is_some() { "Could not analyze the error" } else { "Could not analyze the debug session" };
        return unanalyzed(insights, variables, error);
    }
    let fallback = unanalyzed(answer, variables, error);
    let Some(parsed) = json_object(answer).map(Value::Object) else { return fallback };
    let string = |value: &Value| value.as_str().map(str::to_owned);
    let fix = |fix: &Value| Some(Fix { file_path: string(&fix["filePath"])?, change: string(&fix["change"])? });
    let of_error = &parsed["errorAnalysis"];
    let error_analysis = if of_error["errorType"].is_string() || of_error["errorMessage"].is_string() {
        let or = |key: &str, other: &str| string(&of_error[key]).unwrap_or_else(|| other.into());
        Some(ErrorAnalysis {
            error_type: or("errorType", error.map_or("Error", |error| &error.name)),
            error_message: or("errorMessage", error.map_or("", |error| &error.message)),
            probable_cause: or("probableCause", "Could not determine cause"),
            suggested_solution: or("suggestedSolution", "Review the insights for more information"),
        })
    } else {
        fallback.error_analysis
    };
    Analysis {
        insights: string(&parsed["insights"]).filter(|insights| !js::trim(insights).is_empty()).unwrap_or(fallback.insights),
        suggested_fixes: parsed["suggestedFixes"].as_array().into_iter().flatten().filter_map(fix).collect(),
        variable_values: parsed["variableValues"].as_object().map_or(fallback.variable_values, variable_values),
        error_analysis,
    }
}

fn suggestion(answer: &str) -> Option<Suggestion> {
    let answer = Value::Object(json_object(answer)?);
    let line = |line: &Value| {
        let number = line.as_f64().or_else(|| js::trim(line.as_str()?).parse().ok())?;
        (number.fract() == 0.0 && (1.0..=f64::from(u32::MAX)).contains(&number)).then_some(number as u32)
    };
    let lines: Vec<u32> = answer["suggestedLines"].as_array()?.iter().filter_map(line).collect();
    let string = |key: &str| answer[key].as_str().map(str::to_owned);
    (!lines.is_empty()).then(|| Suggestion { lines, condition: string("condition"), hit_condition: string("hitCondition"), log_message: string("logMessage") })
}

impl Window {
    async fn ask_adapter(&self, session: &DebugSession, command: &str, arguments: Value) -> Result<Value> {
        let request = self.editor.debug_request(&session.id, command, arguments);
        tokio::time::timeout(ADAPTER_TIMEOUT, request).await.with_context(|| format!("the debugger did not answer {command}"))?
    }

    /// Where the session is paused, as far as its adapter tells it.
    async fn paused(&self, session: &DebugSession) -> Paused {
        let mut paused = Paused::default();
        if let Err(error) = self.read_paused(session, &mut paused).await {
            LOG.warn(format!("The debug session {} was not read to its end: {error:#}", session.name));
        }
        paused
    }

    async fn read_paused(&self, session: &DebugSession, paused: &mut Paused) -> Result<()> {
        let thread = session.stopped_threads.iter().map(|thread| thread.id).min().unwrap_or(1);
        let trace = self.ask_adapter(session, "stackTrace", json!({ "threadId": thread })).await?;
        let frames = trace["stackFrames"].as_array().map(Vec::as_slice).unwrap_or_default();
        let frame = |frame: &Value| {
            let mut kept = part(frame, &["name", "line", "column"]);
            if frame["source"].is_object() {
                kept["source"] = part(&frame["source"], &["name", "path"]);
            }
            kept
        };
        paused.call_stack = frames.iter().map(frame).collect();
        let Some(top) = frames.first().and_then(|frame| frame["id"].as_i64()) else { return Ok(()) };
        let scopes = self.ask_adapter(session, "scopes", json!({ "frameId": top })).await?;
        for scope in scopes["scopes"].as_array().into_iter().flatten() {
            let variables = self.ask_adapter(session, "variables", json!({ "variablesReference": scope["variablesReference"] })).await?;
            for variable in variables["variables"].as_array().into_iter().flatten() {
                if let Some(name) = variable["name"].as_str() {
                    paused.variables.insert(name.into(), part(variable, &["value", "type", "variablesReference"]));
                }
            }
        }
        Ok(())
    }

    async fn ask_debug_model(&self, prompt: String, title: Option<&str>) -> Result<String> {
        self.complete(prompt, title, Some(MAX_ANSWER_TOKENS), &CancellationToken::new()).await
    }

    async fn analyze_session(&self, title: Option<&str>) -> Result<Analysis> {
        let session = self.editor.debug_session().await?.context("No active debug session to analyze")?;
        let Some(_analyzing) = self.agent.debugging.analyzing.start(()) else { bail!("Analysis already in progress") };
        let paused = self.paused(&session).await;
        let breakpoints = self.editor.breakpoints().await.unwrap_or_else(|error| {
            LOG.warn(format!("The breakpoints are not known: {error:#}"));
            Vec::new()
        });
        let error = self.agent.debugging.last_error.lock().unwrap().clone();
        let error = error.filter(|(of, _)| *of == session.id).map(|(_, error)| error);
        let answer = self.ask_debug_model(session_prompt(&paused, &breakpoints, error.as_ref())?, title).await;
        Ok(match answer {
            Ok(answer) => analysis(&answer, &paused.variables, error.as_ref()),
            Err(failure) => unanalyzed(format!("Error analyzing debug session: {failure:#}"), &paused.variables, None),
        })
    }

    async fn suggest_fix(&self, error: ErrorSnapshot, title: Option<&str>) -> Result<Analysis> {
        let paused = match self.editor.debug_session().await? {
            Some(session) => {
                *self.agent.debugging.last_error.lock().unwrap() = Some((session.id.clone(), error.clone()));
                self.paused(&session).await
            }
            None => Paused::default(),
        };
        let answer = self.ask_debug_model(error_prompt(&error, &paused)?, title).await?;
        Ok(analysis(&answer, &paused.variables, Some(&error)))
    }

    /// False when the model suggests no line that is new.
    async fn suggest_breakpoints(&self, uri: &str, title: Option<&str>) -> Result<bool> {
        let document = self.read_document(uri).await?;
        let of_file = |breakpoint: Breakpoint| breakpoint.location.filter(|location| location.filepath == uri).map(|location| location.position.line + 1);
        let existing: Vec<u32> = match self.editor.breakpoints().await {
            Ok(breakpoints) => breakpoints.into_iter().filter_map(of_file).collect(),
            Err(error) => {
                LOG.warn(format!("The breakpoints are not known: {error:#}"));
                Vec::new()
            }
        };
        let path = uri::to_path(uri);
        let language = self.language_of(uri).await;
        let answer = self.ask_debug_model(breakpoint_prompt(&path.to_string_lossy(), &language, &existing, &document.text)?, title).await?;
        let Some(suggestion) = suggestion(&answer) else { return Ok(false) };
        let last = document.text.split('\n').count() as u32;
        let mut seen: HashSet<u32> = existing.into_iter().collect();
        let breakpoint = |line: u32| Breakpoint {
            location: Some(Location { filepath: uri.into(), position: Position { line: line - 1, character: 0 } }),
            enabled: true,
            condition: suggestion.condition.clone(),
            hit_condition: suggestion.hit_condition.clone(),
            log_message: suggestion.log_message.clone(),
            ..Default::default()
        };
        // 2.x also set those that are there already, and those below the end of the file.
        let new: Vec<Breakpoint> = suggestion.lines.iter().filter(|line| **line <= last && seen.insert(**line)).map(|line| breakpoint(*line)).collect();
        if new.is_empty() {
            return Ok(false);
        }
        self.editor.add_breakpoints(new).await?;
        Ok(true)
    }
}

/// `knox.analyzeDebugSession`: `{ selectedModelTitle }`.
pub(crate) async fn analyze(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    Ok(serde_json::to_value(window.analyze_session(title_argument(args.first())).await?)?)
}

/// `knox.suggestFixForError`: the error's text, or `{ name, message, stack, selectedModelTitle }`.
pub(crate) async fn suggest_fix(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    let argument = args.first();
    Ok(serde_json::to_value(window.suggest_fix(ErrorSnapshot::new(argument), title_argument(argument)).await?)?)
}

/// `knox.addIntelligentBreakpoint`: a file, or `{ filePath, selectedModelTitle }`; else it is for the active file.
pub(crate) async fn add_breakpoint(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    let argument = args.first();
    let file = match file_argument(argument, "filePath") {
        Some(file) => Some(window.uri_of(&file).await?),
        None => window.editor.active_file().await?.map(|file| file.path),
    };
    let uri = file.context("No file to add a breakpoint: open a file or pass a path")?;
    let added = window.suggest_breakpoints(&uri, title_argument(argument)).await;
    Ok(json!(added.unwrap_or_else(|error| {
        LOG.error(format!("No breakpoint was added: {error:#}"));
        false
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn variables(of: Value) -> Map<String, Value> {
        of.as_object().unwrap().clone()
    }

    #[test]
    fn values_are_texts() {
        let of = variables(json!({ "count": { "value": "3", "type": "number" }, "label": "ok", "empty": null, "n": 1 }));
        let expected = [("count", "3"), ("label", "ok"), ("empty", ""), ("n", "1")].map(|(name, value)| (name.to_owned(), value.to_owned()));
        assert_eq!(variable_values(&of), IndexMap::from(expected));
    }

    #[test]
    fn an_answer_becomes_an_analysis() {
        let stale = variables(json!({ "p": { "value": "stale" } }));
        let answer = json!({
            "insights": "null deref",
            "suggestedFixes": [{ "filePath": "/tmp/a.ts", "change": "check ptr" }, "x", { "filePath": "/tmp/b.ts" }],
            "variableValues": { "p": "0x0" },
            "errorAnalysis": { "errorType": "TypeError", "probableCause": "unchecked" },
        });
        let error = ErrorSnapshot::new(Some(&json!({ "message": "null" })));
        let expected = Analysis {
            insights: "null deref".into(),
            suggested_fixes: vec![Fix { file_path: "/tmp/a.ts".into(), change: "check ptr".into() }],
            variable_values: [("p".to_owned(), "0x0".to_owned())].into(),
            error_analysis: Some(ErrorAnalysis {
                error_type: "TypeError".into(),
                error_message: "null".into(),
                probable_cause: "unchecked".into(),
                suggested_solution: "Review the insights for more information".into(),
            }),
        };
        assert_eq!(analysis(&answer.to_string(), &stale, Some(&error)), expected);

        let unanalyzed = |insights: &str| Analysis { insights: insights.into(), variable_values: variable_values(&stale), ..Default::default() };
        assert_eq!(analysis("plain text", &stale, None), unanalyzed("plain text"));
        assert_eq!(analysis(" ", &stale, None), unanalyzed("Could not analyze the debug session"));
        assert_eq!(analysis("{\"insights\":\" \"}", &stale, None), unanalyzed("{\"insights\":\" \"}"));
        let failed = analysis("", &stale, Some(&ErrorSnapshot::new(Some(&json!({ "name": "TypeError", "message": "x" })))));
        assert_eq!((failed.insights.as_str(), failed.error_analysis.unwrap().error_type.as_str()), ("Could not analyze the error", "TypeError"));
    }

    #[test]
    fn suggested_lines_are_whole_numbers_from_one() {
        let answer = json!({ "suggestedLines": [1, 4.2, 0, "8", -1, "x"], "condition": "i > 0" }).to_string();
        assert_eq!(suggestion(&answer), Some(Suggestion { lines: vec![1, 8], condition: Some("i > 0".into()), ..Default::default() }));
        for answer in ["[]", "{}", r#"{"suggestedLines":[0]}"#, "none"] {
            assert_eq!(suggestion(answer), None, "{answer}");
        }
    }

    #[test]
    fn an_error_is_a_text_or_an_object() {
        let error =
            |name: &str, message: &str, stack: Option<&str>| ErrorSnapshot { name: name.into(), message: message.into(), stack: stack.map(str::to_owned) };
        for (argument, expected) in [
            (json!({ "name": "RangeError", "message": "fail", "stack": "at f" }), error("RangeError", "fail", Some("at f"))),
            (json!("plain"), error("Error", "plain", None)),
            (json!({ "message": "obj" }), error("Error", "obj", None)),
            (json!({ "message": "" }), error("Error", "Unknown error", None)),
            (Value::Null, error("Error", "Unknown error", None)),
        ] {
            assert_eq!(ErrorSnapshot::new(Some(&argument)), expected);
        }
        assert_eq!(ErrorSnapshot::new(None).message, "Unknown error");
    }

    #[test]
    fn prompts_want_json() {
        let error = ErrorSnapshot::new(Some(&json!("boom")));
        let prompt = error_prompt(&error, &Paused::default()).unwrap();
        assert!(prompt.starts_with("Analyze this runtime error in a paused debug session. Respond with JSON only:\n{\n  \"insights\": string,\n"));
        let snapshot = "}\n\n{\n  \"error_message\": \"boom\",\n  \"error_name\": \"Error\",\n  \"call_stack\": [],\n  \"variables\": {}\n}";
        assert!(prompt.ends_with(snapshot), "{prompt}");
        let prompt = breakpoint_prompt("/tmp/a.ts", "typescript", &[3], "x()").unwrap();
        assert!(prompt.contains("  \"suggestedLines\": number[],\n") && prompt.contains("  \"file_path\": \"/tmp/a.ts\",\n"), "{prompt}");
    }
}
