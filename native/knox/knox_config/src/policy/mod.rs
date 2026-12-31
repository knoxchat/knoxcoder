// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which paths and commands a tool may touch (`core/tools/toolPolicy.ts`).
//!
//! `deny` always wins. `ask` forces a prompt unless the session is in Auto. `allow` runs without one. A target no rule
//! matches falls through to the tool settings ([`crate::permissions`]).
//!
//! An `allow` of the user also lifts the denial of a dangerous command. One that came with the project is not in `paths` and
//! `commands` at all: see [`crate::rules::consent`].

pub mod command;
pub mod glob;
pub mod network;
pub mod paths;

use crate::patch;
use crate::tool_names as tool;
use knox_types::{AgentPolicy, ExperimentalConfig, PermissionMode, PolicyAction, PolicyRule, ToolCallError, ToolCallErrorCode};
use knox_util::js;
use knox_util::redact::is_sensitive_secret_file;
use paths::RealPlaces;
use serde_json::{Map, Value};
use std::borrow::Cow;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PolicyDecision {
    /// `None`: no rule matched.
    pub action: Option<PolicyAction>,
    pub reason: String,
    /// The question is asked in Auto too (secret files).
    pub strict_ask: bool,
}

impl PolicyDecision {
    pub fn deny(reason: impl Into<String>) -> Self {
        Self { action: Some(PolicyAction::Deny), reason: reason.into(), strict_ask: false }
    }

    pub fn is_denied(&self) -> bool {
        self.action == Some(PolicyAction::Deny)
    }

    /// Keeps the stricter action; the reason is that of the action.
    fn tighten(&mut self, action: PolicyAction, reason: impl FnOnce() -> String) {
        if self.action.is_none_or(|current| strictness(action) > strictness(current)) {
            self.action = Some(action);
            self.reason = reason();
        }
    }

    /// Both have to agree.
    pub(crate) fn join(&mut self, other: Self) {
        if let Some(action) = other.action {
            self.tighten(action, || other.reason);
        }
        self.strict_ask |= other.strict_ask;
    }

    /// `policyBlocksAutoApprove`.
    pub fn blocks_auto_approve(&self, mode: PermissionMode) -> bool {
        match self.action {
            Some(PolicyAction::Deny) => true,
            Some(PolicyAction::Ask) => mode != PermissionMode::FullAuto || self.strict_ask,
            _ => false,
        }
    }

    /// `policyForcesAutoApprove`.
    pub fn forces_auto_approve(&self) -> bool {
        self.action == Some(PolicyAction::Allow)
    }
}

fn strictness(action: PolicyAction) -> u8 {
    match action {
        PolicyAction::Allow => 1,
        PolicyAction::Ask => 2,
        PolicyAction::Deny => 3,
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PolicyTargets {
    pub paths: Vec<String>,
    pub command: Option<String>,
    pub cwd: Option<String>,
}

pub struct NarrowingInput<'a> {
    pub tool_name: &'a str,
    pub args: &'a Value,
    pub targets: PolicyTargets,
}

/// Another layer (ORG-009: a Department seat's charter and ticket scope). It can only make a decision stricter: its
/// `allow` is ignored, so no layer can grant what the session would deny. An error denies the call.
pub type Narrowing<'a> = &'a (dyn Fn(&NarrowingInput) -> anyhow::Result<Option<PolicyDecision>> + Send + Sync);

#[derive(Clone, Copy, Default)]
pub struct PolicyInput<'a> {
    pub tool_name: &'a str,
    /// The arguments, as an object or as its JSON text.
    pub args: Option<&'a Value>,
    pub policy: Option<&'a AgentPolicy>,
    pub workspace_dirs: &'a [String],
    /// `None`: the home folder of this process.
    pub home: Option<&'a str>,
    /// K-091: files this turn, or the last tools, wrote.
    pub recent_writes: &'a [String],
    /// Edits denies a command that runs what was just written, and Auto runs it. Middleware leaves this out, so it does
    /// not deny a call that Auto allowed.
    pub permission_mode: Option<PermissionMode>,
    pub narrowing: Option<Narrowing<'a>>,
}

const HARD_PATH_DENY: &[&str] = &["~/.ssh/**", "~/.gnupg/**", "**/.ssh/**"];
const DESTRUCTIVE_COMMANDS: &[&str] = &["rm -rf *", "rm -fr *", "sudo rm *", "mkfs*", "dd if=*", ":(){*"];
const CARGO_SOURCES: &[&str] = &["~/.cargo/registry/src/**", "vendor/**"];
const CARGO_CACHE: &[&str] = &["~/.cargo/registry/**", "~/.cargo/git/**"];
/// Who writes them starts programs: hooks run without a question. Edits asks about programs, so it asks about these files too.
const STARTS_PROGRAMS: &[&str] = &["**/.knoxcoder/hooks.json", "**/.knoxcoder/config.yaml", "**/.git/hooks/**", "**/.git/config"];

const COMMAND_PREFIXES: &[&str] = &[
    "git", "npm", "pnpm", "yarn", "bun", "npx", "rm", "sudo", "curl", "wget", "chmod", "chown", "mkfs", "dd", "pip", "pip3", "cargo", "make", "docker",
    "kubectl", "ssh", "scp",
];

const PATH_ARGS: &[&str] = &[
    "filepath",
    "target_file",
    "file_path",
    "path",
    "directory_path",
    "target_directory",
    "working_directory",
    "cwd",
    "outputPath",
    "output_path",
    "test_file_path",
];

fn reads_paths(tool_name: &str) -> bool {
    matches!(tool_name, tool::READ_FILE | tool::GLOB | tool::EXACT_SEARCH | tool::VIEW_SUBDIRECTORY | tool::LSP | tool::ENHANCED_SEARCH)
}

/// File tools whose path arguments are written, created or deleted (`isMutatingPathTool`).
pub fn writes_paths(tool_name: &str) -> bool {
    matches!(tool_name, tool::WRITE_FILE | tool::DELETE_FILE | tool::EDIT_FILE | tool::APPLY_PATCH | tool::CREATE_NEW_FILE)
}

fn rule(action: PolicyAction, pattern: &str) -> PolicyRule {
    PolicyRule { pattern: pattern.to_string(), action }
}

/// `DEFAULT_AGENT_TOOL_POLICY`.
pub fn default_policy() -> AgentPolicy {
    AgentPolicy {
        paths: Some(["~/.ssh/**", "~/.gnupg/**", "~/.aws/**"].map(|pattern| rule(PolicyAction::Deny, pattern)).into()),
        commands: Some(["rm -rf *", "rm -fr *"].map(|pattern| rule(PolicyAction::Deny, pattern)).into()),
        external_directory: Some(PolicyAction::Ask),
        sandbox_destructive: Some(true),
        ..Default::default()
    }
}

fn parse_action(word: &str) -> Option<PolicyAction> {
    match word.to_ascii_lowercase().as_str() {
        "allow" => Some(PolicyAction::Allow),
        "ask" => Some(PolicyAction::Ask),
        "deny" => Some(PolicyAction::Deny),
        _ => None,
    }
}

/// `deny ~/.ssh/**`; `None` for a comment or anything else.
pub fn parse_policy_line(line: &str) -> Option<PolicyRule> {
    let (word, pattern) = js::trim(line).split_once(js::is_space)?;
    Some(rule(parse_action(word)?, js::trim(pattern)))
}

pub fn parse_policy_lines(text: &str) -> Vec<PolicyRule> {
    text.split('\n').filter_map(parse_policy_line).collect()
}

pub fn format_policy_lines(rules: &[PolicyRule]) -> String {
    let word = |action| match action {
        PolicyAction::Allow => "allow",
        PolicyAction::Ask => "ask",
        PolicyAction::Deny => "deny",
    };
    rules.iter().map(|rule| format!("{} {}", word(rule.action), rule.pattern)).collect::<Vec<_>>().join("\n")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatternKind {
    Path,
    Command,
}

/// Whether a bare always / ask / never pattern is a path or a command, and the pattern without a `path:` or `cmd:`.
pub fn classify_pattern(raw: &str) -> (PatternKind, &str) {
    let trimmed = js::trim(raw);
    if let Some(found) = re!(r"(?i)^(path|cmd|command)\s*:\s*(.+)$").captures(trimmed) {
        let kind = if found[1].eq_ignore_ascii_case("path") { PatternKind::Path } else { PatternKind::Command };
        return (kind, found.get(2).map_or("", |pattern| js::trim(pattern.as_str())));
    }
    let is_path = if trimmed.starts_with(['~', '/']) || trimmed.starts_with("**") || trimmed.contains('/') || re!(r"^[A-Za-z]:\\").is_match(trimmed) {
        true
    } else if trimmed.contains(js::is_space) || COMMAND_PREFIXES.contains(&trimmed.replace(['*', '?'], "").to_lowercase().as_str()) {
        false
    } else {
        trimmed.contains("*.") || re!(r"\.\w{1,8}$").is_match(trimmed)
    };
    (if is_path { PatternKind::Path } else { PatternKind::Command }, trimmed)
}

/// The always / ask / never lists of a rules file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PolicyBlocks {
    pub always: Vec<String>,
    pub ask: Vec<String>,
    pub never: Vec<String>,
}

impl PolicyBlocks {
    /// `- always: src/**` and `- never: rm -rf *` in Markdown (`parsePolicyBlocks`).
    pub fn parse(markdown: &str) -> Self {
        let mut blocks = Self::default();
        for line in markdown.split('\n') {
            let Some(found) = re!(r"(?i)^\s*-\s*(always|ask|never)\s*:\s*(.+)$").captures(line) else { continue };
            let list = match found[1].to_ascii_lowercase().as_str() {
                "always" => &mut blocks.always,
                "ask" => &mut blocks.ask,
                _ => &mut blocks.never,
            };
            let pattern = js::trim(&found[2]);
            if !pattern.is_empty() {
                list.push(pattern.to_string());
            }
        }
        blocks
    }

    /// `patternsToPolicy`.
    pub fn to_policy(&self) -> AgentPolicy {
        let (mut paths, mut commands) = (Vec::new(), Vec::new());
        for (patterns, action) in [(&self.never, PolicyAction::Deny), (&self.ask, PolicyAction::Ask), (&self.always, PolicyAction::Allow)] {
            for raw in patterns.iter().filter(|raw| !js::trim(raw).is_empty()) {
                let (kind, pattern) = classify_pattern(raw);
                if kind == PatternKind::Path { &mut paths } else { &mut commands }.push(rule(action, pattern));
            }
        }
        AgentPolicy { paths: Some(paths), commands: Some(commands), ..Default::default() }
    }
}

/// Joins the rules of all policies; the last one that sets another field wins, over the defaults.
pub fn merge_policies<'a>(policies: impl IntoIterator<Item = Option<&'a AgentPolicy>>) -> AgentPolicy {
    let default = default_policy();
    let (mut paths, mut commands) = (Vec::new(), Vec::new());
    let mut merged = AgentPolicy { paths: None, commands: None, ..default };
    for policy in policies.into_iter().flatten() {
        paths.extend(policy.paths.iter().flatten().cloned());
        commands.extend(policy.commands.iter().flatten().cloned());
        merged.external_directory = policy.external_directory.or(merged.external_directory);
        merged.sandbox_destructive = policy.sandbox_destructive.or(merged.sandbox_destructive);
        for (all, own) in [(&mut merged.project_paths, &policy.project_paths), (&mut merged.project_commands, &policy.project_commands)] {
            if let Some(own) = own {
                all.get_or_insert_default().extend(own.iter().cloned());
            }
        }
        merged.verify_command = policy.verify_command.clone().or(merged.verify_command);
    }
    AgentPolicy { paths: Some(paths), commands: Some(commands), ..merged }
}

/// `resolveConfigAgentPolicy`: the rules files' policy, then the user's.
pub fn config_policy(experimental: Option<&ExperimentalConfig>) -> AgentPolicy {
    merge_policies([experimental.and_then(|config| config.agent_policy_from_rules.as_ref()), experimental.and_then(|config| config.agent_policy.as_ref())])
}

/// Tool arguments as an object; models also send them as JSON text (`parseToolArgs`).
pub fn parse_tool_args(args: Option<&Value>) -> Option<Cow<'_, Map<String, Value>>> {
    match args? {
        Value::Object(map) => Some(Cow::Borrowed(map)),
        Value::String(text) => match serde_json::from_str(js::trim(text)) {
            Ok(Value::Object(map)) => Some(Cow::Owned(map)),
            _ => None,
        },
        _ => None,
    }
}

/// `extractToolPolicyTargets`.
pub fn policy_targets(tool_name: &str, args: Option<&Value>) -> PolicyTargets {
    let args = parse_tool_args(args).unwrap_or_default();
    let text = |key: &str| args.get(key).and_then(Value::as_str);
    let mut targets = PolicyTargets::default();
    if tool_name == tool::APPLY_PATCH {
        targets.paths = patch::file_paths(text("patch").or_else(|| text("diff")).unwrap_or_default());
    }
    if matches!(tool_name, tool::RUN_TERMINAL_COMMAND | tool::PTY_START) {
        targets.command = text("command").map(str::to_string);
        targets.cwd = text("working_directory").or_else(|| text("cwd")).map(str::to_string);
        targets.paths.extend(targets.cwd.clone());
    }
    targets.paths.extend(PATH_ARGS.iter().filter_map(|key| text(key)).map(js::trim).filter(|path| !path.is_empty()).map(str::to_string));
    let mut seen = std::collections::HashSet::new();
    targets.paths.retain(|path| seen.insert(path.clone()));
    targets
}

/// The strictest rule for a tool call. Hard denials (destructive commands, `~/.ssh`) come before the configured rules.
pub fn evaluate(input: &PolicyInput) -> PolicyDecision {
    let mut decision = evaluate_base(input);
    let Some(narrowing) = input.narrowing.filter(|_| !decision.is_denied()) else { return decision };
    let targets = policy_targets(input.tool_name, input.args);
    match narrowing(&NarrowingInput { tool_name: input.tool_name, args: input.args.unwrap_or(&Value::Null), targets }) {
        Err(error) => PolicyDecision::deny(format!("Policy narrowing failed: {error}")),
        Ok(Some(narrowed)) if narrowed.is_denied() => PolicyDecision::deny(narrowed.reason),
        Ok(Some(narrowed)) if narrowed.action == Some(PolicyAction::Ask) => {
            decision.join(narrowed);
            decision
        }
        Ok(_) => decision,
    }
}

fn evaluate_base(input: &PolicyInput) -> PolicyDecision {
    let defaults = default_policy();
    let policy = merge_policies([Some(&defaults), input.policy]);
    let home = input.home.map_or_else(|| Cow::Owned(paths::home_dir()), Cow::Borrowed);
    let targets = policy_targets(input.tool_name, input.args);
    let mut decision = PolicyDecision::default();
    let places = RealPlaces::new(if targets.paths.is_empty() { &[] } else { input.workspace_dirs }, &home);
    let real = |path: &String| paths::real_target(path, input.workspace_dirs, &home);
    let paths: Vec<Target> = targets.paths.iter().map(|path| Target { path, real: real(path), places: &places }).collect();
    let checked = check_command(input, &policy, &targets, &home, &mut decision).and_then(|()| check_paths(input, &paths, &home, &mut decision)).map(|()| {
        apply_rules(input, &policy, &targets, &paths, &home, &mut decision);
        apply_project_rules(input, &policy, &targets, &home, &mut decision);
    });
    match checked {
        Err(reason) => PolicyDecision::deny(reason),
        Ok(()) => {
            decision.strict_ask &= decision.action == Some(PolicyAction::Ask);
            decision
        }
    }
}

/// The checks of `sandboxDestructive`. An error is the reason for a denial.
fn check_command(input: &PolicyInput, policy: &AgentPolicy, targets: &PolicyTargets, home: &str, decision: &mut PolicyDecision) -> Result<(), String> {
    let Some(command) = targets.command.as_deref().filter(|command| !command.is_empty() && policy.sandbox_destructive != Some(false)) else { return Ok(()) };
    let destructive = [
        re!(r"(?i)\brm\s+-[a-zA-Z]*r[a-zA-Z]*f\b"),
        re!(r"(?i)\brm\s+-[a-zA-Z]*f[a-zA-Z]*r\b"),
        re!(r"(?i)\bmkfs(\.\w+)?\b"),
        re!(r"(?i)\bdd\s+if="),
        re!(r":\(\)\s*\{\s*:\s*\|\s*:\s*&\s*\}"),
        re!(r"(?i)\bchmod\s+-R\s+777\s+\/"),
        re!(r"(?i)\b(curl|wget)\b[\s\S]{0,200}\|\s*(ba)?sh\b"),
        re!(r"(?i)\bcargo(?:\s+\+\S+)?\s+(publish|login)\b"),
    ];
    if DESTRUCTIVE_COMMANDS.iter().any(|pattern| glob::matches_command(command, pattern)) || destructive.iter().any(|pattern| pattern.is_match(command)) {
        return Err(format!("Sandbox blocked destructive command: {command}"));
    }
    let mut rules = policy.commands.iter().flatten();
    if !rules.any(|rule| rule.action == PolicyAction::Allow && glob::matches_command(command, &rule.pattern)) {
        if let Some(danger) = command::dangerous_command(command) {
            return Err(format!("Sandbox blocked dangerous command ({danger}). Allowlist it in agent policy to permit: {command}"));
        }
        // In Auto the permission bar approves the terminal; asking here would bring the question back for every write
        // followed by `node --check`.
        if input.permission_mode == Some(PermissionMode::AcceptEdits)
            && let Some(written) = command::runs_written_script(command, input.recent_writes)
        {
            return Err(format!("Sandbox blocked {written}: {command}"));
        }
        for target in command::written_paths(command) {
            // TypeScript looked at the text only, so `/tmp/../etc/hosts` passed for a temporary file.
            let path = if target.starts_with('/') { paths::normalize(&target) } else { target.clone() };
            if re!(r"^\/(etc|usr|bin|sbin|lib|lib64|boot|sys|proc|System|Library|private\/etc)(\/|$)").is_match(&path) {
                return Err(format!("Sandbox blocked shell write to system path \"{target}\""));
            }
            if cfg!(windows) && re!(r"(?i)^[a-z]:/(windows|program files( \(x86\))?|programdata)(/|$)").is_match(&paths::normalize(&target)) {
                return Err(format!("Sandbox blocked shell write to system path \"{target}\""));
            }
            let temporary = re!(r"^(\/tmp|\/var\/tmp|\/private\/tmp|\/var\/folders)(\/|$)").is_match(&path);
            if !temporary && paths::is_outside_workspace(&target, input.workspace_dirs, home) {
                decision.tighten(PolicyAction::Ask, || format!("Shell writes outside the workspace: \"{target}\""));
            }
        }
    }
    if re!(r"(?i)\bcargo(?:\s+\+\S+)?\s+(clean|yank)\b").is_match(command) {
        decision.tighten(PolicyAction::Ask, || format!("cargo clean/yank requires explicit confirmation: {command}"));
    }
    // `scripts/pre-commit.sh --install-hook` writes into .git/hooks.
    if re!(r"(?i)\bpre-commit\.sh\b[^\n;|&]*--(?:install|uninstall)-hook\b").is_match(command) {
        decision.tighten(PolicyAction::Ask, || format!("Installing or removing the git pre-commit hook needs explicit confirmation: {command}"));
    }
    Ok(())
}

/// A path of a call.
struct Target<'a> {
    path: &'a str,
    /// Where its links lead.
    real: String,
    places: &'a RealPlaces,
}

impl Target<'_> {
    /// Whether a rule that asks or denies is about it, by its name or by where its links lead.
    fn is_restricted_by(&self, pattern: &str, workspace_dirs: &[String], home: &str) -> bool {
        paths::matches(self.path, pattern, workspace_dirs, home) || self.places.matches(&self.real, pattern)
    }
}

/// What no setting can allow. An error is the reason for a denial.
fn check_paths(input: &PolicyInput, targets: &[Target], home: &str, decision: &mut PolicyDecision) -> Result<(), String> {
    let dirs = input.workspace_dirs;
    let is_about = |target: &Target, pattern: &str| target.is_restricted_by(pattern, dirs, home);
    for target in targets {
        if let Some(hard) = HARD_PATH_DENY.iter().find(|hard| is_about(target, hard)) {
            return Err(format!("Sensitive path \"{}\" is blocked ({hard})", target.path));
        }
    }
    let writes = writes_paths(input.tool_name);
    if writes || reads_paths(input.tool_name) {
        let is_named_secret = |target: &&Target| paths::is_secret(target.path, dirs, home);
        if input.tool_name == tool::DELETE_FILE
            && let Some(Target { path, .. }) = targets.iter().find(is_named_secret)
        {
            return Err(format!("Refusing to delete secret file \"{path}\""));
        }
        // K-006: they need approval in Auto too.
        for Target { path, .. } in targets.iter().filter(|target| is_named_secret(target) || is_sensitive_secret_file(&target.real)) {
            decision.tighten(PolicyAction::Ask, || format!("\"{path}\" may contain secrets and needs explicit approval"));
            decision.strict_ask = true;
        }
    }
    if writes && let Some(target) = targets.iter().find(|target| CARGO_CACHE.iter().any(|pattern| is_about(target, pattern))) {
        return Err(format!("Writing crates.io / cargo registry source is blocked: {}", target.path));
    }
    if writes && let Some(target) = targets.iter().find(|target| STARTS_PROGRAMS.iter().any(|pattern| is_about(target, pattern))) {
        decision.tighten(PolicyAction::Ask, || format!("\"{}\" can start programs without a question", target.path));
    }
    Ok(())
}

fn apply_rules(input: &PolicyInput, policy: &AgentPolicy, targets: &PolicyTargets, paths: &[Target], home: &str, decision: &mut PolicyDecision) {
    let dirs = input.workspace_dirs;
    let word = |action| match action {
        PolicyAction::Allow => "allow",
        PolicyAction::Ask => "ask",
        PolicyAction::Deny => "deny",
    };
    for target in paths {
        for PolicyRule { pattern, action } in policy.paths.iter().flatten() {
            let is_match = if *action == PolicyAction::Allow {
                paths::is_allowed_by(target.path, pattern, dirs, home)
            } else {
                target.is_restricted_by(pattern, dirs, home)
            };
            if is_match {
                decision.tighten(*action, || format!("Path \"{}\" matched {} {pattern}", target.path, word(*action)));
            }
        }
    }
    if let Some(command) = targets.command.as_deref().filter(|command| !command.is_empty()) {
        for PolicyRule { pattern, action } in policy.commands.iter().flatten() {
            let is_match = if *action == PolicyAction::Allow { glob::matches_command } else { command::is_restricted_by };
            if is_match(command, pattern) {
                decision.tighten(*action, || format!("Command matched {} {pattern}", word(*action)));
            }
        }
    }
    let external = policy.external_directory.unwrap_or(PolicyAction::Ask);
    if external == PolicyAction::Allow || dirs.is_empty() {
        return;
    }
    // The working folder is one of the paths.
    for path in &targets.paths {
        if reads_paths(input.tool_name) && is_cargo_source(path, home) {
            decision.tighten(PolicyAction::Allow, || format!("Read of pinned crate source \"{path}\" is allowed"));
        } else if paths::is_outside_workspace(path, dirs, home) {
            decision.tighten(external, || format!("Path \"{path}\" is outside the workspace"));
        }
    }
}

/// The allow rules of the project's own files, which count once the user agreed ([`crate::rules::consent`]). They only answer the question
/// that the tool asks by default, so they come after everything that asks or denies, and never reach the checks of commands.
fn apply_project_rules(input: &PolicyInput, policy: &AgentPolicy, targets: &PolicyTargets, home: &str, decision: &mut PolicyDecision) {
    if decision.action.is_some() {
        return;
    }
    let allowed = match targets.command.as_deref().filter(|command| !command.is_empty()) {
        // The folder of a command is one of its paths, and a rule for the folder says nothing about the command.
        Some(command) => policy.project_commands.iter().flatten().any(|pattern| glob::matches_command(command, pattern)),
        None if writes_paths(input.tool_name) || reads_paths(input.tool_name) => {
            let is_allowed =
                |path: &String| policy.project_paths.iter().flatten().any(|pattern| paths::is_allowed_by(path, pattern, input.workspace_dirs, home));
            !targets.paths.is_empty() && targets.paths.iter().all(is_allowed)
        }
        None => false,
    };
    if allowed {
        decision.tighten(PolicyAction::Allow, || "Matched an allow rule of the project that the user agreed to".into());
    }
}

/// `isCargoRegistrySourceReadPath`.
pub fn is_cargo_source(path: &str, home: &str) -> bool {
    CARGO_SOURCES.iter().any(|pattern| paths::matches(path, pattern, &[], home))
}

/// Checks a staged edit again right before it is written (`checkStagedApplyTarget`); the reason when it must not be.
///
/// The policy ran when the edit was staged, and a command may have swapped a folder for a link since. The user approved
/// a path outside the workspace then, so only links that lead out and hard denials are refused here.
pub fn staged_write_problem(file_uri: &str, workspace_dirs: &[String], home: Option<&str>) -> Option<String> {
    let home = home.map_or_else(|| Cow::Owned(paths::home_dir()), Cow::Borrowed);
    let args = serde_json::json!({ "filepath": file_uri });
    let input = PolicyInput { tool_name: tool::WRITE_FILE, args: Some(&args), workspace_dirs, home: Some(&home), ..Default::default() };
    let decision = evaluate(&input);
    if decision.is_denied() {
        return Some(decision.reason);
    }
    paths::escapes_by_link(file_uri, workspace_dirs, &home)
        .then(|| format!("Refusing to apply \"{file_uri}\": it now resolves outside the workspace (symlink)"))
}

/// A denial as the error the model reads (`assertToolPolicyAllowed`). Asking is the UI's part.
pub fn assert_allowed(input: &PolicyInput) -> Result<(), ToolCallError> {
    let decision = evaluate(input);
    if !decision.is_denied() {
        return Ok(());
    }
    let message = if decision.reason.is_empty() { format!("Tool \"{}\" blocked by policy", input.tool_name) } else { decision.reason.clone() };
    Err(ToolCallError::new(ToolCallErrorCode::PermissionDenied, input.tool_name, message).with("reason", decision.reason))
}

#[cfg(test)]
mod tests;
