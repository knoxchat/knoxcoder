// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The agent's plan as the plan tool prints it, and how far the tools got in it since (`knoxGuiPanels.ts`).

use knox_types::ToolStatus;
use knox_util::js;
use serde_json::Value;

use crate::activity::{ActivityKind, step_detail};
use crate::code_diff::first_patch_file;
use crate::state::{History, HistoryItem, ToolCall, ToolOutputItem};
use crate::tools::names::bare;

const MARKER: &str = "Task Execution Plan";
const CLEARED: &str = "Task Execution Plan cleared.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepStatus {
    Pending,
    InProgress,
    Done,
    Skipped,
}

impl StepStatus {
    pub fn label_key(self) -> &'static str {
        match self {
            Self::Pending => "taskPlanStatusPending",
            Self::InProgress => "taskPlanStatusActive",
            Self::Done => "taskPlanStatusDone",
            Self::Skipped => "taskPlanStatusSkipped",
        }
    }

    fn is_open(self) -> bool {
        matches!(self, Self::Pending | Self::InProgress)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub id: String,
    pub title: String,
    pub status: StepStatus,
    /// What the last tool that worked on it did: a file or a command.
    pub activity: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskPlan {
    pub title: String,
    pub steps: Vec<Step>,
}

impl TaskPlan {
    fn parse(text: &str) -> Option<Self> {
        if !text.contains(MARKER) {
            return None;
        }
        let mut plan = Self { title: "Task plan".into(), steps: Vec::new() };
        for line in text.lines() {
            if let Some(title) = line.strip_prefix("Title:") {
                if !js::trim(title).is_empty() {
                    plan.title = js::trim(title).into();
                }
            } else if let Some(step) = re!(r"^\d+\. \[([ x*\-])\] (.*) \(([^)]+)\)\s*$").captures(line) {
                let status = match &step[1] {
                    "x" => StepStatus::Done,
                    "*" => StepStatus::InProgress,
                    "-" => StepStatus::Skipped,
                    _ => StepStatus::Pending,
                };
                plan.steps.push(Step { id: step[3].into(), title: step[2].into(), status, activity: None });
            }
        }
        Some(plan)
    }

    /// The newest plan of the chat, unless the agent cleared it.
    pub fn latest(history: &[impl AsRef<HistoryItem>]) -> Option<Self> {
        match history.iter().rev().find_map(|item| news(item.as_ref()).next())? {
            News::Plan(plan) => Some(plan),
            News::Cleared => None,
        }
    }

    pub fn remaining(&self) -> impl Iterator<Item = &Step> {
        self.steps.iter().filter(|step| step.status.is_open())
    }

    pub fn done(&self) -> usize {
        self.steps.iter().filter(|step| step.status == StepStatus::Done).count()
    }

    pub fn current(&self) -> Option<&Step> {
        self.steps.iter().find(|step| step.status == StepStatus::InProgress)
    }

    /// How full the bar is, in percent. The current step counts a little.
    pub fn progress(&self) -> f64 {
        let current = if self.current().is_some() { 0.4 } else { 0. };
        ((self.done() as f64 + current) / self.steps.len().max(1) as f64 * 100.).min(100.)
    }

    /// The same as long as it has the same steps.
    pub fn structure(&self) -> String {
        format!("{}|{}", self.title, self.steps.iter().map(|step| step.id.as_str()).collect::<Vec<_>>().join(","))
    }
}

/// What an output says about the plan.
enum News {
    Plan(TaskPlan),
    Cleared,
}

fn news(item: &HistoryItem) -> impl Iterator<Item = News> {
    let outputs = item.tool_calls.iter().flat_map(|call| {
        let items = call.output_items.iter().map(|ToolOutputItem { name, description, content }| {
            (name.as_deref() == Some("Plan") && description.as_deref() == Some("cleared"), content.as_str())
        });
        items.chain(call.output.iter().map(|output| (false, output.as_str())))
    });
    outputs.chain([(false, item.content.as_str())]).filter_map(|(is_cleared, content)| {
        if is_cleared || content.contains(CLEARED) { Some(News::Cleared) } else { TaskPlan::parse(content).map(News::Plan) }
    })
}

/// Whether the output of a tool shows as text. The plan has its own panel, except when the tool could not read it.
pub fn shows_output(item: &ToolOutputItem) -> bool {
    let description = item.description.as_deref();
    let is_plan = item.content.contains(MARKER)
        || (item.name.as_deref() == Some("Plan") && matches!(description, Some("created" | "updated" | "listed" | "cleared" | "empty" | "error")));
    !is_plan || description == Some("error")
}

/// The plan with the steps that the tools finished or began since, because the model tells its plan late or never.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LivePlan {
    pub plan: TaskPlan,
    /// A step runs, or the model changes the plan.
    pub is_updating: bool,
    /// Changes when the model writes the plan anew, not with the progress of the tools.
    pub version: String,
}

impl LivePlan {
    /// Reads the whole chat, which takes a while in a large one. The controller keeps the result in `panels.plan`.
    pub fn new(history: &History) -> Option<Self> {
        let mut plan = TaskPlan::latest(history)?;
        let states = plan.steps.iter().map(|step| format!("{}:{:?}", step.id, step.status)).collect::<Vec<_>>().join(",");
        let version = format!("{}|{states}", plan.title);
        // From the first plan since the last clear: a later one may say less than the tools did before it.
        let mut start = history.len();
        for (index, item) in history.iter().enumerate() {
            for news in news(item) {
                start = if matches!(news, News::Cleared) { history.len() } else { start.min(index) };
            }
        }
        let targets: Vec<_> = plan.steps.iter().map(|step| Target::new(&step.title)).collect();
        let written: Vec<_> = plan.steps.iter().map(|step| step.status).collect();
        for call in history.iter().skip(start + 1).flat_map(|item| &item.tool_calls).filter(|call| !is_plan_tool(&call.name)) {
            apply(&mut plan.steps, &targets, Event::new(call));
        }
        // A tool that worked on a later step means that the open ones before it were finished. Where only the model says so,
        // its open steps are open.
        let is_moved =
            |index: usize| plan.steps[index].status != written[index] && matches!(plan.steps[index].status, StepStatus::Done | StepStatus::InProgress);
        if let Some(last) = (0..plan.steps.len()).rev().find(|index| is_moved(*index)) {
            plan.steps[..last].iter_mut().filter(|step| step.status.is_open()).for_each(|step| step.status = StepStatus::Done);
        }
        let last_change = history.iter().rev().flat_map(|item| item.tool_calls.iter().rev()).find(|call| is_plan_tool(&call.name));
        let is_updating = last_change.is_some_and(|call| is_running(call)) || plan.current().is_some();
        Some(Self { plan, is_updating, version })
    }
}

fn is_plan_tool(name: &str) -> bool {
    matches!(bare(name).as_str(), "plan" | "todo")
}

fn is_running(call: &ToolCall) -> bool {
    matches!(call.status, ToolStatus::Generating | ToolStatus::Generated | ToolStatus::Calling)
}

fn is_failed(call: &ToolCall) -> bool {
    // `0 failed` is how a test run says that all is well.
    let says_failed = |text: &str| re!(r"(?i)(\b\d+ )?failed").captures_iter(text).any(|found| found.get(1).is_none_or(|count| count.as_str() != "0 "));
    matches!(call.status, ToolStatus::Canceled | ToolStatus::Errored)
        || call
            .output_items
            .iter()
            .any(|item| item.name.as_deref() == Some("Tool Call Error") || item.description.as_deref().is_some_and(says_failed) || says_failed(&item.content))
        || call.output.as_deref().is_some_and(|output| re!(r#"Tool call ".+" failed"#).is_match(output))
}

/// What a step asks for, by its title.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Intent {
    Write,
    Shell,
    Test,
    Read,
    Any,
}

impl Intent {
    fn new(title: &str) -> Self {
        let commands = re!(
            r"(?i)\bcargo\s+(check|build|test|clippy|fmt|run|nextest|bench|doc|miri)\b|\b(verify|verification)\b|\b(npm|pnpm|yarn|bun)\s+(test|run|build)\b|\bmake\s+\S+|\bqemu\b"
        );
        if commands.is_match(title) {
            Self::Shell
        } else if re!(r"(?i)\b(unit tests?|add tests?|generate tests?|kselftest)\b").is_match(title) {
            Self::Test
        } else if path_hints(title).next().is_some() || re!(r"(?i)\b(create|write|add|edit|patch|implement|fix)\b").is_match(title) {
            Self::Write
        } else if re!(r"(?i)\b(read|explore|inspect|look|parse)\b").is_match(title) {
            Self::Read
        } else {
            Self::Any
        }
    }
}

/// The files that a title names. Versions like `0.8.0-alpha.1` are none.
fn path_hints(title: &str) -> impl Iterator<Item = &str> {
    let paths = re!(r"[A-Za-z0-9_./+-]+\.[A-Za-z][A-Za-z0-9]{0,7}").find_iter(title).map(|found| found.as_str());
    paths.filter(|path| !path.starts_with(|c: char| c.is_ascii_digit()) && !re!(r"(?i)alpha|beta|rc\d").is_match(path))
}

fn normalized(path: &str) -> String {
    let path = path.replace('\\', "/");
    path.strip_prefix("./").unwrap_or(&path).to_lowercase()
}

fn base(path: &str) -> &str {
    path.rsplit('/').find(|part| !part.is_empty()).unwrap_or(path)
}

/// The subcommands of `cargo` in a text.
fn cargo_commands(text: &str) -> Vec<String> {
    let found = re!(r"(?i)\bcargo\s+(fmt|test|clippy|check|build|run|nextest|bench|doc|miri)\b").captures_iter(text);
    let mut commands: Vec<_> = found.map(|found| found[1].to_lowercase()).collect();
    commands.sort_unstable();
    commands.dedup();
    commands
}

/// What a title says, read once for all tools.
struct Target {
    intent: Intent,
    title: String,
    files: Vec<String>,
    cargo: Vec<String>,
    names_cargo: bool,
    names_test: bool,
}

impl Target {
    fn new(title: &str) -> Self {
        let intent = Intent::new(title);
        Self {
            intent,
            title: title.to_lowercase(),
            files: path_hints(title).map(normalized).collect(),
            cargo: cargo_commands(title),
            names_cargo: re!(r"(?i)\b(verify|cargo)\b").is_match(title),
            names_test: intent == Intent::Test || re!(r"(?i)\btest\b").is_match(title),
        }
    }

    /// How well a tool fits the step. Below [`MIN_SCORE`] it worked on something else.
    fn score(&self, event: &Event) -> u32 {
        if !event.fits(self.intent) {
            return 0;
        }
        let mut score = 0;
        if let Some(path) = &event.path {
            for file in &self.files {
                if path == file || path.ends_with(&format!("/{file}")) {
                    score += 14;
                } else if base(path) == base(file) {
                    score += 12;
                } else if path.contains(file.as_str()) {
                    score += 8;
                }
            }
            if self.title.contains(base(path)) {
                score += 8;
            }
        }
        if let Some(command) = &event.command {
            let same = self.cargo.iter().filter(|name| event.cargo.contains(name)).count() as u32;
            if same > 0 {
                score += 14 * same;
            } else if self.names_cargo && re!(r"\bcargo\s+\w+").is_match(command) {
                score += 8;
            }
            if self.names_test && (event.kind == ActivityKind::Test || re!(r"\btest\b").is_match(command)) {
                score += 10;
            }
        } else if event.kind == ActivityKind::Test && self.intent == Intent::Test {
            score += 10;
        }
        score
    }
}

const MIN_SCORE: u32 = 8;

/// A tool that ran after the plan was written.
struct Event {
    kind: ActivityKind,
    name: String,
    path: Option<String>,
    command: Option<String>,
    cargo: Vec<String>,
    is_running: bool,
    is_failed: bool,
    activity: Option<String>,
}

impl Event {
    fn new(call: &ToolCall) -> Self {
        let text = |key: &str| call.parsed_args.get(key).and_then(Value::as_str).map(js::trim).filter(|text| !text.is_empty());
        let path = ["filepath", "path", "file_path", "target_file", "filename"].iter().find_map(|key| text(key));
        let command = text("command").map(str::to_lowercase);
        let is_failed = is_failed(call);
        Self {
            kind: ActivityKind::of_tool(&call.name, &call.parsed_args),
            name: bare(&call.name),
            path: path.or_else(|| text("patch").and_then(first_patch_file)).map(normalized),
            cargo: command.as_deref().map(cargo_commands).unwrap_or_default(),
            command,
            is_running: !is_failed && is_running(call),
            is_failed,
            activity: step_detail(&call.name, &call.parsed_args),
        }
    }

    fn fits(&self, intent: Intent) -> bool {
        let name = self.name.as_str();
        let is_shell = matches!(name, "run_terminal_command" | "await_shell" | "pty_start" | "build" | "qemu");
        let is_test = name == "generate_tests" || self.kind == ActivityKind::Test;
        match intent {
            Intent::Write => {
                let writes = matches!(name, "edit_file" | "write_file" | "delete_file" | "apply_patch" | "create_new_file" | "composite_smart_edit");
                writes || self.kind == ActivityKind::Edit
            }
            Intent::Shell => is_shell || self.kind == ActivityKind::Shell || (!self.is_running && self.kind == ActivityKind::Test),
            // Whether a command tests shows when it ends.
            Intent::Test => is_test || (self.is_running && is_shell),
            Intent::Read => {
                let reads = matches!(name, "read_file" | "read_currently_open_file" | "view_subdirectory" | "glob" | "exact_search" | "enhanced_search");
                reads || self.kind == ActivityKind::Read || (!self.is_running && self.kind == ActivityKind::Search)
            }
            Intent::Any => true,
        }
    }
}

/// Moves the step that fits `event` best; the first one of equals.
fn apply(steps: &mut [Step], targets: &[Target], event: Event) {
    let mut best = (0, None);
    for (index, (step, target)) in steps.iter().zip(targets).enumerate() {
        let score = if step.status == StepStatus::Skipped { 0 } else { target.score(&event) };
        if score > best.0 {
            best = (score, Some(index));
        }
    }
    let (MIN_SCORE.., Some(index)) = best else { return };
    match steps[index].status {
        StepStatus::Done if event.is_running => {
            // Its step stays done, but it is what the agent works on now.
            steps.iter_mut().filter(|step| step.status == StepStatus::InProgress).for_each(|step| step.status = StepStatus::Pending);
        }
        StepStatus::Done => steps[index].activity = event.activity.or_else(|| steps[index].activity.take()),
        StepStatus::InProgress if event.is_failed => steps[index].status = StepStatus::Pending,
        _ if event.is_failed => {}
        _ => {
            if event.is_running {
                steps.iter_mut().filter(|step| step.status == StepStatus::InProgress).for_each(|step| step.status = StepStatus::Pending);
            }
            let step = &mut steps[index];
            step.status = if event.is_running { StepStatus::InProgress } else { StepStatus::Done };
            step.activity = event.activity.or_else(|| step.activity.take());
        }
    }
}

/// What Execute sends. `None`: the plan is complete.
pub fn execute_prompt(plan: Option<&TaskPlan>) -> Option<String> {
    let Some(plan) = plan else { return Some("Execute the approved plan.".into()) };
    let titles: Vec<_> = plan.remaining().map(|step| step.title.as_str()).collect();
    (!titles.is_empty()).then(|| format!("Execute the approved plan. Remaining {}: {}.", titles.len(), titles.join("; ")))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use knox_types::{ChatRole, ToolStatus};

    use super::*;
    use crate::state::ToolCall;

    const PLAN: &str = "## Task Execution Plan\n[pinned]\nTitle: Ship it\n1. [x] Read (a)\n2. [*] Write (the file) (b)\n3. [ ] Test (c)\n4. [-] Docs (d)\nRemaining 2: Write; Test";

    fn call(output: &str) -> HistoryItem {
        let mut item = HistoryItem::reply();
        item.tool_calls = vec![ToolCall { output: Some(output.into()), ..ToolCall::new("1", "builtin_plan", "{}", ToolStatus::Done) }];
        item
    }

    #[test]
    fn the_newest_plan_counts() {
        let plan = TaskPlan::latest(&[call(PLAN), HistoryItem::new(ChatRole::User, "go")].map(Arc::new)).unwrap();
        assert_eq!((plan.title.as_str(), plan.steps.len()), ("Ship it", 4));
        assert_eq!(plan.steps[1], Step { id: "b".into(), title: "Write (the file)".into(), status: StepStatus::InProgress, activity: None });
        assert_eq!(execute_prompt(Some(&plan)).unwrap(), "Execute the approved plan. Remaining 2: Write (the file); Test.");
        assert_eq!(TaskPlan::latest(&[call(PLAN), call(CLEARED)].map(Arc::new)), None);
        assert_eq!(TaskPlan::latest(&[HistoryItem::new(ChatRole::Assistant, "no plan")].map(Arc::new)), None);
    }

    fn done(name: &str, args: &str) -> HistoryItem {
        tool(name, args, ToolStatus::Done, None)
    }

    fn tool(name: &str, args: &str, status: ToolStatus, output: Option<&str>) -> HistoryItem {
        let mut item = HistoryItem::reply();
        let call = ToolCall { parsed_args: crate::json::parse_args(args), ..ToolCall::new(name, name, args, status) };
        item.tool_calls = vec![ToolCall {
            output_items: output.map(|content| ToolOutputItem { content: content.into(), ..Default::default() }).into_iter().collect(),
            ..call
        }];
        item
    }

    fn live(items: Vec<HistoryItem>) -> LivePlan {
        LivePlan::new(&History::from(items)).unwrap()
    }

    fn marks(live: &LivePlan) -> String {
        live.plan
            .steps
            .iter()
            .map(|step| match step.status {
                StepStatus::Pending => ' ',
                StepStatus::InProgress => '*',
                StepStatus::Done => 'x',
                StepStatus::Skipped => '-',
            })
            .collect()
    }

    const SNAKE: &str = "## Task Execution Plan\n[pinned]\nTitle: Snake game with Dioxus 0.8\n1. [ ] Create snake/Cargo.toml with dioxus 0.8 deps (1-cargo)\n2. [ ] Write snake/src/main.rs game logic + UI (2-main)\n3. [ ] Add style.css (3-css)\n4. [ ] cargo check / build to verify (4-check)";

    #[test]
    fn titles() {
        assert_eq!(path_hints("Create snake/Cargo.toml with dioxus 0.8.0-alpha.1").collect::<Vec<_>>(), ["snake/Cargo.toml"]);
        for (title, intent) in [
            ("Create snake/Cargo.toml", Intent::Write),
            ("cargo check / build to verify", Intent::Shell),
            ("Add tests", Intent::Test),
            ("Explore the module", Intent::Read),
            ("Ship it", Intent::Any),
        ] {
            assert_eq!(Intent::new(title), intent, "{title}");
        }
    }

    #[test]
    fn the_tools_move_the_plan() {
        let write = |status| tool("builtin_write_file", r#"{"filepath":"snake/src/main.rs"}"#, status, None);
        let mut items =
            vec![HistoryItem::new(ChatRole::User, "build snake"), call(SNAKE), done("builtin_create_new_file", r#"{"filepath":"snake/Cargo.toml"}"#)];
        items.push(write(ToolStatus::Calling));
        let now = live(items.clone());
        assert_eq!((marks(&now).as_str(), now.is_updating, now.plan.done()), ("x*  ", true, 1));
        assert_eq!(now.plan.current().map(|step| (step.id.as_str(), step.activity.as_deref())), Some(("2-main", Some("main.rs"))));
        assert_eq!(now.plan.progress(), 35.);
        assert_eq!(now.version, live(vec![call(SNAKE)]).version, "the panel stays closed while the tools work");

        items.push(write(ToolStatus::Errored));
        assert_eq!(marks(&live(items.clone())), "x   ");
        items.push(done("builtin_edit_file", r#"{"filepath":"/w/snake/style.css"}"#));
        let now = live(items.clone());
        assert_eq!((marks(&now).as_str(), now.is_updating), ("xxx ", false), "the steps before it were finished");

        items.push(call(CLEARED));
        assert_eq!(LivePlan::new(&History::from(items.clone())), None);
        items.push(call(SNAKE));
        assert_eq!(marks(&live(items)), "    ", "a new plan begins anew");
    }

    /// The model may write a plan that is behind its own tools.
    #[test]
    fn a_later_plan_does_not_undo_the_tools() {
        let plan = |marks: [char; 5]| {
            let titles = [
                "Scaffold Cargo project (1-scaffold)",
                "Implement game logic in src/game.rs (2-game)",
                "Implement Dioxus UI in src/ui.rs (3-ui)",
                "Add assets/main.css styling (4-css)",
                "Verify: cargo fmt --check, cargo test, cargo clippy -D warnings, cargo build (5-verify)",
            ];
            let steps: Vec<_> = marks.iter().zip(titles).enumerate().map(|(index, (mark, title))| format!("{}. [{mark}] {title}", index + 1)).collect();
            call(&format!("## Task Execution Plan\nTitle: Task plan\n{}", steps.join("\n")))
        };
        let file = |path: &str| done("builtin_write_file", &format!(r#"{{"filepath":"{path}"}}"#));
        let run = |command: &str| done("builtin_run_terminal_command", &format!(r#"{{"command":"{command}"}}"#));
        let items = vec![
            plan(['*', ' ', ' ', ' ', ' ']),
            file("src/game.rs"),
            file("src/ui.rs"),
            file("assets/main.css"),
            run("cargo test"),
            run("cd ~/Desktop/demo && cargo run --release"),
            plan(['x', 'x', 'x', '*', ' ']),
        ];
        let now = live(items);
        assert_eq!((marks(&now).as_str(), now.plan.remaining().count(), now.is_updating), ("xxxxx", 0, false));
    }

    #[test]
    fn a_test_run_without_failures_is_done() {
        let ran = |output: &str| {
            marks(&live(vec![
                call("Task Execution Plan\n1. [ ] Run cargo test (t)"),
                tool("builtin_run_terminal_command", r#"{"command":"cargo test"}"#, ToolStatus::Done, Some(output)),
            ]))
        };
        assert_eq!(ran("test result: ok. 12 passed; 0 failed; 1 ignored"), "x");
        assert_eq!(ran("test result: FAILED. 12 passed; 10 failed"), " ");
    }

    #[test]
    fn a_step_that_the_model_left_open_is_open() {
        let plan = call("Task Execution Plan\n1. [ ] Create a.ts (a)\n2. [x] Create b.ts (b)\n3. [ ] Create c.ts (c)");
        assert_eq!(marks(&live(vec![plan.clone(), done("builtin_write_file", r#"{"filepath":"b.ts"}"#)])), " x ");
        assert_eq!(marks(&live(vec![plan, done("builtin_write_file", r#"{"filepath":"c.ts"}"#)])), "xxx");
    }

    #[test]
    fn outputs_of_the_plan_are_in_its_panel() {
        let item = |name: &str, description: &str, content: &str| ToolOutputItem {
            name: Some(name.into()),
            description: Some(description.into()),
            content: content.into(),
        };
        assert!(!shows_output(&item("Plan", "created", PLAN)) && !shows_output(&item("Plan", "empty", "")) && !shows_output(&item("x", "", CLEARED)));
        assert!(shows_output(&item("Plan", "error", "no steps")) && shows_output(&item("Plan", "other", "")) && shows_output(&item("ls", "created", "a.ts")));
        crate::text::assert_translated([StepStatus::Pending, StepStatus::InProgress, StepStatus::Done, StepStatus::Skipped].map(StepStatus::label_key));
    }

    #[test]
    fn a_complete_plan_is_not_executed() {
        let done = TaskPlan::parse("Task Execution Plan\n1. [x] Read (a)").unwrap();
        assert_eq!((done.title.as_str(), execute_prompt(Some(&done))), ("Task plan", None));
        assert_eq!(execute_prompt(None).unwrap(), "Execute the approved plan.");
    }
}
