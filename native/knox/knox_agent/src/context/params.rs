// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The settings of a provider or a command, as people write them in `config.yaml`: an id may be a number, and an empty text counts as
//! missing. They may hold keys, so there is no `Debug`, and an error names a setting but not its value.

use serde_json::{Map, Value};

#[derive(Clone, Default)]
pub struct Params(Map<String, Value>);

impl From<Option<&Value>> for Params {
    fn from(value: Option<&Value>) -> Self {
        Self(value.and_then(Value::as_object).cloned().unwrap_or_default())
    }
}

impl Params {
    /// `None` also for null.
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.0.get(key).filter(|value| !value.is_null())
    }

    pub fn text(&self, key: &str) -> Option<String> {
        match self.get(key)? {
            Value::String(text) if !text.is_empty() => Some(text.clone()),
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        }
    }

    pub fn number(&self, key: &str) -> Option<usize> {
        self.text(key)?.parse().ok()
    }

    pub fn flag(&self, key: &str) -> Option<bool> {
        self.get(key).map(|value| match value {
            Value::Bool(flag) => *flag,
            Value::Number(number) => number.as_f64() != Some(0.0),
            Value::String(text) => !text.is_empty(),
            _ => true,
        })
    }

    pub fn list(&self, key: &str) -> impl Iterator<Item = Self> {
        self.get(key).and_then(Value::as_array).into_iter().flatten().map(|entry| Self::from(Some(entry)))
    }

    pub fn table(&self, key: &str) -> Self {
        Self::from(self.get(key))
    }

    /// Takes from `defaults` what is missing, empty, zero or false here.
    pub fn with_defaults(&self, defaults: Map<String, Value>) -> Self {
        let mut all = self.0.clone();
        for (key, value) in defaults {
            if self.flag(&key) != Some(true) {
                all.insert(key, value);
            }
        }
        Self(all)
    }

    /// Takes everything that is in `values`, also what is null there.
    pub fn replaced_by(&self, values: Map<String, Value>) -> Self {
        let mut all = self.0.clone();
        all.extend(values);
        Self(all)
    }

    /// Texts by name, such as headers.
    pub fn texts(&self) -> impl Iterator<Item = (String, String)> {
        self.0.keys().filter_map(|key| Some((key.clone(), self.text(key)?)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn values_are_read_as_people_write_them() {
        let params = Params::from(Some(&json!({"id": 1234567890123456789_u64, "key": "", "rows": "3", "off": false, "none": null, "list": [{"a": 1}]})));
        assert_eq!(params.text("id").as_deref(), Some("1234567890123456789"));
        assert_eq!((params.text("key"), params.number("rows"), params.flag("off"), params.flag("none")), (None, Some(3), Some(false), None));
        assert_eq!(params.list("list").map(|entry| entry.number("a")).collect::<Vec<_>>(), [Some(1)]);
        assert!(Params::from(Some(&json!("text"))).get("a").is_none());
    }
}
