// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The configured models, and the catalogs to add one from.

use indexmap::IndexMap;
use knox_types::protocol::oauth::{KnoxOAuthStatus, OpenRouterOAuthStatus};
use knox_types::{ModelDescription, ModelRole};
use serde::{Deserialize, Serialize};

use crate::models::add::Field;
use crate::models::{Capabilities, KnownModel};

/// The roles the UI selects a model for.
pub const ROLES: [ModelRole; 5] = [ModelRole::Chat, ModelRole::Edit, ModelRole::Apply, ModelRole::ViewRead, ModelRole::RealTimeSearch];

/// Whose catalog Settings > Models shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CatalogProvider {
    #[default]
    KnoxChat,
    OpenRouter,
}

/// US dollars per 1000 tokens.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pricing {
    pub prompt_per_1k: f64,
    pub completion_per_1k: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CatalogModel {
    pub title: String,
    pub description: Option<String>,
    /// The model's id.
    pub model: String,
    pub context_length: u64,
    /// Its developer's name.
    pub category: Option<String>,
    pub max_tokens: Option<u64>,
    pub supports_tools: bool,
    pub supports_reasoning: bool,
    pub supports_web_search: bool,
    pub supports_image_output: bool,
    pub modalities: Option<Vec<String>>,
    pub pricing: Option<Pricing>,
    pub supported_parameters: Option<Vec<String>>,
}

#[derive(Clone, Debug, Default)]
pub struct Catalog {
    pub models: Vec<CatalogModel>,
    /// What the provider says its models can do.
    pub known: Vec<KnownModel>,
    pub loading: bool,
}

/// The form that adds a model.
#[derive(Clone, Debug, Default)]
pub struct AddModel {
    pub provider: CatalogProvider,
    /// The role that gets the model. `None` closes the form.
    pub role: Option<ModelRole>,
    /// Chat, Edit and Apply get it together.
    pub bulk: bool,
    pub selected: Option<String>,
    /// The fields the user filled in.
    pub draft: IndexMap<Field, String>,
}

#[derive(Clone, Debug)]
pub struct ModelsState {
    pub models: Vec<ModelDescription>,
    /// Every role has the models it can use.
    pub by_role: IndexMap<ModelRole, Vec<ModelDescription>>,
    pub selected_by_role: IndexMap<ModelRole, String>,
    /// The title of the chat's model.
    pub selected: Option<String>,
    pub web_search_enabled: bool,
    pub web_search_supported: bool,
    pub images_supported: bool,
    pub tools_supported: bool,
    /// The model thinks without showing it, so a placeholder says so.
    pub thinking_placeholder: bool,
    pub reasoning_effort: Option<String>,
    /// What the model accepts; empty = it has no such setting.
    pub reasoning_efforts: Vec<String>,
    pub reasoning_effort_by_model: IndexMap<String, String>,
    pub knox_chat: Catalog,
    pub open_router: Catalog,
    pub open_router_selected: Option<String>,
    /// `None` until it is known.
    pub knox_oauth: Option<KnoxOAuthStatus>,
    pub open_router_oauth: Option<OpenRouterOAuthStatus>,
    pub add: AddModel,
}

impl Default for ModelsState {
    fn default() -> Self {
        Self {
            models: Vec::new(),
            by_role: IndexMap::new(),
            selected_by_role: IndexMap::new(),
            selected: None,
            web_search_enabled: false,
            web_search_supported: false,
            images_supported: false,
            // Until the catalog says otherwise.
            tools_supported: true,
            thinking_placeholder: false,
            reasoning_effort: None,
            reasoning_efforts: Vec::new(),
            reasoning_effort_by_model: IndexMap::new(),
            knox_chat: Catalog::default(),
            open_router: Catalog::default(),
            open_router_selected: None,
            knox_oauth: None,
            open_router_oauth: None,
            add: AddModel::default(),
        }
    }
}

impl ModelsState {
    pub fn title(&self) -> &str {
        self.selected.as_deref().unwrap_or_default()
    }

    pub fn catalog(&self, provider: CatalogProvider) -> &Catalog {
        match provider {
            CatalogProvider::KnoxChat => &self.knox_chat,
            CatalogProvider::OpenRouter => &self.open_router,
        }
    }

    /// What `model` can do. Its own provider's catalog has the first word.
    pub fn capabilities<'a>(&'a self, model: &'a ModelDescription) -> Capabilities<'a> {
        let (knox, router) = (&self.knox_chat.known, &self.open_router.known);
        let (first, second) = if model.provider == "openrouter" { (router, knox) } else { (knox, router) };
        Capabilities::of(model, first.iter().chain(second))
    }
}
