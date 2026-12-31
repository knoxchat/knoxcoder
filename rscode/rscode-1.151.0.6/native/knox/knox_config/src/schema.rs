// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Checks plain data against a shape and drops what the shape does not know, as the npm package `zod` 4.6 does.
//!
//! People see these messages when `config.yaml` has a mistake, so they are the ones of `zod`, word for word. serde stops at the first
//! problem and names no path, so it reads the data only after this.

use knox_util::js;
use serde_json::{Map, Value, json};
use std::cmp::Ordering;
use std::fmt::{self, Display, Formatter};

/// What a value must look like.
#[derive(Clone, Debug)]
pub enum Schema {
    Any,
    Boolean,
    /// The length counts characters.
    String {
        min: Option<usize>,
        max: Option<usize>,
        format: Option<Format>,
    },
    Number {
        integer: bool,
        min: Option<i64>,
        max: Option<i64>,
    },
    /// One of these texts.
    OneOf(&'static [&'static str]),
    Array {
        item: Box<Schema>,
        length: Option<usize>,
    },
    /// An object with any keys.
    Record(Box<Schema>),
    Object(Vec<Field>),
    /// The first that fits.
    Union(Vec<Schema>),
    /// Both, merged.
    Both(Box<Schema>, Box<Schema>),
}

#[derive(Clone, Copy, Debug)]
pub enum Format {
    Url,
    Uuid,
    /// ISO 8601 in UTC.
    DateTime,
}

#[derive(Clone, Debug)]
pub struct Field {
    pub name: &'static str,
    pub schema: Schema,
    pub optional: bool,
}

impl From<(&'static str, Schema)> for Field {
    fn from((name, schema): (&'static str, Schema)) -> Self {
        Self { name, schema, optional: false }
    }
}

/// A field that may be missing.
pub fn optional(name: &'static str, schema: Schema) -> Field {
    Field { name, schema, optional: true }
}

/// A field that must be there.
pub fn required(name: &'static str, schema: Schema) -> Field {
    Field { name, schema, optional: false }
}

pub fn string() -> Schema {
    Schema::String { min: None, max: None, format: None }
}

pub fn number() -> Schema {
    Schema::Number { integer: false, min: None, max: None }
}

pub fn integer(min: i64, max: i64) -> Schema {
    Schema::Number { integer: true, min: Some(min), max: Some(max) }
}

pub fn array(item: Schema) -> Schema {
    Schema::Array { item: Box::new(item), length: None }
}

pub fn record(value: Schema) -> Schema {
    Schema::Record(Box::new(value))
}

/// One thing that is wrong with a value.
#[derive(Clone, Debug, PartialEq)]
pub struct Issue {
    /// Keys and indexes that lead to the value.
    pub path: Vec<Value>,
    pub message: String,
    /// The other fields `zod` has for it.
    details: Map<String, Value>,
    /// The value has the right type and only breaks a limit.
    is_limit: bool,
}

impl Issue {
    fn new(message: String, details: Value) -> Self {
        let details = if let Value::Object(details) = details { details } else { Map::new() };
        Self { path: Vec::new(), message, details, is_limit: false }
    }

    fn wrong_type(expected: &str, value: Option<&Value>) -> Self {
        let received = match value {
            None => "undefined",
            Some(Value::Null) => "null",
            Some(Value::Bool(_)) => "boolean",
            Some(Value::Number(_)) => "number",
            Some(Value::String(_)) => "string",
            Some(Value::Array(_)) => "array",
            Some(Value::Object(_)) => "object",
        };
        Self::new(format!("Invalid input: expected {expected}, received {received}"), json!({ "expected": expected, "code": "invalid_type" }))
    }

    fn limit(message: String, details: Value) -> Self {
        Self { is_limit: true, ..Self::new(message, details) }
    }

    /// `path` as `a.0.b`.
    pub fn path_text(&self) -> String {
        self.path.iter().map(|part| part.as_str().map_or_else(|| part.to_string(), str::to_string)).collect::<Vec<_>>().join(".")
    }

    fn to_json(&self) -> Value {
        let mut issue = self.details.clone();
        issue.insert("path".into(), self.path.clone().into());
        issue.insert("message".into(), self.message.clone().into());
        issue.into()
    }
}

/// Everything that is wrong with a value. Shows as JSON, which is the `message` of a `ZodError`.
#[derive(Clone, Debug, PartialEq)]
pub struct Issues(pub Vec<Issue>);

impl Display for Issues {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        let issues: Vec<Value> = self.0.iter().map(Issue::to_json).collect();
        formatter.write_str(&js::stringify_pretty(&issues).map_err(|_| fmt::Error)?)
    }
}

impl std::error::Error for Issues {}

impl Schema {
    /// The value with only the keys the shape knows, or everything that is wrong.
    pub fn parse(&self, value: &Value) -> Result<Value, Issues> {
        let mut issues = Vec::new();
        let value = self.check(Some(value), &mut issues);
        if issues.is_empty() { Ok(value) } else { Err(Issues(issues)) }
    }

    fn check(&self, value: Option<&Value>, issues: &mut Vec<Issue>) -> Value {
        match (self, value) {
            (Self::Any, value) => return value.cloned().unwrap_or_default(),
            (Self::Boolean, Some(Value::Bool(_))) => {}
            (Self::Boolean, _) => issues.push(Issue::wrong_type("boolean", value)),
            (Self::String { min, max, format }, Some(Value::String(text))) => return check_string(text, *min, *max, *format, issues),
            (Self::String { min, max, .. }, _) => {
                issues.push(Issue::wrong_type("string", value));
                // zod looks at the length of a list, too.
                if let Some(Value::Array(items)) = value {
                    check_limits("array", "items", items.len(), *min, *max, issues);
                }
            }
            (Self::Number { integer, min, max }, Some(Value::Number(number))) => {
                check_number(number.as_f64().unwrap_or(f64::NAN), *integer, *min, *max, issues);
            }
            (Self::Number { .. }, _) => issues.push(Issue::wrong_type("number", value)),
            (Self::OneOf(texts), value) => {
                if !value.and_then(Value::as_str).is_some_and(|text| texts.contains(&text)) {
                    let quoted: Vec<String> = texts.iter().map(|text| format!("\"{text}\"")).collect();
                    let expected = if quoted.len() == 1 { "Invalid input: expected" } else { "Invalid option: expected one of" };
                    issues.push(Issue::new(format!("{expected} {}", quoted.join("|")), json!({ "code": "invalid_value", "values": texts })));
                }
            }
            (Self::Array { item, length }, Some(Value::Array(items))) => return check_array(item, *length, items, issues),
            (Self::Array { length, .. }, _) => {
                issues.push(Issue::wrong_type("array", value));
                // zod looks at the length of a text, too.
                if let (Some(length), Some(Value::String(text))) = (*length, value) {
                    issues.extend(wrong_length("string", "characters", length, js::len(text)));
                }
            }
            (Self::Record(schema), Some(Value::Object(object))) => {
                return object.iter().map(|(key, value)| (key.clone(), check_at(schema, key.as_str().into(), Some(value), issues))).collect();
            }
            (Self::Record(_), _) => issues.push(Issue::wrong_type("record", value)),
            (Self::Object(fields), Some(Value::Object(object))) => {
                let mut result = Map::new();
                for Field { name, schema, optional } in fields {
                    let value = object.get(*name);
                    if value.is_some() || !optional {
                        result.insert((*name).into(), check_at(schema, (*name).into(), value, issues));
                    }
                }
                return result.into();
            }
            (Self::Object(_), _) => issues.push(Issue::wrong_type("object", value)),
            (Self::Union(options), _) => return check_union(options, value, issues),
            (Self::Both(left, right), _) => {
                let mut value_of = |schema: &Self| schema.check(value, issues);
                let (left, right) = (value_of(left), value_of(right));
                return match (left, right) {
                    (Value::Object(mut left), Value::Object(right)) => {
                        left.extend(right);
                        left.into()
                    }
                    (left, _) => left,
                };
            }
        }
        value.cloned().unwrap_or_default()
    }
}

fn check_at(schema: &Schema, key: Value, value: Option<&Value>, issues: &mut Vec<Issue>) -> Value {
    let start = issues.len();
    let value = schema.check(value, issues);
    issues[start..].iter_mut().for_each(|issue| issue.path.insert(0, key.clone()));
    value
}

fn check_string(text: &str, min: Option<usize>, max: Option<usize>, format: Option<Format>, issues: &mut Vec<Issue>) -> Value {
    check_limits("string", "characters", text.chars().count(), min, max, issues);
    let failed = |name: &str, details: Value| Issue::limit(format!("Invalid {name}"), details);
    const UUID: &str = r"^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|ffffffff-ffff-ffff-ffff-ffffffffffff)$";
    match format {
        Some(Format::Url) => {
            let trimmed = js::trim(text);
            if url::Url::parse(trimmed).is_ok() {
                return trimmed.replace(['\t', '\n', '\r'], "").into();
            }
            issues.push(failed("URL", json!({ "code": "invalid_format", "format": "url" })));
        }
        Some(Format::Uuid) if !re!(UUID).is_match(text) => {
            issues.push(failed("UUID", json!({ "origin": "string", "code": "invalid_format", "format": "uuid", "pattern": format!("/{UUID}/") })));
        }
        Some(Format::DateTime) if !is_date_time(text) => {
            issues.push(failed("ISO datetime", json!({ "origin": "string", "code": "invalid_format", "format": "datetime" })));
        }
        _ => {}
    }
    text.into()
}

fn check_limits(origin: &str, unit: &str, length: usize, min: Option<usize>, max: Option<usize>, issues: &mut Vec<Issue>) {
    if let Some(min) = min.filter(|min| length < *min) {
        let message = format!("Too small: expected {origin} to have >={min} {unit}");
        issues.push(Issue::limit(message, json!({ "origin": origin, "code": "too_small", "minimum": min, "inclusive": true })));
    }
    if let Some(max) = max.filter(|max| length > *max) {
        let message = format!("Too big: expected {origin} to have <={max} {unit}");
        issues.push(Issue::limit(message, json!({ "origin": origin, "code": "too_big", "maximum": max, "inclusive": true })));
    }
}

fn is_date_time(text: &str) -> bool {
    let pattern = re!(r"^(\d{4})-(\d\d)-(\d\d)T([01]\d|2[0-3]):[0-5]\d:[0-5]\d(\.\d+)?Z$");
    let Some(found) = pattern.captures(text) else { return false };
    let part = |index: usize| found[index].parse::<u32>().unwrap_or(0);
    let (year, month, day) = (part(1), part(2), part(3));
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        _ => 0,
    };
    (1..=days).contains(&day)
}

fn check_number(number: f64, integer: bool, min: Option<i64>, max: Option<i64>, issues: &mut Vec<Issue>) {
    const MAX_SAFE: f64 = 9_007_199_254_740_991.0;
    if integer && number.fract() != 0.0 {
        let details = json!({ "expected": "int", "format": "safeint", "code": "invalid_type" });
        issues.push(Issue::new("Invalid input: expected int, received number".into(), details));
        return;
    }
    if integer && number.abs() > MAX_SAFE {
        let note = "Integers must be within the safe integer range.";
        issues.push(if number > 0.0 {
            let details = json!({ "code": "too_big", "maximum": MAX_SAFE, "note": note, "origin": "int", "inclusive": true });
            Issue::limit(format!("Too big: expected int to be <={MAX_SAFE}"), details)
        } else {
            let details = json!({ "code": "too_small", "minimum": -MAX_SAFE, "note": note, "origin": "int", "inclusive": true });
            Issue::limit(format!("Too small: expected int to be >={}", -MAX_SAFE), details)
        });
    }
    if let Some(min) = min.filter(|min| number < *min as f64) {
        let details = json!({ "origin": "number", "code": "too_small", "minimum": min, "inclusive": true });
        issues.push(Issue::limit(format!("Too small: expected number to be >={min}"), details));
    }
    if let Some(max) = max.filter(|max| number > *max as f64) {
        let details = json!({ "origin": "number", "code": "too_big", "maximum": max, "inclusive": true });
        issues.push(Issue::limit(format!("Too big: expected number to be <={max}"), details));
    }
}

fn check_array(item: &Schema, length: Option<usize>, items: &[Value], issues: &mut Vec<Issue>) -> Value {
    let wrong = length.and_then(|length| wrong_length("array", "items", length, items.len()));
    if wrong.is_some() && length < Some(items.len()) {
        // The items are not looked at.
        issues.extend(wrong);
        return items.into();
    }
    let result: Vec<Value> = items.iter().enumerate().map(|(index, value)| check_at(item, index.into(), Some(value), issues)).collect();
    issues.extend(wrong);
    result.into()
}

fn wrong_length(origin: &str, unit: &str, expected: usize, length: usize) -> Option<Issue> {
    let (code, limit, word) = match length.cmp(&expected) {
        Ordering::Less => ("too_small", "minimum", "small"),
        Ordering::Equal => return None,
        Ordering::Greater => ("too_big", "maximum", "big"),
    };
    let details = json!({ "origin": origin, "code": code, limit: expected, "inclusive": true, "exact": true });
    let message = format!("Too {word}: expected {origin} to have exactly {expected} {unit}");
    Some(if length < expected { Issue::limit(message, details) } else { Issue::new(message, details) })
}

fn check_union(options: &[Schema], value: Option<&Value>, issues: &mut Vec<Issue>) -> Value {
    let mut failed = Vec::new();
    for option in options {
        let mut found = Vec::new();
        let result = option.check(value, &mut found);
        if found.is_empty() {
            return result;
        }
        failed.push((result, found));
    }
    // One option has the right types: its limits are what the person must hear about.
    let mut only_limits = failed.iter().filter(|(_, found)| found.iter().all(|issue| issue.is_limit));
    if let (Some((result, found)), None) = (only_limits.next(), only_limits.next()) {
        issues.extend(found.iter().cloned());
        return result.clone();
    }
    let errors: Vec<Vec<Value>> = failed.iter().map(|(_, found)| found.iter().map(Issue::to_json).collect()).collect();
    issues.push(Issue::new("Invalid input".into(), json!({ "code": "invalid_union", "errors": errors })));
    value.cloned().unwrap_or_default()
}
