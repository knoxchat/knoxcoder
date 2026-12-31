//! What `get-settings` answers, read from the port's settings (port/notes.md "Zed wasm host"), and the rules that
//! join a language server's options from its extension, the other extensions and the user.

use std::path::Path;

use serde_json::{Map, Value, json};

use crate::Configuration;

/// `get-settings("language", <Zed language name>)`: the language's editor settings in Zed's shape.
pub fn language_settings(host: &dyn Configuration, language_id: Option<&str>, resource: Option<&Path>) -> Value {
    let number = |key: &str, default: u64| host.configuration(key, language_id, resource).and_then(|value| value.as_u64()).unwrap_or(default);
    let insert_spaces = host.configuration("editor.insertSpaces", language_id, resource).and_then(|value| value.as_bool()).unwrap_or(true);
    json!({
        "hard_tabs": !insert_spaces,
        "preferred_line_length": number("editor.wordWrapColumn", 80),
        "tab_size": number("editor.tabSize", 4).max(1),
    })
}

/// The `<server>.binary.*` settings, `None` where they hold their defaults (empty).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BinarySettings {
    pub arguments: Option<Vec<String>>,
    pub env: Option<Vec<(String, String)>>,
    pub path: Option<String>,
}

impl BinarySettings {
    pub fn read(host: &dyn Configuration, server: &str, resource: Option<&Path>) -> BinarySettings {
        let value = |name: &str| host.configuration(&format!("{server}.binary.{name}"), None, resource);
        let arguments = value("arguments").and_then(|value| serde_json::from_value::<Vec<String>>(value).ok()).filter(|arguments| !arguments.is_empty());
        let env = value("env").and_then(|value| match value {
            Value::Object(map) if !map.is_empty() => Some(map.into_iter().filter_map(|(key, value)| Some((key, value.as_str()?.to_owned()))).collect()),
            _ => None,
        });
        let path = value("path").and_then(|value| value.as_str().map(str::to_owned)).filter(|path| !path.trim().is_empty());
        BinarySettings { arguments, env, path }
    }

    fn is_empty(&self) -> bool {
        self == &BinarySettings::default()
    }
}

/// `get-settings("lsp", <server>)`: `{ binary, settings, initialization_options }` as Zed's `LspSettings`.
pub fn lsp_settings(host: &dyn Configuration, server: &str, resource: Option<&Path>) -> Value {
    let binary = BinarySettings::read(host, server, resource);
    let binary = if binary.is_empty() {
        Value::Null
    } else {
        json!({
            "arguments": binary.arguments,
            "env": binary.env.map(|env| env.into_iter().map(|(key, value)| (key, Value::String(value))).collect::<Map<_, _>>()),
            "path": binary.path,
        })
    };
    json!({
        "binary": binary,
        "initialization_options": user_object(host, &format!("{server}.initializationOptions"), resource),
        "settings": user_object(host, &format!("{server}.settings"), resource),
    })
}

/// An object setting, `null` while it is the registered default `{}`.
pub fn user_object(host: &dyn Configuration, key: &str, resource: Option<&Path>) -> Value {
    match host.configuration(key, None, resource) {
        Some(Value::Object(map)) if map.is_empty() => Value::Null,
        Some(value) => value,
        None => Value::Null,
    }
}

/// `source` into `target`: objects key by key, anything else replaced; the user's options over the extensions'.
pub fn merge_into(source: Value, target: &mut Value) {
    match (source, target) {
        (Value::Object(source), Value::Object(target)) => {
            for (key, value) in source {
                match target.get_mut(&key) {
                    Some(existing) => merge_into(value, existing),
                    None => {
                        target.insert(key, value);
                    }
                }
            }
        }
        (source, target) => *target = source,
    }
}

/// `source` into `target` as `merge_into`, but arrays gain the items they lack: one extension's additions to
/// another's options.
pub fn union_into(source: Value, target: &mut Value) {
    match (source, target) {
        (Value::Object(source), Value::Object(target)) => {
            for (key, value) in source {
                match target.get_mut(&key) {
                    Some(existing) => union_into(value, existing),
                    None => {
                        target.insert(key, value);
                    }
                }
            }
        }
        (Value::Array(source), Value::Array(target)) => {
            for value in source {
                if !target.contains(&value) {
                    target.push(value);
                }
            }
        }
        (source, target) => *target = source,
    }
}

/// A server's initialization options: its extension's, the other extensions' additions, then the user's
/// `<server>.initializationOptions` over them.
pub fn initialization_options(own: Option<Value>, additional: Vec<Value>, user: Value) -> Option<Value> {
    let mut options = own;
    for addition in additional {
        match options.as_mut() {
            Some(options) => union_into(addition, options),
            None => options = Some(addition),
        }
    }
    if user.is_null() {
        return options;
    }
    match options.as_mut() {
        Some(options) => merge_into(user, options),
        None => options = Some(user),
    }
    options
}

/// A server's workspace configuration: its extension's (`{}` without one) with the other extensions' additions.
pub fn workspace_configuration(own: Option<Value>, additional: Vec<Value>) -> Value {
    let mut configuration = own.unwrap_or_else(|| json!({}));
    for addition in additional {
        union_into(addition, &mut configuration);
    }
    configuration
}

#[cfg(test)]
mod tests;
