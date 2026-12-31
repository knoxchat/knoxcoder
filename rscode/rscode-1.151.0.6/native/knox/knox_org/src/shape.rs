// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Checks data from a file, a model or the store against a shape, and drops what the shape does not know, as the npm package
//! `zod` 4.6 does.
//!
//! People and models read these messages (a seat repairs its answer from them), so they are those of `zod`, word for word.
//! `knox_config::schema` does the same for `config.yaml`; the Department also needs patterns, defaults, strict objects, tagged
//! unions and rules over a whole value.

use knox_util::js;
use regex::Regex;
use serde_json::{Map, Value};

/// A rule over a value that has the right shape: the path and the message of everything it breaks.
pub type Rule = fn(&Value, &mut Vec<Issue>);

#[derive(Clone)]
pub enum Shape {
    Boolean,
    Text(Text),
    Number(Number),
    /// One of these numbers.
    OneNumberOf(&'static [i64]),
    OneOf(&'static [&'static str]),
    List(Box<List>),
    Object(Object),
    /// Keys that the first shape allows, values of the second.
    Record(Box<Shape>, Box<Shape>),
    /// The first that fits.
    Union(Vec<Shape>),
    /// The option that the field names.
    Tagged(&'static str, Vec<(&'static str, Shape)>),
    Ruled(Box<Shape>, Rule),
}

#[derive(Clone, Default)]
pub struct Text {
    trim: bool,
    checks: Vec<TextCheck>,
}

#[derive(Clone)]
enum TextCheck {
    /// Lengths count characters (code points).
    Min(usize),
    Max(usize),
    Pattern(Regex, String),
    Rule(fn(&str) -> bool, &'static str),
}

#[derive(Clone, Default)]
pub struct Number {
    integer: bool,
    above: Option<i64>,
    min: Option<i64>,
    max: Option<i64>,
}

#[derive(Clone)]
pub struct List {
    item: Shape,
    min: Option<(usize, Option<&'static str>)>,
    max: Option<usize>,
}

#[derive(Clone)]
pub struct Object {
    fields: Vec<Field>,
    /// Refuse other keys instead of dropping them.
    strict: bool,
}

#[derive(Clone)]
pub struct Field {
    name: &'static str,
    shape: Shape,
    missing: Missing,
}

#[derive(Clone)]
enum Missing {
    Refused,
    Allowed,
    Default(Value),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Issue {
    /// Keys and indexes that lead to the value.
    pub path: Vec<String>,
    pub message: String,
    /// The value has the right type, so the rules over the whole still run.
    is_limit: bool,
}

impl Issue {
    fn wrong(message: String) -> Self {
        Self { path: Vec::new(), message, is_limit: false }
    }

    fn limit(message: String) -> Self {
        Self { path: Vec::new(), message, is_limit: true }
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
        Self::wrong(format!("Invalid input: expected {expected}, received {received}"))
    }

    /// What a [`Rule`] reports (`ctx.addIssue`).
    pub fn at(path: &[&str], message: impl Into<String>) -> Self {
        Self { path: path.iter().map(ToString::to_string).collect(), message: message.into(), is_limit: true }
    }
}

impl std::fmt::Display for Issue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let path = self.path.join(".");
        write!(f, "{}: {}", if path.is_empty() { "(root)" } else { &path }, self.message)
    }
}

/// The first `count` issues in one line.
pub fn describe(issues: &[Issue], count: usize) -> String {
    issues.iter().take(count).map(ToString::to_string).collect::<Vec<_>>().join("; ")
}

// Building shapes

pub fn text() -> Text {
    Text::default()
}

/// At most `max` characters.
pub fn text_up_to(max: usize) -> Text {
    text().max(max)
}

/// Trimmed, not empty, at most `max` characters.
pub fn line(max: usize) -> Text {
    text().trimmed().min(1).max(max)
}

pub fn integer() -> Number {
    Number { integer: true, ..Number::default() }
}

pub fn number() -> Number {
    Number::default()
}

pub fn one_of(texts: &'static [&'static str]) -> Shape {
    Shape::OneOf(texts)
}

pub fn list(item: impl Into<Shape>) -> List {
    List { item: item.into(), min: None, max: None }
}

pub fn object(fields: Vec<Field>) -> Object {
    Object { fields, strict: false }
}

pub fn record(key: impl Into<Shape>, value: impl Into<Shape>) -> Shape {
    Shape::Record(Box::new(key.into()), Box::new(value.into()))
}

/// A field that must be there.
pub fn required(name: &'static str, shape: impl Into<Shape>) -> Field {
    Field { name, shape: shape.into(), missing: Missing::Refused }
}

/// A field that may be missing.
pub fn optional(name: &'static str, shape: impl Into<Shape>) -> Field {
    Field { name, shape: shape.into(), missing: Missing::Allowed }
}

/// A field that is `default` when it is missing.
pub fn defaulted(name: &'static str, shape: impl Into<Shape>, default: impl Into<Value>) -> Field {
    Field { name, shape: shape.into(), missing: Missing::Default(default.into()) }
}

impl Text {
    pub fn trimmed(self) -> Self {
        Self { trim: true, ..self }
    }

    fn check(mut self, check: TextCheck) -> Self {
        self.checks.push(check);
        self
    }

    pub fn min(self, min: usize) -> Self {
        self.check(TextCheck::Min(min))
    }

    pub fn max(self, max: usize) -> Self {
        self.check(TextCheck::Max(max))
    }

    /// A pattern in JavaScript's syntax.
    pub fn pattern(self, pattern: &str) -> Self {
        let message = format!("Invalid string: must match pattern /{pattern}/");
        self.check(TextCheck::Pattern(js::regex(pattern), message))
    }

    pub fn pattern_or(self, pattern: &str, message: impl Into<String>) -> Self {
        self.check(TextCheck::Pattern(js::regex(pattern), message.into()))
    }

    pub fn rule(self, holds: fn(&str) -> bool, message: &'static str) -> Self {
        self.check(TextCheck::Rule(holds, message))
    }

    fn parse(&self, value: Option<&Value>, issues: &mut Vec<Issue>) -> Value {
        let Some(Value::String(text)) = value else {
            issues.push(Issue::wrong_type("string", value));
            // zod looks at the length of a list, too.
            if let Some(Value::Array(items)) = value {
                for check in &self.checks {
                    check_length(check, "array", "items", items.len(), issues);
                }
            }
            return value.cloned().unwrap_or_default();
        };
        let text = if self.trim { js::trim(text) } else { text };
        for check in &self.checks {
            let failed = match check {
                TextCheck::Min(_) | TextCheck::Max(_) => {
                    check_length(check, "string", "characters", text.chars().count(), issues);
                    None
                }
                TextCheck::Pattern(pattern, message) => (!pattern.is_match(text)).then_some(message.as_str()),
                TextCheck::Rule(holds, message) => (!holds(text)).then_some(*message),
            };
            issues.extend(failed.map(|message| Issue::limit(message.into())));
        }
        text.into()
    }
}

fn too_small(origin: &str, min: usize, unit: &str) -> String {
    format!("Too small: expected {origin} to have >={min} {unit}")
}

fn too_big(origin: &str, max: usize, unit: &str) -> String {
    format!("Too big: expected {origin} to have <={max} {unit}")
}

fn check_length(check: &TextCheck, origin: &str, unit: &str, length: usize, issues: &mut Vec<Issue>) {
    match check {
        TextCheck::Min(min) if length < *min => issues.push(Issue::limit(too_small(origin, *min, unit))),
        TextCheck::Max(max) if length > *max => issues.push(Issue::limit(too_big(origin, *max, unit))),
        _ => {}
    }
}

impl Number {
    pub fn min(self, min: i64) -> Self {
        Self { min: Some(min), ..self }
    }

    pub fn max(self, max: i64) -> Self {
        Self { max: Some(max), ..self }
    }

    pub fn positive(self) -> Self {
        Self { above: Some(0), ..self }
    }

    fn parse(&self, value: Option<&Value>, issues: &mut Vec<Issue>) -> Value {
        const MAX_SAFE: f64 = 9_007_199_254_740_991.0;
        let Some(Value::Number(given)) = value else {
            issues.push(Issue::wrong_type("number", value));
            return value.cloned().unwrap_or_default();
        };
        let number = given.as_f64().unwrap_or(f64::NAN);
        if self.integer && number.fract() != 0.0 {
            issues.push(Issue::wrong("Invalid input: expected int, received number".into()));
            return given.clone().into();
        }
        if self.integer && number.abs() > MAX_SAFE {
            issues.push(Issue::limit(if number > 0.0 {
                format!("Too big: expected int to be <={MAX_SAFE}")
            } else {
                format!("Too small: expected int to be >={}", -MAX_SAFE)
            }));
        }
        if let Some(above) = self.above.filter(|above| number <= *above as f64) {
            issues.push(Issue::limit(format!("Too small: expected number to be >{above}")));
        }
        if let Some(min) = self.min.filter(|min| number < *min as f64) {
            issues.push(Issue::limit(format!("Too small: expected number to be >={min}")));
        }
        if let Some(max) = self.max.filter(|max| number > *max as f64) {
            issues.push(Issue::limit(format!("Too big: expected number to be <={max}")));
        }
        whole(given)
    }
}

/// `1` for `1.0`, so that a whole number reads as one.
fn whole(number: &serde_json::Number) -> Value {
    match number.as_f64() {
        Some(value) if number.is_f64() && value.fract() == 0.0 && value.abs() < 9e15 => Value::from(value as i64),
        _ => number.clone().into(),
    }
}

impl List {
    pub fn min(self, min: usize) -> Self {
        Self { min: Some((min, None)), ..self }
    }

    pub fn min_or(self, min: usize, message: &'static str) -> Self {
        Self { min: Some((min, Some(message))), ..self }
    }

    pub fn max(self, max: usize) -> Self {
        Self { max: Some(max), ..self }
    }

    fn parse(&self, value: Option<&Value>, issues: &mut Vec<Issue>) -> Value {
        let (length, origin, unit, result) = match value {
            // The items of a list that is too long are not looked at.
            Some(Value::Array(items)) if self.max.is_some_and(|max| items.len() > max) => {
                issues.push(Issue::wrong(too_big("array", self.max.unwrap_or_default(), "items")));
                return items.clone().into();
            }
            Some(Value::Array(items)) => {
                let result = items.iter().enumerate().map(|(index, item)| self.item.parse_at(&index.to_string(), Some(item), issues)).collect();
                (items.len(), "array", "items", result)
            }
            Some(Value::String(text)) => {
                issues.push(Issue::wrong_type("array", value));
                (text.chars().count(), "string", "characters", Value::Null)
            }
            _ => {
                issues.push(Issue::wrong_type("array", value));
                return Value::Null;
            }
        };
        if let Some((min, message)) = self.min.filter(|(min, _)| length < *min) {
            issues.push(Issue::limit(message.map_or_else(|| too_small(origin, min, unit), str::to_string)));
        }
        if let Some(max) = self.max.filter(|max| length > *max) {
            issues.push(Issue::limit(too_big(origin, max, unit)));
        }
        result
    }
}

impl Object {
    pub fn strict(self) -> Self {
        Self { strict: true, ..self }
    }

    fn parse(&self, value: Option<&Value>, issues: &mut Vec<Issue>) -> Value {
        let Some(Value::Object(given)) = value else {
            issues.push(Issue::wrong_type("object", value));
            return Value::Null;
        };
        let mut result = Map::new();
        for field in &self.fields {
            let parsed = match (given.get(field.name), &field.missing) {
                (None, Missing::Allowed) => continue,
                (None, Missing::Default(value)) => value.clone(),
                (value, _) => field.shape.parse_at(field.name, value, issues),
            };
            result.insert(field.name.into(), parsed);
        }
        if self.strict {
            let unknown: Vec<String> =
                given.keys().filter(|key| self.fields.iter().all(|field| field.name != key.as_str())).map(|key| format!("\"{key}\"")).collect();
            if !unknown.is_empty() {
                issues.push(Issue::limit(format!("Unrecognized key{}: {}", if unknown.len() > 1 { "s" } else { "" }, unknown.join(", "))));
            }
        }
        result.into()
    }
}

macro_rules! into_shape {
    ($($kind:ident($wrap:expr)),*) => {$(impl From<$kind> for Shape {
        fn from(value: $kind) -> Self { $wrap(value) }
    })*};
}
into_shape!(Text(Shape::Text), Number(Shape::Number), List(|list| Shape::List(Box::new(list))), Object(Shape::Object));

impl Shape {
    /// Adds a rule that runs when the types are right.
    pub fn rule(self, rule: Rule) -> Self {
        Self::Ruled(Box::new(self), rule)
    }

    /// The value with only what the shape knows, or everything that is wrong.
    pub fn parse(&self, value: &Value) -> Result<Value, Vec<Issue>> {
        let mut issues = Vec::new();
        let value = self.check(Some(value), &mut issues);
        if issues.is_empty() { Ok(value) } else { Err(issues) }
    }

    pub fn accepts(&self, value: &Value) -> bool {
        self.parse(value).is_ok()
    }

    fn check(&self, value: Option<&Value>, issues: &mut Vec<Issue>) -> Value {
        match (self, value) {
            (Self::Text(text), _) => return text.parse(value, issues),
            (Self::Number(number), _) => return number.parse(value, issues),
            (Self::List(list), _) => return list.parse(value, issues),
            (Self::Object(object), _) => return object.parse(value, issues),
            (Self::Boolean, Some(Value::Bool(_))) => {}
            (Self::Boolean, _) => issues.push(Issue::wrong_type("boolean", value)),
            (Self::OneNumberOf(numbers), _) => match value.and_then(Value::as_f64).and_then(|value| numbers.iter().find(|number| **number as f64 == value)) {
                Some(number) => return (*number).into(),
                None => issues.push(wrong_choice(numbers.iter().map(ToString::to_string).collect())),
            },
            (Self::OneOf(texts), _) => {
                if !value.and_then(Value::as_str).is_some_and(|text| texts.contains(&text)) {
                    issues.push(wrong_choice(texts.iter().map(|text| format!("\"{text}\"")).collect()));
                }
            }
            (Self::Record(key_shape, shape), Some(Value::Object(object))) => {
                let mut result = Map::new();
                let mut unknown = Vec::new();
                for (key, value) in object {
                    if key_shape.accepts(&key.as_str().into()) {
                        result.insert(key.clone(), shape.parse_at(key, Some(value), issues));
                    } else if matches!(**key_shape, Self::OneOf(_)) {
                        unknown.push(format!("\"{key}\""));
                    } else {
                        issues.push(Issue { path: vec![key.clone()], ..Issue::wrong("Invalid key in record".into()) });
                    }
                }
                if !unknown.is_empty() {
                    issues.push(Issue::limit(format!("Unrecognized key{}: {}", if unknown.len() > 1 { "s" } else { "" }, unknown.join(", "))));
                }
                return result.into();
            }
            (Self::Record(..), _) => issues.push(Issue::wrong_type("record", value)),
            (Self::Union(options), _) => return check_union(options, value, issues),
            (Self::Tagged(tag, options), Some(Value::Object(object))) => {
                let named = object.get(*tag).and_then(Value::as_str);
                if let Some((_, option)) = options.iter().find(|(name, _)| Some(*name) == named) {
                    return option.check(value, issues);
                }
                let names: Vec<String> = options.iter().map(|(name, _)| format!("'{name}'")).collect();
                let message = format!("Invalid discriminator value. Expected {}", names.join(" | "));
                issues.push(Issue { path: vec![(*tag).into()], ..Issue::wrong(message) });
            }
            (Self::Tagged(..), _) => issues.push(Issue::wrong_type("object", value)),
            (Self::Ruled(shape, rule), _) => {
                let start = issues.len();
                let value = shape.check(value, issues);
                if issues[start..].iter().all(|issue| issue.is_limit) {
                    rule(&value, issues);
                }
                return value;
            }
        }
        value.cloned().unwrap_or_default()
    }

    fn parse_at(&self, key: &str, value: Option<&Value>, issues: &mut Vec<Issue>) -> Value {
        let start = issues.len();
        let value = self.check(value, issues);
        issues[start..].iter_mut().for_each(|issue| issue.path.insert(0, key.into()));
        value
    }
}

fn wrong_choice(choices: Vec<String>) -> Issue {
    let expected = if choices.len() == 1 { "Invalid input: expected" } else { "Invalid option: expected one of" };
    Issue::wrong(format!("{expected} {}", choices.join("|")))
}

fn check_union(options: &[Shape], value: Option<&Value>, issues: &mut Vec<Issue>) -> Value {
    let mut only_limits = Vec::new();
    for option in options {
        let mut found = Vec::new();
        let result = option.check(value, &mut found);
        if found.is_empty() {
            return result;
        }
        if found.iter().all(|issue| issue.is_limit) {
            only_limits.push((result, found));
        }
    }
    // One option has the right types: its limits are what the reader must hear about.
    if let [(result, found)] = &mut only_limits[..] {
        issues.append(found);
        return std::mem::take(result);
    }
    issues.push(Issue::wrong("Invalid input".into()));
    value.cloned().unwrap_or_default()
}
