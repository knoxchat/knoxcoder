// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The user's configuration as the views show it.

use knox_types::config::ConfigValidationError;
use knox_types::{AgentProfile, ContextProviderDescription, PolicyAction, SlashCommandDescription};
use serde::{Deserialize, Serialize};

/// The pages of Settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SettingsTab {
    #[default]
    General,
    Models,
    Tools,
    Prompts,
    Rules,
    Department,
}

impl SettingsTab {
    pub const ALL: [Self; 6] = [Self::General, Self::Models, Self::Tools, Self::Prompts, Self::Rules, Self::Department];

    pub fn label_key(self) -> &'static str {
        match self {
            Self::General => "generalSettings",
            Self::Models => "models",
            Self::Tools => "tools",
            Self::Prompts => "prompts",
            Self::Rules => "rules",
            Self::Department => "orgTitle",
        }
    }

    /// A Lucide icon.
    pub fn icon(self) -> &'static str {
        match self {
            Self::General => "settings",
            Self::Models => "cpu",
            Self::Tools => "wrench",
            Self::Prompts => "scroll-text",
            Self::Rules => "square-pen",
            Self::Department => "clipboard-list",
        }
    }
}

/// The model that answers the harness's judgments (`knoxchat.jev.model`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum JevModel {
    #[default]
    Jev,
    Gemini,
}

impl JevModel {
    pub const ALL: [Self; 2] = [Self::Jev, Self::Gemini];

    pub fn id(self) -> &'static str {
        match self {
            Self::Jev => "jev",
            Self::Gemini => "google/gemini-decision-1",
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Self::Jev => "jevModelJev",
            Self::Gemini => "jevModelGemini",
        }
    }

    /// The offered model that a configured id stands for.
    pub fn from_configured(id: &str) -> Self {
        if id.to_lowercase().contains("gemini-decision") { Self::Gemini } else { Self::Jev }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToolbarPosition {
    #[default]
    Top,
    Bottom,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    pub title: String,
    pub body: String,
}

/// The agent policy; `paths` and `commands` as the text of their editors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Policy {
    pub paths: String,
    pub commands: String,
    pub external_directory: PolicyAction,
    pub sandbox_destructive: bool,
}

impl Default for Policy {
    fn default() -> Self {
        Self { paths: String::new(), commands: String::new(), external_directory: PolicyAction::Ask, sandbox_destructive: true }
    }
}

/// A prompt that is being written.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PromptDraft {
    pub name: String,
    pub description: String,
    pub content: String,
    /// The slash command that it replaces.
    pub editing: Option<String>,
}

#[derive(Clone, Debug)]
pub struct SettingsState {
    pub tab: SettingsTab,
    pub profile_id: Option<String>,
    pub errors: Vec<ConfigValidationError>,
    pub slash_commands: Vec<SlashCommandDescription>,
    pub bookmarked_commands: Vec<String>,
    /// Newest first.
    pub recent_commands: Vec<String>,
    pub rules: Vec<Rule>,
    pub context_providers: Vec<ContextProviderDescription>,
    /// The names of the providers that every message uses.
    pub default_context: Vec<String>,
    pub show_session_tabs: bool,
    pub font_size: f64,
    pub code_wrap: bool,
    pub toolbar_position: ToolbarPosition,
    pub show_chat_scrollbar: bool,
    pub auto_name_sessions: bool,
    /// Off shows replies as they came.
    pub render_markdown: bool,
    pub agent_profile: AgentProfile,
    /// 0 = no limit.
    pub agent_max_steps: u32,
    pub agent_doom_loop_threshold: u32,
    pub agent_view_subdirectory_max_files: u32,
    pub jev_enabled: bool,
    pub jev_model: JevModel,
    pub policy: Policy,
    pub prompt_path: String,
    pub prompt_draft: Option<PromptDraft>,
}

impl Default for SettingsState {
    fn default() -> Self {
        Self {
            tab: SettingsTab::default(),
            profile_id: None,
            errors: Vec::new(),
            slash_commands: Vec::new(),
            bookmarked_commands: Vec::new(),
            recent_commands: Vec::new(),
            rules: Vec::new(),
            context_providers: Vec::new(),
            default_context: Vec::new(),
            show_session_tabs: false,
            font_size: 14.,
            code_wrap: false,
            toolbar_position: ToolbarPosition::default(),
            show_chat_scrollbar: false,
            auto_name_sessions: true,
            render_markdown: true,
            agent_profile: AgentProfile::Default,
            agent_max_steps: 0,
            agent_doom_loop_threshold: 3,
            agent_view_subdirectory_max_files: 1000,
            jev_enabled: false,
            jev_model: JevModel::default(),
            policy: Policy::default(),
            prompt_path: String::new(),
            prompt_draft: None,
        }
    }
}

impl SettingsState {
    /// The configuration could not be loaded.
    pub fn is_fatal(&self) -> bool {
        self.errors.iter().any(|error| error.fatal)
    }
}

#[cfg(test)]
mod tests {
    use super::JevModel;

    #[test]
    fn configured_judges() {
        for id in ["google/gemini-decision-1", " Google/Gemini-Decision-1 ", "openrouter/google/gemini-decision-1"] {
            assert_eq!(JevModel::from_configured(id), JevModel::Gemini);
        }
        for id in ["", "jev", "jev-latest", "gpt"] {
            assert_eq!(JevModel::from_configured(id), JevModel::Jev);
        }
    }
}
