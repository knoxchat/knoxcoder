// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Built-in slash commands and default `@` providers (`knoxGuiInput/commands.ts`). The picker has them even before the
//! config is loaded.

use knox_types::{ContextProviderDescription, ContextProviderType, SlashCommandDescription};

use super::doc::bare_command;
use crate::state::ChatMode;

const EDIT_DISALLOWED_PROVIDERS: [&str; 8] = ["tree", "open", "web", "diff", "folder", "search", "debugger", "repo-map"];

/// KN-304: the built-in commands of the core.
const BUILTIN_COMMANDS: [(&str, &str); 13] = [
    ("autonomous", "Run a multi-step autonomous agent loop with memory integration"),
    ("issue", "Draft a GitHub issue from the current request"),
    ("share", "Export the current conversation"),
    ("cmd", "Generate a shell command"),
    ("http", "Call a configured HTTP endpoint"),
    ("commit", "Generate a commit message from the current diff"),
    ("review", "Review the current file or git diff"),
    ("pr", "Generate a PR description from current branch changes"),
    ("changelog", "Generate a changelog from recent git history"),
    ("skills", "List all loaded skills and their sources"),
    ("init", "Create AGENTS.md from this repository (use --force to overwrite)"),
    ("instructions", "Show loaded rules, AGENTS.md files and skills with their token cost"),
    ("hooks", "Show configured lifecycle hooks and the recent hook audit log"),
];

/// KN-300: the default providers of the core, in the order of the picker.
const DEFAULT_PROVIDERS: [(&str, &str, &str, ContextProviderType); 7] = [
    ("file", "File | Folder", "Files", ContextProviderType::Submenu),
    ("diff", "Git Diff", "Git diff", ContextProviderType::Normal),
    ("problems", "Problems", "Problems", ContextProviderType::Normal),
    ("repo-map", "Repository Structure Map", "Repo map", ContextProviderType::Submenu),
    ("terminal", "Terminal", "Terminal", ContextProviderType::Normal),
    ("memory", "Project Memory", "Project memories", ContextProviderType::Query),
    ("recipe", "Recipe", "Verified recipes", ContextProviderType::Submenu),
];

fn builtin_commands() -> impl Iterator<Item = SlashCommandDescription> {
    BUILTIN_COMMANDS.iter().map(|(name, description)| SlashCommandDescription {
        name: (*name).into(),
        description: (*description).into(),
        ..Default::default()
    })
}

/// The configured providers and the defaults they lack; the defaults come first.
pub fn with_default_providers(providers: &[ContextProviderDescription]) -> Vec<ContextProviderDescription> {
    let configured = |title: &str| providers.iter().rev().find(|provider| provider.title == title).cloned();
    let defaults = DEFAULT_PROVIDERS.iter().map(|(title, display_title, description, kind)| {
        configured(title).unwrap_or_else(|| ContextProviderDescription {
            title: (*title).into(),
            display_title: (*display_title).into(),
            description: (*description).into(),
            render_inline_as: None,
            kind: *kind,
            category: None,
        })
    });
    let mut all: Vec<_> = defaults.collect();
    for provider in providers.iter().filter(|provider| !provider.title.is_empty()) {
        if all.iter().all(|other| other.title != provider.title) {
            all.extend(configured(&provider.title));
        }
    }
    all
}

pub fn with_builtin_commands(commands: &[SlashCommandDescription]) -> Vec<SlashCommandDescription> {
    let missing = builtin_commands().filter(|builtin| commands.iter().all(|command| bare_command(&command.name) != builtin.name));
    commands.iter().cloned().chain(missing).collect()
}

/// `resolveComposerSlashCommand`.
pub fn find_command(name: &str, configured: &[SlashCommandDescription]) -> Option<SlashCommandDescription> {
    let bare = bare_command(name);
    if bare.is_empty() {
        return None;
    }
    let configured = configured.iter().find(|command| bare_command(&command.name) == bare).cloned();
    configured.or_else(|| builtin_commands().find(|command| command.name == bare))
}

/// The key of the composer's placeholder in [`crate::TEXTS`].
pub fn placeholder_key(mode: ChatMode, has_history: bool) -> &'static str {
    match (mode, has_history) {
        (ChatMode::Edit, _) => "describeHowToModifyCode",
        (ChatMode::Agent, false) => "askAnything",
        (ChatMode::Agent, true) => "followUpQuestion",
    }
}

pub fn providers_for_mode(providers: Vec<ContextProviderDescription>, mode: ChatMode) -> Vec<ContextProviderDescription> {
    providers.into_iter().filter(|provider| mode != ChatMode::Edit || !EDIT_DISALLOWED_PROVIDERS.contains(&provider.title.as_str())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider(title: &str, display: &str) -> ContextProviderDescription {
        ContextProviderDescription {
            title: title.into(),
            display_title: display.into(),
            description: String::new(),
            render_inline_as: None,
            kind: ContextProviderType::Normal,
            category: None,
        }
    }

    #[test]
    fn defaults_fill_in_and_keep_their_order() {
        let all = with_default_providers(&[provider("docs", "Docs"), provider("diff", "My diff")]);
        assert_eq!(
            all.iter().map(|provider| provider.title.as_str()).collect::<Vec<_>>(),
            ["file", "diff", "problems", "repo-map", "terminal", "memory", "recipe", "docs"]
        );
        assert_eq!(all[1].display_title, "My diff");
        let edit = providers_for_mode(all, ChatMode::Edit);
        assert!(edit.iter().all(|provider| provider.title != "diff" && provider.title != "repo-map") && edit.len() == 6);
    }

    #[test]
    fn a_configured_command_wins_over_the_builtin() {
        let mine = SlashCommandDescription { name: "/review".into(), description: "Mine".into(), ..Default::default() };
        let all = with_builtin_commands(std::slice::from_ref(&mine));
        assert_eq!((all.len(), all[0].description.as_str()), (BUILTIN_COMMANDS.len(), "Mine"));
        assert_eq!(find_command("review", std::slice::from_ref(&mine)).unwrap().description, "Mine");
        assert_eq!(find_command("/commit", &[mine]).unwrap().name, "commit");
        assert!(find_command("/", &[]).is_none() && find_command("nope", &[]).is_none());
    }
}
