// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `globalContext.json`: choices kept between runs (`core/util/GlobalContext.ts`).

use crate::{js, paths, private};
use knox_types::{ModelRole, ReasoningEffortPrefs};
use serde_json::{Map, Value, json};
use std::fs;

const LOG: crate::log::Logger = crate::log::Logger("GlobalContext");

fn read() -> Option<Map<String, Value>> {
    let text = fs::read_to_string(paths::global_context()).ok()?;
    match serde_json::from_str(&text) {
        Ok(Value::Object(map)) => Some(map),
        Ok(_) => None,
        Err(error) => {
            LOG.warn(format_args!("Error parsing global context: {error}"));
            None
        }
    }
}

pub fn get(key: &str) -> Option<Value> {
    read()?.shift_remove(key)
}

/// Sets one key. A file that is not JSON stays as it is, so nothing in it is lost.
pub fn update(key: &str, value: Value) {
    let mut map = if paths::global_context().exists() {
        let Some(map) = read() else { return };
        map
    } else {
        Map::new()
    };
    map.insert(key.to_string(), value);
    let written = js::stringify_pretty(&map).map_err(std::io::Error::from).and_then(|text| private::write(&paths::global_context(), text));
    if let Err(error) = written {
        LOG.warn(format_args!("Error updating global context: {error}"));
    }
}

/// `normalizeReasoningEffortPrefs`: drops what is not a name and a non-empty effort.
pub fn normalize_reasoning_effort_prefs(value: Option<&Value>) -> ReasoningEffortPrefs {
    let text = |value: &Value| value.as_str().filter(|text| !text.is_empty()).map(str::to_string);
    let by_model = value.and_then(|value| value.get("byModel")).and_then(Value::as_object);
    ReasoningEffortPrefs {
        last_effort: value.and_then(|value| value.get("lastEffort")).and_then(text),
        by_model: by_model
            .into_iter()
            .flatten()
            .filter(|(model, _)| !model.is_empty())
            .filter_map(|(model, effort)| Some((model.clone(), text(effort)?)))
            .collect(),
    }
}

pub fn reasoning_effort_prefs() -> ReasoningEffortPrefs {
    normalize_reasoning_effort_prefs(get("reasoningEffortPrefs").as_ref())
}

pub fn update_reasoning_effort_prefs(last_effort: Option<String>, by_model: impl IntoIterator<Item = (String, String)>) -> ReasoningEffortPrefs {
    let mut prefs = reasoning_effort_prefs();
    prefs.last_effort = last_effort.or(prefs.last_effort);
    prefs.by_model.extend(by_model);
    update("reasoningEffortPrefs", json!(prefs));
    prefs
}

/// Saves the model of a role in a profile; every selection of that profile comes back.
pub fn update_selected_model(profile_id: &str, role: ModelRole, title: Option<&str>) -> Map<String, Value> {
    let mut profiles = match get("selectedModelsByProfileId") {
        Some(Value::Object(profiles)) => profiles,
        _ => Map::new(),
    };
    let mut selections = profiles.get(profile_id).and_then(Value::as_object).cloned().unwrap_or_default();
    if let Value::String(role) = json!(role) {
        selections.insert(role, json!(title));
    }
    profiles.insert(profile_id.to_string(), Value::Object(selections.clone()));
    update("selectedModelsByProfileId", Value::Object(profiles));
    selections
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::GlobalDir;

    #[test]
    fn effort_prefs_are_cleaned_and_merged() {
        let _dir = GlobalDir::new();
        assert_eq!(normalize_reasoning_effort_prefs(None), ReasoningEffortPrefs::default());
        assert_eq!(normalize_reasoning_effort_prefs(Some(&json!("high"))), ReasoningEffortPrefs::default());
        update("reasoningEffortPrefs", json!({"lastEffort": "high", "byModel": {"a": "high", "skip": 1, "": "low"}}));
        let prefs = update_reasoning_effort_prefs(None, [("b".to_string(), "low".to_string())]);
        assert_eq!(json!(prefs), json!({"lastEffort": "high", "byModel": {"a": "high", "b": "low"}}));
        assert_eq!(prefs, reasoning_effort_prefs());
    }

    #[test]
    fn selections_are_kept_per_profile() {
        let _dir = GlobalDir::new();
        update_selected_model("local", ModelRole::Chat, Some("A"));
        update_selected_model("other", ModelRole::Chat, None);
        assert_eq!(Value::Object(update_selected_model("local", ModelRole::ViewRead, Some("B"))), json!({"chat": "A", "viewRead": "B"}));
        assert_eq!(get("selectedModelsByProfileId"), Some(json!({"local": {"chat": "A", "viewRead": "B"}, "other": {"chat": null}})));
    }

    #[test]
    fn a_damaged_file_is_left_alone() {
        let _dir = GlobalDir::new();
        fs::write(paths::global_context(), "{ not json").unwrap();
        update("a", json!(1));
        assert_eq!(get("a"), None);
        assert_eq!(fs::read_to_string(paths::global_context()).unwrap(), "{ not json");
    }
}
