// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The replacements of `builtin_edit_file` out of what models send (`core/tools/editArgs.ts`): names of other agents, arrays of
//! lines, and lists cut off in the last entry.

use super::repair::parse_json;
use super::schema::{joined_lines, scalar_text};
use crate::tool::Args;
use serde_json::Value;

pub const OLD_KEYS: &[&str] = &["old_string", "oldText", "old_text", "oldString", "old_str", "search", "from", "original", "old"];
pub const NEW_KEYS: &[&str] = &["new_string", "newText", "new_text", "newString", "new_str", "replace", "to", "replacement", "new"];

/// `coerceEditText`: a text, a scalar, or lines.
pub fn edit_text(value: Option<&Value>) -> Option<String> {
    let value = value?;
    scalar_text(value).or_else(|| joined_lines(value))
}

/// `pickEditText`: the first of `keys` that has a text, an empty one too.
pub fn pick(entry: &Args, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| edit_text(entry.get(*key)))
}

/// `asEditsArray`: an array, the JSON text of one, `{"0": edit, "1": edit}` or one edit.
pub fn as_list(raw: Option<&Value>) -> Option<Vec<Value>> {
    match raw? {
        Value::Array(entries) => Some(entries.clone()),
        Value::String(text) => as_list(Some(&parse_json(text)?)),
        Value::Object(fields) => {
            let mut numbered: Vec<(f64, &Value)> = fields
                .iter()
                .filter(|(key, _)| key.bytes().all(|byte| byte.is_ascii_digit()))
                .filter_map(|(key, value)| Some((key.parse().ok()?, value)))
                .collect();
            if fields.is_empty() || numbered.len() < fields.len() {
                return Some(vec![Value::Object(fields.clone())]);
            }
            numbered.sort_by(|(a, _), (b, _)| a.total_cmp(b));
            Some(numbered.into_iter().map(|(_, value)| value.clone()).collect())
        }
        _ => None,
    }
}

/// `normalizeEditEntry`: an entry with the names of the schema.
pub fn normalize(entry: Value) -> Value {
    let Value::Object(mut entry) = entry else { return entry };
    for (name, keys) in [("old_string", OLD_KEYS), ("new_string", NEW_KEYS)] {
        if let Some(text) = pick(&entry, keys) {
            entry.insert(name.into(), text.into());
        }
    }
    if !entry.contains_key("replace_all")
        && let Some(all) = entry.get("replaceAll").cloned()
    {
        entry.insert("replace_all".into(), all);
    }
    Value::Object(entry)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn edits_come_in_many_shapes() {
        let edit = json!({"old_string": "a", "new_string": "b"});
        for raw in [json!([edit]), json!(edit), json!({"0": edit}), json!(json!([edit]).to_string())] {
            assert_eq!(as_list(Some(&raw)), Some(vec![edit.clone()]), "{raw}");
        }
        assert_eq!(as_list(Some(&json!({"10": "k", "9": "j"}))), Some(vec![json!("j"), json!("k")]));
        assert_eq!((as_list(Some(&json!("not json"))), as_list(Some(&json!(3))), as_list(None)), (None, None, None));
    }

    #[test]
    fn other_names_become_those_of_the_schema() {
        let entry = normalize(json!({"search": ["a", 1], "to": "", "replaceAll": true}));
        assert_eq!((&entry["old_string"], &entry["new_string"], &entry["replace_all"]), (&json!("a\n1"), &json!(""), &json!(true)));
        assert_eq!(normalize(json!({"old_string": {}, "oldText": "x"}))["old_string"], "x");
        assert_eq!(normalize(json!("text")), json!("text"));
    }
}
