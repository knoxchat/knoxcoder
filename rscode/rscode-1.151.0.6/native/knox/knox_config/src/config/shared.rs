// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The settings of the settings form. They lie over `config.yaml`, under `sharedConfig` in `globalContext.json`.

use crate::policy::parse_policy_lines;
use crate::schema::{Schema, integer, number, optional, string};
use knox_types::{AgentProfile, PolicyAction, UiKnoxConfig, VerifyMode};
use knox_util::global_context;
use knox_util::i18n::t;
use knox_util::log::Logger;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::sync::LazyLock;

const LOG: Logger = Logger("SharedConfig");
const KEY: &str = "sharedConfig";

pub(super) static SHAPE: LazyLock<Schema> = LazyLock::new(|| {
    Schema::Object(vec![
        optional("disableSessionTitles", Schema::Boolean),
        optional("promptPath", string()),
        optional("agentMaxSteps", integer(0, 1000)),
        optional("agentDoomLoopThreshold", integer(0, 20)),
        optional("agentViewSubdirectoryMaxFiles", integer(50, 20_000)),
        optional("agentProfile", Schema::OneOf(&["default", "systems", "rust", "auto"])),
        optional("agentVerifyCommand", string()),
        optional("agentVerifyMode", Schema::OneOf(&["diagnostics", "command", "off"])),
        optional("agentVerifyMaxIterations", integer(1, 20)),
        optional("agentPolicyPaths", string()),
        optional("agentPolicyCommands", string()),
        optional("agentPolicyExternalDirectory", Schema::OneOf(&["deny", "ask", "allow"])),
        optional("agentPolicySandboxDestructive", Schema::Boolean),
        optional("jevEnabled", Schema::Boolean),
        optional("jevModel", Schema::OneOf(&["jev", "google/gemini-decision-1"])),
        optional("showSessionTabs", Schema::Boolean),
        optional("codeBlockToolbarPosition", Schema::OneOf(&["top", "bottom"])),
        optional("fontSize", number()),
        optional("codeWrap", Schema::Boolean),
        optional("displayRawMarkdown", Schema::Boolean),
        optional("showChatScrollbar", Schema::Boolean),
    ])
});

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SharedConfig {
    pub disable_session_titles: Option<bool>,
    pub prompt_path: Option<String>,
    /// Tool rounds per turn; 0 = unlimited.
    pub agent_max_steps: Option<u32>,
    /// Identical calls before a summary turn; 0 = off.
    pub agent_doom_loop_threshold: Option<u32>,
    pub agent_view_subdirectory_max_files: Option<u32>,
    /// HL-12.
    pub agent_profile: Option<AgentProfile>,
    /// Checks the code after edits (HL-07). Empty = the diagnostics of the editor.
    pub agent_verify_command: Option<String>,
    pub agent_verify_mode: Option<VerifyMode>,
    pub agent_verify_max_iterations: Option<u32>,
    /// Lines such as `deny ~/.ssh/**`.
    pub agent_policy_paths: Option<String>,
    /// Lines such as `ask git *`.
    pub agent_policy_commands: Option<String>,
    pub agent_policy_external_directory: Option<PolicyAction>,
    pub agent_policy_sandbox_destructive: Option<bool>,
    pub jev_enabled: Option<bool>,
    pub jev_model: Option<String>,
    pub show_session_tabs: Option<bool>,
    pub code_block_toolbar_position: Option<String>,
    pub font_size: Option<f64>,
    pub code_wrap: Option<bool>,
    pub display_raw_markdown: Option<bool>,
    pub show_chat_scrollbar: Option<bool>,
}

/// The saved settings as JSON. Damaged ones are replaced; only what matters for privacy is kept.
fn read() -> Map<String, Value> {
    let saved = global_context::get(KEY).filter(|saved| !saved.is_null()).unwrap_or_else(|| Map::new().into());
    match SHAPE.parse(&saved) {
        Ok(Value::Object(config)) => config,
        result => {
            LOG.error(format_args!("{} {}", t("failedToLoadSharedConfig"), result.err().map(|issues| issues.to_string()).unwrap_or_default()));
            let mut kept = Map::new();
            if let Some(Value::Bool(disabled)) = saved.get("disableSessionTitles") {
                kept.insert("disableSessionTitles".into(), (*disabled).into());
            }
            global_context::update(KEY, kept.clone().into());
            kept
        }
    }
}

pub fn get() -> SharedConfig {
    serde_json::from_value(read().into()).unwrap_or_default()
}

/// Changes some settings and returns all of them. A value that does not fit is left out: it would make the next start drop everything.
pub fn update(values: &Map<String, Value>) -> Map<String, Value> {
    let mut config = read();
    for (key, value) in values {
        let one: Map<String, Value> = [(key.clone(), value.clone())].into_iter().collect();
        match SHAPE.parse(&one.into()) {
            Ok(Value::Object(valid)) => config.extend(valid),
            Ok(_) => {}
            Err(issues) => LOG.warn(format_args!("{key} was not saved: {issues}")),
        }
    }
    global_context::update(KEY, config.clone().into());
    config
}

/// Lays the settings over a config.
pub fn apply(shared: SharedConfig, config: &mut UiKnoxConfig) {
    fn set<T>(target: &mut Option<T>, value: Option<T>) {
        if value.is_some() {
            *target = value;
        }
    }
    set(&mut config.disable_session_titles, shared.disable_session_titles);
    let ui = config.ui.get_or_insert_default();
    set(&mut ui.code_block_toolbar_position, shared.code_block_toolbar_position);
    set(&mut ui.font_size, shared.font_size);
    set(&mut ui.code_wrap, shared.code_wrap);
    set(&mut ui.display_raw_markdown, shared.display_raw_markdown);
    set(&mut ui.show_chat_scrollbar, shared.show_chat_scrollbar);
    set(&mut ui.show_session_tabs, shared.show_session_tabs);

    let agent = config.experimental.get_or_insert_default();
    set(&mut agent.prompt_path, shared.prompt_path);
    set(&mut agent.agent_max_steps, shared.agent_max_steps);
    set(&mut agent.agent_doom_loop_threshold, shared.agent_doom_loop_threshold);
    set(&mut agent.agent_view_subdirectory_max_files, shared.agent_view_subdirectory_max_files);
    set(&mut agent.agent_profile, shared.agent_profile);
    set(&mut agent.agent_verify_command, shared.agent_verify_command);
    set(&mut agent.agent_verify_mode, shared.agent_verify_mode);
    set(&mut agent.agent_verify_max_iterations, shared.agent_verify_max_iterations);

    let mut policy = agent.agent_policy.clone().unwrap_or_default();
    set(&mut policy.paths, shared.agent_policy_paths.as_deref().map(parse_policy_lines));
    set(&mut policy.commands, shared.agent_policy_commands.as_deref().map(parse_policy_lines));
    set(&mut policy.external_directory, shared.agent_policy_external_directory);
    set(&mut policy.sandbox_destructive, shared.agent_policy_sandbox_destructive);
    if policy != agent.agent_policy.clone().unwrap_or_default() {
        agent.agent_policy = Some(policy);
    }
    if shared.jev_enabled.is_some() || shared.jev_model.is_some() {
        let jev = agent.jev.get_or_insert_default();
        set(&mut jev.enabled, shared.jev_enabled);
        set(&mut jev.model, shared.jev_model);
    }
}
