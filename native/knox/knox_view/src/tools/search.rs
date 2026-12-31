// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The card of the exact search: its query and the lines it found.

use knox_util::js;
use serde_json::Value;

use super::ansi;
use super::args::display_args;
use crate::language;
use crate::state::ToolCall;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchLine {
    pub number: u32,
    pub text: String,
    /// Not just a line around a match.
    pub is_match: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchFile {
    pub path: String,
    pub language: &'static str,
    pub lines: Vec<SearchLine>,
}

/// The query on one line, without what would show as a box or an icon.
fn clean_query(value: Option<&Value>) -> String {
    let text = match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" "),
        Some(value @ (Value::Number(_) | Value::Bool(_))) => value.to_string(),
        _ => String::new(),
    };
    let is_junk = |c: char| {
        matches!(c,
            '\0'..='\x08' | '\x0b' | '\x0c' | '\x0e'..='\x1f' | '\x7f'..='\u{9f}'
            | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fffd}'
            | '\u{e000}'..='\u{f8ff}' | '\u{f0000}'..='\u{ffffd}' | '\u{100000}'..='\u{10fffd}'
            | '\u{300}'..='\u{36f}' | '\u{1ab0}'..='\u{1aff}' | '\u{1dc0}'..='\u{1dff}' | '\u{20d0}'..='\u{20ff}'
            | '\u{fe00}'..='\u{fe0f}' | '\u{fe20}'..='\u{fe2f}')
    };
    let text: String = ansi::strip(&text).chars().filter(|c| !is_junk(*c)).collect();
    text.split(js::is_space).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ")
}

/// The query for the badge, or `...` while it has not arrived. Chats that 2.x saved may have it only in the result.
pub fn query(call: &ToolCall) -> String {
    let args = display_args(call);
    let from_args = ["query", "pattern", "search", "q"].iter().map(|key| clean_query(args.get(*key))).find(|query| !query.is_empty());
    let from_result = || {
        let description = call.output_items.iter().filter_map(|item| item.description.as_deref());
        let found = description.filter_map(|text| re!(r#"Exact search results for "([\s\S]*?)" - "#).captures(text)).next()?;
        Some(clean_query(Some(&found[1].into()))).filter(|query| !query.is_empty())
    };
    from_args.or_else(from_result).unwrap_or_else(|| "...".into())
}

/// The text with the result.
pub fn output(call: &ToolCall) -> &str {
    let contains = |text: &Option<String>, part: &str| text.as_ref().is_some_and(|text| text.contains(part));
    let is_result =
        |item: &&crate::state::ToolOutputItem| contains(&item.description, "search") || contains(&item.name, "search") || contains(&item.name, "Search");
    let found = call.output_items.iter().find(is_result).filter(|item| !item.content.is_empty());
    found.or(call.output_items.first()).map_or("", |item| &item.content)
}

/// Reads the output of ripgrep: a path, then `10:` before a match and `11-` before a line around it.
pub fn parse(output: &str) -> Vec<SearchFile> {
    let output = ansi::strip(output);
    if output == "No matches found" || output.starts_with("Error:") || output.starts_with("Search error:") {
        return Vec::new();
    }
    let mut files: Vec<SearchFile> = Vec::new();
    for line in output.split('\n').filter(|line| !js::trim(line).is_empty() && *line != "--" && !line.starts_with(['…']) && !line.starts_with("...")) {
        if let Some(file) = files.last_mut()
            && let Some(found) = re!(r"^(\d+)([:|-])(.*)$").captures(line)
        {
            let (_, [number, separator, text]) = found.extract();
            file.lines.push(SearchLine { number: number.parse().unwrap_or(u32::MAX), text: text.into(), is_match: separator == ":" });
            continue;
        }
        // Counts: `src/a.ts:12`.
        let count = re!(r"^(.*[\\/].*):\d+\s*$").captures(line).filter(|_| !re!(r"^\d+[:\-]").is_match(line));
        let path = count.map_or(line, |found| found.extract::<1>().1[0]);
        files.push(SearchFile { path: path.into(), language: language::of_file(path).unwrap_or("plaintext"), lines: Vec::new() });
    }
    files
}

#[cfg(test)]
mod tests {
    use knox_types::ToolStatus;
    use serde_json::json;

    use super::*;
    use crate::state::ToolOutputItem;

    #[test]
    fn queries() {
        for (raw, expected) in [
            (json!("\x1b[32mquery\x1b[0m\u{e000}"), "query"),
            (json!(["a", "b"]), "a b"),
            (json!("\u{f0000}query\u{100000}"), "query"),
            (json!("a \n b"), "a b"),
            (json!(12), "12"),
            (json!(null), ""),
        ] {
            assert_eq!(clean_query(Some(&raw)), expected, "{raw}");
        }
        let call = |arguments: &str| ToolCall::new("a", "builtin_exact_search", arguments, ToolStatus::Done);
        assert_eq!((query(&call(r#"{"query":"from-json"}"#)).as_str(), query(&call("")).as_str()), ("from-json", "..."));
        let mut saved = call("");
        saved.output_items = vec![ToolOutputItem {
            name: Some("Search Results".into()),
            description: Some("Exact search results for \"邮箱\" - No matches found".into()),
            content: "No matches found".into(),
        }];
        assert_eq!((query(&saved).as_str(), output(&saved)), ("邮箱", "No matches found"));
    }

    #[test]
    fn found_lines() {
        let line = |number, text: &str, is_match| SearchLine { number, text: text.into(), is_match };
        let file = |path: &str, lines| SearchFile { path: path.into(), language: "typescript", lines };
        for (output, expected) in [
            (
                "src/a.ts\n10:const hit = 1;\n11-const skip = 2;",
                vec![file("src/a.ts", vec![line(10, "const hit = 1;", true), line(11, "const skip = 2;", false)])],
            ),
            ("\x1b[35msrc/a.ts\x1b[0m\n\x1b[32m10:hit\x1b[0m\n--\n12:x", vec![file("src/a.ts", vec![line(10, "hit", true), line(12, "x", true)])]),
            ("src/a.ts:12\nsrc/b.ts:3", vec![file("src/a.ts", vec![]), file("src/b.ts", vec![])]),
            ("No matches found", vec![]),
            ("", vec![]),
        ] {
            assert_eq!(parse(output), expected, "{output}");
        }
    }
}
