// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The front matter of `SKILL.md`. Other agents accept YAML that is not valid, so two simpler readings follow the strict one.

use crate::yaml;
use indexmap::IndexMap;
use knox_util::js;
use serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FrontMatter {
    /// Every value as text.
    pub data: IndexMap<String, String>,
    /// What follows.
    pub content: String,
}

impl FrontMatter {
    /// None without front matter.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let rest = text.strip_prefix("---")?;
        let end = rest.find("\n---")?;
        let block = js::trim(&rest[..end]);
        let content = &rest[end + 4..];
        let content = content.strip_prefix('\n').unwrap_or(content).to_string();
        let data = parse_yaml(block).or_else(|| parse_yaml(&quote_colons(block))).or_else(|| parse_lines(block))?;
        Some(Self { data, content })
    }
}

fn parse_yaml(block: &str) -> Option<IndexMap<String, String>> {
    match yaml::parse(block).ok()? {
        Value::Null => Some(IndexMap::new()),
        Value::Object(map) => Some(map.into_iter().map(|(key, value)| (key, to_text(&value))).collect()),
        _ => None,
    }
}

/// `String(value)`.
fn to_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(items) => items.iter().map(|item| if item.is_null() { String::new() } else { to_text(item) }).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".into(),
        Value::Number(number) => number.as_f64().map_or_else(|| number.to_string(), js::number_to_string),
        Value::Null | Value::Bool(_) => value.to_string(),
    }
}

/// `description: Use it: always` is not valid YAML; as a block text it is.
pub(super) fn quote_colons(block: &str) -> String {
    let line = |line: &str| {
        // An indented line belongs to the one above.
        let found = re!(r"^([a-zA-Z_][a-zA-Z0-9_]*)\s*:\s*(.*)$").captures(line)?;
        let value = js::trim(&found[2]);
        let is_text = !value.starts_with(['"', '\'']) && value.contains(':');
        is_text.then(|| format!("{}: |-\n  {value}", &found[1]))
    };
    block.split('\n').map(|text| line(text).unwrap_or_else(|| text.to_string())).collect::<Vec<_>>().join("\n")
}

/// `key: value` lines, for all that is no YAML at all.
fn parse_lines(block: &str) -> Option<IndexMap<String, String>> {
    let mut data = IndexMap::new();
    for line in block.split('\n').map(js::trim).filter(|line| !line.starts_with('#')) {
        let Some((key, value)) = line.split_once(':') else { continue };
        let (key, value) = (js::trim(key), js::trim(value));
        let quoted = ['"', '\''].iter().find_map(|quote| value.strip_prefix(*quote)?.strip_suffix(*quote));
        if !key.is_empty() {
            data.insert(key.to_string(), quoted.unwrap_or(value).to_string());
        }
    }
    (!data.is_empty()).then_some(data)
}

/// The files that a text names with `@path`.
pub fn file_refs(text: &str) -> Vec<&str> {
    let mut refs = Vec::new();
    let mut at = 0;
    while let Some(found) = re!(r"@(\.?[^\s`,.]*(?:\.[^\s`,.]+)*)").captures_at(text, at) {
        let (Some(whole), Some(path)) = (found.get(0), found.get(1)) else { break };
        // `name@example.com` and code are no references.
        let is_ref = !text[..whole.start()].ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_' || c == '`');
        if is_ref {
            refs.push(path.as_str());
        }
        at = if is_ref { whole.end() } else { whole.start() + 1 };
    }
    refs
}

/// The commands that a text has as `` !`command` ``.
pub fn shell_refs(text: &str) -> Vec<&str> {
    re!(r"!`([^`]+)`").captures_iter(text).filter_map(|found| Some(found.get(1)?.as_str())).collect()
}
