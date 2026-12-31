// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a seat may do with tools (ORG-009), decided here and nowhere else: the tools of the session, less what its charter
//! leaves out, and writes only within the charter, the scope of the ticket and its worktree.
//!
//! Everything here can only take a tool away or deny a call (contract I-4): [`tool_catalog`] filters the catalog of the session,
//! and [`SeatPolicy::judge`] is the `narrowing` layer of [`knox_config::policy::evaluate`], which ignores an `allow`. Who may
//! approve, land or open an RFC is up to [`assert_action`] and the guards of [`crate::workflow`], never to a model.

use crate::charter::{Charter, DOC_GLOBS, OrgAction, TEST_GLOBS};
use crate::ownership::path_matches;
use crate::types::{OrgRole, TicketType};
use anyhow::{Result, bail};
use knox_config::permissions::{Permission, PermissionGate, ToolRequest};
use knox_config::policy::paths::{self, home_dir};
use knox_config::policy::{NarrowingInput, PolicyDecision, command, parse_tool_args, writes_paths};
use knox_config::tool_names as tool;
use knox_types::{PermissionMode, Tool, ToolCallError, ToolCallErrorCode, ToolSetting};
use serde_json::Value;
use std::collections::HashSet;

/// Seats never start another agent, and never interrupt the CEO (contract I-3).
pub fn is_blocked(tool_name: &str) -> bool {
    matches!(tool_name, tool::TASK | tool::ASK_USER)
}

/// They write wherever the process can.
fn runs_commands(tool_name: &str) -> bool {
    matches!(tool_name, tool::RUN_TERMINAL_COMMAND | tool::PTY_START | tool::PTY_SEND)
}

/// They change the state of git or land work.
fn lands(tool_name: &str) -> bool {
    matches!(tool_name, tool::GIT_COMMIT | tool::WORKSPACE_CHECKPOINT)
}

fn only_reads(tool_name: &str) -> bool {
    matches!(tool_name, tool::READ_FILE | tool::GLOB | tool::EXACT_SEARCH | tool::VIEW_SUBDIRECTORY | tool::LSP | tool::ENHANCED_SEARCH)
}

fn may_land(charter: &Charter) -> bool {
    charter.can(OrgAction::Land) || charter.can(OrgAction::Revert)
}

/// The tools that a seat sees; always some of `catalog`.
pub fn tool_catalog(charter: &Charter, catalog: &[Tool]) -> Vec<Tool> {
    let is_offered = |tool: &&Tool| {
        let name = tool.name();
        let is_in_charter = charter.tools.as_ref().is_none_or(|tools| tools.iter().any(|allowed| allowed == name));
        // The memory stays for recalls; `judge` looks at each call.
        let fits_role = !charter.readonly || tool.readonly || name == tool::MEMORY;
        !is_blocked(name) && is_in_charter && (!lands(name) || may_land(charter)) && fits_role
    };
    catalog.iter().filter(is_offered).cloned().collect()
}

pub fn readonly_tools(catalog: &[Tool]) -> HashSet<String> {
    catalog.iter().filter(|tool| tool.readonly).map(|tool| tool.name().to_string()).collect()
}

// Permissions of the session

/// The tools that never ask in this session (`seatSessionCatalog`): a seat has nobody to ask. What depends on the arguments is up
/// to [`check_permission`].
pub fn session_catalog(tools: &[Tool], session: &PermissionGate) -> Vec<Tool> {
    let always_asks = |name: &str| {
        let setting = session.tool_settings.get(tool::resolve(name).as_ref()).or_else(|| session.tool_settings.get(name));
        let request = ToolRequest { tool_name: name, args: None, recent_writes: &[] };
        matches!(setting, Some(ToolSetting::Disabled | ToolSetting::AllowedWithPermission)) || session.decide(&request) == Permission::Ask
    };
    tools.iter().filter(|tool| !always_asks(tool.name())).cloned().collect()
}

/// Refuses what the session would ask the user about, and points to a decision request (`permissionCheckedGate`, contract I-3).
pub fn check_permission(session: &PermissionGate, tool_name: &str, args: &Value) -> Result<(), ToolCallError> {
    if session.decide(&ToolRequest { tool_name, args: Some(args), recent_writes: &[] }) == Permission::Allow {
        return Ok(());
    }
    let mode = if session.mode == PermissionMode::FullAuto { "Auto" } else { "Edits" };
    let message = format!("{tool_name} needs the CEO's approval in {mode} mode, and seats cannot ask. File a decision request instead.");
    Err(ToolCallError::new(ToolCallErrorCode::PermissionDenied, tool_name, message).retryable(false))
}

// Writes

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteKind {
    Tests,
    Docs,
    Code,
}

impl WriteKind {
    pub fn of(path: &str) -> Self {
        let is_one_of = |globs: &[&str]| globs.iter().any(|glob| path_matches(path, glob));
        if is_one_of(TEST_GLOBS) {
            Self::Tests
        } else if is_one_of(DOC_GLOBS) {
            Self::Docs
        } else {
            Self::Code
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Tests => "tests",
            Self::Docs => "docs",
            Self::Code => "code",
        }
    }
}

/// Whether a role may write such a file for such a ticket: the Architect only spikes and interface stubs (ORG-064), and SRE only
/// for an incident.
fn may_write(charter: &Charter, kind: WriteKind, ticket: TicketType) -> bool {
    match charter.role {
        OrgRole::Architect => match ticket {
            TicketType::Spike => charter.can(OrgAction::SpikeWrite),
            TicketType::Contract => charter.can(OrgAction::ContractWrite),
            _ => false,
        },
        OrgRole::Sre => ticket == TicketType::Incident && charter.can(OrgAction::CodeWrite),
        _ if charter.can(OrgAction::CodeWrite) => true,
        _ => match kind {
            WriteKind::Tests => charter.can(OrgAction::TestsWrite),
            WriteKind::Docs => charter.can(OrgAction::DocsWrite),
            WriteKind::Code => false,
        },
    }
}

/// What steers the agents (ORG-102): `org.yaml`, charters, ADRs, hooks, rules and skills in `.knoxcoder`, and the inside of git,
/// whose hooks run on a commit. Only the CEO changes these: no seat writes them and nothing with them lands, whatever the scope.
pub fn is_protected_path(path: &str) -> bool {
    const GLOBS: &[&str] = &[".knoxcoder/**", ".git", ".git/**", "**/.git", "**/.git/**"];
    // On Windows `.git.` and `.git::$INDEX_ALLOCATION` are the same folder.
    let path = paths::normalize(path).to_lowercase();
    GLOBS.iter().any(|glob| path_matches(&path, glob))
}

/// The path below one of the folders; `None` when it is outside, by its text or by a link.
pub fn relative_to_roots(raw: &str, roots: &[String], home: &str) -> Option<String> {
    if roots.is_empty() || paths::is_outside_workspace(raw, roots, home) {
        return None;
    }
    Some(paths::normalize(&paths::resolve(raw, roots, home).relative)).map(|path| if path.is_empty() { ".".into() } else { path })
}

/// The ticket that a session works on.
#[derive(Clone, Copy, Debug)]
pub struct TicketScope<'a> {
    pub id: &'a str,
    pub kind: TicketType,
    /// Globs in the workspace. Without one nothing may be written.
    pub scope: &'a [String],
}

/// The limits of one seat session.
#[derive(Clone, Copy)]
pub struct SeatPolicy<'a> {
    pub charter: &'a Charter,
    /// Without a ticket nothing may be written.
    pub ticket: Option<TicketScope<'a>>,
    /// Where it may write: the worktree of the ticket.
    pub roots: &'a [String],
    /// `None`: the home folder of this process.
    pub home: Option<&'a str>,
    /// Of the catalog, see [`readonly_tools`].
    pub readonly_tools: &'a HashSet<String>,
}

impl SeatPolicy<'_> {
    fn relative(&self, raw: &str) -> Option<String> {
        relative_to_roots(raw, self.roots, &self.home.map_or_else(home_dir, str::to_string))
    }

    /// Whether the seat may write this path for its ticket; the error is the reason (`checkSeatWrite`).
    pub fn check_write(&self, raw: &str) -> Result<(), String> {
        let Self { charter, .. } = self;
        let role = charter.role;
        if charter.readonly {
            return Err(format!("Seat role {role} is read-only"));
        }
        let Some(TicketScope { id, kind: ticket, scope }) = self.ticket else {
            return Err(format!("Seat {} has no ticket; writes need one", charter.name));
        };
        if scope.is_empty() {
            return Err(format!("Ticket {id} declares no scope paths"));
        }
        let Some(path) = self.relative(raw) else {
            return Err(format!("\"{raw}\" is outside the ticket {id} worktree"));
        };
        let is_in = |globs: &[String]| globs.iter().any(|glob| path_matches(&path, glob));
        if path == "." {
            Err("Writing the worktree root itself is not allowed".into())
        } else if is_protected_path(&path) {
            Err(format!("\"{path}\" is Knox / git control-plane state; only the CEO changes it"))
        } else if !is_in(scope) {
            Err(format!("\"{path}\" is outside ticket {id} scope; file a scope-change request"))
        } else if !charter.write_scope.as_deref().is_none_or(is_in) {
            Err(format!("\"{path}\" is outside the {role} write scope"))
        } else if !may_write(charter, WriteKind::of(&path), ticket) {
            Err(format!("Role {role} may not write {} files on a {ticket} ticket", WriteKind::of(&path).as_str()))
        } else {
            Ok(())
        }
    }

    /// The paths that a command writes. It knows the folder that the command starts in, which 2.x left out.
    fn check_command(&self, command: Option<&str>, cwd: Option<&str>) -> Result<(), String> {
        if self.charter.readonly {
            return Err(format!("Seat role {} is read-only and cannot run commands", self.charter.role));
        }
        if let Some(cwd) = cwd.filter(|cwd| self.relative(cwd).is_none()) {
            return Err(format!("Command cwd \"{cwd}\" is outside the ticket worktree"));
        }
        for target in command.map(command::written_paths).unwrap_or_default() {
            if target.starts_with("/tmp/") || target.starts_with("/var/tmp/") || target == "/dev/null" {
                continue;
            }
            let is_relative = !target.starts_with(['/', '~', '\\']) && !re!(r"^(?:[A-Za-z]:|file:)").is_match(&target);
            let target = match cwd.filter(|_| is_relative) {
                Some(cwd) => format!("{}/{target}", cwd.trim_end_matches('/')),
                None => target,
            };
            self.check_write(&target).map_err(|reason| format!("Shell write: {reason}"))?;
        }
        Ok(())
    }

    /// Whether the seat may make this call; the error is the reason (`evaluateSeatToolCall`).
    pub fn check(&self, input: &NarrowingInput) -> Result<(), String> {
        let Self { charter, .. } = self;
        let NarrowingInput { tool_name, args, ref targets } = *input;
        let role = charter.role;
        if is_blocked(tool_name) {
            return Err(format!("Seats cannot call {tool_name}; file a ticket or a decision request instead"));
        }
        if charter.tools.as_ref().is_some_and(|tools| !tools.iter().any(|allowed| allowed == tool_name)) {
            return Err(format!("Tool {tool_name} is not in the {} charter", charter.name));
        }
        if tool_name == tool::MEMORY {
            let args = parse_tool_args(Some(args));
            let action = args.as_ref().and_then(|args| args.get("action")?.as_str());
            let is_recall = matches!(action, Some("recall" | "search" | "build_context"));
            return if is_recall || charter.can(OrgAction::MemoryWrite) { Ok(()) } else { Err(format!("Role {role} may recall memory but not change it")) };
        }
        if lands(tool_name) && !may_land(charter) {
            return Err(format!("Only Release or SRE seats may use {tool_name}"));
        }
        if writes_paths(tool_name) {
            if targets.paths.is_empty() {
                return Err(format!("{tool_name} without a path cannot be scope-checked"));
            }
            return targets.paths.iter().try_for_each(|path| self.check_write(path));
        }
        if runs_commands(tool_name) {
            return self.check_command(targets.command.as_deref(), targets.cwd.as_deref());
        }
        // The catalog hides these, and a call by name is not trusted.
        if charter.readonly && !only_reads(tool_name) && !self.readonly_tools.contains(tool_name) {
            return Err(format!("Seat role {role} is read-only"));
        }
        Ok(())
    }

    /// The `narrowing` layer of a session; it never allows anything (`seatPolicyNarrowing`).
    pub fn judge(&self, input: &NarrowingInput) -> Result<Option<PolicyDecision>> {
        Ok(self.check(input).err().map(PolicyDecision::deny))
    }
}

/// An error unless the charter of the seat has this action (`assertOrgAction`).
pub fn assert_action(seat: &str, charter: &Charter, action: OrgAction) -> Result<()> {
    if !charter.can(action) {
        bail!("Seat {seat} ({}) is not allowed to {action}", charter.role);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
