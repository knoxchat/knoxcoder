// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! From what the model sent to the arguments a tool gets: parsing and repair, the names of the schema, clean paths, and types
//! (the first half of `core/tools/middleware.ts`).

pub mod edits;
pub mod repair;
pub mod schema;

use crate::context::CallOptions;
use crate::tool::{Args, BuiltinTool, PathLines, is_missing};
use knox_types::{ToolCallError, ToolCallErrorCode};
use knox_util::js;
use knox_util::log::Logger;
use knox_util::tool_path::{self, ToolFilePath};
use serde_json::Value;

const LOG: Logger = Logger("ToolCall");

/// Arguments of a call before the hooks and the policy have seen them.
#[derive(Clone, Debug, PartialEq)]
pub struct Parsed {
    pub args: Args,
    /// They were malformed. When some are missing too, the model's output was cut off.
    pub repaired: bool,
}

/// `parseAndRepairArgs`: `raw` is an object or the text of one.
pub fn parse(raw: &Value, tool_name: &str) -> Result<Parsed, ToolCallError> {
    let parsed = |args| Ok(Parsed { args, repaired: false });
    let text = match raw {
        Value::Object(args) => return parsed(args.clone()),
        Value::String(text) if !text.is_empty() => text,
        _ => return parsed(Args::new()),
    };
    match repair::parse_json(text) {
        Some(Value::Object(args)) => parsed(args),
        Some(Value::Array(items)) => parsed(items.into_iter().enumerate().map(|(index, item)| (index.to_string(), item)).collect()),
        Some(_) => parsed(Args::new()),
        None => {
            let args = repair::repair(text);
            if args.is_empty() {
                let message = format!("Failed to parse tool arguments: {}", js::truncate(text, 200));
                return Err(ToolCallError::new(ToolCallErrorCode::ArgumentParseError, tool_name, message).with("rawArgs", js::truncate(text, 500)));
            }
            LOG.warn(format_args!("{tool_name}: repaired malformed arguments ({} characters): {:?}", js::len(text), args.keys().collect::<Vec<_>>()));
            Ok(Parsed { args, repaired: true })
        }
    }
}

/// `normalizeToolArgs`: the names the tool expects, its defaults, and clean paths. It copies values, and never invents one.
pub fn normalize(tool: Option<&dyn BuiltinTool>, mut args: Args, options: &CallOptions) -> Args {
    if let Some(tool) = tool {
        for (name, others) in tool.aliases() {
            if is_missing(args.get(*name))
                && let Some(value) = others.iter().map(|other| args.get(*other)).find(|value| !is_missing(*value)).flatten().cloned()
            {
                args.insert((*name).into(), value);
            }
        }
        tool.normalize(&mut args, options);
    }
    let keys: Vec<String> =
        args.keys().filter(|key| tool_path::PATH_ARGS.contains(&key.as_str()) || tool_path::GLOB_ARGS.contains(&key.as_str())).cloned().collect();
    for key in keys {
        let clean = if tool_path::GLOB_ARGS.contains(&key.as_str()) { parse_glob } else { tool_path::parse };
        let Some(path) = args.get(&key).and_then(Value::as_str).map(clean) else { continue };
        args.insert(key.clone(), path.filepath.into());
        if let (Some(tool), Some(start)) = (tool, path.start_line) {
            tool.take_lines(&mut args, &key, PathLines { start, end: path.end_line });
        }
    }
    args
}

/// A glob without quotes and other junk. For paths, stars around the text are Markdown: 2.x made `/` of `**/*` that way, and `/dist/` of
/// `**/dist/**`.
pub(crate) fn parse_glob(pattern: &str) -> ToolFilePath {
    const STAR: &str = "\u{e000}";
    let path = tool_path::parse(&pattern.replace('*', STAR));
    ToolFilePath { filepath: path.filepath.replace(STAR, "*"), ..path }
}

/// `validateToolArgs`: every required argument is there and not blank.
pub fn require(tool_name: &str, args: &Args, schema: Option<&Value>) -> Result<(), ToolCallError> {
    let required: Vec<&str> = schema.and_then(|schema| schema["required"].as_array()).into_iter().flatten().filter_map(Value::as_str).collect();
    let missing: Vec<&str> = required.iter().copied().filter(|name| is_missing(args.get(*name))).collect();
    if missing.is_empty() {
        return Ok(());
    }
    let received: Vec<&str> = args.keys().map(String::as_str).collect();
    let body_hint = if missing.contains(&"contents") && matches!(tool_name, "builtin_write_file" | "builtin_create_new_file") {
        " The file body must be passed in the \"contents\" parameter. If the file is large, the call may have been cut off: create a small skeleton first, then add sections with builtin_edit_file."
    } else {
        ""
    };
    let message = format!(
        "Incomplete tool call for \"{tool_name}\": missing required parameter(s) {} (received: {}). Re-issue the tool call with complete arguments; placeholders are not accepted.{body_hint}",
        missing.join(", "),
        or_word(&received, "none"),
    );
    Err(ToolCallError::new(ToolCallErrorCode::MissingRequiredParam, tool_name, message)
        .with("requiredParams", required)
        .with("missingParams", missing)
        .with("receivedParams", received))
}

fn or_word(names: &[&str], word: &str) -> String {
    if names.is_empty() { word.into() } else { names.join(", ") }
}

/// `truncatedArgsError`: malformed JSON that now lacks a required parameter was almost always cut off by the token limit, in a long
/// body before the path. "Missing parameter" would make the model send the same call again.
pub fn cut_off_error(tool_name: &str, missing: &ToolCallError) -> ToolCallError {
    let names = |key: &str| missing.context.get(key).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>();
    let (params, received) = (names("missingParams"), names("receivedParams"));
    let message = format!(
        "The JSON arguments for \"{tool_name}\" were cut off or malformed, so {} never arrived (only recovered: {}). The output limit was probably hit while writing a large body. \
         Do NOT resend the same call. Split the work: write a short skeleton first (always put filepath before the body), \
         then add sections with builtin_edit_file or builtin_apply_patch, keeping each call under roughly 200 lines.",
        params.join(", "),
        or_word(&received, "nothing"),
    );
    ToolCallError::new(ToolCallErrorCode::ArgumentParseError, tool_name, message)
        .with("category", "InvalidJson")
        .with("truncated", true)
        .with("missingParams", params)
        .with("receivedParams", received)
}

#[cfg(test)]
mod tests;
