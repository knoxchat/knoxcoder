// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The agent's tools and what each may do.

use indexmap::IndexMap;
use knox_types::{Tool, ToolSetting};

#[derive(Clone, Debug, Default)]
pub struct ToolsState {
    pub tools: Vec<Tool>,
    pub settings: IndexMap<String, ToolSetting>,
    pub excluded_groups: Vec<String>,
    /// "Always" on a permission card, until the session ends.
    pub session_allowlist: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolPreset {
    /// Asks for everything but reads.
    Safe,
    /// Runs everything.
    Yolo,
}

/// What [`ToolPreset::Safe`] runs without asking (`READ_WITHOUT_PERMISSION`).
const SAFE_READS: [&str; 18] = [
    "builtin_read_file",
    "builtin_read_currently_open_file",
    "builtin_view_subdirectory",
    "builtin_glob",
    "builtin_view_repo_map",
    "builtin_exact_search",
    "builtin_view_diff",
    "builtin_lsp",
    "builtin_skill",
    "builtin_memory",
    "builtin_await_shell",
    "builtin_pty_read",
    "builtin_git_status",
    "builtin_git_diff",
    "builtin_git_log",
    "builtin_git_blame",
    "builtin_kconfig",
    "builtin_plan",
];

/// The setting that a click on a tool's badge gives it.
pub fn next_setting(setting: ToolSetting) -> ToolSetting {
    match setting {
        ToolSetting::AllowedWithoutPermission => ToolSetting::AllowedWithPermission,
        ToolSetting::AllowedWithPermission => ToolSetting::Disabled,
        ToolSetting::Disabled => ToolSetting::AllowedWithoutPermission,
    }
}

impl ToolsState {
    /// Safe leaves tools that are not in the list (custom and HTTP ones) as they are.
    pub fn apply_preset(&mut self, preset: ToolPreset) {
        for tool in &self.tools {
            let runs = preset == ToolPreset::Yolo || tool.readonly || SAFE_READS.contains(&tool.name());
            let setting = if runs { ToolSetting::AllowedWithoutPermission } else { ToolSetting::AllowedWithPermission };
            self.settings.insert(tool.name().into(), setting);
        }
        if preset == ToolPreset::Yolo {
            self.settings.values_mut().for_each(|setting| *setting = ToolSetting::AllowedWithoutPermission);
        }
    }
}

#[cfg(test)]
mod tests {
    use knox_types::ToolFunction;

    use super::*;

    #[test]
    fn presets() {
        use ToolSetting::{AllowedWithPermission as Asks, AllowedWithoutPermission as Runs, Disabled};
        let tool = |name: &str, readonly| Tool { function: ToolFunction { name: name.into(), ..ToolFunction::default() }, readonly, ..Tool::default() };
        let mut state =
            ToolsState { tools: vec![tool("builtin_read_file", false), tool("builtin_edit_file", false), tool("mcp_list", true)], ..ToolsState::default() };
        state.settings.insert("not_listed".into(), Disabled);
        let settings = |state: &ToolsState| ["builtin_read_file", "builtin_edit_file", "mcp_list", "not_listed"].map(|name| state.settings[name]);
        state.apply_preset(ToolPreset::Safe);
        assert_eq!(settings(&state), [Runs, Asks, Runs, Disabled]);
        state.apply_preset(ToolPreset::Yolo);
        assert_eq!(settings(&state), [Runs; 4]);
    }

    #[test]
    fn a_badge_goes_through_the_settings() {
        use ToolSetting::{AllowedWithPermission as Asks, AllowedWithoutPermission as Runs, Disabled};
        assert_eq!([Runs, Asks, Disabled].map(next_setting), [Asks, Disabled, Runs]);
    }
}
