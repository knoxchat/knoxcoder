// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use crate::testing::fixture;
#[cfg(unix)]
use crate::testing::hook_log;
use crate::turn::testing::{Model, Piece, call, fail, output, say, tool};
use anyhow::anyhow;
use knox_brain::brain::Brain;
use knox_config::permissions::PermissionGate;
use knox_config::permissions::approval::ApprovalDecision;
use knox_config::tool_names as names;
use knox_llm::messages::content::render;
use knox_tools::context::ToolContext;
use knox_tools::testing::{MemoryIde, context};
use knox_types::protocol::events::{LoopToolCall, UiEvent};
use knox_types::{AgentPolicy, ContextItem, PermissionMode, ToolCallError, ToolCallErrorCode, ToolSetting};
use knox_util::testing::{Patience, TempDir};
use serde::Deserialize;
use serde_json::Value;
use std::collections::VecDeque;
use std::time::Duration;
use tokio::sync::Notify;

type Tools = dyn Fn(&str, &Value) -> Result<Vec<ContextItem>, ToolCallError> + Send + Sync;

/// A window whose tools and answers follow a script.
struct Window {
    session_id: String,
    model: Arc<Model>,
    runs: Arc<Autonomous>,
    tools: Box<Tools>,
    /// For the real tool that edits.
    edits_with: Option<ToolContext>,
    cancel: CancellationToken,
    /// The tool that only ends with the run, and whether it has begun.
    hangs: Option<&'static str>,
    began: Notify,
    answers: Mutex<VecDeque<(bool, bool)>>,
    refusal: Option<String>,
    fails_to_prepare: bool,
    stops_after_learning: bool,
    hooks: Option<Hooks>,
    events: Mutex<Vec<AutonomousEvent>>,
    goals: Mutex<Vec<String>>,
    learned: Mutex<Vec<Value>>,
    /// The events before each checkpoint, and its turn.
    checkpoints: Mutex<Vec<(usize, String)>>,
}

impl Window {
    fn new(session_id: &str, script: impl IntoIterator<Item = Vec<Piece>>) -> Self {
        Self {
            session_id: session_id.into(),
            model: Arc::new(Model::new(script)),
            runs: Arc::default(),
            tools: Box::new(|_, _| output("ok")),
            edits_with: None,
            cancel: CancellationToken::new(),
            hangs: None,
            began: Notify::new(),
            answers: Mutex::default(),
            refusal: None,
            fails_to_prepare: false,
            stops_after_learning: false,
            hooks: None,
            events: Mutex::default(),
            goals: Mutex::default(),
            learned: Mutex::default(),
            checkpoints: Mutex::default(),
        }
    }

    fn events(&self) -> Vec<AutonomousEvent> {
        self.events.lock().unwrap().clone()
    }

    fn kinds(&self) -> Vec<String> {
        self.events().iter().map(|event| serde_json::to_value(event).unwrap()["kind"].as_str().unwrap().to_string()).collect()
    }

    fn prompt(&self, request: usize) -> String {
        render(&self.model.requests()[request].messages[0]).into_owned()
    }

    async fn run(&self, goal: &str, max_iterations: Option<u32>, permissions: &Permissions, upkeep: Option<&Upkeep>) -> Result<AutonomousOutcome> {
        let tools = [(names::READ_FILE, true), (names::EDIT_FILE, false), (names::RUN_TERMINAL_COMMAND, false), (names::ASK_USER, true)];
        self.runs
            .run(Run {
                session_id: &self.session_id,
                goal,
                max_iterations,
                tools: ToolSet { active: tools.map(|(name, readonly)| tool(name, readonly)).into(), deferred: Vec::new() },
                permissions,
                hooks: self.hooks.as_ref(),
                codebase_card: "",
                serial: "",
                options: LoopOptions { max_steps: Some(40), compacts: false, ..Default::default() },
                upkeep,
                host: self,
                cancel: self.cancel.clone(),
            })
            .await
    }
}

#[async_trait]
impl LoopHost for Window {
    async fn run(&self, tool: &knox_types::Tool, call: &LoopToolCall) -> Result<Vec<ContextItem>, ToolCallError> {
        if self.hangs == Some(tool.name()) {
            self.began.notify_one();
            self.cancel.cancelled().await;
            return Err(ToolCallError::cancelled(tool.name(), "cancelled"));
        }
        if let Some(cx) = self.edits_with.as_ref().filter(|_| tool.name() == names::EDIT_FILE) {
            return knox_tools::call::call_tool(tool, &Value::Object(call.args.clone()), cx).await;
        }
        (self.tools)(tool.name(), &Value::Object(call.args.clone()))
    }
}

#[async_trait]
impl AutonomousHost for Window {
    fn show(&self, event: AutonomousEvent) {
        if let AutonomousEvent::ToolAsk { call_id, .. } = &event {
            match self.answers.lock().unwrap().pop_front() {
                Some((allow, always)) => assert!(approval::resolve(&self.session_id, call_id, ApprovalDecision { allow, always })),
                None => self.began.notify_one(),
            }
        }
        self.events.lock().unwrap().push(event);
    }

    fn set_goal(&self, goal: &str) {
        self.goals.lock().unwrap().push(goal.into());
    }

    async fn prepare(&self, _: &str, _: &str) -> Result<Prepared> {
        if self.fails_to_prepare {
            return Err(anyhow!("no model is set up"));
        }
        if let Some(reason) = &self.refusal {
            return Ok(Prepared::Refused(reason.clone()));
        }
        let iteration = self.runs.status(&self.session_id).unwrap().iteration;
        Ok(Prepared::Ready { llm: self.model.clone(), context: format!("Memory for step {iteration}") })
    }

    async fn learn(&self, message: &str, result: &str) -> Result<()> {
        self.learned.lock().unwrap().push(json!({ "message": result, "turn_content": format!("{message}\n{result}") }));
        if self.stops_after_learning {
            self.runs.cancel(&self.session_id);
        }
        Ok(())
    }

    async fn checkpoint(&self, turn_id: &str) -> Result<bool> {
        let before = self.events.lock().unwrap().len();
        self.checkpoints.lock().unwrap().push((before, turn_id.into()));
        Ok(true)
    }
}

/// Asks for these tools, and for none in full auto.
fn asks_for(tools: &[String]) -> PermissionGate {
    let mode = if tools.is_empty() { PermissionMode::FullAuto } else { PermissionMode::AcceptEdits };
    PermissionGate { mode, tool_settings: tools.iter().map(|tool| (tool.clone(), ToolSetting::AllowedWithPermission)).collect(), ..Default::default() }
}

fn permissions(gate: PermissionGate) -> Permissions {
    crate::turn::chat::Allowed { gate, plan_mode: false }.into()
}

#[derive(Deserialize)]
struct Recorded {
    name: String,
    goal: String,
    max_iterations: u32,
    script: Vec<Answer>,
    #[serde(default, rename = "stopIn")]
    stop_in: Option<String>,
    #[serde(default)]
    answers: Vec<UserAnswer>,
    budget_error: Option<String>,
    permission: Allows,
    events: Vec<Value>,
    outcome: Value,
    prompts: Vec<String>,
    learned: Vec<Value>,
}

#[derive(Deserialize)]
struct Allows {
    asks_for: Vec<String>,
    policy: Option<AgentPolicy>,
}

#[derive(Deserialize)]
struct UserAnswer {
    allow: bool,
    #[serde(default)]
    always: bool,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Answer {
    content: String,
    tool_calls: Vec<Called>,
    error: Option<String>,
    stop: bool,
}

#[derive(Deserialize)]
struct Called {
    id: String,
    name: String,
    args: Value,
}

/// What the tools of the recording answer.
fn recorded_tools(tool: &str, args: &Value) -> Result<Vec<ContextItem>, ToolCallError> {
    match args["filepath"].as_str() {
        Some("missing.ts") => Err(ToolCallError::new(ToolCallErrorCode::FileNotFound, tool, "missing.ts does not exist")),
        Some("many.ts") => Ok((0..12).map(|i| ContextItem::new(format!("n{i}"), "d", if i == 0 { "w".repeat(4100) } else { "z".into() })).collect()),
        _ => Ok(Vec::new()),
    }
}

/// Runs of 2.x with a model that finishes, sets itself a goal, loops, fails, is stopped, asks and is refused.
#[tokio::test(start_paused = true)]
async fn runs_like_2x() {
    let cases: Vec<Recorded> = fixture("autonomous.json");
    assert_eq!(cases.len(), 12);
    for (i, case) in cases.into_iter().enumerate() {
        let name = case.name.as_str();
        let session_id = format!("recorded-{i}");
        let runs = Arc::new(Autonomous::default());
        let stopper = (runs.clone(), session_id.clone());
        let script: Vec<Vec<Piece>> = case
            .script
            .iter()
            .map(|answer| match &answer.error {
                Some(error) => vec![fail(error)],
                None => {
                    let calls = answer.tool_calls.iter().map(|called| call(&called.id, &called.name, called.args.clone()));
                    let mut pieces: Vec<Piece> = std::iter::once(say(&answer.content)).chain(calls).collect();
                    pieces.extend(answer.stop.then_some(Piece::Hang));
                    pieces
                }
            })
            .collect();
        let mut window = Window::new(&session_id, script);
        window.runs = runs;
        window.refusal = case.budget_error;
        window.answers = Mutex::new(case.answers.iter().map(|answer| (answer.allow, answer.always)).collect());
        let stop_in = case.stop_in;
        window.tools = Box::new(move |tool, args| {
            if stop_in.as_deref() == Some(tool) {
                stopper.0.cancel(&stopper.1);
                return Err(ToolCallError::cancelled(tool, "aborted"));
            }
            match recorded_tools(tool, args)? {
                items if items.is_empty() => Ok(vec![ContextItem::new("out", "ok", format!("ran {tool}"))]),
                items => Ok(items),
            }
        });
        let allowed = permissions(PermissionGate { policy: case.permission.policy, ..asks_for(&case.permission.asks_for) });
        let stops_model = case.script.iter().any(|answer| answer.stop);
        let stop = async {
            if stops_model {
                while window.model.count() < case.script.len() {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
                assert!(window.runs.cancel(&session_id));
            }
        };
        let (outcome, ()) = tokio::join!(window.run(&case.goal, Some(case.max_iterations), &allowed, None), stop);
        let mut outcome = serde_json::to_value(outcome.unwrap()).unwrap();
        let events: Vec<Value> = window.events().iter().map(|event| serde_json::to_value(event).unwrap()).collect();
        let mut expected = (case.events, case.outcome, case.learned);
        // A checkpoint of the files is taken only when something is about to change.
        outcome["checkpoints_created"] = 0.into();
        expected.1["checkpoints_created"] = 0.into();
        match name {
            // 2.x called these a success, and learned the message of the provider as a memory.
            "fails" => {
                expected.1["success"] = false.into();
                expected.2.clear();
            }
            "is refused by the budget" => expected.1["success"] = false.into(),
            _ => {}
        }
        assert_eq!(events, expected.0, "{name}");
        assert_eq!(outcome, expected.1, "{name}");
        assert_eq!(*window.learned.lock().unwrap(), expected.2, "{name}");
        assert_eq!(window.model.count(), case.prompts.len(), "{name}");
        for (request, prompt) in case.prompts.iter().enumerate() {
            // The model of 2.x was not told the goal of the user any more.
            let prompt = prompt.replace("Goal: write config.toml", "Goal: move the config to TOML\nNext: write config.toml");
            assert_eq!(window.prompt(request), prompt, "{name}");
            assert!(window.model.requests()[request].tools().is_none_or(|tools| !tools.contains(&names::ASK_USER)), "{name}");
        }
        assert_eq!(window.runs.status(&session_id), None, "{name}");
        assert_eq!(window.model.open_streams(), 0, "{name}");
        assert!(window.cancel.is_cancelled(), "{name}");
    }
}

#[tokio::test(start_paused = true)]
async fn stops_a_model_a_tool_and_a_question_that_never_end() {
    let command = || call("1", names::RUN_TERMINAL_COMMAND, json!({ "command": "sleep 1000" }));
    for (session_id, script, gate) in [
        ("hangs in the model", vec![say("half"), Piece::Hang], PermissionGate::default()),
        ("hangs in a tool", vec![command()], PermissionGate::default()),
        ("hangs in a question", vec![command()], asks_for(&[names::RUN_TERMINAL_COMMAND.into()])),
    ] {
        let window = Window { hangs: Some(names::RUN_TERMINAL_COMMAND), ..Window::new(session_id, [script]) };
        let allowed = permissions(gate);
        let stop = async {
            if session_id == "hangs in the model" {
                let patience = Patience::default();
                while window.model.count() == 0 {
                    patience.check();
                    tokio::task::yield_now().await;
                }
            } else {
                window.began.notified().await;
            }
            let status = window.runs.status(session_id).unwrap();
            assert_eq!((status.running, status.iteration, status.max_iterations, status.goal.as_str()), (true, 1, 0, "build"));
            assert!(window.runs.cancel(session_id));
            tokio::time::Instant::now()
        };
        let (outcome, stopped_at) = tokio::join!(window.run("build", None, &allowed, None), stop);
        assert!(stopped_at.elapsed() < Duration::from_millis(100), "{session_id}");
        let outcome = outcome.unwrap();
        assert_eq!((outcome.success, outcome.cancelled, outcome.iterations), (false, true, 1), "{session_id}");
        assert_eq!(window.events().last(), Some(&AutonomousEvent::Cancelled { iteration: 1 }), "{session_id}");
        assert_eq!(window.events().iter().filter(|event| matches!(event, AutonomousEvent::Cancelled { .. })).count(), 1, "{session_id}");
        assert_eq!(window.model.open_streams(), 0, "{session_id}");
        assert!(!window.runs.cancel(session_id), "{session_id}");
        // A question on the screen would wait for ever.
        let kinds = window.kinds();
        assert_eq!(kinds.contains(&"tool_ask".into()), session_id == "hangs in a question");
        if session_id == "hangs in a question" {
            assert_eq!(kinds, ["started", "iteration", "tool_ask", "tool_end", "cancelled"]);
        }
    }
}

/// The window closes, or the task of the run is aborted.
#[tokio::test(start_paused = true)]
async fn a_dropped_run_says_that_it_is_over() {
    for (session_id, asks) in [("dropped in a tool", vec![]), ("dropped in a question", vec![names::RUN_TERMINAL_COMMAND.to_string()])] {
        let script = [vec![call("1", names::RUN_TERMINAL_COMMAND, json!({ "command": "sleep 1000" }))]];
        let window = Window { hangs: Some(names::RUN_TERMINAL_COMMAND), ..Window::new(session_id, script) };
        let allowed = permissions(asks_for(&asks));
        tokio::select! {
            _ = window.run("build", None, &allowed, None) => unreachable!(),
            _ = window.began.notified() => {}
        }
        assert_eq!(window.events().last(), Some(&AutonomousEvent::Cancelled { iteration: 1 }), "{session_id}");
        assert_eq!(window.kinds().iter().filter(|kind| *kind == "tool_end").count(), asks.len(), "{session_id}");
        assert_eq!(window.runs.status(session_id), None, "{session_id}");
        assert!(!approval::resolve(session_id, "1", ApprovalDecision { allow: true, always: false }), "{session_id}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_session_has_one_run_and_closing_the_window_stops_all() {
    let script = || [vec![call("1", names::RUN_TERMINAL_COMMAND, json!({ "command": "sleep 1000" }))]];
    let runs = Arc::new(Autonomous::default());
    let window = |session_id| Window { hangs: Some(names::RUN_TERMINAL_COMMAND), runs: runs.clone(), ..Window::new(session_id, script()) };
    let (first, second) = (window("one"), window("two"));
    let allowed = Permissions::default();
    let close = async {
        first.began.notified().await;
        second.began.notified().await;
        let again = window("one");
        let error = again.run("more", None, &allowed, None).await.unwrap_err();
        assert_eq!(error.to_string(), "Autonomous loop already running for session one");
        assert!(again.events().is_empty() && runs.status("one").is_some());
        runs.cancel_all();
    };
    let (one, two, ()) = tokio::join!(first.run("a", None, &allowed, None), second.run("b", None, &allowed, None), close);
    assert!(one.unwrap().cancelled && two.unwrap().cancelled);
}

/// `memory-regressions`: 0 is no limit, and a limit ends the run although the goal is not reached.
#[tokio::test(start_paused = true)]
async fn works_until_the_goal_is_reached_or_the_limit() {
    let steps =
        |ends_at: usize| (1..=ends_at).map(move |i| vec![say(&format!("Step {i} done. {}", if i == ends_at { "[GOAL_COMPLETE]" } else { "[GOAL_PARTIAL]" }))]);
    for (limit, ends_at, iterations) in [(Some(3), 2, 2), (Some(0), 4, 4), (None, 4, 4), (Some(3), 9, 3)] {
        let window = Window::new("limits", steps(ends_at));
        let outcome = window.run("do it", limit, &Permissions::default(), None).await.unwrap();
        assert_eq!((outcome.success, outcome.iterations), (true, iterations), "{limit:?} {ends_at}");
        assert_eq!(window.events()[1], AutonomousEvent::Iteration { iteration: 1, max_iterations: limit.unwrap_or(0) });
        let label = format!("Iteration: 1{}\n", limit.filter(|limit| *limit > 0).map(|limit| format!(" of {limit}")).unwrap_or_default());
        assert!(window.prompt(0).contains(&label), "{}", window.prompt(0));
    }
    // Without a limit it ends all the same, and says why.
    let window = Window::new("limits", steps(MAX_ITERATIONS as usize + 1));
    let outcome = window.run("do it", None, &Permissions::default(), None).await.unwrap();
    assert_eq!((outcome.success, outcome.iterations), (false, MAX_ITERATIONS));
    assert!(outcome.final_result.ends_with("[GOAL_PARTIAL] Stopped: 100 iterations."), "{}", outcome.final_result);
    // The prompt holds the last results only.
    let prompt = window.prompt(MAX_ITERATIONS as usize - 1);
    assert_eq!((prompt.matches("--- Iteration ").count(), prompt.contains("--- Iteration 90 ---\nStep 90 done.")), (10, true));
}

/// A stop between two iterations does not begin another one.
#[tokio::test(start_paused = true)]
async fn a_stop_while_memory_learns_ends_the_run() {
    let window = Window { stops_after_learning: true, ..Window::new("s", [vec![say("One. [GOAL_PARTIAL]")]]) };
    let outcome = window.run("do it", None, &Permissions::default(), None).await.unwrap();
    assert_eq!((outcome.cancelled, outcome.success, outcome.iterations), (true, false, 1));
    assert_eq!(window.kinds(), ["started", "iteration", "assistant", "cancelled"]);
}

#[tokio::test(start_paused = true)]
async fn ends_when_it_makes_no_progress() {
    let read = || call("1", names::READ_FILE, json!({ "filepath": "a.rs" }));
    let same = [vec![say("Still working. [GOAL_PARTIAL]")]];
    let failing = [vec![fail("401 invalid api key")]];
    for (name, window, iterations) in [("says the same", Window::new("a", same), 4), ("fails", Window::new("b", failing), 3)] {
        let outcome = window.run("fix it", None, &Permissions::default(), None).await.unwrap();
        assert_eq!((outcome.success, outcome.cancelled, outcome.iterations), (false, false, iterations), "{name}");
        assert!(outcome.final_result.ends_with("[GOAL_PARTIAL] Stopped: no progress in 3 iterations."), "{}", outcome.final_result);
        assert!(matches!(window.events().last(), Some(AutonomousEvent::Completed { .. })), "{name}");
    }
    // Tools are progress, also with the same words.
    let script = (0..12).map(|i| if i % 2 == 0 { vec![read()] } else { vec![say(if i == 11 { "[GOAL_COMPLETE]" } else { "Reading." })] });
    let outcome = Window::new("c", script).run("read", None, &Permissions::default(), None).await.unwrap();
    assert_eq!((outcome.success, outcome.iterations), (true, 6));
}

#[tokio::test(start_paused = true)]
async fn takes_a_checkpoint_before_the_first_change_of_an_iteration() {
    let edit = |id: &str| call(id, names::EDIT_FILE, json!({ "filepath": "a.rs", "id": id }));
    let script = [
        vec![call("1", names::READ_FILE, json!({ "filepath": "a.rs" }))],
        vec![edit("2")],
        vec![edit("3")],
        vec![say("One. [GOAL_PARTIAL]")],
        vec![edit("4")],
        vec![say("Two. [GOAL_PARTIAL]")],
        vec![say("Three. [GOAL_COMPLETE]")],
    ];
    let window = Window::new("s", script);
    let outcome = window.run("edit", None, &Permissions::default(), None).await.unwrap();
    assert_eq!((outcome.iterations, outcome.checkpoints_created), (3, 2));
    let checkpoints = window.checkpoints.lock().unwrap().clone();
    assert_eq!(checkpoints.iter().map(|(_, turn_id)| turn_id.as_str()).collect::<Vec<_>>(), ["autonomous-s-1", "autonomous-s-2"]);
    let events = window.events();
    for (before, _) in checkpoints {
        assert!(matches!(&events[before], AutonomousEvent::ToolStart { name, .. } if name == names::EDIT_FILE), "{:?}", events[before]);
    }
}

#[tokio::test(start_paused = true)]
async fn a_failure_before_an_iteration_ends_the_run() {
    let window = Window { fails_to_prepare: true, ..Window::new("s", [vec![]]) };
    let error = window.run("fix it", None, &Permissions::default(), None).await.unwrap_err();
    assert_eq!(error.to_string(), "no model is set up");
    assert_eq!(window.events().last(), Some(&AutonomousEvent::Completed { iterations: 1, final_result: "no model is set up".into() }));
    assert_eq!(window.runs.status("s"), None);
}

#[cfg(unix)]
#[tokio::test]
async fn hooks_can_stop_a_run_or_add_to_its_goal() {
    let _log = hook_log().await;
    let done = || [vec![say("Done. [GOAL_COMPLETE]")]];
    let window = |config: Value| Window { hooks: Some(Hooks::parse(&config, Some(std::path::Path::new("/")))), ..Window::new("hooks", done()) };
    let denied = window(json!({ "UserPromptSubmit": [{ "command": "echo no way >&2; exit 2" }] }));
    let outcome = denied.run("deploy", None, &Permissions::default(), None).await.unwrap();
    assert!(outcome.final_result.starts_with("Blocked by hook: ") && outcome.final_result.contains("no way"), "{outcome:?}");
    assert_eq!((outcome.success, outcome.iterations, denied.model.count(), denied.kinds()), (false, 0, 0, vec!["started".into(), "completed".into()]));

    let dir = TempDir::new("autonomous-hooks");
    let result = dir.path().join("result.json");
    let config = json!({ "UserPromptSubmit": [{ "command": "echo ticket: K-1" }], "Stop": [{ "command": format!("cat > '{}'", result.display()) }] });
    let added = window(config);
    added.run("deploy", None, &Permissions::default(), None).await.unwrap();
    assert!(added.prompt(0).contains("Goal: deploy\n\n<hook_context>\nticket: K-1\n</hook_context>\nIteration: 1\n"), "{}", added.prompt(0));
    let input: Value = serde_json::from_slice(&std::fs::read(result).unwrap()).unwrap();
    assert_eq!(input["result"], "Done. [GOAL_COMPLETE]");

    // A hook that does not end can be stopped too.
    let slow = window(json!({ "UserPromptSubmit": [{ "command": "sleep 30" }] }));
    let stop = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(slow.runs.cancel("hooks"));
    };
    let started = std::time::Instant::now();
    let allowed = Permissions::default();
    let (outcome, ()) = tokio::join!(slow.run("deploy", None, &allowed, None), stop);
    assert!(outcome.unwrap().cancelled && started.elapsed() < Duration::from_secs(10));
    assert_eq!(slow.events().last(), Some(&AutonomousEvent::Cancelled { iteration: 0 }));
}

/// `eval/autonomousTools.test.ts`: the real tool edits the file, and the command sees the edit.
#[tokio::test]
async fn edits_a_file_and_runs_a_command() {
    let script = [
        vec![call("1", names::EDIT_FILE, json!({ "filepath": "src/add.ts", "old_string": "return a - b;", "new_string": "return a + b;" }))],
        vec![call("2", names::RUN_TERMINAL_COMMAND, json!({ "command": "npm test" }))],
        vec![say("add() tests pass.\n[GOAL_COMPLETE]")],
    ];
    const FILE: &str = "file:///ws/src/add.ts";
    let ide = MemoryIde::with([(FILE, "export function add(a: number, b: number): number {\n  return a - b;\n}\n")]);
    let mut window = Window::new("s", script);
    window.edits_with = Some(context(ide.clone()));
    let edited = ide.clone();
    window.tools = Box::new(move |_, _| output(if edited.0.text(FILE).unwrap().contains("return a + b;") { "Exit: 0\nPASS" } else { "Exit: 1\nFAIL" }));
    let outcome = window.run("fix the add() test", Some(3), &Permissions::default(), None).await.unwrap();
    assert_eq!(outcome.final_result, "add() tests pass.\n[GOAL_COMPLETE]\n\nTools used: builtin_edit_file, builtin_run_terminal_command");
    assert_eq!(ide.0.text(FILE).unwrap(), "export function add(a: number, b: number): number {\n  return a + b;\n}\n");
    assert!(window.model.requests()[2].messages.iter().any(|message| render(message).contains("PASS")));
}

/// The audit log and the counter of changes are those of the memory of the window.
#[tokio::test(start_paused = true)]
async fn memory_knows_of_a_run_but_not_what_was_said() {
    let dir = TempDir::new("autonomous-memory");
    let brain = Arc::new(Brain::new(dir.path().join("memory.db")));
    let upkeep = Upkeep::new(brain.clone());
    let window = Window::new("s", [vec![say("The secret is out. [GOAL_COMPLETE]")]]);
    window.run("tell the secret", Some(2), &Permissions::default(), Some(&upkeep)).await.unwrap();
    let db = brain.db().unwrap();
    let log = knox_brain::store::audit::entries(&db, &Default::default()).unwrap();
    let mut actions: Vec<&str> = log.iter().map(|entry| entry.action.as_str()).filter(|action| action.starts_with("autonomous:")).collect();
    actions.sort_unstable();
    assert_eq!(actions, ["autonomous:completed", "autonomous:started"]);
    assert!(!format!("{log:?}").contains("secret"));
}

#[test]
fn the_ui_gets_what_it_reads() {
    let ask = AutonomousEvent::ToolAsk { call_id: "1".into(), name: "builtin_edit_file".into(), args: Default::default() };
    let UiEvent::MemoryEvent { kind, timestamp, data } = ask.into_ui("s", "2026-01-01T00:00:00.000Z".into()) else { panic!() };
    assert_eq!((kind.as_str(), timestamp.as_str()), ("autonomous:tool_ask", "2026-01-01T00:00:00.000Z"));
    assert_eq!(Value::Object(data), json!({ "session_id": "s", "call_id": "1", "name": "builtin_edit_file", "args": {} }));
}
