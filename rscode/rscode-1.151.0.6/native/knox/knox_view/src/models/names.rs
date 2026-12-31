// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The names of models in the pickers.

use knox_types::{ModelDescription, ModelRole};
use knox_util::js;

use crate::state::ModelsState;

pub fn provider_name(provider: &str) -> &str {
    match provider.trim() {
        "knoxchat" => "KnoxStudio",
        "openrouter" => "OpenRouter",
        "openai" => "OpenAI",
        "anthropic" => "Anthropic",
        other => other,
    }
}

/// The title without what the configuration added to make it unique: `OpenRouter · ` before it or ` (1)` after it.
fn plain_title(title: &str) -> String {
    let title = re!(r" \(\d+\)$").replace(title, "");
    js::trim(&re!(r"^[^·]+ · ").replace(&title, "")).into()
}

fn collide(a: &ModelDescription, b: &ModelDescription) -> bool {
    (!js::trim(&a.model).is_empty() && a.model == b.model) || plain_title(&a.title).to_lowercase() == plain_title(&b.title).to_lowercase()
}

/// The title of a model in a list, with its provider when another one of `models` has the same name.
pub fn title(model: &ModelDescription, models: &[ModelDescription]) -> String {
    let base = match model {
        ModelDescription { title, .. } if !title.is_empty() => title.clone(),
        ModelDescription { provider, model, .. } if js::trim(model).is_empty() => provider.clone(),
        ModelDescription { provider, model, .. } if provider.is_empty() => model.clone(),
        ModelDescription { provider, model, .. } => format!("{provider} - {model}"),
    };
    if !models.iter().any(|other| other != model && collide(model, other)) {
        return base;
    }
    match (provider_name(&model.provider), plain_title(&base)) {
        ("", plain) if plain.is_empty() => base,
        ("", plain) => plain,
        (provider, plain) => format!("{provider} · {plain}"),
    }
}

/// The short title on the composer's button: `Z.ai: GLM 5.3 Flash` is `GLM 5.3 Flash`.
pub fn short_title(model: &ModelDescription, models: &[ModelDescription]) -> String {
    let full = title(model, models);
    let short = |title: &str| title.split_once(':').map(|(_, rest)| js::trim(rest)).filter(|rest| !rest.is_empty()).unwrap_or(title).to_string();
    match full.split_once(" · ") {
        Some((provider, rest)) => format!("{provider} · {}", short(rest)),
        None => short(&full),
    }
}

impl ModelsState {
    /// The models of the composer's picker. The chosen one does everything.
    pub fn choices(&self) -> &[ModelDescription] {
        if self.models.is_empty() { self.by_role.get(&ModelRole::Chat).map_or(&[], Vec::as_slice) } else { &self.models }
    }

    /// The choices with those that lack an API key last (I-19).
    pub fn sorted_choices(&self) -> Vec<&ModelDescription> {
        let mut models: Vec<_> = self.choices().iter().collect();
        models.sort_by_key(|model| model.api_key.as_deref() == Some(""));
        models
    }

    pub fn selected_model(&self) -> Option<&ModelDescription> {
        let title = self.selected.as_deref()?;
        self.choices().iter().find(|model| model.title == title)
    }

    /// The model after or before the selected one, around the end.
    pub fn next(&self, forward: bool) -> Option<&ModelDescription> {
        let models = self.choices();
        let next = match models.iter().position(|model| model.title == self.title()) {
            None => 0,
            Some(at) if forward => (at + 1) % models.len(),
            Some(at) => (at + models.len() - 1) % models.len(),
        };
        models.get(next)
    }

    /// The configured model for an entry of a provider's catalog.
    pub fn connected(&self, provider: &str, id: &str) -> Option<&ModelDescription> {
        self.choices().iter().find(|model| !provider.is_empty() && !id.is_empty() && model.provider == provider && model.model == id)
    }

    /// Whether to say that the model thinks: not with thinking turned off.
    pub fn shows_thinking(&self) -> bool {
        let is_off = self.reasoning_effort.as_deref().is_some_and(|effort| js::trim(effort).eq_ignore_ascii_case("none"));
        self.thinking_placeholder && (!is_off || self.reasoning_efforts.is_empty())
    }
}

/// The row that an arrow key, Home or End goes to in a list. `current` is `None` while the focus is elsewhere.
pub fn next_row(key: &str, current: Option<usize>, count: usize) -> Option<usize> {
    let last = count.checked_sub(1)?;
    match key {
        "down" => Some(current.map_or(0, |current| (current + 1).min(last))),
        "up" => Some(current.map_or(last, |current| current.saturating_sub(1))),
        "home" => Some(0),
        "end" => Some(last),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use indexmap::IndexMap;

    use super::*;

    fn model(title: &str, provider: &str, id: &str) -> ModelDescription {
        ModelDescription { title: title.into(), provider: provider.into(), model: id.into(), ..Default::default() }
    }

    #[test]
    fn titles() {
        for (name, expected, short) in [
            ("SpaceXAI: Grok 4.7", "SpaceXAI: Grok 4.7", "Grok 4.7"),
            ("Z.ai: GLM 5.3 Flash", "Z.ai: GLM 5.3 Flash", "GLM 5.3 Flash"),
            ("GPT 5", "GPT 5", "GPT 5"),
            ("Foo:", "Foo:", "Foo:"),
        ] {
            assert_eq!((title(&model(name, "", ""), &[]).as_str(), short_title(&model(name, "", ""), &[]).as_str()), (expected, short));
        }
        assert_eq!([title(&model("", "x", "y"), &[]), title(&model("", "", "y"), &[]), title(&model("", "x", ""), &[])], ["x - y", "y", "x"]);
        let models = [model("Z.ai: GLM", "knoxchat", "z-ai/glm"), model("OpenRouter · Z.ai: GLM (1)", "openrouter", "z-ai/glm"), model("Other", "x", "o")];
        assert_eq!(models.each_ref().map(|model| title(model, &models)), ["KnoxStudio · Z.ai: GLM", "OpenRouter · Z.ai: GLM", "Other"]);
        assert_eq!(short_title(&models[1], &models), "OpenRouter · GLM");
    }

    #[test]
    fn choices() {
        let (a, b) = (model("a", "x", "1"), model("b", "x", "2"));
        let keyed = |title: &str, key: Option<&str>| ModelDescription { api_key: key.map(Into::into), ..model(title, "x", title) };
        let mut state = ModelsState { models: vec![a.clone(), b.clone()], selected: Some("a".into()), ..Default::default() };
        assert_eq!((state.next(true), state.next(false), state.connected("x", "2")), (Some(&b), Some(&b), Some(&b)));
        assert_eq!((state.connected("", "2"), state.connected("y", "2")), (None, None));
        state.selected = Some("b".into());
        assert_eq!((state.next(true), state.selected_model()), (Some(&a), Some(&b)));
        state.models = vec![keyed("a", Some("")), keyed("b", None), keyed("c", Some("k"))];
        assert_eq!(state.sorted_choices().iter().map(|model| model.title.as_str()).collect::<Vec<_>>(), ["b", "c", "a"]);
        state.models.clear();
        state.by_role = IndexMap::from([(ModelRole::Chat, vec![a.clone()])]);
        assert_eq!(state.choices(), [a]);
        assert_eq!(ModelsState::default().next(true), None);
    }

    #[test]
    fn thinking_can_be_off() {
        let efforts = || ["none", "low", "high"].map(String::from).to_vec();
        for (placeholder, effort, reasoning_efforts, expected) in [
            (true, "high", efforts(), true),
            (true, "none", efforts(), false),
            (true, "None", efforts(), false),
            (true, "none", vec![], true),
            (false, "high", efforts(), false),
        ] {
            let state = ModelsState { thinking_placeholder: placeholder, reasoning_effort: Some(effort.into()), reasoning_efforts, ..Default::default() };
            assert_eq!(state.shows_thinking(), expected, "{effort}");
        }
    }

    #[test]
    fn rows() {
        for (key, current, expected) in [
            ("down", None, Some(0)),
            ("down", Some(2), Some(2)),
            ("up", None, Some(2)),
            ("up", Some(0), Some(0)),
            ("end", Some(0), Some(2)),
            ("home", Some(2), Some(0)),
            ("a", Some(0), None),
        ] {
            assert_eq!(next_row(key, current, 3), expected, "{key}");
        }
        assert_eq!(next_row("down", None, 0), None);
    }
}
