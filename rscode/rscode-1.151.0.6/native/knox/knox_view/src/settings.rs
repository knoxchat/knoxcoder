// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the pages and panels of the settings show: prompts, rules, the agent's profile and its policy.

use knox_types::config::ConfigValidationError;
use knox_types::{AgentPolicy, AgentProfile, PolicyRule, SlashCommandDescription, VerifyMode};
use knox_util::js;
use serde_json::{Map, Value, json};

use crate::input::slash::is_bookmarked;
use crate::state::PanelsState;
use crate::state::settings::{Policy, PromptDraft, Rule};

/// What a profile sets when the configuration does not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProfileDefaults {
    /// 0 = no limit.
    pub max_steps: u32,
    pub doom_loop_threshold: u32,
    pub verify_mode: VerifyMode,
    pub verify_command: &'static str,
}

pub const PROFILES: [AgentProfile; 4] = [AgentProfile::Default, AgentProfile::Rust, AgentProfile::Systems, AgentProfile::Auto];

/// `Auto` starts as the default profile.
pub fn profile_defaults(profile: AgentProfile) -> ProfileDefaults {
    let (doom_loop_threshold, verify_mode, verify_command) = match profile {
        AgentProfile::Default | AgentProfile::Auto => (3, VerifyMode::Diagnostics, ""),
        AgentProfile::Rust => (4, VerifyMode::Command, "cargo check --workspace --all-targets"),
        AgentProfile::Systems => (5, VerifyMode::Command, "make"),
    };
    ProfileDefaults { max_steps: 0, doom_loop_threshold, verify_mode, verify_command }
}

/// The shared configuration that choosing a profile writes.
pub fn profile_config(profile: AgentProfile) -> Map<String, Value> {
    let mut values = Map::from_iter([("agentProfile".to_string(), json!(profile))]);
    if profile != AgentProfile::Auto {
        let defaults = profile_defaults(profile);
        values.insert("agentDoomLoopThreshold".into(), json!(defaults.doom_loop_threshold));
        values.insert("agentVerifyMode".into(), json!(defaults.verify_mode));
        values.insert("agentVerifyCommand".into(), json!(defaults.verify_command));
    }
    values
}

/// What the editors of the policy show while it has no rules.
pub const DEFAULT_POLICY_PATHS: &str = "deny ~/.ssh/**\ndeny ~/.gnupg/**\ndeny ~/.aws/**";
pub const DEFAULT_POLICY_COMMANDS: &str = "deny rm -rf *\ndeny rm -fr *";

/// One `deny ~/.ssh/**` in a line.
fn policy_lines(rules: Option<&[PolicyRule]>) -> Option<String> {
    let line = |rule: &PolicyRule| Some(format!("{} {}", json!(rule.action).as_str()?, rule.pattern));
    let lines: Vec<_> = rules?.iter().filter(|rule| !rule.pattern.is_empty()).filter_map(line).collect();
    Some(lines.join("\n")).filter(|lines| !lines.is_empty())
}

impl Policy {
    /// What the configuration sets; the rest stays.
    pub fn update(&mut self, policy: Option<&AgentPolicy>) {
        let Some(policy) = policy else { return self.sandbox_destructive = true };
        if let Some(paths) = policy_lines(policy.paths.as_deref()) {
            self.paths = paths;
        }
        if let Some(commands) = policy_lines(policy.commands.as_deref()) {
            self.commands = commands;
        }
        self.external_directory = policy.external_directory.unwrap_or(self.external_directory);
        self.sandbox_destructive = policy.sandbox_destructive != Some(false);
    }

    pub fn paths_text(&self) -> &str {
        if self.paths.is_empty() { DEFAULT_POLICY_PATHS } else { &self.paths }
    }

    pub fn commands_text(&self) -> &str {
        if self.commands.is_empty() { DEFAULT_POLICY_COMMANDS } else { &self.commands }
    }
}

/// The rules of the configuration; its empty ones are not shown.
pub fn rules(bodies: &[String]) -> Vec<Rule> {
    let rule = |(index, body): (usize, &String)| Rule { title: format!("Rule {}", index + 1), body: body.clone() };
    bodies.iter().enumerate().filter(|(_, body)| !body.is_empty()).map(rule).collect()
}

/// The prompts of the page, the marked ones first.
pub fn sorted_prompts<'a>(commands: &'a [SlashCommandDescription], bookmarked: &[String]) -> Vec<&'a SlashCommandDescription> {
    let mut commands: Vec<_> = commands.iter().collect();
    commands.sort_by_key(|command| !is_bookmarked(bookmarked, &command.name));
    commands
}

/// The errors that stop the configuration come first.
pub fn sorted_errors(errors: &[ConfigValidationError]) -> Vec<&ConfigValidationError> {
    let mut errors: Vec<_> = errors.iter().collect();
    errors.sort_by_key(|error| !error.fatal);
    errors
}

/// The name of a command with its slash.
pub fn command_name(name: &str) -> String {
    match js::trim(name) {
        "" => String::new(),
        name if name.starts_with('/') => name.into(),
        name => format!("/{name}"),
    }
}

impl PromptDraft {
    pub fn of(command: &SlashCommandDescription) -> Self {
        Self {
            name: command.name.clone(),
            description: command.description.clone(),
            content: command.prompt.clone().unwrap_or_default(),
            editing: Some(command.name.clone()),
        }
    }

    pub fn is_valid(&self) -> bool {
        [&self.name, &self.description, &self.content].iter().all(|text| !js::trim(text).is_empty())
    }
}

impl PanelsState {
    /// The files chosen on the page of pending changes, and the changes in all of them.
    pub fn pending_totals(&self) -> (usize, usize) {
        let selected = self.pending_files.iter().filter(|file| file.selected).count();
        (selected, self.pending_files.iter().map(|file| file.num_diffs as usize).sum())
    }
}

#[cfg(test)]
mod tests {
    use knox_types::PolicyAction;

    use super::*;

    #[test]
    fn profiles() {
        let expected = json!({
            "agentProfile": "rust", "agentDoomLoopThreshold": 4, "agentVerifyMode": "command", "agentVerifyCommand": "cargo check --workspace --all-targets",
        });
        assert_eq!(Value::Object(profile_config(AgentProfile::Rust)), expected);
        assert_eq!(Value::Object(profile_config(AgentProfile::Auto)), json!({"agentProfile": "auto"}));
        assert_eq!(PROFILES.map(|profile| profile_defaults(profile).doom_loop_threshold), [3, 4, 5, 3]);
        assert_eq!(PROFILES.map(|profile| profile_defaults(profile).max_steps), [0; 4]);
    }

    #[test]
    fn policies() {
        let mut policy = Policy::default();
        assert_eq!((policy.paths_text(), policy.commands_text()), (DEFAULT_POLICY_PATHS, DEFAULT_POLICY_COMMANDS));
        let rule = |pattern: &str| PolicyRule { pattern: pattern.into(), action: PolicyAction::Deny };
        policy.update(Some(&AgentPolicy { paths: Some(vec![rule("~/.ssh/**"), rule("")]), sandbox_destructive: Some(false), ..Default::default() }));
        assert_eq!((policy.paths_text(), policy.commands_text()), ("deny ~/.ssh/**", DEFAULT_POLICY_COMMANDS));
        assert_eq!((policy.external_directory, policy.sandbox_destructive), (PolicyAction::Ask, false));
        policy.update(None);
        assert_eq!((policy.paths.as_str(), policy.sandbox_destructive), ("deny ~/.ssh/**", true));
    }

    #[test]
    fn prompts_rules_and_errors() {
        let command = |name: &str| SlashCommandDescription { name: name.into(), description: "d".into(), prompt: Some("p".into()), params: None };
        let names = |commands: &[SlashCommandDescription], marked: &str| {
            sorted_prompts(commands, &[marked.into()]).iter().map(|it| it.name.clone()).collect::<Vec<_>>()
        };
        assert_eq!(names(&[command("share"), command("commit")], "commit"), ["commit", "share"]);
        assert_eq!(names(&[command("a"), command("/b")], "b"), ["/b", "a"]);
        assert_eq!(["commit", "/share", " "].map(command_name), ["/commit", "/share", ""]);
        let draft = PromptDraft::of(&command("/x"));
        assert!(draft.is_valid() && draft.editing.is_some() && !PromptDraft::default().is_valid());
        let rules = rules(&["be brief".into(), String::new(), "be kind".into()]);
        assert_eq!(rules.iter().map(|rule| rule.title.as_str()).collect::<Vec<_>>(), ["Rule 1", "Rule 3"]);
        let error = |fatal, message: &str| ConfigValidationError { fatal, message: message.into() };
        assert_eq!(sorted_errors(&[error(false, "w"), error(true, "f")]).iter().map(|error| error.fatal).collect::<Vec<_>>(), [true, false]);
    }
}
