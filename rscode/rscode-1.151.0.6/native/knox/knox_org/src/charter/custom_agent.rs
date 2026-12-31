// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Agents that people define in `.knoxcoder/agents/*.md` (K-025, `core/tools/subagent/customAgents.ts`): Markdown with a YAML
//! head. A charter is a superset of this format.

use knox_config::yaml;
use knox_util::js;
use serde_json::{Map, Value};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CustomAgent {
    pub name: String,
    pub description: String,
    pub prompt: String,
    /// The names of the tools that it may use; `None` is all of its base profile.
    pub tools: Option<Vec<String>>,
    pub readonly: bool,
    /// The title of a model that it prefers.
    pub model: Option<String>,
    pub source: String,
}

/// The YAML head between `---` lines, and the rest. A text without a head has an empty one; `None` when it is not valid YAML.
pub fn split_front_matter(text: &str) -> Option<(Map<String, Value>, &str)> {
    let Some(parts) = re!(r"^---\r?\n([\s\S]*?)\r?\n---\r?\n?([\s\S]*)$").captures(text) else { return Some((Map::new(), text)) };
    let (head, body) = (parts.get(1)?, parts.get(2)?);
    let meta = match yaml::parse(head.as_str()).ok()? {
        Value::Object(meta) => meta,
        _ => Map::new(),
    };
    Some((meta, body.as_str()))
}

pub fn is_name(name: &str) -> bool {
    re!(r"^[a-zA-Z0-9][a-zA-Z0-9_-]{0,47}$").is_match(name)
}

/// `tech-lead` for `file:///x/tech-lead.md`.
pub fn file_stem(source: &str) -> &str {
    let name = source.rsplit(['/', '\\']).next().unwrap_or(source);
    match name.len().checked_sub(3).and_then(|at| name.split_at_checked(at)) {
        Some((stem, end)) if end.eq_ignore_ascii_case(".md") => stem,
        _ => name,
    }
}

/// `a, b` as a list.
pub(super) fn split_commas(text: &str) -> Vec<String> {
    text.split(',').map(js::trim).filter(|part| !part.is_empty()).map(str::to_string).collect()
}

impl CustomAgent {
    /// `None` when the text has no valid name or no body.
    pub fn parse(text: &str, source: &str) -> Option<Self> {
        let (meta, body) = split_front_matter(text)?;
        let text_of = |key: &str| meta.get(key).and_then(Value::as_str).map(|text| js::trim(text).to_string());
        let name = text_of("name").unwrap_or_else(|| file_stem(source).to_string());
        let prompt = js::trim(body).to_string();
        if !is_name(&name) || prompt.is_empty() {
            return None;
        }
        let tools = match meta.get("tools") {
            Some(Value::Array(tools)) => tools.iter().filter_map(Value::as_str).map(str::to_string).collect(),
            Some(Value::String(tools)) => split_commas(tools),
            _ => Vec::new(),
        };
        Some(Self {
            name,
            description: text_of("description").unwrap_or_default(),
            prompt,
            tools: Some(tools).filter(|tools| !tools.is_empty()),
            readonly: meta.get("readonly") == Some(&Value::Bool(true)),
            model: text_of("model"),
            source: source.into(),
        })
    }
}
