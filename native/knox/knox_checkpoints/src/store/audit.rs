// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `events.jsonl`: what was done to a store, for the dashboard (CP-20, `auditLog.ts`).

use super::atomic;
use crate::time::Time;
use anyhow::Context;
use knox_util::{clock, js};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use serde_with::skip_serializing_none;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

pub const MAX_EVENTS: usize = 10_000;
pub const MAX_AGE_MS: i64 = 30 * 24 * 60 * 60 * 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Create,
    Restore,
    Delete,
    Import,
    Export,
    Share,
    Pin,
    Unpin,
    AiSession,
    StorageSnapshot,
    Branch,
    RecipeReplay,
    RecipeRevert,
    RecipeCapture,
    RecipeMatch,
    Stash,
    Checkout,
    CherryPick,
    Revert,
    Worktree,
    Bisect,
    Patch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Success,
    Failure,
}

#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    /// Set by [`append`] when empty.
    pub timestamp: String,
    pub action: Action,
    /// The machine; there is no other user id.
    #[serde(default)]
    pub user_id: String,
    pub outcome: Outcome,
    pub resource_id: Option<String>,
    pub duration_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub counts: Map<String, Value>,
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub details: Map<String, Value>,
}

impl Event {
    pub fn new(action: Action, outcome: Outcome) -> Self {
        Self {
            timestamp: String::new(),
            action,
            user_id: String::new(),
            outcome,
            resource_id: None,
            duration_ms: None,
            counts: Map::new(),
            error: None,
            details: Map::new(),
        }
    }

    pub fn success(action: Action) -> Self {
        Self::new(action, Outcome::Success)
    }

    pub fn failure(action: Action, error: impl ToString) -> Self {
        let error = error.to_string();
        Self { error: (!error.is_empty()).then_some(error), ..Self::new(action, Outcome::Failure) }
    }

    pub fn resource(mut self, id: &str) -> Self {
        self.resource_id = (!id.is_empty()).then(|| id.into());
        self
    }

    /// The time since `started` (`clock::now_ms`).
    pub fn since(mut self, started: i64) -> Self {
        self.duration_ms = Some((clock::now_ms() - started) as f64);
        self
    }

    pub fn count(mut self, name: &str, count: usize) -> Self {
        self.counts.insert(name.into(), count.into());
        self
    }

    pub fn detail(mut self, name: &str, value: impl Into<Value>) -> Self {
        self.details.insert(name.into(), value.into());
        self
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_events: usize,
    pub max_age_ms: i64,
}

impl Default for Limits {
    fn default() -> Self {
        Self { max_events: MAX_EVENTS, max_age_ms: MAX_AGE_MS }
    }
}

impl Limits {
    fn too_old(self, timestamp: &str) -> bool {
        // An unreadable time stays: it goes with the number of events.
        Time::parse(timestamp).is_some_and(|time| time.0 < clock::now_ms() - self.max_age_ms)
    }
}

pub fn log_path(store: &Path) -> PathBuf {
    store.join("events.jsonl")
}

fn read_text(store: &Path) -> anyhow::Result<String> {
    let path = log_path(store);
    match fs::read(&path) {
        Ok(bytes) => Ok(String::from_utf8(bytes).unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(error).with_context(|| format!("cannot read {}", path.display())),
    }
}

/// The events with their lines. A damaged line is skipped, it does not cost the log.
fn parse(text: &str) -> impl Iterator<Item = (&str, Event)> {
    text.split('\n').map(js::trim).filter(|line| !line.is_empty()).filter_map(|line| Some((line, serde_json::from_str(line).ok()?)))
}

/// All events, oldest first.
pub fn read(store: &Path) -> anyhow::Result<Vec<Event>> {
    Ok(parse(&read_text(store)?).map(|(_, event)| event).collect())
}

/// Adds an event and drops those that are too old or too many.
pub fn append(store: &Path, mut event: Event, limits: Limits) -> anyhow::Result<Event> {
    if event.timestamp.is_empty() {
        event.timestamp = clock::now_iso();
    }
    if event.user_id.is_empty() {
        event.user_id = "unknown".into();
    }
    let path = log_path(store);
    let line = js::stringify(&event)? + "\n";
    fs::create_dir_all(store)
        .and_then(|()| OpenOptions::new().create(true).append(true).open(&path)?.write_all(line.as_bytes()))
        .with_context(|| format!("cannot write {}", path.display()))?;
    rotate(store, limits)?;
    Ok(event)
}

fn rotate(store: &Path, limits: Limits) -> anyhow::Result<()> {
    let text = read_text(store)?;
    // Events are in the order of their time, so the first one and the number tell whether there is anything to drop; reading
    // ten thousand events for each new one would cost more than the checkpoint.
    let first_is_old = parse(&text).next().is_none_or(|(_, event)| limits.too_old(&event.timestamp));
    if !first_is_old && text.lines().count() <= limits.max_events {
        return Ok(());
    }
    let all: Vec<(&str, Event)> = parse(&text).collect();
    let mut kept: Vec<&str> = all.iter().filter(|(_, event)| !limits.too_old(&event.timestamp)).map(|(line, _)| *line).collect();
    kept.drain(..kept.len().saturating_sub(limits.max_events));
    if kept.len() == all.len() {
        return Ok(());
    }
    let mut out = kept.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    atomic::write(&log_path(store), out.as_bytes())
}

/// The last `limit` events, newest first (`listAuditTrail`).
pub fn trail(store: &Path, limit: usize, action: Option<Action>) -> anyhow::Result<Vec<Event>> {
    let events = read(store)?;
    Ok(events.into_iter().rev().filter(|event| action.is_none_or(|action| event.action == action)).take(limit).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_util::testing::TempDir;

    fn at(timestamp: &str, action: Action, resource: &str) -> Event {
        Event { timestamp: timestamp.into(), user_id: "machine-1".into(), ..Event::success(action).resource(resource) }
    }

    fn resources(events: &[Event]) -> Vec<&str> {
        events.iter().map(|event| event.resource_id.as_deref().unwrap()).collect()
    }

    /// 2026-08-17.
    const NOW: i64 = 1_786_924_800_000;

    #[test]
    fn events_are_lines_and_the_trail_starts_with_the_newest() {
        let store = TempDir::new("audit");
        clock::set_for_test(Some(NOW));
        append(store.path(), at("2026-08-16T10:00:00.000Z", Action::Create, "cp_one").count("files", 2), Limits::default()).unwrap();
        let mut restore = Event::success(Action::Restore).resource("cp_one").since(NOW - 40).count("filesRestored", 2).count("filesFailed", 0);
        restore.error = Some("x".into());
        append(store.path(), restore.detail("name", "é"), Limits::default()).unwrap();
        clock::set_for_test(None);
        // The lines are those of 2.x.
        assert_eq!(
            fs::read_to_string(log_path(store.path())).unwrap(),
            "{\"timestamp\":\"2026-08-16T10:00:00.000Z\",\"action\":\"create\",\"userId\":\"machine-1\",\"outcome\":\"success\",\"resourceId\":\"cp_one\",\"counts\":{\"files\":2}}\n\
             {\"timestamp\":\"2026-08-17T00:00:00.000Z\",\"action\":\"restore\",\"userId\":\"unknown\",\"outcome\":\"success\",\"resourceId\":\"cp_one\",\"durationMs\":40,\
             \"counts\":{\"filesRestored\":2,\"filesFailed\":0},\"error\":\"x\",\"details\":{\"name\":\"é\"}}\n"
        );
        let actions = |action| trail(store.path(), 10, action).unwrap().iter().map(|event| event.action).collect::<Vec<_>>();
        assert_eq!(actions(None), [Action::Restore, Action::Create]);
        assert_eq!(actions(Some(Action::Restore)), [Action::Restore]);
        assert_eq!(trail(store.path(), 1, None).unwrap().len(), 1);
    }

    #[test]
    fn a_damaged_line_does_not_cost_the_log() {
        let store = TempDir::new("audit");
        let lines = [
            r#"{"timestamp":"2026-08-17T10:00:00.000Z","action":"create","userId":"m","outcome":"success"}"#,
            "{not-json",
            r#"{"timestamp":"2026-08-17T10:00:00.000Z","action":"unheard_of","userId":"m","outcome":"success"}"#,
            r#"{"timestamp":"2026-08-17T11:00:00.000Z","action":"pin","userId":"m","outcome":"success","resourceId":"cp_x"}"#,
            "",
        ];
        fs::write(log_path(store.path()), lines.join("\n")).unwrap();
        let events = read(store.path()).unwrap();
        assert_eq!(events.iter().map(|event| event.action).collect::<Vec<_>>(), [Action::Create, Action::Pin]);
        assert_eq!(read(&store.path().join("missing")).unwrap(), []);
    }

    #[test]
    fn old_events_and_those_above_the_limit_go() {
        let store = TempDir::new("audit");
        clock::set_for_test(Some(NOW));
        let limits = Limits { max_events: 2, ..Limits::default() };
        for (time, id) in
            [("2026-06-01T00:00:00.000Z", "old"), ("2026-08-10T00:00:00.000Z", "a"), ("2026-08-11T00:00:00.000Z", "b"), ("2026-08-12T00:00:00.000Z", "c")]
        {
            append(store.path(), at(time, Action::Create, id), limits).unwrap();
        }
        assert_eq!(resources(&read(store.path()).unwrap()), ["b", "c"]);
        clock::set_for_test(Some(NOW + MAX_AGE_MS));
        append(store.path(), at("2026-09-16T00:00:00.000Z", Action::Pin, "new"), limits).unwrap();
        clock::set_for_test(None);
        assert_eq!(resources(&read(store.path()).unwrap()), ["new"]);
    }
}
