// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Whether a tool runs without asking.

use indexmap::IndexMap;
use knox_types::{PermissionMode, Tool, ToolSetting};
use serde_json::{Map, Value};

use super::names::{is_ask_user, is_file_edit, resolve};

/// The badge of a tool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionBadge {
    Disabled,
    AutoApprove,
    /// The user pressed Always in this session.
    SessionAlways,
    RequiresApproval,
}

impl PermissionBadge {
    pub fn text_key(self) -> &'static str {
        match self {
            Self::Disabled => "toolDisabled",
            Self::AutoApprove => "toolAutoApprove",
            Self::SessionAlways => "toolAlwaysThisSession",
            Self::RequiresApproval => "toolRequiresApproval",
        }
    }
}

/// `left` and `right` are names of one tool.
pub fn is_same_tool(left: &str, right: &str, tools: &[Tool]) -> bool {
    let resolved = resolve(left, tools, &Map::new());
    !resolved.is_empty() && resolved == resolve(right, tools, &Map::new())
}

pub fn permission_badge(name: &str, settings: &IndexMap<String, ToolSetting>, allowlist: &[String], tools: &[Tool]) -> PermissionBadge {
    let resolved = resolve(name, tools, &Map::new());
    let known = if settings.contains_key(&resolved) { &resolved } else { name };
    match settings.get(known).copied().unwrap_or_else(|| setting(&resolved, settings)) {
        ToolSetting::Disabled => PermissionBadge::Disabled,
        ToolSetting::AllowedWithoutPermission => PermissionBadge::AutoApprove,
        ToolSetting::AllowedWithPermission if allowlist.iter().any(|allowed| is_same_tool(allowed, name, tools)) => PermissionBadge::SessionAlways,
        ToolSetting::AllowedWithPermission => PermissionBadge::RequiresApproval,
    }
}

/// Tools that run programs. They ask unless the mode is Full Auto or the user set something else.
const SHELL_CLASS: [&str; 5] = ["builtin_run_terminal_command", "builtin_pty_start", "builtin_pty_send", "builtin_qemu", "builtin_git_commit"];

/// They run programs too, but not each call asks: the agent knows which one has a command of its own.
const BUILD_CLASS: [&str; 2] = ["builtin_build", "builtin_git_bisect"];

/// Actions of the checkpoint tool that always ask, also in Full Auto, because they rewrite the work tree or history.
const CHECKPOINT_ALWAYS_ASKS: [&str; 19] = [
    "restore",
    "delete",
    "stash",
    "stash_pop",
    "switch_branch",
    "checkout",
    "cherry_pick",
    "revert",
    "merge_continue",
    "merge_abort",
    "materialize_worktree",
    "remove_worktree",
    "bisect_start",
    "bisect_good",
    "bisect_bad",
    "bisect_skip",
    "bisect_reset",
    "bisect_run",
    "apply_patch",
];

pub fn runs_programs(name: &str) -> bool {
    SHELL_CLASS.contains(&name) || builds(name)
}

pub fn builds(name: &str) -> bool {
    BUILD_CLASS.contains(&name)
}

/// What the user set for a tool, or what holds for it until then.
pub fn setting(name: &str, settings: &IndexMap<String, ToolSetting>) -> ToolSetting {
    let by_default = if runs_programs(name) { ToolSetting::AllowedWithPermission } else { ToolSetting::AllowedWithoutPermission };
    settings.get(name).copied().unwrap_or(by_default)
}

/// The setting that applies to a tool in this mode.
pub fn resolved_setting(name: &str, settings: &IndexMap<String, ToolSetting>, mode: PermissionMode) -> ToolSetting {
    if mode == PermissionMode::FullAuto && !settings.contains_key(name) { ToolSetting::AllowedWithoutPermission } else { setting(name, settings) }
}

/// Whether a call runs without asking, as far as the settings say. The path and command policy is the agent's to evaluate.
pub fn is_auto_approved(name: &str, args: &Map<String, Value>, settings: &IndexMap<String, ToolSetting>, mode: PermissionMode, allowlist: &[String]) -> bool {
    let setting = resolved_setting(name, settings, mode);
    if setting == ToolSetting::Disabled || is_ask_user(name) {
        return false;
    }
    if matches!(name, "builtin_workspace_checkpoint" | "workspace_checkpoint" | "checkpoint")
        && args.get("action").and_then(Value::as_str).is_some_and(|action| CHECKPOINT_ALWAYS_ASKS.contains(&action))
    {
        return false;
    }
    allowlist.iter().any(|allowed| allowed == name)
        || mode == PermissionMode::FullAuto
        || (mode == PermissionMode::AcceptEdits && is_file_edit(name))
        || setting == ToolSetting::AllowedWithoutPermission
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn badges() {
        let settings = |name: &str, setting| IndexMap::from([(name.to_string(), setting)]);
        let asks = ToolSetting::AllowedWithPermission;
        for (name, settings, allowlist, expected) in [
            (
                "builtin_run_terminal_command",
                settings("builtin_run_terminal_command", asks),
                &["builtin_run_terminal_command"][..],
                PermissionBadge::SessionAlways,
            ),
            ("builtin_edit_file", settings("builtin_edit_file", asks), &["edit"], PermissionBadge::SessionAlways),
            ("builtin_edit_file", settings("builtin_edit_file", asks), &[], PermissionBadge::RequiresApproval),
            ("builtin_edit_file", settings("builtin_edit_file", ToolSetting::Disabled), &[], PermissionBadge::Disabled),
            ("builtin_edit_file", IndexMap::new(), &[], PermissionBadge::AutoApprove),
            ("builtin_run_terminal_command", IndexMap::new(), &[], PermissionBadge::RequiresApproval),
        ] {
            let allowlist: Vec<_> = allowlist.iter().map(ToString::to_string).collect();
            assert_eq!(permission_badge(name, &settings, &allowlist, &[]), expected, "{name}");
        }
        assert!(is_same_tool("edit", "builtin_edit_file", &[]) && !is_same_tool("builtin_edit_file", "write", &[]) && !is_same_tool("", "", &[]));
    }

    #[test]
    fn what_runs_without_asking() {
        use PermissionMode::{AcceptEdits, FullAuto};
        use ToolSetting::{AllowedWithPermission as Asks, AllowedWithoutPermission as Runs, Disabled};
        let (shell, edit, read, checkpoint) = ("builtin_run_terminal_command", "builtin_edit_file", "builtin_read_file", "builtin_workspace_checkpoint");
        for (name, action, setting, mode, allowed, expected) in [
            (read, "", None, AcceptEdits, false, true),
            (read, "", Some(Asks), AcceptEdits, false, false),
            ("builtin_ask_user", "", None, FullAuto, true, false),
            (edit, "", Some(Disabled), FullAuto, true, false),
            (edit, "", Some(Asks), AcceptEdits, false, true),
            ("builtin_generate_tests", "", Some(Asks), AcceptEdits, false, true),
            // K-005: the shell asks outside Auto, unless a setting says otherwise.
            (shell, "", Some(Asks), AcceptEdits, true, true),
            (shell, "", None, AcceptEdits, false, false),
            (shell, "", None, FullAuto, false, true),
            (shell, "", Some(Runs), AcceptEdits, false, true),
            ("builtin_build", "", None, AcceptEdits, false, false),
            ("builtin_git_bisect", "run", Some(Runs), AcceptEdits, false, true),
            (checkpoint, "restore", None, FullAuto, false, false),
            (checkpoint, "stash", None, FullAuto, false, false),
            (checkpoint, "stash_pop", None, FullAuto, false, false),
            (checkpoint, "switch_branch", None, FullAuto, false, false),
            (checkpoint, "checkout", None, FullAuto, false, false),
            (checkpoint, "cherry_pick", None, FullAuto, false, false),
            (checkpoint, "revert", None, FullAuto, false, false),
            (checkpoint, "stash_list", None, AcceptEdits, false, true),
            (checkpoint, "create", None, AcceptEdits, false, true),
        ] {
            let args = json!({"action": action}).as_object().cloned().unwrap();
            let settings = setting.map(|setting| (name.to_string(), setting)).into_iter().collect();
            let allowlist = if allowed { vec![name.to_string()] } else { Vec::new() };
            assert_eq!(is_auto_approved(name, &args, &settings, mode, &allowlist), expected, "{name} {action} {mode:?} {setting:?}");
        }
    }
}
