// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use super::*;
use crate::registry::find;
use crate::testing::args;
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;

/// Made with `normalizeToolArgs` and `validateToolArgs` of 2.x.
#[derive(Deserialize)]
struct Fixture {
    keys: Vec<String>,
    names: Vec<String>,
    value: String,
    /// By tool and argument: what `{argument: value}` becomes, when it changes.
    changed: HashMap<String, HashMap<String, Value>>,
    normalized: Vec<(String, Value, Option<u32>, Value)>,
    checks: Vec<(String, Value, Value)>,
}

fn fixture() -> Fixture {
    serde_json::from_str(include_str!("../../fixtures/normalize.json")).unwrap()
}

#[test]
fn every_other_name_of_an_argument_is_known() {
    let Fixture { keys, names, value, changed, .. } = fixture();
    for name in &names {
        let tool = find(name).unwrap_or_else(|| panic!("no {name}"));
        for key in &keys {
            let input = json!({ key: value });
            let expected = changed.get(name).and_then(|keys| keys.get(key)).unwrap_or(&input);
            let found = normalize(Some(tool), args(input.clone()), &CallOptions::default());
            assert_eq!(&Value::Object(found), expected, "{name}: {key}");
        }
    }
}

#[test]
fn arguments_are_as_in_2x() {
    for (name, input, max, expected) in fixture().normalized {
        let options = CallOptions { default_max_files: max, ..CallOptions::default() };
        let found = normalize(find(&name), args(input.clone()), &options);
        assert_eq!(Value::Object(found), expected, "{name} {input}");
    }
}

#[test]
fn missing_arguments_are_named_as_in_2x() {
    for (name, input, expected) in fixture().checks {
        let schema = find(&name).unwrap().spec().parameters;
        let found = require(&name, &args(input), Some(&schema));
        let found = found.map_or_else(|error| json!({"message": error.message, "code": error.code, "context": error.context}), |()| Value::Null);
        assert_eq!(found, expected, "{name}");
    }
}

#[test]
fn stars_of_a_glob_are_no_markdown() {
    for (pattern, expected) in [("**/*", "**/*"), ("**/dist/**", "**/dist/**"), ("`**/*.ts`", "**/*.ts"), ("./src/**", "src/**"), ("*.{ts,tsx}", "*.{ts,tsx}")]
    {
        assert_eq!(parse_glob(pattern).filepath, expected);
    }
    let search = normalize(find("builtin_exact_search"), args(json!({"query": "x", "exclude": "**/dist/**"})), &CallOptions::default());
    assert_eq!(search["excludeGlob"], "**/dist/**");
}

#[test]
fn text_becomes_arguments() {
    let parsed = |raw: Value| parse(&raw, "t").map(|parsed| (Value::Object(parsed.args), parsed.repaired));
    for (raw, expected, repaired) in [
        (json!({"a": 1}), json!({"a": 1}), false),
        (json!("{\"a\": 1}"), json!({"a": 1}), false),
        (json!(""), json!({}), false),
        (Value::Null, json!({}), false),
        (json!("7"), json!({}), false),
        (json!("{\"a\": \"cut"), json!({"a": "cut"}), true),
    ] {
        assert_eq!(parsed(raw.clone()).unwrap(), (expected, repaired), "{raw}");
    }
    let error = parsed(json!(format!("nonsense {}", "x".repeat(600)))).unwrap_err();
    assert_eq!((error.code, error.message.len()), (ToolCallErrorCode::ArgumentParseError, "Failed to parse tool arguments: ".len() + 200));
    assert_eq!(error.context["rawArgs"].as_str().unwrap().len(), 500);
}

#[test]
fn a_call_that_was_cut_off_is_not_sent_again() {
    let schema = json!({"required": ["filepath", "contents"]});
    let Parsed { args, repaired } = parse(&json!("{\"contents\": \"fn main() {}\\n\""), "builtin_write_file").unwrap();
    assert!(repaired);
    let error = cut_off_error("builtin_write_file", &require("builtin_write_file", &args, Some(&schema)).unwrap_err());
    assert_eq!(error.code, ToolCallErrorCode::ArgumentParseError);
    assert!(error.message.contains("were cut off or malformed, so filepath never arrived (only recovered: contents)"), "{}", error.message);
    assert!(error.message.contains("Do NOT resend") && error.context["truncated"] == true, "{}", error.message);
}
