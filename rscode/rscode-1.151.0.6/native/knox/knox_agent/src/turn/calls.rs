// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! From the pieces of a streamed answer to tool calls that can run (`mergeToolCallDeltas` and `parseToolArgsChecked` in
//! `core/agent/loop.ts`, `core/agent/toolBatch.ts`).

use knox_config::tool_names as names;
use knox_tools::args::{self, repair};
use knox_tools::{Args, registry};
use knox_types::protocol::events::LoopToolCall;
use knox_types::{FunctionCallDelta, FunctionTag, Tool, ToolCallDelta, ToolCallError, ToolCallErrorCode};
use knox_util::js;
use serde_json::Value;

/// No answer has so many calls; a larger index is an error of the provider, and the piece starts a call of its own.
const MAX_CALLS: usize = 512;

/// The calls of an answer that still streams in.
#[derive(Debug, Default)]
pub(super) struct CallPieces(Vec<ToolCallDelta>);

impl CallPieces {
    /// A piece belongs to the call at its index, or else to the one with its id.
    pub fn push(&mut self, piece: ToolCallDelta) {
        let calls = &mut self.0;
        let at_index = piece.index.map(|index| index as usize).filter(|index| *index < MAX_CALLS);
        let with_id = || piece.id.as_ref().filter(|id| !id.is_empty()).and_then(|id| calls.iter().position(|call| call.id.as_ref() == Some(id)));
        let at = at_index.or_else(with_id).unwrap_or(calls.len());
        while calls.len() <= at {
            let function = FunctionCallDelta { name: Some(String::new()), arguments: Some(String::new()) };
            calls.push(ToolCallDelta { kind: Some(FunctionTag::Function), function: Some(function), ..Default::default() });
        }
        let call = &mut calls[at];
        if piece.id.as_ref().is_some_and(|id| !id.is_empty()) {
            call.id = piece.id;
        }
        call.index = piece.index.or(call.index);
        if let (Some(function), Some(piece)) = (&mut call.function, piece.function) {
            if piece.name.as_ref().is_some_and(|name| !name.is_empty()) {
                function.name = piece.name;
            }
            if let (Some(arguments), Some(piece)) = (&mut function.arguments, piece.arguments) {
                *arguments += &piece;
            }
        }
    }

    pub fn finish(self) -> Vec<ToolCallDelta> {
        self.0
    }
}

/// The arguments of a call. What can be repaired is; what cannot carries an error for the model, because an empty object would only
/// make it read about a parameter that is missing.
pub(super) fn parse_args(raw: &str, tool_name: &str, tool: Option<&Tool>) -> (Args, Option<ToolCallError>) {
    if js::trim(raw).is_empty() {
        return (Args::new(), None);
    }
    match repair::parse_json(raw) {
        Some(Value::Object(args)) => return (args, None),
        Some(_) => {}
        None => {
            let repaired = repair::repair(raw);
            if !repaired.is_empty() {
                // With a required argument missing, the call was cut off, and is no typing error.
                let missing = require(tool_name, tool, &repaired).err();
                return (repaired, missing.map(|missing| args::cut_off_error(tool_name, &missing)));
            }
        }
    }
    let more = if js::len(raw) > 120 { "…" } else { "" };
    let message = format!("Tool arguments for \"{tool_name}\" are not a valid JSON object: {}{more}", js::truncate(raw, 120));
    let error = ToolCallError::new(ToolCallErrorCode::ArgumentParseError, tool_name, message).retryable(false);
    (Args::new(), Some(error.with("category", "InvalidJson").with("rawLength", js::len(raw))))
}

/// The schema that the model got counts, or that of the built-in tool when it names nothing (`getRequiredToolParams`).
fn require(tool_name: &str, tool: Option<&Tool>, args: &Args) -> Result<(), ToolCallError> {
    let names_params = |schema: &&Value| schema["required"].as_array().is_some_and(|required| !required.is_empty());
    let own = tool.and_then(|tool| tool.function.parameters.as_ref()).filter(names_params);
    match own {
        Some(schema) => args::require(tool_name, args, Some(schema)),
        None => args::require(tool_name, args, registry::find(tool_name).and_then(|tool| tool.definition().function.parameters).as_ref()),
    }
}

/// The call under the name of a tool that exists, also in `call` itself, so that the next request shows the model the right name.
pub(super) fn resolve(call: &mut ToolCallDelta, tools: &[Tool]) -> LoopToolCall {
    let function = call.function.get_or_insert_default();
    let requested = function.name.clone().unwrap_or_default();
    let raw = function.arguments.as_deref().unwrap_or_default();
    let tool_name = names::resolve_call(&requested, None);
    let tool_name = if tool_name.is_empty() { requested.as_str() } else { &tool_name };
    let (args, error) = parse_args(raw, tool_name, tools.iter().find(|tool| tool.name() == tool_name));
    let name = names::resolve_call(&requested, Some(&args)).into_owned();
    if !name.is_empty() {
        function.name = Some(name.clone());
    }
    LoopToolCall { id: call.id.clone(), name, args, raw_arguments: function.arguments.clone(), args_error: error.map(Box::new) }
}

/// Tools that only read may run at the same time. Ending a job does not only read.
pub(super) fn can_run_in_parallel(tool: Option<&Tool>, args: &Args) -> bool {
    tool.is_some_and(|tool| {
        let kills = args.get("kill").is_some_and(|kill| *kill == true || *kill == "true");
        tool.readonly && !(kills && matches!(tool.name(), names::AWAIT_SHELL | names::PTY_READ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tool(name: &str, readonly: bool) -> Tool {
        let mut tool = Tool { readonly, ..Default::default() };
        tool.function.name = name.into();
        tool
    }

    fn piece(index: Option<u32>, id: Option<&str>, name: Option<&str>, arguments: &str) -> ToolCallDelta {
        let function = FunctionCallDelta { name: name.map(Into::into), arguments: Some(arguments.into()) };
        ToolCallDelta { id: id.map(Into::into), index, function: Some(function), kind: None }
    }

    fn merged(pieces: Vec<ToolCallDelta>) -> Vec<(Option<String>, String, String)> {
        let mut calls = CallPieces::default();
        pieces.into_iter().for_each(|piece| calls.push(piece));
        let parts = |call: ToolCallDelta| call.function.map(|function| (call.id, function.name.unwrap(), function.arguments.unwrap())).unwrap();
        calls.finish().into_iter().map(parts).collect()
    }

    #[test]
    fn joins_the_pieces_of_calls() {
        let call = |id: &str, name: &str, arguments: &str| (Some(id.to_string()), name.to_string(), arguments.to_string());
        let by_index =
            vec![piece(Some(0), Some("a"), Some("read"), "{\"p"), piece(Some(1), Some("b"), Some("grep"), "{}"), piece(Some(0), None, None, "\":1}")];
        assert_eq!(merged(by_index), [call("a", "read", "{\"p\":1}"), call("b", "grep", "{}")]);
        let by_id = vec![piece(None, Some("a"), Some("read"), "{"), piece(None, Some("b"), Some("grep"), "{}"), piece(None, Some("a"), Some(""), "}")];
        assert_eq!(merged(by_id), [call("a", "read", "{}"), call("b", "grep", "{}")]);
        let anonymous = vec![piece(None, None, Some("read"), "{}"), piece(None, None, Some("read"), "{}")];
        assert_eq!(merged(anonymous).len(), 2);
        assert_eq!(merged(vec![piece(Some(2), Some("c"), Some("read"), "{}")]).len(), 3);
        assert_eq!(merged(vec![piece(Some(u32::MAX), Some("c"), Some("read"), "{}")]).len(), 1);
    }

    #[test]
    fn only_reading_tools_run_together() {
        let args = |args: Value| args.as_object().unwrap().clone();
        let path = args(json!({"filepath": "a.c"}));
        assert!(can_run_in_parallel(Some(&tool(names::READ_FILE, true)), &path));
        assert!(!can_run_in_parallel(Some(&tool(names::EDIT_FILE, false)), &path));
        assert!(!can_run_in_parallel(None, &Args::new()));
        for name in [names::AWAIT_SHELL, names::PTY_READ] {
            assert!(!can_run_in_parallel(Some(&tool(name, true)), &args(json!({"job_id": "sh_1", "kill": true}))));
            assert!(!can_run_in_parallel(Some(&tool(name, true)), &args(json!({"kill": "true"}))));
            assert!(can_run_in_parallel(Some(&tool(name, true)), &args(json!({"job_id": "sh_1"}))));
        }
    }

    #[test]
    fn repairs_arguments_or_says_why_not() {
        let parse = |raw: &str| {
            let (args, error) = parse_args(raw, "t", None);
            (Value::Object(args), error.map(|error| error.code))
        };
        assert_eq!(parse(r#"{"a":1}"#), (json!({"a": 1}), None));
        assert_eq!(parse(""), (json!({}), None));
        assert_eq!(parse(" \n"), (json!({}), None));
        assert_eq!(parse("{'filepath': 'a.ts',}").0, json!({"filepath": "a.ts"}));
        assert_eq!(parse("```json\n{\"x\": 2}\n```").0, json!({"x": 2}));
        assert_eq!(parse("[1]"), (json!({}), Some(ToolCallErrorCode::ArgumentParseError)));

        let quotes = "{\n  \"filepath\": \"notes.md\",\n  \"old_string\": \"### Section. No quality metric loop for \"did the agent actually finish\"\nEval has compaction and soak tests\"\n}";
        let (args, error) = parse_args(quotes, names::EDIT_FILE, None);
        assert_eq!(error, None);
        assert_eq!(args["filepath"], "notes.md");
        let old = args["old_string"].as_str().unwrap();
        assert!(old.contains("did the agent actually finish") && old.contains("Eval has compaction"));

        let (args, error) = parse_args("not json at all", names::EDIT_FILE, None);
        assert!(args.is_empty());
        assert_eq!(error.unwrap().context["category"], "InvalidJson");
    }

    #[test]
    fn a_call_that_was_cut_off_is_no_typing_error() {
        let mut write = tool(names::WRITE_FILE, false);
        write.function.parameters = Some(json!({"type": "object", "required": ["filepath", "contents"], "properties": {}}));
        for tool in [Some(&write), None] {
            let error = parse_args(r#"{"contents": "abc""#, names::WRITE_FILE, tool).1.unwrap();
            assert_eq!((error.code, &error.context["truncated"]), (ToolCallErrorCode::ArgumentParseError, &json!(true)));
        }
    }
}
