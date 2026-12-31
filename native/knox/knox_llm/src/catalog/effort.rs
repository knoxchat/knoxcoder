// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Reasoning effort: what the picker offers for a model, and how the choice goes into a request
//! (`core/llm/reasoningEffortConfig.ts`, `reasoningEffortParams.ts`).

use super::{Catalogs, ModelMetadata};
use crate::http::truthy;
use indexmap::IndexMap;
use knox_util::js;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::LazyLock;

/// The values of `reasoning_effort` (<https://openrouter.ai/docs/api_reference/parameters#reasoning-effort>), lowest first.
/// `max` is none of them: it is a level of `verbosity`.
pub const EFFORT_LEVELS: [&str; 6] = ["none", "minimal", "low", "medium", "high", "xhigh"];

/// `reasoning_effort` and `verbosity` for a chosen effort. What providers do not know is left out, or they would refuse the
/// request.
pub fn request_params(effort: Option<&str>) -> Vec<(&'static str, &'static str)> {
    let effort = js::trim(effort.unwrap_or_default()).to_lowercase();
    if effort == "max" {
        return vec![("reasoning_effort", "xhigh"), ("verbosity", "max")];
    }
    EFFORT_LEVELS.iter().find(|level| **level == effort).map(|level| ("reasoning_effort", *level)).into_iter().collect()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffortConfig {
    pub allowed: Vec<String>,
    pub default: String,
}

impl Default for EffortConfig {
    /// For a model that takes an effort but does not say which.
    fn default() -> Self {
        Self { allowed: EFFORT_LEVELS.map(str::to_string).to_vec(), default: "medium".into() }
    }
}

/// Efforts of models whose entry lists `reasoning_effort` without the values.
#[expect(clippy::expect_used, reason = "the file is part of the program and a test reads it")]
static KNOWN: LazyLock<IndexMap<String, EffortConfig>> = LazyLock::new(|| {
    #[derive(Deserialize)]
    struct File {
        models: IndexMap<String, EffortConfig>,
    }
    serde_json::from_str::<File>(include_str!("../../data/reasoning_effort.json")).expect("valid effort table").models
});

fn known(model: &str) -> Option<&'static EffortConfig> {
    let id = js::trim(model).to_lowercase();
    let prefix = match id.as_str() {
        id if id.contains('/') => "",
        id if id.starts_with("gpt-") => "openai/",
        id if id.starts_with("claude-") => "anthropic/",
        _ => "",
    };
    KNOWN.get(&format!("{prefix}{id}"))
}

impl ModelMetadata {
    /// The efforts of the entry's `reasoning` object; `None` when reasoning can only be on or off.
    pub fn effort(&self) -> Option<EffortConfig> {
        let reasoning = self.0.get("reasoning").filter(|value| truthy(value))?;
        let mut allowed = match reasoning.get("supported_efforts") {
            Some(Value::Null) => EffortConfig::default().allowed,
            Some(Value::Array(efforts)) if !efforts.is_empty() => efforts.iter().filter_map(Value::as_str).map(str::to_string).collect(),
            _ => return None,
        };
        if truthy(&reasoning["mandatory"]) {
            allowed.retain(|effort| effort != "none");
        }
        let offered = |effort: &str| allowed.iter().find(|allowed| *allowed == effort).cloned();
        let default = reasoning["default_effort"].as_str().and_then(offered).or_else(|| offered("medium")).or_else(|| allowed.first().cloned())?;
        Some(EffortConfig { allowed, default })
    }
}

impl Catalogs {
    /// `resolveReasoningEffortConfigForModel`: the efforts to offer for a model. `reasoning` or `include_reasoning` alone
    /// offer none; the model must say that it takes an effort.
    pub fn effort(&self, model: &str, supported_parameters: &[String]) -> Option<EffortConfig> {
        let entry = self.knox.find(model);
        if let Some(config) = entry.as_ref().and_then(|entry| entry.effort()) {
            return Some(config);
        }
        let advertised =
            entry.as_ref().is_some_and(|entry| entry.supports("reasoning_effort")) || supported_parameters.iter().any(|name| name == "reasoning_effort");
        if !advertised {
            return None;
        }
        let ids = [Some(model), entry.as_ref().map(|entry| entry.id()), entry.as_ref().and_then(|entry| entry.root())];
        Some(ids.into_iter().flatten().find_map(known).cloned().unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_util::testing::GlobalDir;
    use serde_json::json;

    #[test]
    fn a_chosen_effort_in_a_request() {
        for level in EFFORT_LEVELS {
            assert_eq!(request_params(Some(level)), [("reasoning_effort", level)]);
            assert_eq!(request_params(Some(&level.to_uppercase())), [("reasoning_effort", level)]);
        }
        assert_eq!(request_params(Some("max")), [("reasoning_effort", "xhigh"), ("verbosity", "max")]);
        for unusable in [None, Some(""), Some("ultra")] {
            assert_eq!(request_params(unusable), []);
        }
        assert!(!EffortConfig::default().allowed.contains(&"max".to_string()));
    }

    #[test]
    fn the_entry_says_which_efforts_there_are() {
        let effort = |reasoning: Value| ModelMetadata(json!({"id": "openai/gpt-6-luna", "reasoning": reasoning})).effort();
        let config = |allowed: &[&str], default: &str| {
            Some(EffortConfig { allowed: allowed.iter().map(|effort| (*effort).to_string()).collect(), default: default.into() })
        };
        assert_eq!(effort(json!({"supported_efforts": ["low", "high"], "default_effort": "high"})), config(&["low", "high"], "high"));
        assert_eq!(effort(json!({"supported_efforts": ["none", "high"], "mandatory": true, "default_effort": "none"})), config(&["high"], "high"));
        assert_eq!(effort(json!({"supported_efforts": null})), Some(EffortConfig::default()));
        assert_eq!(effort(json!({"default_enabled": true})), None);
        assert_eq!(effort(json!({"supported_efforts": []})), None);
    }

    #[test]
    fn efforts_are_offered_only_when_advertised() {
        let _dir = GlobalDir::new();
        let catalogs = Catalogs::default();
        catalogs.knox.seed(vec![
            ModelMetadata(json!({"id": "openai/gpt-6-luna", "supported_parameters": ["reasoning", "reasoning_effort"]})),
            ModelMetadata(json!({"id": "google/gemma-4-31b-it", "supported_parameters": ["include_reasoning", "reasoning", "tools"]})),
            ModelMetadata(json!({"id": "anthropic/claude-sonnet-5.5", "supported_parameters": ["tools"]})),
        ]);
        let luna = catalogs.effort("openai/gpt-6-luna", &[]).unwrap();
        assert!(luna.allowed.contains(&"xhigh".to_string()) && luna.default == "none");
        assert_eq!(catalogs.effort("google/gemma-4-31b-it", &["reasoning".into(), "include_reasoning".into()]), None);
        assert_eq!(catalogs.effort("anthropic/claude-sonnet-5.5", &[]), None);
        assert_eq!(catalogs.effort("vendor/new", &["reasoning_effort".into()]), Some(EffortConfig::default()));
        assert_eq!(catalogs.effort("claude-haiku-5.5", &["reasoning_effort".into()]).unwrap().default, "high");
    }
}
