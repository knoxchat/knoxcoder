// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Tool calls that a model wrote as text (`core/llm/parseTextToolCalls.ts`): DSML of DeepSeek and Cursor with `|` or the
//! fullwidth `｜` (U+FF5C), XML `<invoke>`, Hermes `<function=…>`, and JSON in `<tool_call>`. They become tool calls, and
//! their markup never shows as chat text.

use crate::messages::content::join_text;
use crate::messages::heal::id_part;
use knox_config::tool_names;
use knox_types::{AssistantMessage, ChatMessage, FunctionCallDelta, FunctionTag, MessageContent, ToolCallDelta};
use knox_util::js;
use regex::Regex;
use serde_json::{Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};

/// The bars around `DSML`: one or more, as `< | | DSML | |` is a special token taken apart.
macro_rules! bars {
    () => {
        r"[|｜](?:\s*[|｜])*"
    };
}

fn dsml_tag() -> &'static Regex {
    re!(concat!(r"(?i)<\s*(/?)\s*(?:/\s*)*", bars!(), r"\s*DSML\s*", bars!(), r"\s*([A-Za-z_][\w]*)\b([^>]*)>"))
}

fn dsml_open() -> &'static Regex {
    re!(r"(?i)<\s*/?(?:\s*/)*\s*[|｜](?:\s*[|｜])*\s*DSML")
}

/// Models sometimes drop the `tool_` of the wrapper: `<|DSML|calls>`.
const BLOCKS: [&str; 8] = ["tool_calls", "tool_call", "function_calls", "function_call", "invoke", "function", "calls", "call"];

const OPENERS: [&str; 17] = [
    "<|DSML|",
    "<|DSML|tool_calls>",
    "<|DSML|calls>",
    "< | DSML |",
    "< | DSML | tool_calls>",
    "< | DSML | calls>",
    "< | | DSML",
    "< | | DSML | |",
    "< | | DSML | |  calls>",
    "< | | DSML | | tool_calls>",
    "<tool_call",
    "<tool_calls",
    "<function_calls",
    "<function_call",
    "<invoke",
    "<function=",
    "<function ",
];

/// A tag at `start..end` of the text.
#[derive(Clone, Debug)]
struct Tag {
    name: String,
    closing: bool,
    attrs: Vec<(String, String)>,
    start: usize,
    end: usize,
}

impl Tag {
    fn attr(&self, name: &str) -> &str {
        // A repeated attribute counts with its last value.
        self.attrs.iter().rev().find(|(attr, _)| attr == name).map_or("", |(_, value)| value)
    }
}

fn attributes(text: &str) -> Vec<(String, String)> {
    re!(r#"([A-Za-z_][\w-]*)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))"#)
        .captures_iter(text)
        .map(|found| (found[1].to_string(), found.iter().skip(2).flatten().next().map_or("", |value| value.as_str()).to_string()))
        .collect()
}

fn without_quotes(name: &str) -> String {
    name.replace(['\'', '"'], "")
}

/// The first tag of any dialect at or after `from`; the shorter one of two at the same place.
fn next_tag(text: &str, from: usize) -> Option<Tag> {
    let found = |pattern: &Regex, name: Option<usize>, attrs: usize| {
        let found = pattern.captures_at(text, from)?;
        let group = |at: usize| found.get(at).map_or("", |group| group.as_str());
        let whole = found.get(0)?;
        Some((
            Tag {
                name: name.map_or(String::new(), |at| group(at).to_lowercase()),
                closing: group(1) == "/",
                attrs: attributes(group(attrs)),
                start: whole.start(),
                end: whole.end(),
            },
            group(2).to_string(),
        ))
    };
    let dsml = found(dsml_tag(), Some(2), 3).map(|(tag, _)| tag);
    let xml = found(re!(r"(?i)<\s*(/?)\s*(function_calls|tool_calls|tool_call|function_call|invoke|parameter)\b([^>]*)>"), Some(2), 3).map(|(mut tag, _)| {
        if tag.attr("name").is_empty()
            && let Some(name) = re!(r"(?i)(?:parameter|function|invoke)\s*=\s*([^\s>/]+)").captures(&text[tag.start..tag.end])
        {
            tag.attrs.push(("name".into(), without_quotes(&name[1])));
        }
        tag
    });
    let hermes_function = found(re!(r"(?i)<\s*(/?)\s*function(?:\s*=\s*([^\s>]+))?([^>]*)>"), None, 3).map(|(mut tag, name)| {
        tag.name = "function".into();
        let name = without_quotes(&name);
        if !name.is_empty() {
            tag.attrs.push(("name".into(), name));
        }
        tag
    });
    let hermes_parameter = found(re!(r"(?i)<\s*(/?)\s*parameter\s*=\s*([^\s>]+)([^>]*)>"), None, 3).map(|(mut tag, name)| {
        tag.name = "parameter".into();
        tag.attrs.push(("name".into(), without_quotes(&name)));
        tag
    });
    [dsml, xml, hermes_function, hermes_parameter].into_iter().flatten().min_by_key(|tag| (tag.start, tag.end))
}

/// The value of a parameter: text when the model says so, else JSON where it is some.
fn parameter_value(raw: &str, tag: &Tag) -> Value {
    let trimmed = js::trim(raw);
    if tag.attr("string") == "true" || trimmed.is_empty() {
        return raw.into();
    }
    if let Ok(value) = serde_json::from_str(trimmed) {
        return value;
    }
    // Numbers that JSON does not know, such as 007.
    if re!(r"^-?\d+(?:\.\d+)?$").is_match(trimmed)
        && let Ok(number) = trimmed.parse::<f64>()
    {
        return number.into();
    }
    raw.into()
}

fn new_call(name: &str, index: usize, arguments: String) -> ToolCallDelta {
    static SEQUENCE: AtomicU64 = AtomicU64::new(1);
    let safe = id_part(name, 32);
    let safe = if safe.is_empty() { "tool" } else { &safe };
    ToolCallDelta {
        id: Some(format!("call_text_{}_{index}_{safe}", SEQUENCE.fetch_add(1, Ordering::Relaxed))),
        kind: Some(FunctionTag::Function),
        index: u32::try_from(index).ok(),
        function: Some(FunctionCallDelta { name: Some(name.into()), arguments: Some(arguments) }),
    }
}

fn to_json(value: &(impl serde::Serialize + ?Sized)) -> String {
    js::stringify(value).unwrap_or_else(|_| "{}".into())
}

/// Calls as JSON: one object or a list, or a name on the first line and the arguments after it.
fn json_calls(inner: &str) -> Vec<ToolCallDelta> {
    let trimmed = js::trim(inner);
    let parsed = serde_json::from_str::<Value>(trimmed).ok().or_else(|| {
        let found = re!(r"^([A-Za-z_][\w]*)\s*\n([\s\S]+)$").captures(trimmed)?;
        let arguments: Value = serde_json::from_str(&found[2]).ok()?;
        Some(serde_json::json!({"name": &found[1], "arguments": arguments}))
    });
    let items = match parsed {
        None => return Vec::new(),
        Some(Value::Array(items)) => items,
        Some(item) => vec![item],
    };
    let mut calls = Vec::new();
    for item in items {
        let first = |keys: &[&str]| keys.iter().filter_map(|key| item.get(key)).find(|value| !value.is_null());
        let function = item.get("function").filter(|function| function.is_object());
        let name = match first(&["name", "tool"]).or_else(|| function.and_then(|function| function.get("name"))) {
            Some(Value::String(name)) => js::trim(name).to_string(),
            Some(name @ (Value::Number(_) | Value::Bool(_))) => name.to_string(),
            _ => continue,
        };
        if name.is_empty() {
            continue;
        }
        let args = first(&["arguments", "parameters", "args", "input"]).or_else(|| function.and_then(|function| function.get("arguments")));
        let resolved = resolve(&name, args.and_then(Value::as_object));
        let arguments = match args {
            Some(Value::String(text)) => text.clone(),
            Some(value) if !value.is_null() => to_json(value),
            _ => "{}".into(),
        };
        calls.push(new_call(&resolved, calls.len(), arguments));
    }
    calls
}

fn resolve(name: &str, args: Option<&Map<String, Value>>) -> String {
    let resolved = tool_names::resolve_call(name, args);
    if resolved.is_empty() { js::trim(name).into() } else { resolved.into_owned() }
}

/// Where the value of a parameter ends, and where to go on. Parameters are siblings, never nested: any other tag ends the
/// value too, or `new_string` would become a part of `old_string`.
fn parameter_end(text: &str, open: &Tag, to: usize) -> Option<(usize, usize)> {
    let tag = next_tag(text, open.end).filter(|tag| tag.start < to)?;
    Some(if tag.name == "parameter" && tag.closing { (tag.start, tag.end) } else { (tag.start, tag.start) })
}

fn parameters(text: &str, from: usize, to: usize) -> Map<String, Value> {
    let mut args = Map::new();
    let mut cursor = from;
    while cursor < to {
        let Some(tag) = next_tag(text, cursor).filter(|tag| tag.start < to) else { break };
        if tag.name != "parameter" || tag.closing {
            cursor = tag.end;
            continue;
        }
        let (value_end, next) = parameter_end(text, &tag, to).unwrap_or((to, to));
        let key = Some(tag.attr("name")).filter(|name| !name.is_empty()).unwrap_or_else(|| tag.attr("key"));
        if !key.is_empty() {
            args.insert(key.into(), parameter_value(text.get(tag.end..value_end).unwrap_or_default(), &tag));
        }
        cursor = next;
    }
    args
}

/// Start and end of the tag that closes `open`.
fn matching_close(text: &str, open: &Tag) -> Option<(usize, usize)> {
    let mut depth = 1;
    let mut cursor = open.end;
    while cursor < text.len() {
        let tag = next_tag(text, cursor)?;
        if tag.name == open.name {
            depth = if tag.closing { depth - 1 } else { depth + 1 };
            if depth == 0 {
                return Some((tag.start, tag.end));
            }
        }
        cursor = tag.end;
    }
    None
}

fn call_of(text: &str, open: &Tag, end: usize, index: usize) -> Option<ToolCallDelta> {
    let name = Some(open.attr("name")).filter(|name| !name.is_empty()).unwrap_or_else(|| open.attr("tool"));
    let args = parameters(text, open.end, end);
    let resolved = resolve(js::trim(name), Some(&args));
    (!resolved.is_empty()).then(|| new_call(&resolved, index, to_json(&args)))
}

/// The calls between `open` and `end`.
fn calls_of_block(text: &str, open: &Tag, end: usize) -> Vec<ToolCallDelta> {
    let is_call = |tag: &Tag| tag.name == "invoke" || tag.name == "function";
    if is_call(open) {
        return call_of(text, open, end, 0).into_iter().collect();
    }
    let mut calls = Vec::new();
    let mut cursor = open.end;
    while cursor < end {
        let Some(tag) = next_tag(text, cursor).filter(|tag| tag.start < end) else { break };
        if tag.closing || !is_call(&tag) {
            cursor = tag.end;
            continue;
        }
        let (call_end, next) = matching_close(text, &tag).filter(|(start, _)| *start < end).unwrap_or((end, end));
        calls.extend(call_of(text, &tag, call_end, calls.len()));
        cursor = next;
    }
    if calls.is_empty() { json_calls(&text[open.end..end.max(open.end)]) } else { calls }
}

fn block_start(text: &str, from: usize) -> Option<Tag> {
    let mut cursor = from;
    while cursor < text.len() {
        let tag = next_tag(text, cursor)?;
        if !tag.closing && BLOCKS.contains(&tag.name.as_str()) {
            return Some(tag);
        }
        cursor = tag.end;
    }
    None
}

pub fn looks_like_tool_call(text: &str) -> bool {
    text.contains('<')
        && (re!(r"(?i)<\s*/?(?:\s*/)*\s*[|｜](?:\s*[|｜])*\s*DSML\s*[|｜]").is_match(text)
            || re!(r"(?i)<\s*(?:tool_calls?|function_calls?)\b|<\s*invoke\b[^>]*\bname\s*=|<\s*function\s*=").is_match(text))
}

/// Names of control tags that models leak, DeepSeek above all, such as `<budget:token_budget>200000</budget:token_budget>`.
/// The chat would show them as a link, and the next turn would send them again.
macro_rules! control_name {
    () => {
        r"(?:(?:budget|token_budget|thinking_budget|reasoning_budget|context_budget):[A-Za-z_][\w-]*|[A-Za-z_][\w]*:(?:budget|token_budget|thinking_budget|reasoning_budget|context_budget))"
    };
}

fn strip_control_markup(text: &str) -> String {
    // Whole elements first, with what they hold.
    let open = re!(concat!(r"(?i)<\s*(", control_name!(), r")\b[^>]*>"));
    let close = re!(concat!(r"(?i)</\s*(", control_name!(), r")\s*>"));
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0;
    let mut from = 0;
    while let Some(found) = open.captures_at(text, from) {
        let (Some(tag), name) = (found.get(0), &found[1]) else { break };
        match close.captures_iter(&text[tag.end()..]).find(|closing| closing[1].eq_ignore_ascii_case(name)).and_then(|closing| closing.get(0)) {
            Some(closing) => {
                out.push_str(&text[cursor..tag.start()]);
                cursor = tag.end() + closing.end();
                from = cursor;
            }
            None => from = tag.end(),
        }
    }
    out.push_str(&text[cursor..]);
    let rest = re!(concat!(r"(?i)<\s*", control_name!(), r#"\b[^>]*>\s*-?\d+\s*"?"#)).replace_all(&out, "");
    let rest = re!(concat!(r"(?i)<\|\s*", control_name!(), r#"\s*\|>\s*-?\d*\s*"?"#)).replace_all(&rest, "");
    re!(concat!(r"(?i)<\s*/?\s*", control_name!(), r"\b[^>]*>")).replace_all(&rest, "").into_owned()
}

/// Cuts at the first DSML tag and cleans up what other markup leaves behind.
fn scrub(text: &str) -> String {
    let text = dsml_open().find(text).map_or(text, |found| &text[..found.start()]);
    let text = strip_control_markup(text);
    let text = re!(r"[ \t]+\n").replace_all(&text, "\n");
    let text = re!(r"\n{3,}").replace_all(&text, "\n\n");
    text.trim_end_matches(js::is_space).into()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Extracted {
    pub content: String,
    pub tool_calls: Vec<ToolCallDelta>,
    /// Markup that still waits for its closing tag.
    pub rest: String,
}

/// Takes the tool calls out of `text`. A block without its end is left in `rest`, or read as far as it goes with
/// `allow_incomplete`.
pub fn extract(text: &str, allow_incomplete: bool) -> Extracted {
    if !looks_like_tool_call(text) {
        return Extracted { content: text.into(), ..Default::default() };
    }
    let mut tool_calls: Vec<ToolCallDelta> = Vec::new();
    let mut content = String::new();
    let mut cursor = 0;
    let mut rest = "";
    while let Some(open) = block_start(text, cursor) {
        content.push_str(&text[cursor..open.start]);
        let close = matching_close(text, &open);
        if close.is_none() && !allow_incomplete {
            (rest, cursor) = (&text[open.start..], text.len());
            break;
        }
        let calls = calls_of_block(text, &open, close.map_or(text.len(), |(start, _)| start));
        let end = close.map(|(_, end)| end);
        if calls.is_empty() {
            let Some(end) = end else {
                (rest, cursor) = (&text[open.start..], text.len());
                break;
            };
            content.push_str(&text[open.start..end]);
        }
        for mut call in calls {
            call.index = u32::try_from(tool_calls.len()).ok();
            tool_calls.push(call);
        }
        cursor = end.unwrap_or(text.len());
    }
    content.push_str(&text[cursor..]);
    Extracted { content: scrub(&content), tool_calls, rest: rest.into() }
}

/// Text of a model without tool markup (`stripLeakedToolMarkup`).
pub fn strip_markup(text: &str) -> String {
    if looks_like_tool_call(text) { extract(text, true).content } else { scrub(text) }
}

/// Splits what can be shown from the start of markup that is not complete yet (`holdbackPartialToolMarkup`).
fn hold_back(buffer: &str) -> (&str, &str) {
    if let Some(open) = block_start(buffer, 0) {
        return if matching_close(buffer, &open).is_some() { (buffer, "") } else { buffer.split_at(open.start) };
    }
    if let Some(found) = dsml_open().find(buffer) {
        return buffer.split_at(found.start());
    }
    let Some(last) = buffer.rfind('<') else { return (buffer, "") };
    let partial = &buffer[last..];
    let is_start = !partial.contains('>') && (starts_opener(partial) || re!(r"^<\s*(?:$|(?:/\s*)*[|｜])").is_match(partial));
    if is_start { buffer.split_at(last) } else { (buffer, "") }
}

fn starts_opener(partial: &str) -> bool {
    let one_space = |text: &str| re!(r"\s+").replace_all(text, " ").into_owned();
    let bars = partial.replace('｜', "|");
    let normal = one_space(&bars);
    OPENERS.iter().any(|opener| {
        let compact = one_space(opener);
        compact.starts_with(&normal) || opener.starts_with(partial) || compact.starts_with(&bars)
    })
}

/// Cleans the text of a finished answer and takes the calls out of it, unless the stream had some already
/// (`hydrateAssistantTextToolCalls`).
pub fn hydrate(content: &str, tool_calls: Vec<ToolCallDelta>) -> (String, Vec<ToolCallDelta>) {
    let mut named = tool_calls;
    named.retain(|call| call.function.as_ref().and_then(|function| function.name.as_deref()).is_some_and(|name| !name.is_empty()));
    if !looks_like_tool_call(content) {
        return (scrub(content), named);
    }
    let extracted = extract(content, true);
    (extracted.content, if named.is_empty() { extracted.tool_calls } else { named })
}

fn with_calls(tool_calls: Vec<ToolCallDelta>) -> ChatMessage {
    ChatMessage::Assistant(AssistantMessage { tool_calls: Some(tool_calls), ..Default::default() })
}

/// Turns text markup into tool calls while an answer streams in (`IncrementalTextToolCallParser`).
#[derive(Debug, Default)]
pub struct TextToolParser {
    buffer: String,
}

impl TextToolParser {
    pub fn push(&mut self, message: ChatMessage) -> Vec<ChatMessage> {
        let ChatMessage::Assistant(mut assistant) = message else {
            let content = strip_markup(&std::mem::take(&mut self.buffer));
            let content = (!js::trim(&content).is_empty()).then(|| ChatMessage::assistant(content));
            return content.into_iter().chain([message]).collect();
        };
        if assistant.tool_calls.as_ref().is_some_and(|calls| !calls.is_empty()) {
            let mut out = self.consume(false);
            out.push(ChatMessage::Assistant(assistant));
            return out;
        }
        let text = match std::mem::take(&mut assistant.content) {
            MessageContent::Text(text) => text,
            MessageContent::Parts(parts) => join_text(&parts, ""),
        };
        // Reasoning that comes with text goes ahead of it; the text may have to wait.
        let has_more = assistant.reasoning.as_ref().is_some_and(|reasoning| !reasoning.is_empty()) || assistant.knox_ms_meta.is_some();
        let mut out: Vec<ChatMessage> = has_more.then_some(ChatMessage::Assistant(assistant)).into_iter().collect();
        if !text.is_empty() {
            self.buffer.push_str(&text);
            out.extend(self.ready());
        }
        out
    }

    /// What is left when the answer is over.
    pub fn end(&mut self) -> Vec<ChatMessage> {
        self.consume(true)
    }

    fn ready(&mut self) -> Vec<ChatMessage> {
        if !looks_like_tool_call(&self.buffer) {
            let (emit, hold) = hold_back(&self.buffer);
            let (emit, hold) = (emit.to_string(), hold.to_string());
            self.buffer = hold;
            return if emit.is_empty() { Vec::new() } else { vec![ChatMessage::assistant(emit)] };
        }
        let mut extracted = extract(&self.buffer, false);
        self.buffer = std::mem::take(&mut extracted.rest);
        messages(extracted)
    }

    fn consume(&mut self, allow_incomplete: bool) -> Vec<ChatMessage> {
        let extracted = extract(&std::mem::take(&mut self.buffer), allow_incomplete);
        let rest = if allow_incomplete && extracted.tool_calls.is_empty() { strip_markup(&extracted.rest) } else { String::new() };
        let mut out = messages(extracted);
        if !js::trim(&rest).is_empty() {
            out.push(ChatMessage::assistant(rest));
        }
        out
    }
}

fn messages(extracted: Extracted) -> Vec<ChatMessage> {
    let text = (!extracted.content.is_empty()).then(|| ChatMessage::assistant(extracted.content));
    let calls = (!extracted.tool_calls.is_empty()).then(|| with_calls(extracted.tool_calls));
    text.into_iter().chain(calls).collect()
}

#[cfg(test)]
mod tests;
