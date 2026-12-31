// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a model can do: as its catalog says, else as the configuration says, else as its name suggests
//! (`knoxGuiModelSupports*`, KN-371).

use indexmap::IndexMap;
use knox_types::ModelDescription;
use serde_json::Value;

use crate::state::models::CatalogModel;

/// Names of models that see images. The list of the core's `autodetect`, and Grok.
const IMAGE_MODELS: [&str; 11] = ["gemini", "gpt-6", "opus-4", "opus-5", "sonnet-4", "sonnet-5", "sonnet", "opus", "haiku", "pixtral", "grok"];

/// The efforts of the documented `reasoning_effort`, lowest first. `max` appears only for models that name it.
pub const DEFAULT_EFFORTS: [&str; 6] = ["none", "minimal", "low", "medium", "high", "xhigh"];
pub const DEFAULT_EFFORT: &str = "medium";

/// Efforts of models whose catalog entry does not list them, with the default. The same as the core's
/// `reasoningEffortOverrides.json`.
const EFFORT_OVERRIDES: [(&str, &[&str], &str); 9] = [
    ("anthropic/claude-haiku-5.5", &["low", "medium", "high"], "high"),
    ("anthropic/claude-sonnet-5.5", &["low", "medium", "high", "max", "xhigh"], "high"),
    ("anthropic/claude-opus-5.5", &["high", "xhigh", "max"], "xhigh"),
    ("anthropic/claude-fable-5.1", &["low", "medium", "high", "max"], "high"),
    ("openai/gpt-6-sol", &["none", "low", "medium", "high", "xhigh"], "none"),
    ("openai/gpt-6-sol-pro", &["none", "low", "medium", "high", "xhigh"], "high"),
    ("openai/gpt-6-luna", &["none", "low", "medium", "high", "xhigh"], "none"),
    ("openai/gpt-5.6-terra", &["none", "low", "medium", "high", "xhigh"], "medium"),
    ("openai/gpt-6.1-sol", &["none", "low", "medium", "high", "xhigh"], "high"),
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KnownReasoning {
    /// `None` = the catalog does not say; empty = the model takes the usual ones.
    pub efforts: Option<Vec<String>>,
    pub default_effort: Option<String>,
    /// The model always thinks, so `none` is no choice.
    pub mandatory: bool,
}

/// What `/v1/models` says of a model.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KnownModel {
    pub id: String,
    /// The same model without its developer's name.
    pub root: Option<String>,
    pub supported_parameters: Option<Vec<String>>,
    pub input_modalities: Option<Vec<String>>,
    pub reasoning: Option<KnownReasoning>,
}

pub(super) fn text(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        other => Some(other.to_string()),
    }
    .filter(|text| !text.is_empty())
}

pub(super) fn list(value: &Value) -> Option<Vec<String>> {
    Some(value.as_array()?.iter().filter_map(text).collect()).filter(|list: &Vec<_>| !list.is_empty())
}

impl KnownModel {
    pub fn parse(raw: &Value) -> Option<Self> {
        let reasoning = raw["reasoning"].as_object().map(|reasoning| KnownReasoning {
            efforts: match reasoning.get("supported_efforts") {
                Some(Value::Null) => Some(Vec::new()),
                efforts => efforts.and_then(list),
            },
            default_effort: reasoning.get("default_effort").and_then(text),
            mandatory: reasoning.get("mandatory") == Some(&Value::Bool(true)),
        });
        Some(Self {
            id: ["id", "model", "name"].iter().find_map(|key| text(&raw[key]))?,
            root: text(&raw["root"]),
            supported_parameters: list(&raw["supported_parameters"]).or_else(|| list(&raw["supportedParameters"])),
            input_modalities: list(&raw["architecture"]["input_modalities"]).or_else(|| list(&raw["input_modalities"])),
            reasoning,
        })
    }
}

impl From<&CatalogModel> for KnownModel {
    fn from(model: &CatalogModel) -> Self {
        Self {
            id: model.model.clone(),
            supported_parameters: model.supported_parameters.clone().or_else(|| model.supports_tools.then(|| vec!["tools".into()])),
            input_modalities: model.modalities.clone(),
            ..Self::default()
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Efforts {
    /// Lowest first.
    pub allowed: Vec<String>,
    pub default: String,
}

#[derive(Clone, Copy, Debug)]
pub struct Capabilities<'a> {
    model: &'a ModelDescription,
    known: Option<&'a KnownModel>,
}

fn names(model: &ModelDescription) -> impl Iterator<Item = &str> {
    [model.model.as_str(), model.title.as_str()].into_iter().filter(|name| !name.is_empty())
}

fn has(parameters: Option<&Vec<String>>, names: &[&str]) -> bool {
    parameters.is_some_and(|parameters| parameters.iter().any(|parameter| names.contains(&parameter.as_str())))
}

fn thinks(parameters: Option<&Vec<String>>) -> bool {
    has(parameters, &["reasoning", "reasoning_effort", "include_reasoning"])
}

impl<'a> Capabilities<'a> {
    /// `known`: the catalog, which is empty until it was fetched.
    pub fn of(model: &'a ModelDescription, known: impl IntoIterator<Item = &'a KnownModel, IntoIter: Clone>) -> Self {
        let entries = known.into_iter();
        let known = names(model).find_map(|name| entries.clone().find(|entry| entry.id == name || entry.root.as_deref() == Some(name)));
        Self { model, known }
    }

    pub fn images(self) -> bool {
        let provider = self.model.provider.to_lowercase();
        let is_knox = matches!(provider.as_str(), "knoxchat" | "");
        if let Some(modalities) = self.known.and_then(|known| known.input_modalities.as_ref()).filter(|_| is_knox) {
            return modalities.iter().any(|modality| modality == "image");
        }
        let configured = self.model.capabilities.as_ref().and_then(|capabilities| capabilities.upload_image);
        configured.unwrap_or_else(|| is_knox && IMAGE_MODELS.iter().any(|hint| names(self.model).any(|name| name.to_lowercase().contains(hint))))
    }

    pub fn web_search(self) -> bool {
        has(self.model.supported_parameters.as_ref(), &["web_search", "web_search_options"])
            || self.model.capabilities.as_ref().and_then(|capabilities| capabilities.web_search) == Some(true)
    }

    /// `None` = nothing says so yet, and the chat keeps what it assumed. The provider's name says nothing.
    pub fn tools(self) -> Option<bool> {
        const TOOLS: [&str; 2] = ["tools", "tool_choice"];
        if let Some(known) = self.known {
            return Some(has(known.supported_parameters.as_ref(), &TOOLS));
        }
        if has(self.model.supported_parameters.as_ref(), &TOOLS) {
            return Some(true);
        }
        self.model.capabilities.as_ref()?.tools
    }

    pub fn reasoning(self) -> bool {
        if let Some(known) = self.known {
            return thinks(known.supported_parameters.as_ref());
        }
        thinks(self.model.supported_parameters.as_ref()) || self.model.capabilities.as_ref().and_then(|capabilities| capabilities.reasoning) == Some(true)
    }

    /// The model may think before it writes, so the chat says that it does.
    pub fn thinking_placeholder(self) -> bool {
        self.efforts().is_some() || self.reasoning()
    }

    /// `None` = the effort of this model cannot be set.
    pub fn efforts(self) -> Option<Efforts> {
        let reasoning = self.known.and_then(|known| known.reasoning.as_ref());
        let usual = || DEFAULT_EFFORTS.map(String::from).to_vec();
        if let Some((reasoning, efforts)) = reasoning.and_then(|reasoning| Some((reasoning, reasoning.efforts.as_ref()?))) {
            let mut allowed = if efforts.is_empty() { usual() } else { efforts.clone() };
            allowed.retain(|effort| !reasoning.mandatory || effort != "none");
            let listed = |effort: &str| allowed.iter().any(|allowed| allowed == effort).then(|| effort.to_string());
            let default = reasoning.default_effort.as_deref().and_then(listed).or_else(|| listed(DEFAULT_EFFORT)).or_else(|| allowed.first().cloned())?;
            return Some(Efforts { allowed, default });
        }
        const EFFORT: [&str; 2] = ["reasoning_effort", "reasoningEffort"];
        if !has(self.model.supported_parameters.as_ref(), &EFFORT) && !has(self.known.and_then(|known| known.supported_parameters.as_ref()), &EFFORT) {
            return None;
        }
        let ids = names(self.model).chain(self.known.iter().flat_map(|known| [Some(known.id.as_str()), known.root.as_deref()]).flatten());
        let listed = ids.map(|id| reasoning_id(id, &self.model.provider)).find_map(|id| EFFORT_OVERRIDES.iter().find(|(model, ..)| *model == id));
        Some(match listed {
            Some((_, allowed, default)) => Efforts { allowed: allowed.iter().map(ToString::to_string).collect(), default: default.to_string() },
            None => Efforts { allowed: usual(), default: DEFAULT_EFFORT.into() },
        })
    }

    /// The effort the user chose for the model, else its default. `last` is the one choice that 1.x kept for all models.
    pub fn effort(self, chosen: &IndexMap<String, String>, last: Option<&str>) -> Option<String> {
        let efforts = self.efforts()?;
        let allowed = |effort: &&str| efforts.allowed.iter().any(|allowed| allowed == effort);
        let sticky = effort_keys(self.model).iter().find_map(|key| chosen.get(key).map(String::as_str).filter(allowed));
        let last = last.filter(|_| chosen.is_empty()).filter(allowed);
        Some(sticky.or(last).unwrap_or(&efforts.default).to_string())
    }
}

/// `provider/model`, in lower case.
fn reasoning_id(id: &str, provider: &str) -> String {
    let (id, provider) = (id.trim().to_lowercase(), provider.trim().to_lowercase());
    if id.is_empty() || id.contains('/') {
        id
    } else if id.starts_with("gpt-") || provider == "openai" {
        format!("openai/{id}")
    } else if id.starts_with("claude-") || provider == "anthropic" {
        format!("anthropic/{id}")
    } else {
        id
    }
}

/// The keys under which the chosen effort of a model is saved (`getReasoningModelKeys`).
pub fn effort_keys(model: &ModelDescription) -> Vec<String> {
    let mut keys = Vec::new();
    for name in names(model).flat_map(|name| [reasoning_id(name, &model.provider), name.to_string()]) {
        if !keys.contains(&name) {
            keys.push(name);
        }
    }
    keys
}

#[cfg(test)]
mod tests {
    use knox_types::ModelCapability;
    use serde_json::json;

    use super::*;

    fn model(title: &str, provider: &str, model: &str) -> ModelDescription {
        ModelDescription { title: title.into(), provider: provider.into(), model: model.into(), ..Default::default() }
    }

    fn with(model: ModelDescription, parameters: &[&str]) -> ModelDescription {
        ModelDescription { supported_parameters: Some(parameters.iter().map(ToString::to_string).collect()), ..model }
    }

    fn capable(model: ModelDescription, capabilities: ModelCapability) -> ModelDescription {
        ModelDescription { capabilities: Some(capabilities), ..model }
    }

    fn known(raw: Value) -> Vec<KnownModel> {
        raw.as_array().unwrap().iter().filter_map(KnownModel::parse).collect()
    }

    #[test]
    fn images_and_web_search() {
        let upload = |upload_image| ModelCapability { upload_image: Some(upload_image), ..Default::default() };
        for (model, expected) in [
            (model("SpaceXAI: Grok 4.7", "knoxchat", "spacexai/grok-4.7"), true),
            (capable(model("GPT-4o", "openai", "gpt-4o"), upload(true)), true),
            (capable(model("hidden", "openai", "gpt-4o"), upload(false)), false),
            (model("local llama", "ollama", "llama3"), false),
        ] {
            assert_eq!(Capabilities::of(&model, &[]).images(), expected, "{}", model.title);
        }
        assert!(Capabilities::of(&with(model("search", "", ""), &["web_search"]), &[]).web_search());
        let no = ModelCapability { web_search: Some(false), ..Default::default() };
        assert!(!Capabilities::of(&capable(model("no", "", ""), no), &[]).web_search());
    }

    #[test]
    fn tools_as_the_catalog_says() {
        let chat = || model("chat", "knoxchat", "");
        let tools = |tools| ModelCapability { tools: Some(tools), ..Default::default() };
        let grok = model("SpaceXAI: Grok 4.7", "knoxchat", "spacexai/grok-4.7");
        let list = known(json!([
            {"id": "spacexai/grok-4.7", "root": "grok-4.7", "supported_parameters": ["tools"]}, {"id": "chat-only", "supportedParameters": ["temperature"]}, {"x": 1},
        ]));
        assert_eq!(list.len(), 2);
        for (model, known, expected) in [
            (chat(), &[][..], None),
            (capable(chat(), tools(false)), &[], Some(false)),
            (capable(chat(), tools(true)), &[], Some(true)),
            (with(chat(), &["tool_choice"]), &[], Some(true)),
            (with(chat(), &["temperature"]), &[], None),
            (grok.clone(), &[], None),
            (grok, &list, Some(true)),
            (model("Grok", "knoxchat", "grok-4.7"), &list, Some(true)),
            (capable(model("chat-only", "knoxchat", "chat-only"), tools(true)), &list, Some(false)),
            (model("GPT-4o", "openai", "gpt-4o"), &list, None),
            (capable(model("Claude", "anthropic", "claude-sonnet-4"), tools(true)), &list, Some(true)),
        ] {
            assert_eq!(Capabilities::of(&model, known).tools(), expected, "{}", model.title);
        }
    }

    #[test]
    fn thinking() {
        let reasoning = ModelCapability { reasoning: Some(true), ..Default::default() };
        assert!(Capabilities::of(&with(model("a", "x", "a"), &["include_reasoning"]), &[]).reasoning());
        assert!(Capabilities::of(&capable(model("b", "x", "b"), reasoning), &[]).reasoning());
        assert!(Capabilities::of(&with(model("c", "x", "c"), &["reasoning_effort"]), &[]).thinking_placeholder());
        assert!(!Capabilities::of(&model("d", "x", "d"), &[]).thinking_placeholder());
    }

    #[test]
    fn efforts() {
        let grok = with(model("Grok", "", ""), &["reasoning_effort"]);
        let none = IndexMap::new();
        let usual = Efforts { allowed: DEFAULT_EFFORTS.map(String::from).to_vec(), default: "medium".into() };
        assert_eq!(Capabilities::of(&grok, &[]).efforts(), Some(usual.clone()));
        assert_eq!(Capabilities::of(&with(model("Grok", "", ""), &["reasoningEffort"]), &[]).efforts(), Some(usual.clone()));
        assert_eq!(Capabilities::of(&model("plain", "", ""), &[]).efforts(), None);
        assert_eq!(Capabilities::of(&grok, &[]).effort(&none, None).as_deref(), Some("medium"));
        assert_eq!(Capabilities::of(&grok, &[]).effort(&IndexMap::from([("Grok".into(), "high".into())]), Some("low")).as_deref(), Some("high"));
        let opus = with(model("Opus", "", "anthropic/claude-opus-5.5"), &["reasoning_effort"]);
        assert_eq!(Capabilities::of(&opus, &[]).effort(&none, Some("max")).as_deref(), Some("max"));
        let sonnet = with(model("Claude", "anthropic", "claude-sonnet-5.5"), &["reasoning_effort"]);
        assert_eq!(Capabilities::of(&sonnet, &[]).efforts().unwrap().allowed, ["low", "medium", "high", "max", "xhigh"]);
        assert_eq!(effort_keys(&sonnet), ["anthropic/claude-sonnet-5.5", "claude-sonnet-5.5", "anthropic/claude", "Claude"]);

        let list = known(json!([
            {"id": "z-ai/glm-5.3-flash", "architecture": {"input_modalities": ["text", "image"]}, "supported_parameters": ["reasoning_effort"],
                "reasoning": {"supported_efforts": ["minimal", "low", "medium", "high"], "default_effort": "minimal"}},
            {"id": "always", "reasoning": {"supported_efforts": null, "mandatory": true, "default_effort": "none"}},
        ]));
        let glm = model("Z.ai: GLM 5.3 Flash", "knoxchat", "z-ai/glm-5.3-flash");
        let glm = Capabilities::of(&glm, &list);
        assert!(glm.images());
        assert_eq!(glm.efforts().unwrap(), Efforts { allowed: ["minimal", "low", "medium", "high"].map(String::from).to_vec(), default: "minimal".into() });
        assert_eq!(glm.effort(&none, None).as_deref(), Some("minimal"));
        assert_eq!(Capabilities::of(&model("always", "", ""), &list).efforts(), Some(Efforts { allowed: usual.allowed[1..].to_vec(), ..usual }));
    }
}
