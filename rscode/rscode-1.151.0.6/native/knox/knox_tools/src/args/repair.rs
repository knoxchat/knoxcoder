// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Arguments out of JSON that is cut off or malformed (`repairJsonArgs` in `core/tools/middleware.ts`).

use super::schema::js_number;
use crate::tool::Args;
use knox_util::js;
use regex::Captures;
use serde_json::Value;

/// JSON as `JSON.parse` reads it: half of a surrogate pair is no error, and `3.0` is `3`.
pub(crate) fn parse_json(text: &str) -> Option<Value> {
    let mut value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(_) if re!(r"\\u[dD][89a-fA-F]").is_match(text) => serde_json::from_str(&without_lone_surrogates(text)).ok()?,
        Err(_) => return None,
    };
    whole_numbers(&mut value);
    Some(value)
}

fn without_lone_surrogates(text: &str) -> String {
    let pairs = re!(r"\\\\|\\u[dD][89abAB][0-9a-fA-F]{2}\\u[dD][c-fC-F][0-9a-fA-F]{2}|\\u[dD][89a-fA-F][0-9a-fA-F]{2}");
    pairs.replace_all(text, |found: &Captures| if found[0].len() == 6 { "\\ufffd".to_string() } else { found[0].to_string() }).into_owned()
}

fn whole_numbers(value: &mut Value) {
    match value {
        Value::Number(number) if number.is_f64() => {
            if let Some(number) = number.as_f64() {
                *value = js_number(number);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(whole_numbers),
        Value::Object(fields) => fields.values_mut().for_each(whole_numbers),
        _ => {}
    }
}

fn parse_object(text: &str) -> Option<Args> {
    let object = |value| if let Some(Value::Object(object)) = value { Some(object) } else { None };
    match parse_json(text) {
        None => object(parse_json(&close_partial(text))),
        value => object(value),
    }
}

/// Closes open strings, objects and arrays, and drops a key without a value, so that a call cut off in the middle still parses.
fn close_partial(raw: &str) -> String {
    let (mut in_string, mut escaped) = (false, false);
    let mut open = Vec::new();
    for c in raw.chars() {
        match c {
            _ if escaped => escaped = false,
            '\\' if in_string => escaped = true,
            '"' => in_string = !in_string,
            _ if in_string => {}
            '{' => open.push('}'),
            '[' => open.push(']'),
            '}' | ']' => drop(open.pop()),
            _ => {}
        }
    }
    let mut text = if escaped { raw[..raw.len() - 1].to_string() } else { raw.to_string() };
    if in_string {
        text.push('"');
    }
    let without_comma = |text: &str| {
        let text = text.trim_end_matches(js::is_space);
        text.strip_suffix(',').unwrap_or(text).to_string()
    };
    text = without_comma(&text);
    if re!(r":\s*$").is_match(&text) {
        text = re!(r#",?\s*"(?:[^"\\]|\\.)*"\s*:\s*$"#).replace(&text, "").into_owned();
    } else {
        let key = re!(r#"([{,])\s*"(?:[^"\\]|\\.)*"?\s*$"#);
        text = key.replace(&text, |found: &Captures| if &found[1] == "{" { "{" } else { "" }).into_owned();
    }
    if let Some(at) = re!(r",\s*$").find(&text).map(|comma| comma.start()) {
        text.truncate(at);
    }
    if text.ends_with(['-', '.', 'e', 'E']) {
        text.push('0');
    }
    text.extend(open.iter().rev());
    text
}

/// Escapes raw newlines and quotes inside JSON strings, which models leave in Markdown texts. A quote ends its string when what
/// follows may come after a value.
fn escape_strings(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let (mut in_string, mut escaped) = (false, false);
    for (at, c) in raw.char_indices() {
        if !in_string {
            in_string = c == '"';
            out.push(c);
            continue;
        }
        match c {
            _ if escaped => {
                escaped = false;
                out.push(c);
            }
            '\\' => {
                escaped = true;
                out.push(c);
            }
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '"' => {
                let next = raw[at + 1..].chars().find(|c| !js::is_space(*c));
                if matches!(next, None | Some(',' | '}' | ']' | ':')) {
                    in_string = false;
                    out.push(c);
                } else {
                    out.push_str("\\\"");
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// Single quotes that open or close a value become double ones.
fn double_quotes(text: &str) -> String {
    let replace = |text: &str, is_quote: &dyn Fn(Option<char>, Option<char>) -> bool| {
        let mut out = String::with_capacity(text.len());
        let mut before = None;
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            out.push(if c == '\'' && is_quote(before, chars.peek().copied()) { '"' } else { c });
            before = Some(c);
        }
        out
    };
    let opened = replace(text, &|before, _| before.is_some_and(|c| matches!(c, '[' | '{' | ',' | ':') || js::is_space(c)));
    replace(&opened, &|_, next| next.is_some_and(|c| matches!(c, ',' | '}' | ']' | ':') || js::is_space(c)))
}

fn repair_syntax(text: &str) -> String {
    let text: String = text.chars().filter(|c| !matches!(c, '\0'..='\x08' | '\x0b' | '\x0c' | '\x0e'..='\x1f')).collect();
    let text = double_quotes(&text);
    let text = re!(r",\s*([\]}])").replace_all(&text, "$1");
    let mut text = re!(r"([{,]\s*)([a-zA-Z_$][\w$]*)\s*:").replace_all(&text, "$1\"$2\":").into_owned();
    for (open, close) in [('{', '}'), ('[', ']')] {
        let count = |c| text.matches(c).count();
        text.push_str(&close.to_string().repeat(count(open).saturating_sub(count(close))));
    }
    text
}

/// The last resort: every `"key": value` that can be found.
fn extract(text: &str) -> Args {
    let mut args = Args::new();
    for found in re!(r#""(\w+)"\s*:\s*"((?:[^"\\]|\\.)*)""#).captures_iter(text) {
        args.insert(found[1].into(), found[2].replace("\\\"", "\"").replace("\\\\", "\\").into());
    }
    for found in re!(r#""(\w+)"\s*:\s*(-?\d+(?:\.\d+)?)"#).captures_iter(text) {
        if let Ok(number) = found[2].parse() {
            args.entry(&found[1]).or_insert_with(|| js_number(number));
        }
    }
    for found in re!(r#"(?i)"(\w+)"\s*:\s*(true|false)"#).captures_iter(text) {
        args.entry(&found[1]).or_insert_with(|| found[2].eq_ignore_ascii_case("true").into());
    }
    args
}

/// What the model most likely meant. Empty when there is nothing to find.
pub fn repair(raw: &str) -> Args {
    let mut text = js::trim(raw);
    if let Some(fenced) = text.strip_prefix("```") {
        let fenced = fenced.strip_prefix("json").unwrap_or(fenced);
        // `\s*\n?` takes every space after the opening fence.
        let fenced = fenced.trim_start_matches(js::is_space);
        text = re!(r"\n?```\s*$").find(fenced).map_or(fenced, |fence| &fenced[..fence.start()]);
    }
    let escaped = escape_strings(text);
    parse_object(text)
        .or_else(|| parse_object(&escaped))
        .or_else(|| {
            let repaired = repair_syntax(text);
            parse_object(&repaired).or_else(|| parse_object(&escape_strings(&repaired)))
        })
        .unwrap_or_else(|| extract(&escaped))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Pairs of a broken text and what 2.x makes of it (`fixtures/repair.json`), most of them a call cut off at every place.
    #[test]
    fn broken_json_means_the_same_as_in_2x() {
        let cases: Vec<(String, Value)> = serde_json::from_str(include_str!("../../fixtures/repair.json")).unwrap();
        assert!(cases.len() > 300);
        for (raw, expected) in cases {
            assert_eq!(Value::Object(repair(&raw)), expected, "{raw}");
        }
    }

    #[test]
    fn numbers_are_as_in_javascript() {
        assert_eq!(parse_json("[3.0, 1.5, 1e2]").unwrap().to_string(), "[3,1.5,100]");
        assert_eq!(parse_json(r#""\ud83d x \ud83d\ude00""#), Some(json!("\u{fffd} x 😀")));
    }
}
