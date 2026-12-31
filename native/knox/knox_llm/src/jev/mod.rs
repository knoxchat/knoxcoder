// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Jev, a small decision model that judges turns, answers and tool calls (`core/jev`).
//!
//! It gives advice only: while it is off, cannot be reached or answers nonsense, everything goes on with heuristics, unless
//! `jev.failOpen` is false. It never decides whether a tool may run. A request holds the user's message, the last turns, tool
//! names, shortened arguments and outputs, the text of old messages when a chat is shortened, and for a citation check the
//! start of the file that was quoted. Secrets are blanked in all of it, which 2.x did not do.
//!
//! Every request has a time limit, and after three failures in a row Jev rests for five minutes (K-007), so a dead network
//! never slows down the chat for long.

mod answer;
mod chat;
pub mod citation;
mod client;
pub mod config;
pub mod guardrail;
mod profile;
mod questions;
mod skill;
mod steps;
#[cfg(test)]
mod tests;
mod turn;

pub use citation::{Citation, Review, prompt_log};
pub use config::{Provider, Runtime};
pub use guardrail::Guardrail;
pub use skill::{Skill, SkillAdvice};
pub use steps::{RepeatedStrategy, Step, Trace, TraceScore, blend_relevance};
pub use turn::{CLARIFY_HINT, Judgment, Route, Source, Turn, escalate_reasoning_effort};

use crate::http::{Http, LlmError, LlmErrorKind};
use crate::oauth::session::SessionKeys;
use answer::Answers;
use anyhow::Result;
use config::Settings;
use knox_types::{CancellationToken, JevConfig, ModelDescription};
use knox_util::redact::redact_secrets;
use knox_util::{clock, js, log::Logger};
use questions::Questions;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

const LOG: Logger = Logger("jev");

/// The longest wait for a check that holds up the agent, and for everything else.
const GATE_LIMIT: Duration = Duration::from_secs(2);
const LIMIT: Duration = Duration::from_secs(8);
const FAILURES_UNTIL_REST: u32 = 3;
const REST_MS: i64 = 5 * 60_000;
const LOG_ENTRIES: usize = 200;

/// Clones share the config, the log and the rest after failures.
#[derive(Clone)]
pub struct Jev(Arc<Inner>);

struct Inner {
    keys: SessionKeys,
    http: Http,
    /// Takes the place of the provider's address.
    origin: Option<String>,
    state: Mutex<State>,
    observer: Mutex<Option<Observer>>,
}

type Observer = Arc<dyn Fn(Event<'_>) + Send + Sync>;

#[derive(Default)]
struct State {
    settings: Settings,
    activity: Activity,
    log: VecDeque<LogEntry>,
}

/// What a status display has to know about.
#[derive(Clone, Copy, Debug)]
pub enum Event<'a> {
    Configured,
    Activity,
    Asked(&'a LogEntry),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Activity {
    pub in_flight: u32,
    /// Jev rests until then (milliseconds since 1970; 0 when it never had to).
    pub resting_until: i64,
    pub failures: u32,
    pub last_call_at: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// The agent waits for it.
    Gate,
    Route,
    Unspecified,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Ok,
    Error,
    Timeout,
    Skipped,
}

/// One request, for the output channel. Its text has no content of the chat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogEntry {
    pub at: i64,
    pub purpose: Purpose,
    pub questions: Vec<String>,
    pub outcome: Outcome,
    pub ms: i64,
    pub model: String,
    pub error: Option<String>,
}

impl fmt::Display for LogEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let outcome = match self.outcome {
            Outcome::Ok => "ok",
            Outcome::Error => "error",
            Outcome::Timeout => "timeout",
            Outcome::Skipped => "skipped",
        };
        let purpose = match self.purpose {
            Purpose::Gate => "gate",
            Purpose::Route => "route",
            Purpose::Unspecified => "unspecified",
        };
        write!(f, "{} {outcome} {purpose} {}ms [{}] {}", js::iso_string(self.at), self.ms, self.questions.join(","), self.model)?;
        self.error.iter().try_for_each(|error| write!(f, " {error}"))
    }
}

fn error(kind: LlmErrorKind, message: impl Into<String>) -> anyhow::Error {
    LlmError::new(kind, message).into()
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Counts a request as running until it ends, also when nobody waits for it any more.
struct InFlight<'a>(&'a Jev);

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        lock(&self.0.0.state).activity.in_flight -= 1;
        self.0.tell(Event::Activity);
    }
}

impl Jev {
    pub fn new(keys: SessionKeys) -> Self {
        Self::with_origin(keys, None)
    }

    /// `origin` replaces the address of both providers, for a local server in tests.
    pub fn with_origin(keys: SessionKeys, origin: Option<String>) -> Self {
        Self(Arc::new(Inner { keys, http: Http::new(None), origin, state: Mutex::default(), observer: Mutex::default() }))
    }

    /// Takes the `jev:` block of a loaded config. `chat_models` are the selected model, then the others of the chat role, then the
    /// rest: Jev uses the provider and key of the first one that is on KnoxChat or OpenRouter.
    pub fn configure(&self, config: Option<&JevConfig>, chat_models: &[&ModelDescription]) {
        lock(&self.0.state).settings = Settings::new(config, chat_models);
        self.tell(Event::Configured);
    }

    pub fn runtime(&self) -> Runtime {
        let settings = lock(&self.0.state).settings.clone();
        settings.runtime(&self.0.keys)
    }

    pub fn activity(&self) -> Activity {
        lock(&self.0.state).activity
    }

    /// The last 200 requests, oldest first.
    pub fn log(&self) -> Vec<LogEntry> {
        lock(&self.0.state).log.iter().cloned().collect()
    }

    /// Calls `observer` on every change, on the thread that made it. It replaces the one before.
    pub fn observe(&self, observer: impl Fn(Event<'_>) + Send + Sync + 'static) {
        *lock(&self.0.observer) = Some(Arc::new(observer));
    }

    fn tell(&self, event: Event<'_>) {
        let observer = lock(&self.0.observer).clone();
        if let Some(observer) = observer {
            observer(event);
        }
    }

    fn record(&self, entry: LogEntry) {
        LOG.debug(&entry);
        {
            let log = &mut lock(&self.0.state).log;
            if log.len() == LOG_ENTRIES {
                log.pop_front();
            }
            log.push_back(entry.clone());
        }
        self.tell(Event::Asked(&entry));
    }

    /// Asks within the configured time, or within what is `left` of it.
    async fn ask(
        &self,
        runtime: &Runtime,
        purpose: Purpose,
        mut state: Value,
        mut questions: Questions,
        left: Option<Duration>,
        cancel: &CancellationToken,
    ) -> Result<Answers> {
        let at = clock::now_ms();
        let names = questions.keys().cloned().collect();
        let entry = |outcome, error: Option<&str>| LogEntry {
            at,
            purpose,
            questions: names,
            outcome,
            ms: clock::now_ms() - at,
            model: runtime.model.clone(),
            error: error.map(|error| js::truncate(error, 200).to_string()),
        };
        let resting = lock(&self.0.state).activity.resting_until - at;
        if resting > 0 {
            let reason = format!("circuit open for {}s more", (resting + 999) / 1000);
            self.record(entry(Outcome::Skipped, Some(&reason)));
            return Err(error(LlmErrorKind::Connection, format!("Jev skipped: {reason}")));
        }

        let limit = left.unwrap_or(runtime.timeout).min(if purpose == Purpose::Gate { GATE_LIMIT } else { LIMIT });
        {
            let activity = &mut lock(&self.0.state).activity;
            activity.in_flight += 1;
            activity.last_call_at = Some(at);
        }
        let _in_flight = InFlight(self);
        self.tell(Event::Activity);
        blank_secrets(&mut state);
        questions.values_mut().for_each(blank_secrets);
        let result = client::ask(&self.0.http, self.0.origin.as_deref(), runtime, &state, questions, limit, cancel).await;

        let failure = result.as_ref().err();
        let cancelled = failure.is_some_and(crate::is_cancelled);
        let opened = {
            let activity = &mut lock(&self.0.state).activity;
            activity.failures = match failure {
                None => 0,
                Some(_) if cancelled => activity.failures,
                Some(_) => activity.failures + 1,
            };
            let opened = activity.failures >= FAILURES_UNTIL_REST;
            if opened {
                activity.failures = 0;
                activity.resting_until = clock::now_ms() + REST_MS;
            }
            opened
        };
        if opened {
            LOG.warn(format!("Jev circuit opened after {FAILURES_UNTIL_REST} consecutive failures; skipping for {} min", REST_MS / 60_000));
        }
        let outcome = match failure.map(|failure| failure.downcast_ref::<LlmError>().map(|error| error.kind)) {
            None => Outcome::Ok,
            Some(Some(LlmErrorKind::Timeout | LlmErrorKind::Cancelled)) => Outcome::Timeout,
            Some(_) => Outcome::Error,
        };
        self.record(entry(outcome, failure.map(ToString::to_string).as_deref()));
        result
    }
}

impl Runtime {
    /// A failure becomes `None`, for the caller to go on without Jev, unless the config wants to see it.
    fn lenient<T>(&self, what: &str, result: Result<T>) -> Result<Option<T>> {
        match result {
            Ok(value) => Ok(Some(value)),
            Err(error) if self.fail_open => {
                LOG.warn(format!("{what} failed open: {error}"));
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }
}

/// Blanks the secrets in all texts of a request, but not in images.
fn blank_secrets(value: &mut Value) {
    match value {
        Value::String(text) if !text.starts_with("data:") => {
            if let Cow::Owned(redacted) = redact_secrets(text) {
                *text = redacted;
            }
        }
        Value::Array(values) => values.iter_mut().for_each(blank_secrets),
        Value::Object(values) => values.values_mut().for_each(blank_secrets),
        _ => {}
    }
}

/// The first `chars` characters of a text, without secrets. They are blanked before the cut, because half a key has no known
/// shape. Only what is near the start is looked at, however long the text is.
fn clip(text: &str, chars: usize) -> Cow<'_, str> {
    const MARGIN: usize = 2_000;
    let start = js::truncate(text, chars + MARGIN);
    let mut clipped = redact_secrets(start);
    // The end of `start` may have cut a key in two.
    let end = if start.len() < text.len() { js::len(&clipped).saturating_sub(MARGIN).min(chars) } else { chars };
    match &mut clipped {
        Cow::Borrowed(text) => *text = js::truncate(text, end),
        Cow::Owned(text) => text.truncate(js::truncate(text, end).len()),
    }
    clipped
}

/// The text on one line, without the space around it.
fn one_line(text: &str) -> String {
    text.split(js::is_space).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ")
}

/// `omitJevToolDenialLines`: a recalled text without the lines about tools that Jev denied. It did that once, and a memory of it
/// would tell the model that a tool is banned.
pub fn omit_tool_denials(text: &str) -> String {
    let denial = re!(
        r"(?i)tool path does not match the request|tool is not relevant to the request|jev-denied|jev_denied|pick a different tool that matches the user request"
    );
    let kept = text.split('\n').filter(|line| !denial.is_match(line)).collect::<Vec<_>>().join("\n");
    js::trim(&re!(r"\n{3,}").replace_all(&kept, "\n\n")).to_string()
}
