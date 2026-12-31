// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Reads the arguments of a tool call while the model still writes them (`core/util/incrementalParseJson`).

use serde_json::{Map, Value};

/// `None` when nothing can be made of it.
pub fn parse(raw: &str) -> Option<Value> {
    serde_json::from_str(raw).or_else(|_| serde_json::from_str(&close(raw))).ok()
}

/// The arguments of a tool: an object, whatever the model wrote. Another value becomes its `value`.
pub fn parse_args(raw: &str) -> Map<String, Value> {
    match parse(raw) {
        Some(Value::Object(args)) => args,
        Some(value) => Map::from_iter([("value".to_string(), value)]),
        None => Map::new(),
    }
}

/// Closes what is open and drops a key that has no value yet.
fn close(raw: &str) -> String {
    let (mut in_string, mut escaped, mut open) = (false, false, Vec::new());
    // Where the newest string starts, whether it is a key, and the newest character outside of strings.
    let (mut start, mut is_key, mut before) = (0, false, ' ');
    for (at, c) in raw.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' if in_string => escaped = true,
            '"' if in_string => (in_string, before) = (false, '"'),
            '"' => (in_string, start, is_key) = (true, at, open.last() == Some(&'}') && before != ':'),
            _ if in_string || c.is_whitespace() => {}
            _ => {
                match c {
                    '{' => open.push('}'),
                    '[' => open.push(']'),
                    '}' | ']' => _ = open.pop(),
                    _ => {}
                }
                before = c;
            }
        }
    }
    let mut text = if escaped { &raw[..raw.len() - 1] } else { raw };
    let ends_with_key = is_key && (in_string || matches!(before, '"' | ':'));
    if ends_with_key {
        text = &text[..start];
    }
    let mut closed = if in_string && !ends_with_key { text.to_string() + "\"" } else { text.trim_end().trim_end_matches(',').to_string() };
    // `1.` or `2e`: a number that goes on.
    if before.is_ascii_digit() || matches!(before, '-' | '.' | 'e' | 'E') {
        let number = closed.rsplit(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '+' | '.')).next().unwrap_or_default();
        if number.ends_with(['-', '.', 'e', 'E']) && !number.ends_with("true") && !number.ends_with("false") {
            closed.push('0');
        }
    }
    closed.extend(open.iter().rev());
    closed
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn unfinished_arguments() {
        for (raw, value) in [
            (r#"{"directory_path": "src"#, json!({"directory_path": "src"})),
            ("{", json!({})),
            ("", json!({})),
            ("  ", json!({})),
            (r#"{"filepath":"a.ts"}"#, json!({"filepath": "a.ts"})),
            (r#"{"a": 1, "b"#, json!({"a": 1})),
            (r#"{"a": 1, "b":"#, json!({"a": 1})),
            (r#"{"a": 1, "b": "x\"#, json!({"a": 1, "b": "x"})),
            (r#"{"a": [1, 2"#, json!({"a": [1, 2]})),
            (r#"{"a": {"b": "c""#, json!({"a": {"b": "c"}})),
            (r#"{"a": 1."#, json!({"a": 1.0})),
            (r#"{"a": true"#, json!({"a": true})),
            (r#"{"a": ["x", "y"#, json!({"a": ["x", "y"]})),
            (r#"{"a" 1"#, json!({})),
            ("[1]", json!({"value": [1]})),
            (r#"{"code": "fn main() {"#, json!({"code": "fn main() {"})),
            (r#"{"code": "a, "#, json!({"code": "a, "})),
            (r#"{"code": "a: "#, json!({"code": "a: "})),
        ] {
            assert_eq!(Value::Object(parse_args(raw)), value, "{raw}");
        }
    }
}
