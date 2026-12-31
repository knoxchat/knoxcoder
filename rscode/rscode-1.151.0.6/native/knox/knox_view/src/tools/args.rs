// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The arguments of a call while they stream, and the path and code a card shows from them.

use knox_types::{Tool, ToolCallDelta, ToolStatus};
use knox_util::tool_path::sanitize;
use serde_json::{Map, Value};

use super::ask_user;
use super::names::{is_ask_user, resolve};
use crate::json;
use crate::state::{AskQuestion, ToolCall};

/// Arguments with the file of a call, the best first.
pub const FILE_KEYS: [&str; 8] = ["target_file", "filepath", "file_path", "path", "file", "filename", "relativeFilepath", "outputPath"];
/// Arguments with code or text to write, the best first.
pub const CODE_KEYS: [&str; 13] =
    ["code_edit", "contents", "content", "code", "new_contents", "new_string", "replacement", "patch", "diff", "body", "text", "source", "old_string"];
const FOLDER_KEYS: [&str; 7] = ["directory_path", "directory", "dir", "target_directory", "working_directory", "cwd", "filePath"];

fn clean_paths(mut args: Map<String, Value>) -> Map<String, Value> {
    for (key, value) in &mut args {
        if let Value::String(path) = value
            && (FILE_KEYS.contains(&key.as_str()) || FOLDER_KEYS.contains(&key.as_str()))
        {
            *path = sanitize(path);
        }
    }
    args
}

/// Adds pieces of tool calls to `calls`: by their index (OpenAI) or id (Anthropic). `new_id` names calls that come without one.
pub fn merge(calls: &mut Vec<ToolCall>, deltas: &[ToolCallDelta], tools: &[Tool], mut new_id: impl FnMut() -> String) {
    for delta in deltas {
        let id = delta.id.as_deref().filter(|id| !id.is_empty());
        let known = delta.index.map(|index| index as usize).or_else(|| calls.iter().position(|call| Some(call.id.as_str()) == id));
        let target = known.unwrap_or(calls.len());
        while calls.len() <= target {
            calls.push(ToolCall::new(new_id(), "", "", ToolStatus::Generating));
        }
        let call = &mut calls[target];
        let function = delta.function.clone().unwrap_or_default();
        append(&mut call.arguments, function.arguments.as_deref().unwrap_or_default());
        call.parsed_args = clean_paths(json::parse_args(&call.arguments));
        let name = resolve(function.name.as_deref().filter(|name| !name.is_empty()).unwrap_or(&call.name), tools, &call.parsed_args);
        if !name.is_empty() {
            call.name = name;
        }
        if let Some(id) = id {
            call.id = id.into();
        }
        call.questions = questions(&call.name, &call.parsed_args);
        if call.status == ToolStatus::Generated {
            call.status = ToolStatus::Generating;
        }
    }
}

/// The questions in a call's arguments.
pub fn questions(name: &str, args: &Map<String, Value>) -> Vec<AskQuestion> {
    if is_ask_user(name) { ask_user::parse_args(args) } else { args.get("questions").map(ask_user::parse).unwrap_or_default() }
}

/// Adds a piece to the arguments. Some providers repeat everything so far, or send `{}` before the real arguments.
pub fn append(arguments: &mut String, piece: &str) {
    let is_whole = arguments.ends_with('}') && serde_json::from_str::<Value>(arguments).is_ok_and(|args| args.is_object());
    if is_whole && (arguments.starts_with(piece) || !piece.starts_with('{')) {
        return;
    }
    if is_whole || piece.starts_with(arguments.as_str()) {
        arguments.clear();
    }
    arguments.push_str(piece);
}

/// The path and code of a call that writes a file, as far as they have arrived.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StreamedCode {
    pub filepath: String,
    pub code: String,
    /// The argument with the code.
    pub key: Option<&'static str>,
    /// A path or code has begun, even if it is still empty.
    pub started: bool,
}

fn find(args: &Map<String, Value>, keys: &[&'static str]) -> Option<(&'static str, String)> {
    keys.iter().find_map(|key| args.get(*key).and_then(Value::as_str).filter(|text| !text.is_empty()).map(|text| (*key, text.to_string())))
}

/// Finds a string in JSON that is broken beyond [`json::parse`].
fn find_raw(raw: &str, keys: &[&'static str]) -> Option<(&'static str, String)> {
    let fields: Vec<_> = re!(r#""(\w+)"\s*:\s*"((?:[^"\\]|\\.)*)"#).captures_iter(raw).map(|field| field.extract::<2>().1).collect();
    keys.iter().find_map(|key| fields.iter().find(|[name, text]| name == key && !text.is_empty()).map(|[_, text]| (*key, unescape(text))))
}

fn unescape(raw: &str) -> String {
    serde_json::from_str(&format!("\"{raw}\""))
        .unwrap_or_else(|_| raw.replace("\\n", "\n").replace("\\r", "\r").replace("\\t", "\t").replace("\\\"", "\"").replace("\\\\", "\\"))
}

fn has_begun(raw: &str) -> bool {
    re!(r#""(\w+)"\s*:\s*""#).captures_iter(raw).any(|field| FILE_KEYS.contains(&&field[1]) || CODE_KEYS.contains(&&field[1]))
}

/// All arguments that are known: those in `raw`, then the parsed ones.
fn known_args(call: &ToolCall) -> Map<String, Value> {
    let mut args = match json::parse(&call.arguments) {
        Some(Value::Object(args)) => args,
        _ => Map::new(),
    };
    args.extend(call.parsed_args.clone());
    args
}

pub fn streamed_code(call: &ToolCall) -> StreamedCode {
    let args = known_args(call);
    let filepath = find(&args, &FILE_KEYS).or_else(|| find_raw(&call.arguments, &FILE_KEYS)).map(|(_, path)| sanitize(&path)).unwrap_or_default();
    let nested = args.get("modification").and_then(Value::as_object).and_then(|modification| find(modification, &["content"]));
    let code = nested.or_else(|| find(&args, &CODE_KEYS)).or_else(|| find_raw(&call.arguments, &CODE_KEYS));
    let started = !filepath.is_empty() || code.is_some() || has_begun(&call.arguments);
    let (key, code) = code.map_or((None, String::new()), |(key, code)| (Some(key), code));
    StreamedCode { filepath, code, key, started }
}

/// The arguments for the title of a card, with clean paths and the file under `filepath` whatever the model called it.
pub fn display_args(call: &ToolCall) -> Map<String, Value> {
    let mut args = clean_paths(known_args(call));
    let filepath = streamed_code(call).filepath;
    if !filepath.is_empty() {
        args.insert("filepath".into(), filepath.into());
    }
    args
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn stream(name: &str, pieces: &[&str]) -> ToolCall {
        let mut calls = Vec::new();
        let deltas: Vec<ToolCallDelta> = pieces
            .iter()
            .enumerate()
            .map(|(at, piece)| {
                let name = if at == 0 { name } else { "" };
                serde_json::from_value(json!({"index": 0, "function": {"name": name, "arguments": piece}})).unwrap()
            })
            .collect();
        merge(&mut calls, &deltas, &[], || "stable-1".into());
        assert_eq!(calls.len(), 1);
        calls.remove(0)
    }

    #[test]
    fn pieces_make_a_call() {
        for (name, pieces, full_name, args) in [
            ("view_subdirectory", &["", r#"{"directory_path":"#, r#" "."}"#][..], "builtin_view_subdirectory", json!({"directory_path": "."})),
            ("builtin_view_subdirectory", &[r#"{"directory_path": "#, r#"".""#, "}"], "builtin_view_subdirectory", json!({"directory_path": "."})),
            ("builtin_read_file", &[r#"{"filepath":">kernel/src/interrupts.rs"}"#], "builtin_read_file", json!({"filepath": "kernel/src/interrupts.rs"})),
            // A piece that repeats the start is a piece, and only everything so far is a snapshot.
            ("x", &["{", r#""a": "#, "{", r#""b": 1}}"#], "x", json!({"a": {"b": 1}})),
            ("x", &[r#"{"a": "#, "{}", "}"], "x", json!({"a": {}})),
            ("x", &[r#"{"a""#, r#"{"a": 1}"#], "x", json!({"a": 1})),
            ("x", &[r#"{"a": 1}"#, r#"{"a": 1}"#], "x", json!({"a": 1})),
            ("x", &["{}", r#"{"a""#, ": 1}"], "x", json!({"a": 1})),
            ("x", &[r#"{"code": "fn main() "#, "{}", r#""}"#], "x", json!({"code": "fn main() {}"})),
        ] {
            let call = stream(name, pieces);
            assert_eq!((call.id.as_str(), call.name.as_str(), Value::Object(call.parsed_args)), ("stable-1", full_name, args), "{pieces:?}");
        }
    }

    #[test]
    fn calls_side_by_side() {
        let mut calls = vec![stream("view_subdirectory", &["{}"])];
        let delta = |value| serde_json::from_value::<ToolCallDelta>(value).unwrap();
        merge(&mut calls, &[delta(json!({"index": 1, "id": "plan-1", "function": {"name": "plan", "arguments": r#"{"action":"update"}"#}}))], &[], || {
            "x".into()
        });
        merge(&mut calls, &[delta(json!({"id": "plan-1", "function": {"arguments": ""}}))], &[], || "x".into());
        assert_eq!(
            calls.iter().map(|call| (call.id.as_str(), call.name.as_str())).collect::<Vec<_>>(),
            [("stable-1", "builtin_view_subdirectory"), ("plan-1", "builtin_plan")]
        );
        calls[1].status = ToolStatus::Calling;
        merge(&mut calls, &[delta(json!({"index": 1, "function": {"arguments": ""}}))], &[], || "x".into());
        assert_eq!(calls[1].status, ToolStatus::Calling);
    }

    #[test]
    fn asked_questions() {
        let call = stream(
            "AskQuestion",
            &[r#"{"title": "Which syscall to add?", "questions": [{"id": "syscall", "options": [{"id": "a", "label": "ENOSYS stub"}]}]}"#],
        );
        assert_eq!(call.name, "builtin_ask_user");
        assert_eq!((call.questions[0].prompt.as_str(), &call.questions[0].options[..]), ("Which syscall to add?", &["ENOSYS stub".to_string()][..]));
    }

    #[test]
    fn card_arguments() {
        let call = |raw: &str| ToolCall::new("a", "x", raw, ToolStatus::Generating);
        assert_eq!(display_args(&call(r#"{"directory_path": "src/vs"#))["directory_path"], "src/vs");
        let mut parsed = call("");
        parsed.parsed_args.insert("filepath".into(), r#"">src/main.rs:10""#.into());
        assert_eq!(display_args(&parsed)["filepath"], "src/main.rs");
    }

    #[test]
    fn code_of_a_card() {
        let call = |raw: &str| streamed_code(&ToolCall::new("a", "x", raw, ToolStatus::Generating));
        let code = |filepath: &str, code: &str, key| StreamedCode { filepath: filepath.into(), code: code.into(), key, started: true };
        for (raw, expected) in [
            (r#"{"filepath": "src/main.rs", "contents": "fn main() {}"}"#, code("src/main.rs", "fn main() {}", Some("contents"))),
            (r#"{"filepath": "game.rs", "contents": "fn handle() {\n    match event";"#, code("game.rs", "fn handle() {\n    match event", Some("contents"))),
            (r#"{"modification": {"content": "a"}, "contents": "b"}"#, code("", "a", Some("content"))),
            (r#"{"contents": ""#, code("", "", None)),
            (r#"{"action": "x"}"#, StreamedCode::default()),
        ] {
            assert_eq!(call(raw), expected, "{raw}");
        }
    }
}
