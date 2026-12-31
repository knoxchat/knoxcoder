// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Arguments against a tool's JSON Schema (`core/tools/schemaArgs.ts`).
//!
//! Models often send the right thing in the wrong shape: `"50"` for a number, a JSON string for an array, `null` for an optional
//! parameter, `"Start"` for `"start"`. [`coerce`] repairs what is unambiguous, never invents a value, and leaves text alone that
//! already fits. [`validate`] rejects the rest and says what was expected, so that the model can correct the call instead of guessing.

use crate::tool::Args;
use knox_types::{ToolCallError, ToolCallErrorCode};
use knox_util::js;
use serde_json::{Map, Number, Value};

/// What does not fit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SchemaIssue {
    /// From the root of the arguments, such as `questions[0].options`.
    pub path: String,
    pub expected: String,
    pub received: String,
}

const MAX_DEPTH: usize = 5;
const MAX_ITEMS_CHECKED: usize = 25;
const MAX_ISSUES_SHOWN: usize = 6;

fn declared_types(schema: &Value) -> Vec<&str> {
    match &schema["type"] {
        Value::String(kind) => vec![kind],
        Value::Array(kinds) => kinds.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    }
}

fn variants(schema: &Value) -> Vec<&Value> {
    let list = schema.get("anyOf").filter(|list| !list.is_null()).or_else(|| schema.get("oneOf"));
    list.and_then(Value::as_array).into_iter().flatten().filter(|variant| variant.is_object()).collect()
}

/// A number as JavaScript writes it: `3`, not `3.0`.
pub(crate) fn js_number(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        Value::from(value as i64)
    } else {
        Number::from_f64(value).map_or(Value::Null, Value::Number)
    }
}

/// `String(value)` of a text, a number or a boolean.
pub(crate) fn scalar_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => number.as_f64().map(js::number_to_string),
        Value::Bool(value) => Some(value.to_string()),
        _ => None,
    }
}

/// The lines of an array of scalars as one text; `None` for anything else and for an empty array.
pub(crate) fn joined_lines(value: &Value) -> Option<String> {
    let lines = value.as_array().filter(|lines| !lines.is_empty())?;
    Some(lines.iter().map(scalar_text).collect::<Option<Vec<_>>>()?.join("\n"))
}

fn describe(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::Array(_) => "array".into(),
        Value::Object(_) => "object".into(),
        Value::String(text) => {
            let clipped = if js::len(text) > 40 { format!("{}…", js::truncate(text, 40)) } else { text.clone() };
            format!("string {}", quoted(&clipped))
        }
        Value::Number(_) => format!("number {}", scalar_text(value).unwrap_or_default()),
        Value::Bool(value) => format!("boolean {value}"),
    }
}

fn quoted(text: &str) -> String {
    Value::from(text).to_string()
}

fn has_type(value: &Value, kind: &str) -> bool {
    match kind {
        "string" => value.is_string(),
        "number" => value.is_number(),
        "integer" => value.as_f64().is_some_and(|number| number.fract() == 0.0),
        "boolean" => value.is_boolean(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        "null" => value.is_null(),
        _ => true,
    }
}

fn has_any_type(value: &Value, kinds: &[&str]) -> bool {
    kinds.is_empty() || kinds.iter().any(|kind| has_type(value, kind))
}

/// The object or array in a text that is JSON.
pub(crate) fn json_in(text: &str) -> Option<Value> {
    let text = js::trim(text);
    if text.starts_with(['[', '{']) { serde_json::from_str(text).ok() } else { None }
}

/// The value as the enum spells it.
fn canonical(value: Value, schema: &Value) -> Value {
    let (Some(allowed), Value::String(text)) = (schema["enum"].as_array(), &value) else { return value };
    if allowed.contains(&value) {
        return value;
    }
    let lowered = js::trim(text).to_lowercase();
    allowed.iter().find(|allowed| allowed.as_str().is_some_and(|allowed| allowed.to_lowercase() == lowered)).cloned().unwrap_or(value)
}

/// `value` closer to `schema`; unchanged when it is not clear what it means.
fn coerce_value(value: Value, schema: &Value, depth: usize) -> Value {
    if !schema.is_object() || depth > MAX_DEPTH {
        return value;
    }
    let kinds = declared_types(schema);
    if kinds.is_empty() {
        let variants = variants(schema);
        let fits = |value: &Value, variant: &Value| issues_of(value, variant, "", depth + 1).is_empty();
        if variants.is_empty() || variants.iter().any(|variant| fits(&value, variant)) {
            return if variants.is_empty() { canonical(value, schema) } else { value };
        }
        for variant in variants {
            let next = coerce_value(value.clone(), variant, depth + 1);
            if fits(&next, variant) {
                return next;
            }
        }
        return canonical(value, schema);
    }

    let value = if has_any_type(&value, &kinds) { value } else { change_type(value, &kinds, schema, depth) };
    match (value, &schema["properties"], &schema["items"]) {
        (Value::Object(fields), Value::Object(properties), _) if kinds.contains(&"object") => {
            let required = |key: &str| schema["required"].as_array().is_some_and(|required| required.iter().any(|name| name == key));
            let mut out = Map::new();
            for (key, field) in fields {
                match properties.get(&key) {
                    None => drop(out.insert(key, field)),
                    // `null` for an optional parameter means that it was left out.
                    Some(schema) if field.is_null() && !required(&key) && !declared_types(schema).contains(&"null") => {}
                    Some(schema) => {
                        let field = coerce_value(field, schema, depth + 1);
                        out.insert(key, field);
                    }
                }
            }
            Value::Object(out)
        }
        (Value::Array(items), _, schema @ Value::Object(_)) if kinds.contains(&"array") => {
            items.into_iter().map(|item| coerce_value(item, schema, depth + 1)).collect()
        }
        (value, _, _) => canonical(value, schema),
    }
}

/// A number out of `"50"`; not of `"1.5"` where a whole one is declared.
fn parse_number(text: &str, kind: &str) -> Option<Value> {
    let text = js::trim(text);
    if !re!(r"^[-+]?(\d+\.?\d*|\.\d+)([eE][-+]?\d+)?$").is_match(text) {
        return None;
    }
    let number: f64 = text.parse().ok().filter(|number: &f64| number.is_finite())?;
    let number = js_number(number);
    has_type(&number, kind).then_some(number)
}

fn change_type(value: Value, kinds: &[&str], schema: &Value, depth: usize) -> Value {
    for kind in kinds {
        let changed = match (*kind, &value) {
            ("number" | "integer", Value::String(text)) => parse_number(text, kind),
            ("boolean", Value::String(text)) => match js::trim(text).to_lowercase().as_str() {
                "true" => Some(Value::Bool(true)),
                "false" => Some(Value::Bool(false)),
                _ => None,
            },
            ("string", Value::Number(_) | Value::Bool(_)) => scalar_text(&value).map(Value::String),
            ("string", Value::Array(_)) => joined_lines(&value).map(Value::String),
            ("array", Value::Array(_) | Value::Null) => None,
            ("array", _) => value.as_str().and_then(json_in).filter(Value::is_array).or_else(|| {
                // One value where a list is declared.
                let items = &schema["items"];
                let item = coerce_value(value.clone(), items, depth + 1);
                let kinds = declared_types(items);
                (!kinds.is_empty() && has_any_type(&item, &kinds)).then(|| Value::Array(vec![item]))
            }),
            ("object", Value::String(text)) => json_in(text).filter(Value::is_object),
            _ => None,
        };
        if let Some(changed) = changed {
            return changed;
        }
    }
    value
}

/// The schema of the arguments, when it says anything about them.
fn root(schema: Option<&Value>) -> Option<Value> {
    let schema = schema.filter(|schema| schema["properties"].is_object())?;
    let mut root = schema.clone();
    root["type"] = "object".into();
    Some(root)
}

/// `coerceArgsToSchema`.
pub fn coerce(args: Args, schema: Option<&Value>) -> Args {
    let Some(schema) = root(schema) else { return args };
    match coerce_value(Value::Object(args), &schema, 0) {
        Value::Object(args) => args,
        // An object stays one.
        _ => Args::new(),
    }
}

fn type_label(schema: &Value) -> String {
    let kinds = declared_types(schema);
    if !kinds.is_empty() {
        if kinds.contains(&"array")
            && let [item] = declared_types(&schema["items"])[..]
        {
            return format!("{item}[]");
        }
        return kinds.join(" | ");
    }
    let variants = variants(schema);
    if variants.is_empty() { "any".into() } else { variants.into_iter().map(type_label).collect::<Vec<_>>().join(" | ") }
}

fn issues_of(value: &Value, schema: &Value, path: &str, depth: usize) -> Vec<SchemaIssue> {
    if !schema.is_object() || depth > MAX_DEPTH {
        return Vec::new();
    }
    let issue = |expected: String| vec![SchemaIssue { path: if path.is_empty() { "(arguments)" } else { path }.into(), expected, received: describe(value) }];
    let kinds = declared_types(schema);
    if kinds.is_empty() {
        let variants = variants(schema);
        if !variants.is_empty() {
            let fits = variants.iter().any(|variant| issues_of(value, variant, path, depth + 1).is_empty());
            return if fits { Vec::new() } else { issue(type_label(schema)) };
        }
    } else if !has_any_type(value, &kinds) {
        return issue(type_label(schema));
    }

    let mut issues = match schema["enum"].as_array() {
        Some(allowed) if !allowed.contains(value) => {
            issue(format!("one of {}", allowed.iter().map(|value| js::stringify(value).unwrap_or_default()).collect::<Vec<_>>().join(", ")))
        }
        _ => Vec::new(),
    };
    if kinds.is_empty() {
        return issues;
    }
    if let (Value::Object(fields), Some(properties)) = (value, schema["properties"].as_object()) {
        for (key, schema) in properties {
            if let Some(field) = fields.get(key) {
                issues.extend(issues_of(field, schema, &if path.is_empty() { key.clone() } else { format!("{path}.{key}") }, depth + 1));
            }
        }
    }
    if let (Value::Array(items), schema @ Value::Object(_)) = (value, &schema["items"]) {
        for (index, item) in items.iter().take(MAX_ITEMS_CHECKED).enumerate() {
            issues.extend(issues_of(item, schema, &format!("{path}[{index}]"), depth + 1));
        }
    }
    issues
}

/// `findSchemaIssues`: everything that does not fit; empty when the arguments are valid.
pub fn issues(args: &Args, schema: Option<&Value>) -> Vec<SchemaIssue> {
    root(schema).map(|schema| issues_of(&Value::Object(args.clone()), &schema, "", 0)).unwrap_or_default()
}

/// The text up to the first `.`, `!` or `?` before a space.
fn first_sentence(text: &str) -> &str {
    let mut before = ' ';
    for (at, c) in text.char_indices() {
        if js::is_space(c) && matches!(before, '.' | '!' | '?') {
            return &text[..at];
        }
        before = c;
    }
    text
}

/// `describeToolParameters`: a line for each parameter, `name (type, required) - description`.
pub fn describe_parameters(schema: Option<&Value>) -> String {
    let Some((schema, properties)) = schema.and_then(|schema| Some((schema, schema["properties"].as_object()?))) else { return String::new() };
    let lines = properties.iter().map(|(name, property)| {
        let required = schema["required"].as_array().is_some_and(|required| required.contains(&Value::from(name.as_str())));
        let need = if required { "required" } else { "optional" };
        let description = property["description"].as_str().map(|text| format!(" - {}", js::truncate(first_sentence(text), 140))).unwrap_or_default();
        format!("  {name} ({}, {need}){description}", type_label(property))
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// `validateArgsAgainstSchema`: types and enums. Missing parameters are reported before this.
pub fn validate(tool_name: &str, args: &Args, schema: Option<&Value>) -> Result<(), ToolCallError> {
    let issues = issues(args, schema);
    if issues.is_empty() {
        return Ok(());
    }
    let lines: Vec<String> =
        issues.iter().take(MAX_ISSUES_SHOWN).map(|issue| format!("- {}: expected {}, got {}", issue.path, issue.expected, issue.received)).collect();
    let mut message = format!("Invalid arguments for \"{tool_name}\" (SchemaMismatch):\n{}", lines.join("\n"));
    let parameters = describe_parameters(schema);
    if !parameters.is_empty() {
        message += &format!("\nParameters:\n{parameters}");
    }
    message += "\nFix the argument types and call the tool again.";
    let issues: Vec<Value> =
        issues.iter().map(|issue| serde_json::json!({"path": issue.path, "expected": issue.expected, "received": issue.received})).collect();
    Err(ToolCallError::new(ToolCallErrorCode::InvalidArguments, tool_name, message).with("category", "SchemaMismatch").with("issues", issues))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn schema() -> Value {
        json!({
            "type": "object",
            "required": ["filepath"],
            "properties": {
                "filepath": {"type": "string", "description": "Path. Second sentence."},
                "startLine": {"type": "integer"},
                "ratio": {"type": "number"},
                "recursive": {"type": "boolean"},
                "mode": {"type": "string", "enum": ["start", "stop"]},
                "paths": {"type": "array", "items": {"type": "string"}},
                "options": {"type": "object", "properties": {"depth": {"type": "integer"}}},
                "questions": {
                    "type": "array",
                    "items": {"type": "object", "properties": {"id": {"type": "string"}, "options": {"type": "array", "items": {"type": "string"}}}},
                },
            },
        })
    }

    fn args(value: Value) -> Args {
        value.as_object().cloned().unwrap()
    }

    #[test]
    fn unambiguous_shapes_are_repaired() {
        for (given, expected) in [
            (
                json!({"filepath": "a.ts", "startLine": "12", "ratio": "0.5", "recursive": "TRUE"}),
                json!({"filepath": "a.ts", "startLine": 12, "ratio": 0.5, "recursive": true}),
            ),
            (json!({"filepath": 42}), json!({"filepath": "42"})),
            (json!({"filepath": ["src", "a.ts"]}), json!({"filepath": "src\na.ts"})),
            (
                json!({"filepath": "a", "paths": "[\"x\",\"y\"]", "options": "{\"depth\":\"3\"}"}),
                json!({"filepath": "a", "paths": ["x", "y"], "options": {"depth": 3}}),
            ),
            (json!({"filepath": "a", "paths": "src"}), json!({"filepath": "a", "paths": ["src"]})),
            (json!({"filepath": "a", "questions": {"id": "q1"}}), json!({"filepath": "a", "questions": [{"id": "q1"}]})),
            // `null` leaves out an optional parameter and stays for a required one.
            (json!({"filepath": null, "startLine": null}), json!({"filepath": null})),
            (json!({"filepath": "a", "mode": "Start"}), json!({"filepath": "a", "mode": "start"})),
            (json!({"filepath": "a", "questions": [{"id": 1, "options": "[\"a\"]"}]}), json!({"filepath": "a", "questions": [{"id": "1", "options": ["a"]}]})),
            // These fit, or it is not clear what they mean.
            (json!({"filepath": "a", "startLine": 3}), json!({"filepath": "a", "startLine": 3})),
            (json!({"filepath": "a", "startLine": "abc"}), json!({"filepath": "a", "startLine": "abc"})),
            (json!({"filepath": "a", "startLine": "1.5"}), json!({"filepath": "a", "startLine": "1.5"})),
        ] {
            assert_eq!(Value::Object(coerce(args(given.clone()), Some(&schema()))), expected, "{given}");
        }
        let anything = args(json!({"anything": "1"}));
        assert_eq!(coerce(anything.clone(), Some(&json!({"type": "object"}))), anything);
        assert_eq!(coerce(anything.clone(), None), anything);
    }

    #[test]
    fn issues_name_the_path_and_what_was_expected() {
        let found = issues(&args(json!({"filepath": "a", "startLine": "abc", "mode": "pause", "paths": [1]})), Some(&schema()));
        let expected = |path: &str| found.iter().find(|issue| issue.path == path).map(|issue| issue.expected.as_str());
        assert_eq!(expected("startLine"), Some("integer"));
        assert_eq!(expected("mode"), Some("one of \"start\", \"stop\""));
        assert_eq!(expected("paths[0]"), Some("string"));
        assert_eq!(issues(&args(json!({"filepath": "a", "startLine": 1.5})), Some(&schema())).len(), 1);

        let union = json!({"type": "object", "properties": {"value": {"anyOf": [{"type": "string"}, {"type": "number"}]}}});
        assert_eq!(issues(&args(json!({"value": 3})), Some(&union)), []);
        assert_eq!(issues(&args(json!({"value": true})), Some(&union)).len(), 1);
    }

    #[test]
    fn the_error_says_how_to_correct_the_call() {
        let error = validate("builtin_read_file", &args(json!({"filepath": "a", "startLine": "abc"})), Some(&schema())).unwrap_err();
        assert_eq!((error.code, error.retryable), (ToolCallErrorCode::InvalidArguments, false));
        assert_eq!(error.context["category"], "SchemaMismatch");
        for part in ["startLine: expected integer, got string \"abc\"", "Parameters:", "filepath (string, required)"] {
            assert!(error.message.contains(part), "{part}: {}", error.message);
        }
        assert!(validate("t", &args(json!({"filepath": "a", "startLine": 2})), Some(&schema())).is_ok());
    }

    #[test]
    fn parameters_are_listed_with_their_first_sentence() {
        let text = describe_parameters(Some(&schema()));
        assert!(
            text.contains("filepath (string, required) - Path.") && !text.contains("Second sentence") && text.contains("paths (string[], optional)"),
            "{text}"
        );
    }
}
