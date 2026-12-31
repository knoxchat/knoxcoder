// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Commands of the user that run when the agent does something (K-023).
//!
//! They come from `hooks:` in `~/.knoxcoder/config.yaml`, then from `hooks:` in `.knoxcoder/config.yaml` and from
//! `.knoxcoder/hooks.json` of each workspace folder, and run in this order:
//!
//! ```json
//! { "hooks": { "PreToolUse": [{ "matcher": "run_terminal_command|edit_file", "command": "./check.sh", "timeoutMs": 5000 }] } }
//! ```
//!
//! `matcher` is a JavaScript pattern for the whole name of the tool, with or without `builtin_`; without it, or with `*`, the hook
//! always runs. For an event of the Department (ORG-104) it is held against [`HookInput::key`].
//!
//! A command gets one JSON object on stdin: `{event, cwd, toolName?, args?, result?, prompt?, match?, org?}`.
//! - Exit code 0: stdout is `{decision?, reason?, updatedArgs?, additionalContext?}`, or text, which counts as `additionalContext`.
//! - Exit code 2: no, for the events that ask; stderr says why.
//! - Any other end, also a timeout, is logged and stops nothing.
//!
//! Each `PreToolUse` hook sees the arguments as the one before it left them.

pub mod log;
mod run;
#[cfg(test)]
mod tests;

use crate::yaml;
use anyhow::{Context, Result};
use knox_types::Ide;
use knox_types::protocol::core::HookEntry;
use knox_util::log::Logger;
use knox_util::{clock, js, paths, uri};
use run::{End, run};
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

const LOG: Logger = Logger("Hooks");
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum HookEvent {
    PreToolUse,
    PostToolUse,
    UserPromptSubmit,
    Stop,
    SessionStart,
    /// A ticket has another state, the key.
    TicketTransition,
    /// A change is about to land. The key is its risk.
    PreLand,
    PostLand,
    /// The CEO is asked. The key is the kind of the effect, or `decision`.
    DecisionRequested,
    /// The key is the verdict.
    ReviewSubmitted,
    /// A person who holds a seat, the key, is asked for a review or reminded of it (ORG-145).
    ReviewRequested,
}

impl HookEvent {
    pub const ALL: [Self; 11] = [
        Self::PreToolUse,
        Self::PostToolUse,
        Self::UserPromptSubmit,
        Self::Stop,
        Self::SessionStart,
        Self::TicketTransition,
        Self::PreLand,
        Self::PostLand,
        Self::DecisionRequested,
        Self::ReviewSubmitted,
        Self::ReviewRequested,
    ];

    /// The name in the files.
    pub fn name(self) -> &'static str {
        match self {
            Self::PreToolUse => "PreToolUse",
            Self::PostToolUse => "PostToolUse",
            Self::UserPromptSubmit => "UserPromptSubmit",
            Self::Stop => "Stop",
            Self::SessionStart => "SessionStart",
            Self::TicketTransition => "TicketTransition",
            Self::PreLand => "PreLand",
            Self::PostLand => "PostLand",
            Self::DecisionRequested => "DecisionRequested",
            Self::ReviewSubmitted => "ReviewSubmitted",
            Self::ReviewRequested => "ReviewRequested",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|event| event.name() == name)
    }

    /// Whether a hook may say no.
    pub fn asks(self) -> bool {
        matches!(self, Self::PreToolUse | Self::UserPromptSubmit | Self::PreLand)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Hook {
    matcher: Option<String>,
    command: String,
    timeout: Option<Duration>,
    /// The workspace folder it comes from.
    cwd: Option<PathBuf>,
}

impl Hook {
    fn matches(&self, name: Option<&str>) -> Result<bool> {
        let Some(matcher) = self.matcher.as_deref().map(js::trim).filter(|matcher| !matches!(*matcher, "" | "*")) else { return Ok(true) };
        let Some(name) = name.filter(|name| !name.is_empty()) else { return Ok(false) };
        // People write look-ahead to leave out a tool, which the `regex` crate does not have.
        let pattern = fancy_regex::Regex::new(&format!("^(?:{})$", js::translate(matcher)))?;
        Ok(pattern.is_match(name)? || pattern.is_match(name.strip_prefix("builtin_").unwrap_or(name))?)
    }
}

/// What a hook hears about the event.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HookInput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// What `matcher` is held against when there is no tool.
    #[serde(rename = "match", skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// The ticket, change, decision or review.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub org: Option<Value>,
}

#[derive(Serialize)]
struct Stdin<'a> {
    event: HookEvent,
    #[serde(skip_serializing_if = "Option::is_none")]
    cwd: Option<&'a Path>,
    #[serde(flatten)]
    input: &'a HookInput,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Denied {
    pub reason: String,
    pub command: String,
}

/// What the hooks of an event said.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HookOutcome {
    pub denied: Option<Denied>,
    /// The arguments, when a hook changed them.
    pub args: Option<Map<String, Value>>,
    pub additional_context: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hooks {
    by_event: BTreeMap<HookEvent, Vec<Hook>>,
    /// Where hooks of the user run.
    cwd: Option<PathBuf>,
}

impl Hooks {
    /// The hooks in the value of `hooks:` or in an object that has it. Entries that make no sense are dropped.
    pub fn parse(raw: &Value, cwd: Option<&Path>) -> Self {
        let mut hooks = Self::default();
        let source = raw.get("hooks").unwrap_or(raw);
        for event in HookEvent::ALL {
            for entry in source.get(event.name()).and_then(Value::as_array).into_iter().flatten() {
                let Some(command) = entry["command"].as_str().filter(|command| !js::trim(command).is_empty()) else {
                    LOG.warn(format_args!("a {} hook has no command", event.name()));
                    continue;
                };
                hooks.by_event.entry(event).or_default().push(Hook {
                    matcher: entry["matcher"].as_str().map(str::to_string),
                    command: command.into(),
                    timeout: entry["timeoutMs"].as_f64().filter(|ms| *ms > 0.0).map(|ms| Duration::from_millis(ms.ceil() as u64)),
                    cwd: cwd.map(Path::to_path_buf),
                });
            }
        }
        hooks
    }

    fn extend(&mut self, other: Self) {
        for (event, hooks) in other.by_event {
            self.by_event.entry(event).or_default().extend(hooks);
        }
    }

    /// Reads the hooks of the user and of the workspace again: the files are small, and a change to them counts at once. None when
    /// there are none.
    ///
    /// Hooks of a workspace are commands from a repository, so they run only when the user trusts it.
    pub async fn load(ide: &dyn Ide, is_trusted: bool) -> Option<Self> {
        let dirs = ide.workspace_dirs().await.unwrap_or_else(|error| {
            LOG.warn(format_args!("no workspace folders: {error:#}"));
            Vec::new()
        });
        let mut hooks = Self { cwd: dirs.first().map(|dir| uri::to_path(dir)), ..Self::default() };
        let file = paths::config_yaml();
        match std::fs::read_to_string(&file) {
            Ok(text) => hooks.extend(from_yaml(&text, &file.display().to_string(), None)),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => LOG.warn(format_args!("{} cannot be read: {error}", file.display())),
        }
        let mut ignored = false;
        for dir in &dirs {
            let cwd = uri::to_path(dir);
            let mut local = Self::default();
            if let Some((file, text)) = read(ide, dir, ".knoxcoder/config.yaml").await {
                local.extend(from_yaml(&text, &file, Some(&cwd)));
            }
            if let Some((file, text)) = read(ide, dir, ".knoxcoder/hooks.json").await {
                match serde_json::from_str(&text) {
                    Ok(raw) => local.extend(Self::parse(&raw, Some(&cwd))),
                    Err(error) => LOG.warn(format_args!("{file} is not valid JSON: {error}")),
                }
            }
            if is_trusted {
                hooks.extend(local);
            } else {
                ignored |= !local.by_event.is_empty();
            }
        }
        if ignored {
            LOG.warn("ignoring repo-local hooks (.knoxcoder/config.yaml, .knoxcoder/hooks.json): workspace is not trusted.");
        }
        (!hooks.by_event.is_empty()).then_some(hooks)
    }

    pub fn has(&self, event: HookEvent) -> bool {
        self.by_event.contains_key(&event)
    }

    /// The events that have hooks.
    pub fn events(&self) -> impl Iterator<Item = HookEvent> {
        self.by_event.keys().copied()
    }

    /// Runs the hooks of an event, one after the other. One that says no is the last.
    pub async fn run(&self, event: HookEvent, mut input: HookInput) -> HookOutcome {
        let mut outcome = HookOutcome::default();
        for hook in self.by_event.get(&event).into_iter().flatten() {
            let at = clock::now_ms();
            let tool_name = input.tool_name.clone();
            let audit = |outcome: &str, detail: Option<String>| {
                let duration_ms = u64::try_from(clock::now_ms() - at).unwrap_or_default();
                let command = hook.command.clone();
                log::add(self.cwd.as_deref(), HookEntry { at, event: event.name().into(), tool_name, command, outcome: outcome.into(), duration_ms, detail });
            };
            match hook.matches(input.tool_name.as_deref().or(input.key.as_deref())) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(error) => {
                    audit("error", Some(format!("the matcher is not a valid pattern: {error}")));
                    continue;
                }
            }
            let cwd = hook.cwd.as_deref().or(self.cwd.as_deref());
            let (code, stdout, stderr) = match js::stringify(&Stdin { event, cwd, input: &input }) {
                Err(error) => {
                    audit("error", Some(error.to_string()));
                    continue;
                }
                Ok(stdin) => match run(&hook.command, stdin, cwd, hook.timeout.unwrap_or(DEFAULT_TIMEOUT)).await {
                    End::Timeout => {
                        audit("timeout", None);
                        continue;
                    }
                    End::NotStarted(error) => {
                        audit("error", Some(error.to_string()));
                        continue;
                    }
                    End::Exit { code, stdout, stderr } => (code, stdout, stderr),
                },
            };
            let (stdout, stderr) = (js::trim(&stdout), js::trim(&stderr));
            let deny = |reason: String| Some(Denied { reason, command: hook.command.clone() });
            const NO_REASON: &str = "Blocked by hook";
            match code {
                Some(0) => {}
                Some(2) => {
                    let reason = [stderr, stdout, NO_REASON].into_iter().find(|text| !text.is_empty()).unwrap_or_default().to_string();
                    audit("deny", Some(reason.clone()));
                    if event.asks() {
                        outcome.denied = deny(reason);
                        return outcome;
                    }
                    continue;
                }
                code => {
                    let end = code.map_or_else(|| "ended by a signal".into(), |code| format!("exit {code}"));
                    audit("error", Some(if stderr.is_empty() { end } else { stderr.into() }));
                    continue;
                }
            }
            let Ok(Value::Object(mut answer)) = serde_json::from_str(stdout) else {
                if stdout.is_empty() {
                    audit("ok", None);
                } else {
                    outcome.additional_context.push(stdout.into());
                    audit("context", None);
                }
                continue;
            };
            if event.asks() && answer.get("decision").is_some_and(|decision| decision == "deny") {
                let reason = answer.get("reason").and_then(Value::as_str).unwrap_or(NO_REASON).to_string();
                audit("deny", Some(reason.clone()));
                outcome.denied = deny(reason);
                return outcome;
            }
            let mut kind = "ok";
            if let (HookEvent::PreToolUse, Some(Value::Object(args))) = (event, answer.remove("updatedArgs")) {
                input.args = Some(args.clone().into());
                outcome.args = Some(args);
                kind = "modify";
            }
            let context = answer.get("additionalContext").and_then(Value::as_str).map(js::trim).unwrap_or_default();
            if !context.is_empty() {
                outcome.additional_context.push(context.into());
                kind = if kind == "ok" { "context" } else { kind };
            }
            audit(kind, None);
        }
        outcome
    }
}

/// The hooks in the text of a `config.yaml`.
fn from_yaml(text: &str, file: &str, cwd: Option<&Path>) -> Hooks {
    match yaml::parse(text) {
        Ok(config) => config.get("hooks").map(|hooks| Hooks::parse(hooks, cwd)).unwrap_or_default(),
        Err(error) => {
            LOG.warn(format_args!("no hooks from {file}: {error}"));
            Hooks::default()
        }
    }
}

/// The URI and text of a file in a workspace folder, if there is one.
async fn read(ide: &dyn Ide, dir: &str, path: &str) -> Option<(String, String)> {
    let read = async {
        let file = uri::join(dir, &[path])?;
        anyhow::Ok(if ide.file_exists(&file).await? { Some((file.clone(), ide.read_file(&file).await.context(file)?)) } else { None })
    };
    read.await.unwrap_or_else(|error| {
        LOG.warn(format_args!("no hooks from {path} in {dir}: {error:#}"));
        None
    })
}
