// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Commands and subagents that run in the background, next to the chat.

use std::cmp::Reverse;

use knox_types::ToolStatus;
use knox_types::protocol::jobs::{BackgroundJob, JobAction, JobKind, JobStatus};
use knox_util::js;

use crate::State;
use crate::activity::format_duration;
use crate::state::{ChatMode, History};
use crate::text::Text;
use crate::tools::names::bare;

const TITLE: usize = 72;
const DETAIL: usize = 40;

/// On one line of at most `max` characters.
fn shorten(text: &str, max: usize) -> String {
    let text = text.split(js::is_space).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ");
    if js::len(&text) <= max { text } else { format!("{}…", js::truncate(&text, max - 1)) }
}

fn last_line(text: &str) -> Option<String> {
    text.lines().map(js::trim).rfind(|line| !line.is_empty()).map(|line| shorten(line, DETAIL))
}

/// The subagents that run. The host has no job for them.
fn subagents(history: &History) -> impl Iterator<Item = BackgroundJob> {
    let calls = history.iter().flat_map(|item| &item.tool_calls).filter(|call| bare(&call.name) == "task");
    calls.filter(|call| matches!(call.status, ToolStatus::Calling | ToolStatus::Generated | ToolStatus::Generating)).map(|call| {
        let text = |key: &str| call.parsed_args.get(key).and_then(serde_json::Value::as_str);
        let profile = text("profile").unwrap_or("explore").to_string();
        let output = call.output.as_deref().or_else(|| Some(call.output_items.first()?.content.as_str())).filter(|output| !output.is_empty());
        BackgroundJob {
            id: format!("task:{}", call.id),
            kind: JobKind::Task,
            title: text("prompt").filter(|prompt| !prompt.is_empty()).unwrap_or(&profile).into(),
            detail: output.and_then(last_line).or(Some(profile)),
            output: output.map(Into::into),
            ..Default::default()
        }
    })
}

/// The jobs of the host and the subagents: what runs first, then the newest.
pub fn visible(state: &State) -> Vec<BackgroundJob> {
    let mut jobs = state.panels.jobs.clone();
    for job in subagents(&state.chat.history) {
        if jobs.iter().all(|other| other.id != job.id) {
            jobs.push(job);
        }
    }
    jobs.sort_by_key(|job| (job.status != JobStatus::Running, Reverse(job.started_at.unwrap_or(0))));
    jobs
}

pub fn running(jobs: &[BackgroundJob]) -> usize {
    jobs.iter().filter(|job| job.status == JobStatus::Running).count()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobIcon {
    Spinner,
    Terminal,
    /// A subagent.
    Bot,
    /// A seat of the Department.
    Person,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobRow {
    pub id: String,
    pub icon: JobIcon,
    pub title: String,
    pub detail: Option<String>,
    /// How long it runs, or how it ended.
    pub status: Text,
    pub is_failed: bool,
    /// In this order. See [`action_texts`].
    pub actions: Vec<JobAction>,
    pub is_open: bool,
    /// Empty: `jobsNoOutput`.
    pub log: String,
}

/// The label and the tooltip of a button. Dismiss has a cross instead of a label.
pub fn action_texts(action: JobAction) -> Option<(&'static str, &'static str)> {
    match action {
        JobAction::Kill => Some(("jobsKill", "jobsKillHint")),
        JobAction::Merge => Some(("jobsMerge", "jobsMergeHint")),
        JobAction::Discard => Some(("jobsDiscard", "jobsDiscardHint")),
        JobAction::Dismiss => Some(("jobsDismissHint", "jobsDismissHint")),
        JobAction::Clear => Some(("jobsClearFinished", "jobsClearFinishedHint")),
        JobAction::List | JobAction::KillAll | JobAction::Start => None,
    }
}

impl JobRow {
    fn new(job: BackgroundJob, now: i64, open: Option<&str>) -> Self {
        use JobStatus::*;
        let elapsed = job.started_at.filter(|start| *start > 0).map(|start| format_duration(job.ended_at.unwrap_or(now) - start));
        let is_running = job.status == Running;
        let is_bg = job.kind == JobKind::Bg;
        let actions = [
            (JobAction::Kill, is_running && job.kind != JobKind::Task),
            (JobAction::Merge, is_bg && matches!(job.status, Exited | Failed | Done)),
            (JobAction::Discard, is_bg && !matches!(job.status, Merged | Discarded)),
            (JobAction::Dismiss, !is_running && !is_bg && job.kind != JobKind::Task),
        ];
        Self {
            icon: match job.kind {
                _ if is_running => JobIcon::Spinner,
                JobKind::Task => JobIcon::Bot,
                JobKind::Seat => JobIcon::Person,
                JobKind::Shell | JobKind::Bg => JobIcon::Terminal,
            },
            title: shorten(&job.title, TITLE),
            detail: job.detail.as_deref().filter(|detail| !detail.is_empty()).map(|detail| shorten(detail, DETAIL)),
            status: match job.status {
                Running => Text::Plain(elapsed.unwrap_or_default()),
                Killed | Discarded => Text::key("jobsStatusKilled"),
                Merged => Text::key("jobsStatusMerged"),
                Exited | Failed | Done => Text::with("jobsStatusExited", &[("code", &job.exit_code.map_or("—".into(), |code| code.to_string()))]),
            },
            is_failed: is_failed(&job),
            actions: actions.into_iter().filter(|(_, is_allowed)| *is_allowed).map(|(action, _)| action).collect(),
            is_open: open == Some(job.id.as_str()),
            log: job.output.as_deref().map(js::trim).unwrap_or_default().into(),
            id: job.id,
        }
    }
}

fn is_failed(job: &BackgroundJob) -> bool {
    job.status == JobStatus::Failed || (job.status == JobStatus::Exited && job.exit_code.is_some_and(|code| code != 0))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobsPanel {
    pub is_open: bool,
    pub title: Text,
    pub running: Option<Text>,
    pub failed: Option<Text>,
    /// Some ended: Clear shows.
    pub can_clear: bool,
    pub rows: Vec<JobRow>,
    /// A time in a row runs: show the panel again in a second.
    pub has_clock: bool,
}

impl JobsPanel {
    /// `now`: [`knox_util::clock::now_ms`].
    pub fn new(state: &State, now: i64) -> Option<Self> {
        let jobs = visible(state);
        if state.chat.mode != ChatMode::Agent || jobs.is_empty() {
            return None;
        }
        let count = |key, count: usize| (count > 0).then(|| Text::with(key, &[("count", &count)]));
        Some(Self {
            is_open: state.panels.jobs_open,
            title: Text::with("jobsCount", &[("count", &jobs.len())]),
            running: count("jobsRunning", running(&jobs)),
            failed: count("jobsFailedCount", jobs.iter().filter(|job| is_failed(job)).count()),
            can_clear: jobs.iter().any(|job| job.status != JobStatus::Running),
            has_clock: jobs.iter().any(|job| job.status == JobStatus::Running && job.started_at.is_some()),
            rows: jobs.into_iter().map(|job| JobRow::new(job, now, state.panels.session.open_job.as_deref())).collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use knox_util::i18n::Language;
    use serde_json::{Value, json};

    use super::*;
    use crate::state::{HistoryItem, ToolCall};
    use crate::text::assert_translated;

    fn state(jobs: Value) -> State {
        let mut state = State::default();
        state.panels.jobs = serde_json::from_value(jobs).unwrap();
        state
    }

    fn task(id: &str, args: &str, output: Option<&str>) -> HistoryItem {
        let call = ToolCall::new(id, "builtin_task", args, ToolStatus::Calling);
        let mut item = HistoryItem::reply();
        item.tool_calls = vec![ToolCall { output: output.map(Into::into), parsed_args: crate::json::parse_args(args), ..call }];
        item
    }

    #[test]
    fn subagents_are_jobs_while_they_run() {
        let mut state = state(json!([{ "id": "sh_1", "kind": "shell", "title": "cargo build", "status": "exited", "exitCode": 0, "output": "Finished" }]));
        let output = "task_child_1: started\ntask_child_1: step 2: builtin_read_file\n\n";
        let mut done = task("t3", "{}", None);
        done.tool_calls[0].status = ToolStatus::Done;
        state.chat.history.set(vec![task("t1", r#"{"prompt":"explore kernel","profile":"explore"}"#, Some(output)), task("t2", "{}", None), done]);
        let jobs = visible(&state);
        assert_eq!(jobs.iter().map(|job| job.id.as_str()).collect::<Vec<_>>(), ["task:t1", "task:t2", "sh_1"]);
        assert_eq!((jobs[0].title.as_str(), jobs[0].detail.as_deref()), ("explore kernel", Some("task_child_1: step 2: builtin_read_file")));
        assert_eq!((jobs[1].title.as_str(), jobs[1].detail.as_deref()), ("explore", Some("explore")));
        let panel = JobsPanel::new(&state, 0).unwrap();
        assert_eq!(panel.running, Some(Text::with("jobsRunning", &[("count", &2)])));
        assert_eq!((panel.can_clear, panel.has_clock, panel.failed, panel.is_open), (true, false, None, true));
        assert!(panel.rows[0].actions.is_empty(), "only the chat can stop it");
        state.chat.mode = ChatMode::Edit;
        assert_eq!(JobsPanel::new(&state, 0), None);
    }

    #[test]
    fn rows() {
        use JobAction::{Discard, Dismiss, Kill, Merge};
        let mut state = state(json!([
            { "id": "fmt", "kind": "shell", "title": "cargo fmt --check", "detail": "mod game;", "status": "exited", "exitCode": 1, "output": "\nmod game;\n" },
            { "id": "old", "kind": "shell", "title": "x\n".repeat(60), "status": "running", "startedAt": 1000 },
            { "id": "new", "kind": "bg", "title": "fix", "status": "running", "startedAt": 5000 },
            { "id": "bg", "kind": "bg", "title": "fix", "status": "failed", "exitCode": 1, "startedAt": 3000, "endedAt": 4000 },
            { "id": "merged", "kind": "bg", "title": "fix", "status": "merged", "startedAt": 2000 },
            { "id": "seat", "kind": "seat", "title": "review", "status": "killed" },
        ]));
        state.panels.session.open_job = Some("fmt".into());
        let panel = JobsPanel::new(&state, 66_000).unwrap();
        let shown: Vec<_> = panel.rows.iter().map(|row| (row.id.as_str(), row.status.show(Language::English), row.actions.clone(), row.is_failed)).collect();
        let expected = [
            ("new", "1m 1s", vec![Kill, Discard], false),
            ("old", "1m 5s", vec![Kill], false),
            ("bg", "exit 1", vec![Merge, Discard], true),
            ("merged", "merged", vec![], false),
            ("fmt", "exit 1", vec![Dismiss], true),
            ("seat", "stopped", vec![Dismiss], false),
        ];
        assert_eq!(shown, expected.map(|(id, status, actions, is_failed)| (id, status.to_string(), actions, is_failed)));
        let fmt = &panel.rows[4];
        assert_eq!((fmt.title.as_str(), fmt.detail.as_deref(), fmt.log.as_str(), fmt.is_open), ("cargo fmt --check", Some("mod game;"), "mod game;", true));
        assert_eq!((js::len(&panel.rows[1].title), panel.has_clock, panel.failed.is_some()), (TITLE, true, true));
        for action in [Kill, Merge, Discard, Dismiss, JobAction::Clear] {
            let (label, hint) = action_texts(action).unwrap();
            assert_translated([label, hint]);
        }
        assert_translated(["jobsNoOutput", "jobsOutputHint", "jobsStatusExited"]);
    }
}
