// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which tool calls run without asking (`core/agent/permissions.ts`, `permissionGate.ts`, `sessionPermission.ts`). The
//! chat, `/autonomous` and every other agent loop decide here, so they decide alike.

pub mod approval;
mod builds;
pub mod plan_mode;
pub mod turn_writes;

use crate::policy::{self, PolicyDecision, PolicyInput, parse_tool_args};
use crate::tool_names as tool;
use builds::Program;
use indexmap::IndexMap;
use knox_types::{AgentPolicy, CancellationToken, Ide, PermissionMode, SessionPermission, ToolCallError, ToolSetting, UiKnoxConfig};
use knox_util::js;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex, PoisonError};

fn edits_files(tool_name: &str) -> bool {
    matches!(tool_name, tool::CREATE_NEW_FILE | tool::EDIT_FILE | tool::WRITE_FILE | tool::APPLY_PATCH | tool::GENERATE_TESTS | "composite_smart_edit")
}

/// Tools that ask outside Auto when no setting says otherwise.
fn runs_programs(tool_name: &str) -> bool {
    matches!(tool_name, tool::RUN_TERMINAL_COMMAND | tool::PTY_START | tool::PTY_SEND | tool::QEMU | tool::GIT_COMMIT)
}

/// Checkpoint actions that change the workspace or lose history: never without a question.
fn changes_checkpoints(action: &str) -> bool {
    matches!(
        action,
        "restore"
            | "delete"
            | "stash"
            | "stash_pop"
            | "switch_branch"
            | "checkout"
            | "cherry_pick"
            | "revert"
            | "merge_continue"
            | "merge_abort"
            | "materialize_worktree"
            | "remove_worktree"
            | "bisect_start"
            | "bisect_good"
            | "bisect_bad"
            | "bisect_skip"
            | "bisect_reset"
            | "bisect_run"
            | "apply_patch"
    )
}

/// Both names mean one tool, whatever a model or a saved setting calls it.
pub fn is_same_tool(left: &str, right: &str) -> bool {
    let left = tool::resolve(left);
    !left.is_empty() && left == tool::resolve(right)
}

/// How calls of one session are decided. Clones share the list of tools the user always allows.
#[derive(Clone, Debug, Default)]
pub struct PermissionGate {
    pub mode: PermissionMode,
    pub tool_settings: IndexMap<String, ToolSetting>,
    /// Tools the user picked "always allow" for in this session.
    pub session_allowlist: Arc<Mutex<Vec<String>>>,
    /// All of it, as [`policy::config_policy`] puts it together.
    pub policy: Option<AgentPolicy>,
    pub workspace_dirs: Vec<String>,
    /// Background work cannot wait for an answer: what would ask is denied.
    pub unattended: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Permission {
    Allow,
    Ask,
    /// The policy forbids it, and no setting can allow it.
    Deny,
}

pub struct ToolRequest<'a> {
    pub tool_name: &'a str,
    pub args: Option<&'a Value>,
    /// Files this turn wrote ([`turn_writes::recent`]).
    pub recent_writes: &'a [String],
}

impl PermissionGate {
    fn is_allowed_in_session(&self, tool_name: &str) -> bool {
        self.session_allowlist.lock().unwrap_or_else(PoisonError::into_inner).iter().any(|allowed| is_same_tool(allowed, tool_name))
    }

    fn always_allow(&self, tool_name: &str) {
        let mut allowlist = self.session_allowlist.lock().unwrap_or_else(PoisonError::into_inner);
        if !allowlist.iter().any(|allowed| allowed == tool_name) {
            allowlist.push(tool_name.to_string());
        }
    }

    /// The user's own command that checks an edit. Knox runs it anyway.
    fn is_verify_command(&self, command: &str) -> bool {
        self.policy.as_ref().and_then(|policy| policy.verify_command.as_deref()).is_some_and(|own| js::trim(own) == js::trim(command))
    }

    fn evaluate(&self, tool_name: &str, args: Option<&Value>, recent_writes: &[String]) -> PolicyDecision {
        policy::evaluate(&PolicyInput {
            tool_name,
            args,
            policy: self.policy.as_ref(),
            workspace_dirs: &self.workspace_dirs,
            permission_mode: Some(self.mode),
            recent_writes,
            ..Default::default()
        })
    }

    /// `isHardPolicyDeny` and `isToolAutoApproved` in one.
    pub fn decide(&self, request: &ToolRequest) -> Permission {
        let tool_name = tool::resolve(request.tool_name);
        let auto = self.mode == PermissionMode::FullAuto;
        let mut decision = self.evaluate(&tool_name, request.args, request.recent_writes);
        let mut asks = !auto && runs_programs(&tool_name);
        match builds::program_of(&tool_name, request.args, &self.workspace_dirs).filter(|_| !auto) {
            None => {}
            Some(Program::Unclear) => asks = true,
            Some(Program::Command { command, .. }) if self.is_verify_command(&command) => {}
            Some(Program::Command { command, folder }) => {
                asks = true;
                let args = json!({ "command": command, "working_directory": folder });
                decision.join(self.evaluate(tool::RUN_TERMINAL_COMMAND, Some(&args), request.recent_writes));
            }
        }
        if decision.is_denied() {
            return Permission::Deny;
        }
        let by_default = if asks { ToolSetting::AllowedWithPermission } else { ToolSetting::default() };
        let setting = self.tool_settings.get(tool_name.as_ref()).or_else(|| self.tool_settings.get(request.tool_name)).copied().unwrap_or(by_default);
        let changes_checkpoints = || {
            let args = parse_tool_args(request.args).unwrap_or_default();
            tool_name == tool::WORKSPACE_CHECKPOINT && args.get("action").and_then(Value::as_str).is_some_and(changes_checkpoints)
        };
        if setting == ToolSetting::Disabled || tool_name == tool::ASK_USER || changes_checkpoints() || decision.blocks_auto_approve(self.mode) {
            return Permission::Ask;
        }
        let allowed = decision.forces_auto_approve()
            || auto
            || self.is_allowed_in_session(&tool_name)
            || edits_files(&tool_name)
            || setting == ToolSetting::AllowedWithoutPermission;
        if allowed { Permission::Allow } else { Permission::Ask }
    }

    /// Decides, and asks the user when it must (`resolveToolPermission`); `false` is a denial.
    ///
    /// `ask` shows the question; it runs only when there is one, and [`approval::resolve`] answers it. The wait starts
    /// before `ask`, so a quick answer is not lost.
    pub async fn resolve(&self, call: PendingCall<'_>, ask: impl Future<Output = anyhow::Result<()>>) -> anyhow::Result<bool> {
        let recent_writes = turn_writes::recent(Some(call.session_id));
        match self.decide(&ToolRequest { tool_name: call.tool_name, args: Some(call.args), recent_writes: &recent_writes }) {
            Permission::Deny => return Ok(false),
            Permission::Allow => return Ok(true),
            Permission::Ask if self.unattended => return Ok(false),
            Permission::Ask => {}
        }
        let answer = approval::wait_for(call.session_id, call.call_id);
        ask.await?;
        let decision = tokio::select! {
            decision = answer => Some(decision),
            () = call.cancel.cancelled() => None,
        };
        let Some(decision) = decision.filter(|_| !call.cancel.is_cancelled()) else {
            return Err(ToolCallError::cancelled(call.tool_name, "cancelled").into());
        };
        if decision.always {
            self.always_allow(call.tool_name);
        }
        Ok(decision.allow)
    }
}

/// A tool call that waits for its permission.
#[derive(Clone, Copy)]
pub struct PendingCall<'a> {
    pub tool_name: &'a str,
    pub args: &'a Value,
    pub session_id: &'a str,
    pub call_id: &'a str,
    pub cancel: &'a CancellationToken,
}

/// The mode of a new session: what the permission bar saved for the folder, then `knoxchat.permissionDefault` (`auto` or
/// `edits`), then Auto. Checkpoints put the files back when a turn goes wrong. The old `ask` means Auto.
pub fn default_mode(saved: Option<PermissionMode>, setting: Option<&str>) -> SessionPermission {
    let (mode, reason) = match (saved, setting) {
        (Some(mode), _) => (mode, "saved"),
        (None, Some("edits")) => (PermissionMode::AcceptEdits, "setting"),
        (None, Some("auto")) => (PermissionMode::FullAuto, "setting"),
        (None, _) => (PermissionMode::FullAuto, "default"),
    };
    SessionPermission { mode, reason: reason.into() }
}

/// Tells the UI the mode new sessions start in (`attachSessionPermission`).
pub async fn attach_session_permission(config: &mut UiKnoxConfig, ide: &dyn Ide) {
    let setting = ide.ide_settings().await.unwrap_or_default().permission_default;
    let experimental = config.experimental.get_or_insert_default();
    experimental.session_permission = Some(default_mode(None, setting.as_deref()));
    if let Some(setting) = setting.filter(|setting| matches!(setting.as_str(), "auto" | "edits")) {
        experimental.permission_default = Some(setting);
    }
}

#[cfg(test)]
mod tests;
