// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Finds an agent that goes in circles (HL-11, `core/agent/doomLoop.ts`, and `detectDoomLoopWithJev`).
//!
//! What the rules compare is worked out once per call, so a long turn does not read its old outputs again before each new one.
//! Builds and tests are expected to repeat with the same arguments: for them the errors count too, so a new compiler error is
//! progress. The same grep again is not.

use anyhow::Result;
use indexmap::IndexMap;
use knox_config::tool_names as tool;
use knox_llm::Jev;
use knox_llm::jev::Step;
use knox_shell::build::diagnostics::diagnostic_signature;
use knox_types::CancellationToken;
use knox_types::protocol::turn::{DoomLoopCall, DoomLoopHit};
use knox_util::js;
use serde_json::Value;
use sha1::{Digest, Sha1};
use std::collections::{HashMap, VecDeque};

/// Jev reads the last calls only, and the head of what they returned.
const STEPS_FOR_JEV: usize = 5;
const OUTPUT_FOR_JEV: usize = 1_000;
/// So many equal calls or failures in a row are a loop, if nothing else is set.
pub const DEFAULT_THRESHOLD: u32 = 3;
const MAX_THRESHOLD: u32 = 20;

/// Arguments that do not change what a call does. Without Jev, a new timeout is still the same attempt (K-062).
const TRIVIAL_ARGS: [&str; 9] = ["n", "timeout", "timeout_ms", "timeoutMs", "verbose", "dry_run", "dryRun", "request_id", "requestId"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The same call with the same arguments.
    Repeat,
    FailStreak,
    /// The same failure, with arguments that differ in name only.
    SameStrategy,
    /// A file goes back and forth between two states.
    OscillatingEdit,
    /// Builds or tests fail with the same errors in spite of edits.
    OracleStuck,
    /// The plan is open and the model says the same again instead of going on.
    PlanStuck,
    RepeatQuestion,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Repeat => "repeat",
            Self::FailStreak => "fail_streak",
            Self::SameStrategy => "same_strategy",
            Self::OscillatingEdit => "oscillating_edit",
            Self::OracleStuck => "oracle_stuck",
            Self::PlanStuck => "plan_stuck",
            Self::RepeatQuestion => "repeat_question",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub kind: Kind,
    pub count: usize,
    pub tool_name: Option<String>,
}

impl From<&Hit> for DoomLoopHit {
    fn from(hit: &Hit) -> Self {
        Self { kind: hit.kind.as_str().into(), tool_name: hit.tool_name.clone(), count: hit.count as u32 }
    }
}

impl Hit {
    fn new(kind: Kind, count: usize, tool_name: &str) -> Self {
        Self { kind, count, tool_name: Some(tool_name.into()) }
    }

    fn describe(&self) -> String {
        let (name, count) = (self.tool_name.as_deref(), self.count);
        match self.kind {
            Kind::Repeat => format!("repeated identical {} calls ({count} times)", name.unwrap_or("tool")),
            Kind::SameStrategy => format!("repeating the same failed approach ({}, {count} recent calls)", name.unwrap_or("tools")),
            Kind::OscillatingEdit => "the same file is being edited back and forth between two states".into(),
            Kind::OracleStuck => format!("the build/test oracle failed with the same errors {count} times despite edits"),
            Kind::PlanStuck => format!("the task plan is still open but the same no-tool reply repeated {count} times"),
            Kind::RepeatQuestion => "the same question was asked to the user again".into(),
            Kind::FailStreak => format!("a streak of {count} failed tool calls"),
        }
    }

    fn alternative(&self) -> &'static str {
        let name = self.tool_name.as_deref().unwrap_or_default().to_lowercase();
        let has = |words: &[&str]| words.iter().any(|word| name.contains(word));
        match self.kind {
            Kind::OscillatingEdit => "Stop toggling; read the file and apply one patch.",
            Kind::OracleStuck => "Read the first error file; do not rebuild until an edit lands.",
            Kind::Repeat if has(&["build", "terminal", "await_shell"]) => "Read the first error file; do not rebuild until an edit lands.",
            Kind::PlanStuck => "Call builtin_plan to complete or skip the current step, or ask the user.",
            _ if has(&["search", "grep"]) => "Narrow path/fileType or use builtin_lsp workspaceSymbol.",
            _ => "Pick a materially different approach (different tool, file, or hypothesis).",
        }
    }

    /// What the model reads instead of the result of a call that would go on with the loop.
    pub fn blocked_message(&self) -> String {
        format!("Blocked: doom-loop detection ({}). This call was not executed. {}", self.describe(), self.alternative())
    }

    /// Asks for the last message of the turn, without tools.
    pub fn summary_instruction(&self) -> String {
        format!(
            "[Agent doom loop] You appear stuck: {}. Do not call any tools. Summarize what you already learned, what failed, and the recommended next steps for the user. If you need a different approach, ask the user instead of retrying the same call.",
            self.describe()
        )
    }
}

/// Builds, tests and what reads their output: the same arguments are expected after each edit.
pub fn is_rebuild(name: &str) -> bool {
    matches!(name, tool::RUN_TERMINAL_COMMAND | tool::BUILD | tool::AWAIT_SHELL | tool::QEMU | tool::PTY_READ)
}

fn is_edit(name: &str) -> bool {
    matches!(name, tool::EDIT_FILE | tool::WRITE_FILE | tool::APPLY_PATCH | tool::CREATE_NEW_FILE | tool::DELETE_FILE)
}

/// Completing the steps of a plan one by one repeats `{action: "complete"}`.
fn is_plan(name: &str) -> bool {
    let name = name.strip_prefix("builtin_").unwrap_or(name);
    name.eq_ignore_ascii_case("plan") || name.eq_ignore_ascii_case("todo")
}

type Key = [u8; 20];

fn key(parts: &[&str]) -> Key {
    let mut hash = Sha1::new();
    for part in parts {
        hash.update(part.len().to_le_bytes());
        hash.update(part);
    }
    hash.finalize().into()
}

/// JSON with sorted keys, so that the order of the arguments does not matter.
fn canonical(value: &Value, out: &mut String) {
    match value {
        Value::Object(fields) => {
            let mut fields: Vec<_> = fields.iter().collect();
            fields.sort_unstable_by_key(|(name, _)| *name);
            for (name, value) in fields {
                *out += name;
                out.push('\u{0}');
                canonical(value, out);
                out.push('\u{1}');
            }
            out.push('}');
        }
        Value::Array(items) => {
            for item in items {
                canonical(item, out);
                out.push('\u{1}');
            }
            out.push(']');
        }
        other => *out += &other.to_string(),
    }
}

/// The text of arguments, whether they are an object or its JSON (`canonicalizeToolArgs`).
fn canonical_args(args: &Value) -> String {
    let mut out = String::new();
    match args {
        Value::Null => out.push('}'),
        Value::String(text) => match serde_json::from_str::<Value>(text) {
            Ok(Value::String(text)) => out = js::trim(&text).into(),
            Ok(value) => return canonical_args(&value),
            Err(_) if js::trim(text).is_empty() => out.push('}'),
            Err(_) => out = js::trim(text).into(),
        },
        _ => canonical(args, &mut out),
    }
    out
}

/// A call, reduced to what the rules compare.
#[derive(Clone, Debug)]
struct Seen {
    name: String,
    /// Name and arguments.
    call: Key,
    failed: bool,
    /// The errors in the output of a build or test; `None` when there are none.
    errors: Option<String>,
    /// A file and what an edit made of it.
    state: Option<(String, Key)>,
    /// Name, arguments that matter and failure, of a call that failed.
    attempt: Option<Key>,
}

impl Seen {
    fn new(name: &str, args: &Value, output: &str, ok: bool) -> Self {
        let failed = !ok || (output.contains("Tool call \"") && output.contains(" failed"));
        let errors = (failed || is_rebuild(name)).then(|| diagnostic_signature(output)).filter(|errors| errors != "ok");
        let parsed = args.as_str().and_then(|text| serde_json::from_str(text).ok());
        let fields = parsed.as_ref().unwrap_or(args);
        let state = if failed { None } else { edited_state(name, fields) };
        let attempt = (failed && !is_rebuild(name)).then(|| attempt(name, fields, errors.as_deref(), output)).flatten();
        Self { name: name.into(), call: key(&[name, &canonical_args(args)]), failed, errors: errors.filter(|_| is_rebuild(name)), state, attempt }
    }
}

fn attempt(name: &str, args: &Value, errors: Option<&str>, output: &str) -> Option<Key> {
    let output = re!(r"\s+").replace_all(output, " ");
    let failure = errors.unwrap_or_else(|| js::truncate(js::trim(&output), 400));
    let mut material = args.clone();
    if let Value::Object(fields) = &mut material {
        fields.retain(|name, _| !TRIVIAL_ARGS.contains(&name.as_str()));
    }
    (!failure.is_empty()).then(|| key(&[name, &canonical_args(&material), failure]))
}

fn edited_state(name: &str, args: &Value) -> Option<(String, Key)> {
    if !is_edit(name) {
        return None;
    }
    if name == tool::APPLY_PATCH {
        let patch = args["patch"].as_str()?;
        let mut files: Vec<&str> =
            re!(r"(?m)^\*\*\* Update File:\s*(.+)$").captures_iter(patch).filter_map(|found| Some(js::trim(found.get(1)?.as_str()))).collect();
        files.sort_unstable();
        return (!files.is_empty()).then(|| (files.join("+"), key(&[js::trim(patch)])));
    }
    let first = |names: &[&str]| names.iter().map(|name| &args[*name]).find(|value| !value.is_null());
    let file = first(&["filepath", "path", "file_path"])?.as_str().filter(|file| !file.is_empty())?;
    let state = match &args["edits"] {
        Value::Array(edits) => canonical_args(&edits.iter().map(|edit| edit["new_string"].clone()).collect()),
        _ => match first(&["new_string", "content", "contents"])? {
            Value::String(text) => text.clone(),
            other => canonical_args(other),
        },
    };
    Some((file.into(), key(&[&state])))
}

/// A call that has not run yet.
#[derive(Clone, Copy, Debug)]
pub struct Pending<'a> {
    pub name: &'a str,
    pub args: &'a Value,
}

/// The calls of a turn and the rules over them.
#[derive(Clone, Debug)]
pub struct DoomLoop {
    threshold: Option<usize>,
    calls: Vec<Seen>,
    last: VecDeque<Step>,
}

impl DoomLoop {
    /// `threshold`: so many equal calls or failures in a row are a loop. `None` and 0 turn the rules off.
    pub fn new(threshold: Option<u32>) -> Self {
        let threshold = threshold.filter(|count| *count > 0).map(|count| if count == 1 { DEFAULT_THRESHOLD } else { count.min(MAX_THRESHOLD) } as usize);
        Self { threshold, calls: Vec::new(), last: VecDeque::new() }
    }

    pub fn is_on(&self) -> bool {
        self.threshold.is_some()
    }

    /// Calls of the turn before the loop started, such as before a wait for the user.
    pub fn with_calls<'a>(mut self, calls: impl IntoIterator<Item = &'a DoomLoopCall>) -> Self {
        for call in calls {
            let args = call.args.as_ref().unwrap_or(&Value::Null);
            self.push(&call.name, args, call.output.as_deref().unwrap_or_default(), call.ok != Some(false));
        }
        self
    }

    pub fn push(&mut self, name: &str, args: &Value, output: &str, ok: bool) {
        if !self.is_on() {
            return;
        }
        let seen = Seen::new(name, args, output, ok);
        self.last.push_back(Step { name: name.into(), args: Some(args.clone()), ok: !seen.failed, output: js::truncate(output, OUTPUT_FOR_JEV).into() });
        if self.last.len() > STEPS_FOR_JEV {
            self.last.pop_front();
        }
        self.calls.push(seen);
    }

    /// `detectDoomLoop`.
    pub fn detect(&self) -> Option<Hit> {
        self.detect_with(&[])
    }

    /// The loop that the calls so far would be together with calls that wait to run.
    pub fn detect_with(&self, pending: &[Pending<'_>]) -> Option<Hit> {
        let threshold = self.threshold?;
        let pending: Vec<Seen> = pending.iter().map(|call| Seen::new(call.name, call.args, "", true)).collect();
        let calls: Vec<&Seen> = self.calls.iter().chain(&pending).collect();
        if calls.len() < threshold {
            return repeated_question(&calls);
        }
        repeated_call(&calls, threshold)
            .or_else(|| repeated_build(&calls, threshold))
            .or_else(|| fail_streak(&calls, threshold))
            .or_else(|| oscillating_edit(&calls))
            .or_else(|| stuck_oracle(&calls, threshold))
            .or_else(|| repeated_question(&calls))
            .or_else(|| same_strategy(&calls, threshold))
    }

    /// The rules first, then Jev, who sees that other words are the same attempt.
    pub async fn detect_with_jev(&self, jev: Option<&Jev>, user_message: &str, cancel: &CancellationToken) -> Result<Option<Hit>> {
        if let Some(hit) = self.detect() {
            return Ok(Some(hit));
        }
        let Some(jev) = jev.filter(|_| self.is_on()) else { return Ok(None) };
        let steps: Vec<Step> = self.last.iter().cloned().collect();
        let repeated = jev.repeated_strategy(&steps, user_message, cancel).await?;
        Ok(repeated.map(|found| Hit::new(Kind::SameStrategy, found.count, &found.tool_name)))
    }
}

fn count<K: std::hash::Hash + Eq>(counts: &mut HashMap<K, usize>, key: K) -> usize {
    let count = counts.entry(key).or_default();
    *count += 1;
    *count
}

/// The same call again. An edit that worked starts the count anew.
fn repeated_call(calls: &[&Seen], threshold: usize) -> Option<Hit> {
    let start = calls.iter().rposition(|call| is_edit(&call.name) && !call.failed).map_or(0, |at| at + 1);
    let mut counts = IndexMap::<&Key, (usize, &str)>::new();
    for call in calls[start..].iter().filter(|call| !is_rebuild(&call.name) && !is_plan(&call.name)) {
        counts.entry(&call.call).or_insert((0, &call.name)).0 += 1;
    }
    let (count, name) = counts.into_values().find(|(count, _)| *count >= threshold)?;
    Some(Hit::new(Kind::Repeat, count, name))
}

/// The same build with the same errors, without an edit in between.
fn repeated_build(calls: &[&Seen], threshold: usize) -> Option<Hit> {
    let mut streak = 0;
    let mut last = None;
    for call in calls {
        if is_edit(&call.name) {
            last = None;
        } else if is_rebuild(&call.name) {
            let this = Some((&call.call, &call.errors));
            streak = if this == last { streak + 1 } else { 1 };
            last = this;
            if streak >= threshold {
                return Some(Hit::new(Kind::Repeat, streak, &call.name));
            }
        }
    }
    None
}

fn fail_streak(calls: &[&Seen], threshold: usize) -> Option<Hit> {
    let tail = &calls[calls.len() - threshold..];
    tail.iter().all(|call| call.failed).then(|| Hit::new(Kind::FailStreak, threshold, &tail[threshold - 1].name))
}

/// A, B, A, B.
fn oscillating_edit(calls: &[&Seen]) -> Option<Hit> {
    let mut files = HashMap::<&str, Vec<&Key>>::new();
    for call in calls {
        let Some((file, state)) = &call.state else { continue };
        let states = files.entry(file).or_default();
        states.push(state);
        if let [.., a, b, c, d] = states[..]
            && a == c
            && b == d
            && a != b
        {
            return Some(Hit::new(Kind::OscillatingEdit, states.len(), &call.name));
        }
    }
    None
}

/// The same errors again and again, whatever is edited in between. A clean build starts anew.
fn stuck_oracle(calls: &[&Seen], threshold: usize) -> Option<Hit> {
    let mut counts = HashMap::new();
    for call in calls.iter().filter(|call| is_rebuild(&call.name)) {
        let Some(errors) = &call.errors else {
            counts.clear();
            continue;
        };
        let count = count(&mut counts, errors);
        if count >= threshold {
            return Some(Hit::new(Kind::OracleStuck, count, &call.name));
        }
    }
    None
}

fn repeated_question(calls: &[&Seen]) -> Option<Hit> {
    let mut counts = HashMap::new();
    calls.iter().filter(|call| call.name == tool::ASK_USER).find_map(|call| {
        let count = count(&mut counts, &call.call);
        (count >= 2).then(|| Hit::new(Kind::RepeatQuestion, count, &call.name))
    })
}

/// The same failure of the same tool. It takes one more than the other rules, so that those report first.
fn same_strategy(calls: &[&Seen], threshold: usize) -> Option<Hit> {
    let mut counts = HashMap::new();
    calls.iter().find_map(|call| {
        let count = count(&mut counts, call.attempt.as_ref()?);
        (count > threshold).then(|| Hit::new(Kind::SameStrategy, count, &call.name))
    })
}

#[cfg(test)]
mod tests;
