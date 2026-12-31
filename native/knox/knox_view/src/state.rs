// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a Knox view shows (`IKnoxGuiState`), in one struct per area. The controller changes it, the window draws it.

pub mod chat;
pub mod checkpoints;
pub mod composer;
pub mod history;
pub mod memory;
pub mod models;
pub mod org;
pub mod panels;
pub mod recipes;
pub mod sessions;
pub mod settings;
pub mod tools;

pub use chat::ChatState;
pub use checkpoints::CheckpointsState;
pub use composer::{CodeToEdit, ComposerState, EditState, Image, Picker, PickerKind, Submenu, Target};
pub use history::{AskQuestion, AttachedContext, History, HistoryItem, ToolCall, ToolOutputItem};
pub use memory::MemoryState;
pub use models::ModelsState;
pub use org::OrgState;
pub use panels::PanelsState;
pub use recipes::RecipesState;
pub use sessions::{HistorySession, SessionTab, SessionsState, Tabs};
pub use settings::{SettingsState, SettingsTab};
pub use tools::ToolsState;

use knox_util::i18n::Language;
use serde::{Deserialize, Serialize};

/// The session is Agent; Edit (Ctrl+I) is a detour that returns to it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatMode {
    /// 1.x saved `chat` too.
    #[default]
    #[serde(alias = "chat")]
    Agent,
    Edit,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Route {
    #[default]
    Chat,
    History,
    Stats,
    Config,
    ConfigError,
    AddModel,
    AddModelProvider,
    BatchDiff,
    Memory,
    CheckpointGraph,
    Department,
}

const PROVIDER_PATH: &str = "/addModel/provider/";

impl Route {
    pub fn from_path(path: &str) -> Self {
        match path {
            "/history" => Self::History,
            "/stats" => Self::Stats,
            "/config" => Self::Config,
            "/config-error" => Self::ConfigError,
            "/addModel" => Self::AddModel,
            "/batch-diff" => Self::BatchDiff,
            "/memory" => Self::Memory,
            "/checkpoint-graph" => Self::CheckpointGraph,
            "/department" => Self::Department,
            _ if path.starts_with(PROVIDER_PATH) => Self::AddModelProvider,
            _ => Self::Chat,
        }
    }

    pub fn path(self) -> &'static str {
        match self {
            Self::Chat => "/",
            Self::History => "/history",
            Self::Stats => "/stats",
            Self::Config => "/config",
            Self::ConfigError => "/config-error",
            Self::AddModel => "/addModel",
            Self::AddModelProvider => "/addModel/provider",
            Self::BatchDiff => "/batch-diff",
            Self::Memory => "/memory",
            Self::CheckpointGraph => "/checkpoint-graph",
            Self::Department => "/department",
        }
    }
}

/// A panel above the composer ("lump").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Overlay {
    Models,
    Rules,
    Prompts,
    Context,
    Tools,
    History,
    Settings,
}

#[derive(Clone, Debug, Default)]
pub struct State {
    pub route: Route,
    /// Set in every view but the chat. It pins the route, so that nothing the chat does can take the view away.
    pub locked_route: Option<Route>,
    pub overlay: Option<Overlay>,
    /// The provider of [`Route::AddModelProvider`].
    pub provider_name: Option<String>,
    pub language: Language,
    /// The first load is over.
    pub setup_complete: bool,
    pub chat: ChatState,
    pub composer: ComposerState,
    pub edit: EditState,
    pub sessions: SessionsState,
    pub settings: SettingsState,
    pub models: ModelsState,
    pub tools: ToolsState,
    pub panels: PanelsState,
    pub recipes: RecipesState,
    pub memory: MemoryState,
    pub checkpoints: CheckpointsState,
    pub org: OrgState,
}

impl State {
    /// A view of its own, that is not the chat.
    pub fn is_dedicated(&self) -> bool {
        self.locked_route.is_some()
    }

    pub fn lock(&mut self, route: Route) {
        (self.route, self.locked_route, self.overlay) = (route, Some(route), None);
    }

    /// Puts the pinned route back.
    pub fn enforce_lock(&mut self) {
        if let Some(route) = self.locked_route {
            (self.route, self.overlay) = (route, None);
        }
    }

    /// `toggle` closes what is open already. The history opens above the chat, not in its place.
    pub fn navigate(&mut self, path: &str, toggle: bool) {
        if self.is_dedicated() {
            return;
        }
        let route = Route::from_path(path);
        if route == Route::History {
            let is_open = self.overlay == Some(Overlay::History);
            (self.route, self.overlay) = (Route::Chat, (!(toggle && is_open)).then_some(Overlay::History));
        } else if toggle && route == self.route && path != "/" {
            (self.route, self.overlay) = (Route::Chat, None);
        } else {
            (self.route, self.overlay) = (route, None);
            self.provider_name = path.strip_prefix(PROVIDER_PATH).map(Into::into);
        }
    }

    /// Opens `overlay`, or closes it when it is open.
    pub fn toggle_overlay(&mut self, overlay: Option<Overlay>) {
        if !self.is_dedicated() {
            (self.route, self.overlay) = (Route::Chat, overlay.filter(|_| self.overlay != overlay));
        }
    }

    /// An empty chat with the id `session_id`.
    pub fn new_session(&mut self, session_id: String) {
        (self.route, self.overlay) = (Route::Chat, None);
        self.chat.reset(session_id);
        self.recipes.leave_chat();
        self.composer.reset();
        self.edit = EditState::default();
        self.tools.session_allowlist.clear();
        self.enforce_lock();
    }

    /// The session's tab, with `title` unless that is empty.
    pub fn sync_tab(&mut self, session_id: &str, title: &str) {
        self.sessions.tabs.sync(session_id, title, knox_util::crypto::uuid());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation() {
        let mut state = State::default();
        state.navigate("/history", false);
        assert_eq!((state.route, state.overlay), (Route::Chat, Some(Overlay::History)));
        state.navigate("/history", false);
        assert_eq!(state.overlay, Some(Overlay::History));
        state.navigate("/history", true);
        assert_eq!(state.overlay, None);
        state.navigate("/stats", true);
        assert_eq!(state.route, Route::Stats);
        state.navigate("/stats", true);
        assert_eq!(state.route, Route::Chat);
        state.navigate("/addModel/provider/openrouter", false);
        assert_eq!((state.route, state.provider_name.as_deref()), (Route::AddModelProvider, Some("openrouter")));
        state.navigate("/nowhere", false);
        assert_eq!((state.route, state.provider_name), (Route::Chat, None));
        for route in [Route::Chat, Route::History, Route::Config, Route::ConfigError, Route::AddModel, Route::BatchDiff, Route::Department] {
            assert_eq!(Route::from_path(route.path()), route);
        }
    }

    #[test]
    fn a_view_of_its_own_keeps_its_route() {
        let mut state = State::default();
        state.lock(Route::Memory);
        state.navigate("/stats", false);
        state.toggle_overlay(Some(Overlay::Models));
        assert_eq!((state.route, state.overlay), (Route::Memory, None));
        state.new_session("s".into());
        assert_eq!((state.route, state.chat.session_id.as_str()), (Route::Memory, "s"));
    }
}
