// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The front matter of instruction files. It is not real YAML: globs such as `*.ts` and lines such as `ask: git *` need no quotes.

use knox_util::js;
use serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FrontMatter {
    pub apply_to: Option<Vec<String>>,
    pub priority: Option<i64>,
    pub always: Option<Vec<String>>,
    pub ask: Option<Vec<String>>,
    pub never: Option<Vec<String>>,
}

impl FrontMatter {
    fn list(&mut self, key: &str) -> Option<&mut Option<Vec<String>>> {
        Some(match key {
            "applyTo" => &mut self.apply_to,
            "always" => &mut self.always,
            "ask" => &mut self.ask,
            "never" => &mut self.never,
            _ => return None,
        })
    }
}

/// Without a pair of equal quotes around it.
pub fn unquote(text: &str) -> &str {
    for quote in ['"', '\''] {
        if let Some(rest) = text.strip_prefix(quote).filter(|_| text.ends_with(quote)) {
            return rest.strip_suffix(quote).unwrap_or_default();
        }
    }
    text
}

fn inline_list(value: &str) -> Vec<String> {
    if value.is_empty() {
        return Vec::new();
    }
    let Some(inner) = value.strip_prefix('[') else { return vec![unquote(value).into()] };
    let items: Vec<String> = match serde_json::from_str::<Vec<Value>>(&value.replace('\'', "\"")) {
        Ok(items) => items.iter().map(|item| item.as_str().map_or_else(|| item.to_string(), str::to_string)).collect(),
        Err(_) => inner.strip_suffix(']').unwrap_or(inner).split(',').map(str::to_string).collect(),
    };
    items.iter().map(|item| unquote(js::trim(item)).to_string()).filter(|item| !item.is_empty()).collect()
}

/// `parseInt(text, 10)`.
fn leading_integer(text: &str) -> Option<i64> {
    let found = re!(r"^\s*([+-]?)(\d+)").captures(text)?;
    let value = found[2].parse::<i64>().unwrap_or(i64::MAX);
    Some(if &found[1] == "-" { -value } else { value })
}

/// The front matter and the text after it.
pub fn parse(text: &str) -> (FrontMatter, &str) {
    let mut front = FrontMatter::default();
    let Some(found) = re!(r"^---\s*\n([\s\S]*?)\n---\s*\n?").captures(text) else { return (front, text) };
    let mut collecting = None;
    for line in found[1].split('\n').map(js::trim).filter(|line| !line.is_empty() && !line.starts_with('#')) {
        if let Some(header) = re!(r"^(applyTo|always|ask|never):(?:\s*(.*))?$").captures(line) {
            let key = header[1].to_string();
            if let Some(list) = front.list(&key) {
                *list = Some(inline_list(js::trim(header.get(2).map_or("", |value| value.as_str()))));
            }
            collecting = Some(key);
        } else if let (Some(item), Some(key)) = (line.strip_prefix("- "), &collecting) {
            let item = unquote(js::trim(item));
            if let Some(list) = front.list(key).filter(|_| !item.is_empty()) {
                list.get_or_insert_default().push(item.into());
            }
        } else if let Some(value) = line.strip_prefix("priority:") {
            collecting = None;
            front.priority = leading_integer(value).or(front.priority);
        } else if line.contains(':') {
            collecting = None;
        }
    }
    (front, &text[found[0].len()..])
}
