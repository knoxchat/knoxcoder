// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the agent does in a turn: its steps, and the meter above the composer.

use knox_types::{ChatRole, PromptLog, ToolStatus};
use knox_util::i18n::Language;
use knox_util::js;
use serde_json::{Map, Value};

use crate::TEXTS;
use crate::state::{ChatState, History, HistoryItem, ToolCall};
use crate::tools::names::{self, ToolKind};
use crate::transcript::reply_text;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivityKind {
    Thinking,
    Read,
    Search,
    Edit,
    Test,
    Shell,
    Git,
    Task,
    Ask,
    Reply,
    Other,
}

impl ActivityKind {
    pub fn of_tool(name: &str, args: &Map<String, Value>) -> Self {
        let text = |key| args.get(key).and_then(Value::as_str).unwrap_or_default();
        let runs_tests = || {
            text("action") == "test"
                || re!(r"(?i)(^|[\s;&|])((npm|pnpm|yarn|bun|npx)\s+(run\s+)?(test|vitest|jest)|pytest\b|vitest\b|jest\b|mocha\b|phpunit\b|go\s+test\b|cargo\s+test\b|make\s+test\b)\b")
                    .is_match(text("command"))
        };
        match (names::bare(name).as_str(), names::kind(name)) {
            ("generate_tests", _) => Self::Test,
            ("git_status" | "git_diff" | "git_log" | "git_blame" | "git_commit" | "git_bisect", _) => Self::Git,
            ("task", _) => Self::Task,
            (_, ToolKind::AskUser) => Self::Ask,
            (_, ToolKind::Terminal) if runs_tests() => Self::Test,
            (_, ToolKind::Terminal) => Self::Shell,
            ("read_file" | "read_currently_open_file" | "glob" | "view_diff" | "kconfig", _) | (_, ToolKind::Subdirectory | ToolKind::RepoMap) => Self::Read,
            ("enhanced_search" | "search_web", _) | (_, ToolKind::Search) => Self::Search,
            ("composite_smart_edit" | "workspace_checkpoint", _) | (_, ToolKind::CreateFile | ToolKind::File) => Self::Edit,
            _ => Self::Other,
        }
    }

    pub fn label_key(self) -> &'static str {
        match self {
            Self::Thinking => "activityKindThinking",
            Self::Read => "activityKindRead",
            Self::Search => "activityKindSearch",
            Self::Edit => "activityKindEdit",
            Self::Test => "activityKindTest",
            Self::Shell => "activityKindShell",
            Self::Git => "activityKindGit",
            Self::Task => "activityKindTask",
            Self::Ask => "activityKindAsk",
            Self::Reply => "activityKindReply",
            Self::Other => "activityKindOther",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivityStatus {
    Pending,
    Running,
    Done,
    Canceled,
}

impl From<ToolStatus> for ActivityStatus {
    fn from(status: ToolStatus) -> Self {
        match status {
            ToolStatus::Generating | ToolStatus::Generated => Self::Pending,
            ToolStatus::Calling => Self::Running,
            ToolStatus::Done => Self::Done,
            ToolStatus::Canceled | ToolStatus::Errored => Self::Canceled,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    /// `tool:<call>`, `reasoning:<message>`, `thinking:<message>` or `reply:<message>`: where a click scrolls to.
    pub id: String,
    pub kind: ActivityKind,
    pub status: ActivityStatus,
    pub detail: Option<String>,
    /// The message with this step.
    pub index: usize,
    /// The state of the files before this step.
    pub checkpoint_id: Option<String>,
}

/// On one line of at most `max` characters.
fn shorten(text: &str, max: usize) -> String {
    let text = text.split(js::is_space).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ");
    if js::len(&text) <= max { text } else { format!("{}…", js::truncate(&text, max - 1)) }
}

fn file_name(path: &str) -> String {
    path.rsplit(['/', '\\']).find(|part| !part.is_empty()).unwrap_or(path).into()
}

/// What a tool works on, in a few words: the name of the file, the command or the query.
pub fn step_detail(name: &str, args: &Map<String, Value>) -> Option<String> {
    let text = |key: &str| args.get(key).and_then(Value::as_str).filter(|text| !text.is_empty());
    let name = names::bare(name);
    if let Some(path) = ["filepath", "path", "file_path", "target_directory", "directory_path"].iter().find_map(|key| text(key)) {
        return Some(file_name(path));
    }
    if let Some(command) = text("command") {
        return Some(shorten(command, 64));
    }
    if name == "build" {
        let parts: Vec<_> = text("action").into_iter().chain(text("extraArgs").or_else(|| text("extra_args"))).collect();
        if !parts.is_empty() {
            return Some(shorten(&parts.join(" "), 64));
        }
    }
    if let Some(words) = ["pattern", "query", "prompt"].iter().find_map(|key| text(key)) {
        return Some(shorten(words, 48));
    }
    if let Some(profile) = text("profile") {
        return Some(profile.into());
    }
    if let Some(patch) = text("patch") {
        return Some(crate::code_diff::first_patch_file(patch).map_or_else(|| "patch".into(), file_name));
    }
    match name.as_str() {
        "workspace_checkpoint" => text("checkpoint_id").map(|id| shorten(id, 16)).or_else(|| text("action").map(Into::into)),
        "read_currently_open_file" => Some("current file".into()),
        _ => None,
    }
}

/// The messages of the turn that the message `user` began, and where each is.
fn turn(history: &History, user: usize) -> impl Iterator<Item = (usize, &HistoryItem)> {
    let is_turn = history.get(user).is_some_and(|item| item.role == ChatRole::User);
    let items = history.iter().enumerate().skip(user + 1).take_while(|(_, item)| item.role != ChatRole::User);
    items.filter(move |_| is_turn).map(|(index, item)| (index, &**item))
}

fn checkpoint_of(call: &ToolCall) -> Option<String> {
    let find = |text: &str| re!(r"\[soul checkpoint=([^\s\]]+)\]").captures(text).map(|found| found[1].to_string());
    call.output.as_deref().and_then(find).or_else(|| call.output_items.iter().find_map(|item| find(&item.content)))
}

/// The steps of the turn that the message `user` began.
pub fn steps(history: &History, user: usize, is_streaming: bool) -> Vec<Step> {
    let mut steps = Vec::new();
    let step = |id: String, kind, is_running, index| {
        let status = if is_running { ActivityStatus::Running } else { ActivityStatus::Done };
        Step { id, kind, status, detail: None, index, checkpoint_id: None }
    };
    for (index, item) in turn(history, user) {
        match item.role {
            ChatRole::Tool => continue,
            ChatRole::Thinking => {
                let is_running = is_streaming && index + 1 == history.len();
                steps.push(step(format!("thinking:{}", item.id), ActivityKind::Thinking, is_running, index));
                continue;
            }
            _ => {}
        }
        if item.thinking_active || item.thinking.as_deref().is_some_and(|thinking| !js::trim(thinking).is_empty()) {
            steps.push(step(format!("reasoning:{}", item.id), ActivityKind::Thinking, item.thinking_active, index));
        }
        steps.extend(item.tool_calls.iter().map(|call| Step {
            id: format!("tool:{}", call.id),
            kind: ActivityKind::of_tool(&call.name, &call.parsed_args),
            status: call.status.into(),
            detail: step_detail(&call.name, &call.parsed_args),
            index,
            checkpoint_id: checkpoint_of(call),
        }));
        if item.tool_calls.is_empty() && item.role == ChatRole::Assistant && !reply_text(item).is_empty() {
            steps.push(step(format!("reply:{}", item.id), ActivityKind::Reply, false, index));
        }
    }
    steps
}

/// Steps shown before the user opens the list.
const VISIBLE_STEPS: usize = 8;

/// The newest steps, and how many are hidden before them.
pub fn visible_steps(steps: &[Step], is_expanded: bool) -> (&[Step], usize) {
    let hidden = if is_expanded { 0 } else { steps.len().saturating_sub(VISIBLE_STEPS) };
    (&steps[hidden..], hidden)
}

/// The step that runs, else the one that waits, else the last.
pub fn current_step(steps: &[Step]) -> Option<&Step> {
    let find = |status| steps.iter().find(|step| step.status == status);
    find(ActivityStatus::Running).or_else(|| find(ActivityStatus::Pending)).or(steps.last())
}

/// `Thinking · 3 reads · 1 edit`.
pub fn summary(steps: &[Step], language: Language) -> String {
    use ActivityKind::*;
    let count = |kinds: &[ActivityKind]| steps.iter().filter(|step| kinds.contains(&step.kind)).count();
    let text = |key: &str, count: usize| TEXTS.translate(language, key, &[("count", &count)]);
    let mut parts = Vec::new();
    if count(&[Thinking]) > 0 {
        parts.push(text("activitySummaryThinking", 0));
    }
    for (kind, one, many) in [
        (Read, "activitySummaryReads", "activitySummaryReads_plural"),
        (Search, "activitySummarySearches", "activitySummarySearches_plural"),
        (Edit, "activitySummaryEdits", "activitySummaryEdits_plural"),
        (Test, "activitySummaryTests", "activitySummaryTests_plural"),
    ] {
        match count(&[kind]) {
            0 => {}
            1 => parts.push(text(one, 1)),
            count => parts.push(text(many, count)),
        }
    }
    let other = count(&[Shell, Git, Task, Ask, Reply, Other]);
    if other > 0 {
        parts.push(text("activitySummaryOther", other));
    }
    if parts.is_empty() { text("activityWorking", 0) } else { parts.join(" · ") }
}

/// `1m 5s`.
pub fn format_duration(ms: i64) -> String {
    let seconds = ms.max(0) / 1000;
    match (seconds / 3600, seconds / 60 % 60, seconds % 60) {
        (0, 0, seconds) => format!("{seconds}s"),
        (0, minutes, 0) => format!("{minutes}m"),
        (0, minutes, seconds) => format!("{minutes}m {seconds}s"),
        (hours, 0, _) => format!("{hours}h"),
        (hours, minutes, _) => format!("{hours}h {minutes}m"),
    }
}

/// `4.2s`, for a clock that runs.
pub fn format_elapsed(ms: i64) -> String {
    let seconds = ms.max(0) as f64 / 1000.;
    if seconds < 60. { js::to_fixed(seconds, 1) + "s" } else { format!("{}m {}s", (seconds / 60.) as i64, js::to_fixed(seconds % 60., 1)) }
}

/// How the dots of the loading row move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadingPattern {
    Drive,
    Dots,
    Orbit,
}

impl LoadingPattern {
    /// Length of a round, in milliseconds.
    pub fn duration(self) -> u32 {
        if self == Self::Orbit { 950 } else { 650 }
    }

    /// When each of the 3×3 dots lights up, in milliseconds. `None` = it stays dark.
    pub fn delays(self) -> [Option<u32>; 9] {
        const CLOCKWISE: [usize; 8] = [0, 1, 2, 5, 8, 7, 6, 3];
        std::array::from_fn(|dot| match self {
            Self::Orbit => CLOCKWISE.iter().position(|other| *other == dot).map(|place| place as u32 * 110),
            _ => Some((dot % 3 + (dot / 3).abs_diff(1)) as u32 * 90),
        })
    }
}

/// The label and the dots of the loading row. The context comes first, then what the agent does.
pub fn loading_label(is_gathering_context: bool, current: Option<ActivityKind>) -> (&'static str, LoadingPattern) {
    if is_gathering_context {
        return ("gatheringContext", LoadingPattern::Dots);
    }
    let pattern = match current {
        Some(ActivityKind::Thinking | ActivityKind::Reply) => LoadingPattern::Orbit,
        Some(ActivityKind::Read | ActivityKind::Search) => LoadingPattern::Dots,
        _ => LoadingPattern::Drive,
    };
    (current.map_or("activityLoading", ActivityKind::label_key), pattern)
}

/// Whether a tool runs that the turn waits for. Subagents run beside it.
pub fn has_running_tool(history: &History) -> bool {
    let calls = history.iter().rev().map(|item| &item.tool_calls).find(|calls| !calls.is_empty());
    calls.is_some_and(|calls| calls.iter().any(|call| call.status == ToolStatus::Calling && names::kind(&call.name) != ToolKind::Subagent))
}

/// Whether the clock of the meter runs.
pub fn is_live(chat: &ChatState) -> bool {
    chat.is_streaming || chat.is_gathering_context || has_running_tool(&chat.history)
}

/// Rounds of tools in a turn that is over, for the meter of a chat that was stopped or opened again.
pub fn finished_rounds(history: &History, user: usize) -> usize {
    let is_finished = |item: &HistoryItem| !item.tool_calls.is_empty() && item.tool_calls.iter().all(|call| call.status != ToolStatus::Calling);
    turn(history, user).filter(|(_, item)| item.role == ChatRole::Assistant && is_finished(item)).count()
}

/// The requests of a turn.
pub fn prompt_logs(history: &History, user: usize) -> impl Iterator<Item = &PromptLog> {
    history.get(user).into_iter().flat_map(|item| &item.prompt_logs).chain(turn(history, user).flat_map(|(_, item)| &item.prompt_logs))
}

/// The tokens the providers reported; a quarter of the characters for requests without a report.
pub fn tokens<'a>(logs: impl Iterator<Item = &'a PromptLog>) -> u64 {
    let (mut reported, mut chars) = (0, 0);
    for log in logs {
        let used = log.usage.as_ref().map_or(0, |usage| usage.prompt_tokens.unwrap_or(0) + usage.completion_tokens.unwrap_or(0));
        reported += used;
        if used == 0 {
            chars += (js::len(&log.prompt) + js::len(&log.completion)) as u64;
        }
    }
    reported + chars.div_ceil(4)
}

/// `4.2k`.
pub fn format_tokens(tokens: u64) -> String {
    const UNITS: [&str; 5] = ["", "k", "m", "b", "t"];
    let (mut value, mut unit) = (tokens as f64, 0);
    while value >= 1000. && unit < UNITS.len() - 1 {
        (value, unit) = (value / 1000., unit + 1);
    }
    if unit > 0 && js::round(value) >= 1000. && unit < UNITS.len() - 1 {
        return format!("1.0{}", UNITS[unit + 1]);
    }
    let digits = usize::from(unit > 0 && value < 9.95);
    js::to_fixed(if digits == 0 { js::round(value) } else { value }, digits) + UNITS[unit]
}

/// The model role and skill that Jev chose for the turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JevChoice {
    pub route: String,
    pub skill: Option<String>,
}

pub fn jev_choice<'a>(mut logs: impl Iterator<Item = &'a PromptLog>) -> Option<JevChoice> {
    logs.find_map(|log| {
        let turn = log.jev.as_ref()?.get("turn").filter(|turn| turn["source"] == "jev")?;
        let text = |key: &str| turn[key].as_str().filter(|text| !text.is_empty()).map(Into::into);
        Some(JevChoice { route: text("route")?, skill: text("skill") })
    })
}

/// How long the turn takes or took, in milliseconds.
pub fn elapsed(history: &History, user: usize, now: i64, is_streaming: bool) -> i64 {
    let created = |item: &HistoryItem| item.created_at.as_deref().and_then(js::parse_date);
    let Some(start) = history.get(user).and_then(|item| created(item)) else { return 0 };
    let end = if is_streaming { now } else { turn(history, user).flat_map(|(_, item)| [created(item), item.thinking_end_at]).flatten().max().unwrap_or(start) };
    (end - start).max(0)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::json;

    fn call(id: &str, name: &str, args: &str, status: ToolStatus) -> ToolCall {
        ToolCall { parsed_args: json::parse_args(args), ..ToolCall::new(id, name, args, status) }
    }

    fn item(id: &str, role: ChatRole, content: &str, tool_calls: Vec<ToolCall>) -> HistoryItem {
        HistoryItem { id: id.into(), tool_calls, ..HistoryItem::new(role, content) }
    }

    #[test]
    fn steps_of_a_turn() {
        let read = call("t1", "builtin_read_file", r#"{"filepath":"src/a.ts"}"#, ToolStatus::Done);
        let mut edit = call("e1", "builtin_edit_file", r#"{"filepath":"b.ts"}"#, ToolStatus::Calling);
        edit.output = Some("[soul checkpoint=cp-turn-1] ok".into());
        let thinking = HistoryItem { thinking: Some("plan".into()), thinking_active: true, ..item("a1", ChatRole::Assistant, "", vec![read]) };
        let history = History::from(vec![
            item("u1", ChatRole::User, "do work", vec![]),
            thinking,
            item("a2", ChatRole::Assistant, "", vec![edit]),
            item("a3", ChatRole::Assistant, "done", vec![]),
            item("u2", ChatRole::User, "more", vec![]),
        ]);
        let steps = steps(&history, 0, true);
        use ActivityKind::*;
        use ActivityStatus::*;
        assert_eq!(
            steps.iter().map(|step| (step.id.as_str(), step.kind, step.status, step.detail.as_deref(), step.index)).collect::<Vec<_>>(),
            [
                ("reasoning:a1", Thinking, Running, None, 1),
                ("tool:t1", Read, Done, Some("a.ts"), 1),
                ("tool:e1", Edit, Running, Some("b.ts"), 2),
                ("reply:a3", Reply, Done, None, 3)
            ]
        );
        assert_eq!(steps[2].checkpoint_id.as_deref(), Some("cp-turn-1"));
        assert_eq!(current_step(&steps).unwrap().id, "reasoning:a1");
        assert_eq!(summary(&steps, Language::English), "Thinking · 1 read · 1 edit · 1 other");
        assert_eq!((finished_rounds(&history, 0), super::steps(&history, 1, true).len(), super::steps(&history, 9, true).len()), (1, 0, 0));
        let many = vec![steps[0].clone(); 10];
        assert_eq!((visible_steps(&many, false).0.len(), visible_steps(&many, false).1, visible_steps(&many, true).1), (8, 2, 0));
    }

    #[test]
    fn kinds_and_details() {
        use ActivityKind::*;
        for (name, args, kind, detail) in [
            ("builtin_build", json!({"action": "check", "extraArgs": "--release"}), Shell, Some("check --release")),
            ("builtin_build", json!({"action": "test"}), Test, Some("test")),
            ("builtin_run_terminal_command", json!({"command": "cd x && npm run test"}), Test, Some("cd x && npm run test")),
            ("builtin_run_terminal_command", json!({"command": "ls"}), Shell, Some("ls")),
            ("builtin_read_currently_open_file", json!({}), Read, Some("current file")),
            ("builtin_git_status", json!({}), Git, None),
            ("builtin_task", json!({"profile": "explore"}), Task, Some("explore")),
            ("builtin_ask_user", json!({}), Ask, None),
            ("builtin_glob", json!({"pattern": "*.rs"}), Read, Some("*.rs")),
            ("builtin_search_web", json!({"query": "a".repeat(60)}), Search, Some(&*("a".repeat(47) + "…"))),
            ("builtin_apply_patch", json!({"patch": "*** Begin Patch\n*** Update File: src/a.rs\n"}), Edit, Some("a.rs")),
            ("builtin_workspace_checkpoint", json!({"action": "create"}), Edit, Some("create")),
            ("builtin_plan", json!({}), Other, None),
        ] {
            let args = args.as_object().unwrap();
            assert_eq!((ActivityKind::of_tool(name, args), step_detail(name, args).as_deref()), (kind, detail), "{name}");
        }
    }

    #[test]
    fn the_meter() {
        let history = |name: &str| {
            History::from(vec![item("u", ChatRole::User, "x", vec![]), item("a", ChatRole::Assistant, "", vec![call("t", name, "{}", ToolStatus::Calling)])])
        };
        assert!(has_running_tool(&history("builtin_edit_file")) && !has_running_tool(&history("builtin_task")));
        let chat = |is_gathering_context| ChatState { is_gathering_context, ..ChatState::default() };
        assert!(is_live(&chat(true)) && !is_live(&chat(false)));
        assert_eq!(loading_label(true, None), ("gatheringContext", LoadingPattern::Dots));
        assert_eq!(loading_label(false, None), ("activityLoading", LoadingPattern::Drive));
        assert_eq!(loading_label(false, Some(ActivityKind::Shell)), ("activityKindShell", LoadingPattern::Drive));
        assert_eq!(loading_label(false, Some(ActivityKind::Thinking)).1, LoadingPattern::Orbit);
        assert_eq!(loading_label(false, Some(ActivityKind::Read)).1, LoadingPattern::Dots);
        assert_eq!(LoadingPattern::Orbit.delays()[3..5], [Some(770), None]);
        assert_eq!(LoadingPattern::Drive.delays()[..4], [Some(90), Some(180), Some(270), Some(0)]);
    }

    #[test]
    fn tokens_and_time() {
        assert_eq!([420, 4200, 42_000, 1_356_000, 999_999].map(format_tokens), ["420", "4.2k", "42k", "1.4m", "1.0m"]);
        assert_eq!([-1, 1500, 60_000, 65_000, 3_600_000, 3_720_000].map(format_duration), ["0s", "1s", "1m", "1m 5s", "1h", "1h 2m"]);
        assert_eq!([0, 4200, 62_300].map(format_elapsed), ["0.0s", "4.2s", "1m 2.3s"]);
        let log = |value| serde_json::from_value::<PromptLog>(value).unwrap();
        let plain = log(
            json!({"modelTitle": "m", "completionOptions": {"model": "m"}, "prompt": "abcdabcd", "completion": "efghij", "jev": {"turn": {"source": "jev", "route": "view_read", "skill": "qemu"}}}),
        );
        let reported = log(
            json!({"modelTitle": "m", "completionOptions": {"model": "m"}, "prompt": "abcd", "completion": "", "usage": {"promptTokens": 10, "completionTokens": 5}}),
        );
        assert_eq!(tokens([&plain, &reported].into_iter()), 19);
        assert_eq!(jev_choice([&reported, &plain].into_iter()), Some(JevChoice { route: "view_read".into(), skill: Some("qemu".into()) }));
        let at = |ms| Some(js::iso_string(ms));
        let history = History::from(vec![
            HistoryItem { created_at: at(1000), ..item("u", ChatRole::User, "x", vec![]) },
            HistoryItem { created_at: at(5000), prompt_logs: vec![plain], ..item("a", ChatRole::Assistant, "ok", vec![]) },
        ]);
        assert_eq!((elapsed(&history, 0, 9000, false), elapsed(&history, 0, 9000, true), prompt_logs(&history, 0).count()), (4000, 8000, 1));
    }
}
