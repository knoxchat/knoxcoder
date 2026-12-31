// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use crate::turn::plan::OpenPlan;
use crate::turn::testing::{self, Host, Model, Piece, Server, call, fail, output, say, tool};
use crate::turn::{CANCELLED_CALL, oracle};
use anyhow::anyhow;
use knox_llm::messages::markers::PLAN_HOLD;
use knox_llm::model::Models;
use knox_llm::oauth::session::SessionKeys;
use knox_llm::{LlmError, LlmErrorKind};
use knox_types::ModelDescription;
use serde_json::json;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

/// A loop to run, without compaction.
struct Setup {
    model: Arc<Model>,
    host: Host,
    tools: LoopTools,
    messages: Vec<ChatMessage>,
    options: LoopOptions,
    cancel: CancellationToken,
}

fn setup(script: impl IntoIterator<Item = Vec<Piece>>) -> Setup {
    Setup {
        model: Arc::new(Model::new(script)),
        host: Host::saying("ok"),
        tools: vec![tool(names::READ_FILE, true)].into(),
        messages: vec![ChatMessage::user("Do it.")],
        options: LoopOptions { compacts: false, ..Default::default() },
        cancel: CancellationToken::new(),
    }
}

impl Setup {
    fn with_tools(self, tools: Vec<Tool>) -> Self {
        Self { tools: tools.into(), ..self }
    }

    fn with_host(self, host: Host) -> Self {
        Self { host, ..self }
    }

    async fn run(&mut self) -> LoopResult {
        self.run_with(&CheckedByHost).await
    }

    async fn run_with(&mut self, approval: &dyn Approve) -> LoopResult {
        AgentLoop {
            llm: self.model.clone(),
            messages: &mut self.messages,
            tools: &self.tools,
            host: &self.host,
            approval,
            options: self.options.clone(),
            cancel: self.cancel.clone(),
        }
        .run()
        .await
    }

    fn holds(&self) -> Vec<Hold> {
        self.host.events().into_iter().filter_map(|event| if let ChatTurnEvent::Hold(hold) = event { Some(hold) } else { None }).collect()
    }

    fn system_texts(&self) -> Vec<String> {
        self.messages.iter().filter(|message| matches!(message, ChatMessage::System { .. })).map(|message| render(message).into_owned()).collect()
    }

    fn tool_results(&self) -> Vec<(String, String)> {
        let result =
            |message: &ChatMessage| if let ChatMessage::Tool(result) = message { Some((result.tool_call_id.clone(), result.content.clone())) } else { None };
        self.messages.iter().filter_map(result).collect()
    }
}

fn read(id: &str, path: &str) -> Piece {
    call(id, names::READ_FILE, json!({"filepath": path}))
}

fn edit(id: &str) -> Piece {
    call(id, names::EDIT_FILE, json!({"filepath": "a.c", "old_string": "x", "new_string": "y"}))
}

fn cancelled(name: &str) -> ToolCallError {
    ToolCallError::cancelled(name, "cancelled")
}

/// A plan with so many steps to do.
struct Steps(AtomicU32);

impl Steps {
    fn new(steps: u32) -> Arc<Self> {
        Arc::new(Self(AtomicU32::new(steps)))
    }
}

impl Plan for Steps {
    fn open(&self, _: &[ChatMessage]) -> Option<OpenPlan> {
        let remaining = self.0.load(Ordering::SeqCst);
        (remaining > 0).then(|| OpenPlan { remaining, instruction: format!("{PLAN_HOLD} {remaining} steps still open.") })
    }

    fn prompt_text(&self, _: &[ChatMessage]) -> Option<String> {
        Some("## Task Execution Plan\n- 1. Read".into())
    }
}

#[tokio::test]
async fn an_answer_without_calls_ends_the_turn() {
    let mut turn = setup([vec![say("src/index.ts is the entry.")]]);
    let result = turn.run().await;
    assert_eq!(result, LoopResult { stopped: StoppedReason::Completed, steps: 0, summary: "src/index.ts is the entry.".into() });
}

#[tokio::test]
async fn an_open_plan_holds_the_turn() {
    let mut turn = setup([vec![say("All done, tests pass.")], vec![say("Still done.")], vec![say("Stopping now.")]]);
    turn.options.plan = Some(Steps::new(2));
    turn.options.max_steps = Some(2);
    let result = turn.run().await;
    assert_eq!((result.stopped, result.steps), (StoppedReason::MaxSteps, 2));
    assert_eq!(turn.holds(), [Hold::Plan { remaining: 2 }; 2]);
    assert_eq!(turn.system_texts().iter().filter(|text| text.contains(PLAN_HOLD)).count(), 2);
}

#[tokio::test]
async fn the_turn_ends_when_the_plan_is_done() {
    let complete = |id: &str, step: &str| call(id, names::PLAN, json!({"action": "complete", "step_id": step}));
    let mut turn = setup([vec![say("All done, tests pass.")], vec![complete("c1", "1"), complete("c2", "2")], vec![say("Plan closed.")]]);
    let plan = Steps::new(2);
    turn.options.plan = Some(plan.clone());
    let mut turn = turn.with_tools(vec![tool(names::PLAN, false)]).with_host(Host::new(move |_, _| {
        plan.0.fetch_sub(1, Ordering::SeqCst);
        output("Plan updated.")
    }));
    let result = turn.run().await;
    assert_eq!((result.stopped, result.summary.as_str()), (StoppedReason::Completed, "Plan closed."));
    assert_eq!(turn.host.ran().len(), 2);
    assert_eq!(turn.holds().len(), 1);
}

#[tokio::test]
async fn the_same_answer_to_an_open_plan_is_a_loop() {
    let mut turn = setup([vec![say("<budget:token_budget>200000</budget:token_budget>")]]);
    turn.options.plan = Some(Steps::new(2));
    let result = turn.run().await;
    assert_eq!((result.stopped, result.steps), (StoppedReason::DoomLoop, STUCK_PLAN_HOLDS));
    assert_eq!(turn.holds().len() as u32, STUCK_PLAN_HOLDS);
    assert!(turn.system_texts().last().unwrap().contains("the task plan is still open"));
}

#[tokio::test]
async fn an_open_plan_does_not_hold_forever() {
    let mut turn = setup((0..MAX_PLAN_HOLDS + 2).map(|round| vec![say(&format!("Still working {round}."))]));
    turn.options.plan = Some(Steps::new(1));
    let result = turn.run().await;
    assert_eq!((result.stopped, result.steps), (StoppedReason::Completed, MAX_PLAN_HOLDS));
    assert_eq!(turn.holds().len() as u32, MAX_PLAN_HOLDS);

    let mut turn = setup([vec![say("Shipped.")]]);
    turn.options.plan = Some(Steps::new(1));
    turn.options.holds_on_open_plan = false;
    let result = turn.run().await;
    assert_eq!((result.stopped, result.steps, result.summary.as_str()), (StoppedReason::Completed, 0, "Shipped."));
}

#[test]
fn the_last_build_or_test_counts() {
    let errors = |texts: &[&str]| {
        let messages: Vec<ChatMessage> = texts.iter().map(|text| ChatMessage::tool("t", *text)).collect();
        oracle::last_oracle(&messages).map_or(0, |oracle| oracle.errors)
    };
    let jest = "FAIL src/foo.test.ts\nTests: 1 failed, 2 passed, 3 total\n";
    assert_eq!(errors(&["src/foo.c:2:3: error: implicit declaration of function 'bar'\n"]), 1);
    assert!(errors(&[jest]) > 0);
    assert!(errors(&["FAILED tests/test_foo.py::test_bar\n"]) > 0);
    assert!(errors(&["--- FAIL: TestFoo (0.00s)\nFAIL\texample.com/foo\t0.01s\n"]) > 0);
    assert_eq!(errors(&[jest, "Tests: 3 passed, 3 total\n"]), 0);
    assert_eq!(errors(&["Build diagnostics: 4 error(s)"]), 4);

    // The same command without an error, whose output says nothing that is known.
    let run = |command: &str, exit: u32, output: &str| {
        format!(
            "Terminal command\n\nCommand: {command}\nStatus: exited\nJob: sh_1\nExit: {exit}\nDuration: 5ms\nCwd: /tmp/knox-fixture\n--- stdout ---\n{output}"
        )
    };
    let red = run("npm test", 1, "FAIL src/foo.test.ts");
    assert_eq!(errors(&[&red, &run("ls", 0, "src"), &run("npm test", 0, "PASS src/foo.test.ts")]), 0);
    for later in [run("ls", 0, "src"), run("npm test", 1, "it broke"), run("npm test", 0, "FAIL src/foo.test.ts"), run("npm test -- a", 0, "PASS")] {
        assert!(errors(&[&red, &later]) > 0, "{later}");
    }
    assert!(errors(&[&run("npm test", 0, "PASS"), &red]) > 0);

    let red = ChatMessage::tool("red", "FAIL src/foo.test.ts\n");
    let note = ChatMessage::system(format!("{ORACLE_HOLD}: 1 error(s). Continue."));
    assert!(oracle::last_oracle(&[red, note]).unwrap().errors > 0);
    let said = ChatMessage::assistant("Earlier the compiler said src/foo.c:2:3: error: implicit declaration of function 'bar'\n");
    assert_eq!(oracle::last_oracle(&[said]), None);
}

fn after_a_failed_build(script: impl IntoIterator<Item = Vec<Piece>>, build: &str) -> Setup {
    let mut turn = setup(script);
    turn.messages = vec![ChatMessage::user("fix tests"), ChatMessage::tool("t1", build)];
    turn.options.holds_on_red_oracle = true;
    turn
}

#[tokio::test]
async fn a_red_test_holds_the_turn() {
    let answers = ["Tests pass now.", "Still done.", "Stopping now."].map(|text| vec![say(text)]);
    let mut turn = after_a_failed_build(answers, "FAIL src/foo.test.ts\nTests: 1 failed, 2 passed, 3 total\n");
    turn.options.max_steps = Some(2);
    assert_eq!(turn.run().await.stopped, StoppedReason::MaxSteps);
    assert!(matches!(turn.holds()[0], Hold::Oracle { errors: 1.. }));
    assert!(turn.system_texts().iter().any(|text| text.contains(ORACLE_HOLD)));
}

#[tokio::test]
async fn the_same_errors_after_three_holds_are_a_loop() {
    let answers = ["All green.", "Still green.", "Really done.", "Same red make; changing strategy."].map(|text| vec![say(text)]);
    let mut turn = after_a_failed_build(answers, "src/foo.c:2:3: error: implicit declaration of function 'bar'\n");
    let result = turn.run().await;
    assert_eq!((result.stopped, result.steps), (StoppedReason::DoomLoop, STUCK_ORACLE_HOLDS));
    assert_eq!(turn.holds().len() as u32, STUCK_ORACLE_HOLDS);
    assert_eq!(result.summary, "Same red make; changing strategy.");
}

#[tokio::test]
async fn new_errors_are_progress_up_to_the_limit() {
    let error = |n: u32| format!("a.c:{n}:1: error: number {n}\n");
    let script = (0..MAX_ORACLE_HOLDS).flat_map(|round| {
        let build = (round > 0).then(|| vec![call(&format!("b{round}"), names::BUILD, json!({"target": "all", "n": round}))]);
        build.into_iter().chain([vec![say(&format!("Done after error {round}."))]])
    });
    let builds = AtomicU32::new(0);
    let mut turn = after_a_failed_build(script, &error(1))
        .with_tools(vec![tool(names::BUILD, false)])
        .with_host(Host::new(move |_, _| output(error(2 + builds.fetch_add(1, Ordering::SeqCst)))));
    let result = turn.run().await;
    assert_eq!(result.stopped, StoppedReason::Completed);
    assert_eq!(turn.holds().len() as u32, MAX_ORACLE_HOLDS);
    assert!(result.steps >= MAX_ORACLE_HOLDS);
}

#[tokio::test]
async fn runs_a_tool_and_asks_again() {
    let mut turn = setup([vec![read("c1", "x.ts")], vec![say("x.ts exports x.")]]).with_host(Host::saying("export const x = 1;"));
    let result = turn.run().await;
    assert_eq!(result, LoopResult { stopped: StoppedReason::Completed, steps: 1, summary: "x.ts exports x.".into() });
    assert_eq!(*turn.host.ran.lock().unwrap(), [(names::READ_FILE.to_string(), json!({"filepath": "x.ts"}))]);
    assert_eq!(turn.tool_results(), [("c1".to_string(), "export const x = 1;".to_string())]);
}

#[tokio::test]
async fn no_tool_runs_after_the_last_step() {
    let mut turn = setup([vec![read("1", "a.ts")], vec![read("2", "b.ts")], vec![say("Would have kept going.")]]);
    turn.options.max_steps = Some(1);
    let result = turn.run().await;
    assert_eq!((result.stopped, result.steps), (StoppedReason::MaxSteps, 1));
    assert_eq!(result.summary, "Reached max steps (1) without a final summary.");
    assert_eq!(turn.host.ran().len(), 1);
    let requests = turn.model.requests();
    assert_eq!(requests.iter().map(|request| request.tools()).collect::<Vec<_>>(), [Some(vec![names::READ_FILE]), None]);
    assert!(render(requests[1].messages.last().unwrap()).starts_with("[Agent max steps]"));
}

#[tokio::test]
async fn a_cancelled_tool_ends_the_turn() {
    let mut turn = setup([vec![read("1", "a.ts"), edit("2")]]).with_host(Host::new(|name, _| Err(cancelled(name))));
    assert_eq!(turn.run().await.stopped, StoppedReason::Aborted);
    let results = turn.tool_results();
    assert_eq!(results.len(), 2, "a provider refuses a call without a result");
    assert_eq!(results[1], ("2".to_string(), CANCELLED_CALL.to_string()));

    let mut turn = setup([vec![read("1", "a.ts")], vec![say("Then not.")]]).with_host(Host::new(|name, _| Err(cancelled(name))));
    turn.options.stops_on_cancelled_tool = false;
    assert_eq!(turn.run().await.summary, "Then not.");
}

#[tokio::test]
async fn cancelling_a_stream_keeps_what_came() {
    let cancel = CancellationToken::new();
    let mut turn = setup([vec![say("partial"), Piece::Cancel(cancel.clone()), say(" should not keep going")]]);
    turn.cancel = cancel;
    let result = turn.run().await;
    assert_eq!((result.stopped, result.summary.as_str()), (StoppedReason::Aborted, "partial"));
    assert_eq!(turn.model.open_streams(), 0);
}

/// Runs `turn`, cancels it after a second, and returns the result with the time it took to stop.
async fn cancel_after_a_second(turn: &mut Setup) -> (LoopResult, Duration) {
    let cancel = turn.cancel.clone();
    let started = tokio::time::Instant::now();
    let (result, ()) = tokio::join!(turn.run(), async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        cancel.cancel();
    });
    (result, started.elapsed() - Duration::from_secs(1))
}

#[tokio::test(start_paused = true)]
async fn cancelling_does_not_wait_for_the_provider() {
    let mut turn = setup([vec![say("partial"), Piece::Hang]]);
    let (result, took) = cancel_after_a_second(&mut turn).await;
    assert_eq!((result.stopped, result.summary.as_str(), took), (StoppedReason::Aborted, "partial", Duration::ZERO));
    assert_eq!(turn.model.open_streams(), 0);

    let mut turn = setup([vec![fail("ECONNRESET")]]);
    turn.options.retry.base_delay = Duration::from_secs(20);
    let (result, took) = cancel_after_a_second(&mut turn).await;
    assert_eq!((result.stopped, took), (StoppedReason::Aborted, Duration::ZERO), "nor for the next attempt");
    assert_eq!(turn.model.count(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_tool_gets_a_moment_to_stop() {
    let mut turn = setup([vec![read("1", "a.ts"), edit("2")]]).with_host(Host::saying("late").with_delay(Duration::from_secs(600)));
    let (result, took) = cancel_after_a_second(&mut turn).await;
    assert_eq!((result.stopped, took), (StoppedReason::Aborted, TIME_TO_STOP));
    assert_eq!(turn.tool_results().len(), 2);

    let mut turn = setup([vec![read("1", "a.ts")]]).with_host(Host::saying("just in time").with_delay(Duration::from_secs(2)));
    let (result, _) = cancel_after_a_second(&mut turn).await;
    assert_eq!(result.stopped, StoppedReason::Aborted);
    assert_eq!(turn.tool_results()[0].1, "just in time");
}

#[tokio::test(start_paused = true)]
async fn a_dropped_turn_leaves_a_whole_transcript() {
    let mut turn = setup([vec![read("1", "a.ts"), read("2", "b.ts")]]).with_host(Host::saying("late").with_delay(Duration::from_secs(600)));
    assert!(tokio::time::timeout(Duration::from_secs(1), turn.run()).await.is_err());
    assert_eq!(turn.host.ran().len(), 2);
    let results = turn.tool_results();
    assert_eq!(results, [("1".to_string(), CANCELLED_CALL.to_string()), ("2".to_string(), CANCELLED_CALL.to_string())]);

    let mut turn = setup([vec![say("Hm"), Piece::Hang]]);
    assert!(tokio::time::timeout(Duration::from_secs(1), turn.run()).await.is_err());
    assert_eq!((turn.messages.len(), turn.model.open_streams()), (1, 0));
}

#[tokio::test]
async fn the_third_equal_call_does_not_run() {
    let script = || [vec![read("1", "a.ts")], vec![read("2", "a.ts")], vec![read("3", "a.ts"), edit("4")], vec![say("I already read a.ts twice.")]];
    let mut turn = setup(script());
    let result = turn.run().await;
    assert_eq!((result.stopped, result.summary.as_str()), (StoppedReason::DoomLoop, "I already read a.ts twice."));
    assert_eq!(turn.host.ran().len(), 2);
    assert!(turn.tool_results()[2..].iter().all(|(_, text)| text.starts_with("Blocked: doom-loop detection")));
    assert_eq!(turn.model.requests().last().unwrap().tools(), None);

    let mut turn = setup(script());
    turn.options.doom_loop_threshold = None;
    assert_eq!(turn.run().await.stopped, StoppedReason::Completed);
    assert_eq!(turn.host.ran(), [names::READ_FILE; 3]);
}

#[tokio::test(start_paused = true)]
async fn calls_that_only_read_run_together() {
    let run = async |calls: Vec<Piece>| {
        let tools = vec![tool(names::READ_FILE, true), tool(names::EDIT_FILE, false), tool(names::AWAIT_SHELL, true)];
        let host = Host::new(|_, args| output(args["filepath"].as_str().unwrap_or("none"))).with_delay(Duration::from_millis(40));
        let mut turn = setup([calls, vec![say("Done.")]]).with_tools(tools).with_host(host);
        assert_eq!(turn.run().await.stopped, StoppedReason::Completed);
        let ids: Vec<String> = turn.tool_results().into_iter().map(|(id, _)| id).collect();
        (turn.host.most_active.load(Ordering::SeqCst), ids.join(" "))
    };
    assert_eq!(run(vec![read("r1", "a.c"), read("r2", "b.c")]).await, (2, "r1 r2".into()));
    assert_eq!(run(vec![edit("e1"), read("r1", "a.c")]).await, (1, "e1 r1".into()));
    let kill = call("k1", names::AWAIT_SHELL, json!({"job_id": "sh_1", "kill": true}));
    assert_eq!(run(vec![kill, read("r1", "a.c")]).await, (1, "k1 r1".into()));
}

struct Answer(Approval);

#[async_trait]
impl Approve for Answer {
    async fn approve(&self, _: &Tool, _: &LoopToolCall) -> Result<Approval, ToolCallError> {
        Ok(self.0)
    }
}

#[tokio::test]
async fn a_call_runs_only_when_it_is_allowed() {
    for (answer, runs) in [(Approval::Deny, 0), (Approval::Allow, 1)] {
        let mut turn = setup([vec![edit("e1")], vec![say("Done.")]]).with_tools(vec![tool(names::EDIT_FILE, false)]);
        assert_eq!(turn.run_with(&Answer(answer)).await.stopped, StoppedReason::Completed);
        assert_eq!(turn.host.ran().len(), runs);
        assert_eq!(turn.tool_results()[0].1.contains("not approved"), runs == 0);
    }
}

#[tokio::test]
async fn shows_the_stream_and_then_the_whole_answer() {
    let mut turn = setup([vec![Piece::Think("hmm".into()), say("done.")]]);
    turn.run().await;
    let shown: Vec<String> = turn
        .host
        .events()
        .iter()
        .map(|event| match event {
            ChatTurnEvent::Chunk(chunk) => format!("{:?}:{}", chunk.role(), render(chunk)),
            ChatTurnEvent::Assistant { assistant, tool_calls } => format!("whole:{}:{}", text_of(&assistant.content), tool_calls.len()),
            other => format!("{other:?}"),
        })
        .collect();
    assert_eq!(shown, ["Thinking:hmm", "Assistant:done.", "whole:done.:0"]);
}

#[tokio::test]
async fn earlier_calls_count() {
    let mut turn = setup([vec![say("I already grepped that twice.")]]);
    let earlier = DoomLoopCall { name: names::READ_FILE.into(), args: Some(json!({"filepath": "a.ts"})), ok: Some(true), ..Default::default() };
    turn.options.earlier_calls = vec![earlier; 3];
    let result = turn.run().await;
    assert_eq!((result.stopped, result.steps), (StoppedReason::DoomLoop, 0));
    assert_eq!(result.summary, "I already grepped that twice.");
    assert_eq!(turn.model.requests()[0].tools(), None);
}

fn strategy(repeating: f64, progress: f64) -> Value {
    json!({"repeating_failed_strategy": {"type": "noul", "noul": repeating}, "progress_made": {"type": "noul", "noul": progress}})
}

/// Fails for these files.
fn missing(paths: &'static [&'static str]) -> Host {
    Host::new(
        move |name, args| {
            if paths.iter().any(|path| args["filepath"] == *path) { Err(ToolCallError::from_error(&anyhow!("no matches"), name)) } else { output("hits") }
        },
    )
}

#[tokio::test]
async fn jev_stops_attempts_that_only_change_the_words() {
    let (jev, asked) = testing::jev(strategy(0.9, 0.1));
    let mut turn = setup([vec![read("1", "copy_to_user")], vec![read("2", "copy to user")], vec![read("3", "copy_from_user")], vec![say("I searched those.")]])
        .with_host(missing(&["copy_to_user"]));
    turn.options.jev = Some(Arc::new(jev));
    let result = turn.run().await;
    assert_eq!((result.stopped, result.summary.as_str()), (StoppedReason::DoomLoop, "I searched those."));
    assert_eq!(turn.host.ran().len(), 3);
    assert!(asked.received()[0].1.contains("Do it."), "Jev sees what the user wants");
}

/// 2.x reported an error to a user who had stopped the turn.
#[tokio::test]
async fn cancelling_a_question_to_jev_is_no_error() {
    let (jev, _server) = testing::jev(strategy(0.9, 0.1));
    let mut turn = setup([vec![say("Searching."), read("1", "copy_to_user")], vec![read("2", "copy to user")], vec![read("3", "copy_from_user")]]);
    let cancel = turn.cancel.clone();
    turn.host = missing(&["copy_to_user"]).when(move |event| {
        if matches!(event, ChatTurnEvent::ToolEnd { call_id, .. } if call_id == "3") {
            cancel.cancel();
        }
    });
    turn.options.jev = Some(Arc::new(jev));
    assert_eq!(turn.run().await, LoopResult { stopped: StoppedReason::Aborted, steps: 3, summary: "Searching.".into() });
}

#[tokio::test]
async fn jev_is_asked_once_per_answer_and_only_after_failures() {
    let reads = |paths: [&str; 3]| paths.map(|path| read(path, path)).to_vec();
    let (jev, asked) = testing::jev(strategy(0.2, 0.8));
    let jev = Arc::new(jev);

    let mut turn = setup([vec![read("1", "a.ts")], vec![read("2", "b.ts")], vec![read("3", "c.ts")], vec![say("Read all.")]]);
    turn.options.jev = Some(Arc::clone(&jev));
    assert_eq!(turn.run().await.stopped, StoppedReason::Completed);
    let mut turn = setup([vec![edit("e1")], vec![say("Edited.")]]).with_tools(vec![tool(names::EDIT_FILE, false)]);
    turn.options.jev = Some(Arc::clone(&jev));
    assert_eq!(turn.run().await.stopped, StoppedReason::Completed);
    assert_eq!(asked.count(), 0);

    let mut turn = setup([reads(["a.ts", "b.ts", "c.ts"]), vec![say("Read all.")]]).with_host(missing(&["a.ts"]));
    turn.options.jev = Some(jev);
    turn.options.parallel = false;
    assert_eq!(turn.run().await.stopped, StoppedReason::Completed);
    assert_eq!((turn.host.ran().len(), asked.count()), (3, 1));
}

fn retries(turn: &Setup) -> Vec<(u32, u64, bool, bool)> {
    let events = turn.host.events();
    let retry = |event: &ChatTurnEvent| {
        if let ChatTurnEvent::Retry(retry) = event { Some((retry.attempt, retry.delay_ms, retry.using_fallback, retry.discarded_partial)) } else { None }
    };
    events.iter().filter_map(retry).collect()
}

fn without_delay() -> RetryPolicy {
    RetryPolicy { base_delay: Duration::ZERO, ..Default::default() }
}

#[tokio::test]
async fn a_broken_stream_starts_again_from_nothing() {
    let mut turn = setup([vec![fail("HTTP 429 Too Many Requests from x\n\nslow down")], vec![say("ok")]]);
    turn.options.retry = without_delay();
    assert_eq!(turn.run().await.summary, "ok");
    assert_eq!(retries(&turn), [(2, 0, false, false)]);

    let half = |arguments: &str| Piece::Call(Some("c1".into()), names::READ_FILE.into(), arguments.into());
    let mut turn = setup([vec![say("par"), half("{\"filepath\":\"a."), fail("socket hang up")], vec![half("{\"filepath\":\"a.ts\"}")], vec![say("done")]]);
    turn.options.retry = without_delay();
    let result = turn.run().await;
    assert_eq!((result.stopped, result.summary.as_str()), (StoppedReason::Completed, "done"));
    assert_eq!(*turn.host.ran.lock().unwrap(), [(names::READ_FILE.to_string(), json!({"filepath": "a.ts"}))]);
    assert_eq!(retries(&turn), [(2, 0, false, true)]);
    assert_eq!(render(&turn.messages[1]), "", "the first text is gone");
}

#[tokio::test]
async fn gives_up_on_what_does_not_pass() {
    for (message, attempts) in [("HTTP 401 Unauthorized from x", 1), ("HTTP 503 Service Unavailable", 3)] {
        let mut turn = setup([vec![fail(message)]]);
        turn.options.retry = RetryPolicy { max_attempts: 3, ..without_delay() };
        let result = turn.run().await;
        assert_eq!(result, LoopResult { stopped: StoppedReason::Error, steps: 0, summary: format!("Agent loop error: {message}") });
        assert_eq!(turn.model.count(), attempts);
    }
}

#[tokio::test(start_paused = true)]
async fn waits_as_long_as_the_server_says() {
    let busy =
        Piece::Fail(Arc::new(|| LlmError { status: Some(429), retry_after: Some("7".into()), ..LlmError::new(LlmErrorKind::Status, "HTTP 429") }.into()));
    let mut turn = setup([vec![busy], vec![say("ok")]]);
    let started = tokio::time::Instant::now();
    turn.run().await;
    assert_eq!(retries(&turn), [(2, 7_000, false, false)]);
    assert_eq!(started.elapsed(), Duration::from_secs(7));
}

#[tokio::test]
async fn another_model_takes_over() {
    let fallback = Arc::new(Model::new([vec![say("from fallback")]]));
    let mut turn = setup([vec![fail("HTTP 529 overloaded")]]);
    turn.options.retry = without_delay();
    turn.options.fallback = Some(fallback.clone());
    assert_eq!(turn.run().await.summary, "from fallback");
    assert_eq!((turn.model.count(), fallback.count()), (2, 1));
    assert_eq!(retries(&turn).iter().map(|retry| retry.2).collect::<Vec<_>>(), [false, true]);
}

#[tokio::test]
async fn unreadable_arguments_do_not_run() {
    let garbage = Piece::Call(Some("c1".into()), names::READ_FILE.into(), "<<garbage>>".into());
    let mut turn = setup([vec![garbage], vec![say("done")]]);
    assert_eq!(turn.run().await.stopped, StoppedReason::Completed);
    assert!(turn.host.ran().is_empty());
    let seen = &turn.model.requests()[1].messages;
    let text = render(seen.last().unwrap());
    assert!(text.contains("ARGUMENT_PARSE_ERROR") && text.contains("not a valid JSON object"), "{text}");
}

#[tokio::test]
async fn a_window_that_is_too_small_fails_the_turn() {
    let mut turn = setup([vec![say("never")]]);
    turn.messages.insert(0, ChatMessage::system("rules ".repeat(40_000)));
    let result = turn.run().await;
    assert_eq!((result.stopped, result.steps, turn.model.count()), (StoppedReason::Error, 0, 0));
    assert!(result.summary.starts_with("Memory window too small"), "{}", result.summary);
}

/// Each request starts with the bytes of the one before it, so the provider can use its cache.
#[tokio::test]
async fn a_round_leaves_the_start_of_the_prompt_alone() {
    let mut turn = setup([
        vec![say("Let me see."), read("1", "a.ts"), read("2", "b.ts")],
        vec![say("All done.")],
        vec![edit("3"), Piece::Call(None, "read_file".into(), "{'filepath': 'c.ts',}".into())],
        vec![say("Finished.")],
    ]);
    turn.messages = vec![ChatMessage::system("You are Knox."), ChatMessage::system("## Codebase Card\nBuild: make"), ChatMessage::user("Do it.")];
    let plan = Steps::new(1);
    turn.options.plan = Some(plan.clone());
    turn.options.compacts = true;
    turn.host = Host::new(move |name, _| {
        if name == names::EDIT_FILE {
            plan.0.store(0, Ordering::SeqCst);
        }
        output("text")
    });
    let mut turn = turn.with_tools(vec![tool(names::READ_FILE, true), tool(names::EDIT_FILE, false)]);
    assert_eq!(turn.run().await.stopped, StoppedReason::Completed);
    let bytes = |messages: &[ChatMessage]| messages.iter().map(|message| json!(message).to_string()).collect::<Vec<_>>();
    let requests = turn.model.requests();
    assert_eq!(requests.len(), 4);
    for (earlier, later) in requests.iter().zip(&requests[1..]) {
        let earlier_bytes = bytes(&earlier.messages);
        assert_eq!(bytes(&later.messages)[..earlier_bytes.len()], earlier_bytes);
        assert_eq!(json!(earlier.options.tools), json!(later.options.tools));
    }
}

#[tokio::test]
async fn a_loop_and_the_one_inside_it_do_not_share_anything() {
    let mut inner = setup([vec![read("1", "in.ts")], vec![say("inner")]]);
    inner.options.compacts = true;
    let mut outer = setup([vec![read("1", "out.ts")], vec![say("outer")]]);
    outer.options.compacts = true;
    let (first, second) = tokio::join!(outer.run(), inner.run());
    assert_eq!((first.summary.as_str(), second.summary.as_str()), ("outer", "inner"));
    assert_eq!((outer.messages.len(), inner.messages.len()), (3, 3));
    assert_eq!(outer.options.compaction.take_last(), None);
}

/// A user that asks again and again in one chat.
async fn soak(turns: u32, context_length: u64) -> (usize, Vec<ChatMessage>) {
    let model = Model::with_script(|round, messages| match messages.last() {
        Some(ChatMessage::User { .. }) => vec![read(&format!("c{round}"), &format!("src/file{}.ts", round % 50))],
        _ => vec![say(&format!("Done with step {round}."))],
    });
    let mut chat = setup([]);
    chat.model = Arc::new(model.without_requests().with_context_length(context_length));
    chat.messages.clear();
    chat.options.compacts = true;
    let mut most = 0;
    for turn in 1..=turns {
        chat.host = Host::new(move |_, _| output(format!("// turn {turn}\n{}", "export const value = 1;\n".repeat(170))));
        chat.messages.push(ChatMessage::user(format!("Turn {turn}: please inspect the module and report. {}", "context ".repeat(20))));
        assert_eq!(chat.run().await.stopped, StoppedReason::Completed);
        most = most.max(chat.messages.len());
    }
    (most, chat.messages)
}

/// 1000 turns in one session. What a turn leaves behind is only the transcript, and compaction keeps that short.
#[tokio::test]
async fn a_long_session_stays_short() {
    let (most, messages) = soak(1_000, 32_000).await;
    assert!(most < 1_000, "{most} messages");
    let bytes: usize = messages.iter().map(|message| render(message).len()).sum();
    assert!(bytes < 4 * 32_000, "{bytes} bytes");
}

/// The answer of a server that speaks the OpenAI API: a text, or a call of `read_file`.
fn served(answer: Result<&str, &str>) -> (&'static str, String) {
    let (delta, reason) = match answer {
        Ok(text) => (json!({"role": "assistant", "content": text}), "stop"),
        Err(path) => {
            let function = json!({"name": names::READ_FILE, "arguments": json!({"filepath": path}).to_string()});
            (json!({"role": "assistant", "tool_calls": [{"index": 0, "id": format!("call_{path}"), "type": "function", "function": function}]}), "tool_calls")
        }
    };
    let chunk = |delta: Value, end: Value| {
        let choice = json!({"index": 0, "delta": delta, "finish_reason": end});
        format!("data: {}\n\n", json!({"id": "x", "object": "chat.completion.chunk", "created": 0, "model": "local", "choices": [choice]}))
    };
    ("text/event-stream", format!("{}{}data: [DONE]\n\n", chunk(delta, Value::Null), chunk(json!({}), json!(reason))))
}

fn results_in(body: &str) -> usize {
    let request: Value = serde_json::from_str(body).unwrap_or_default();
    request["messages"].as_array().into_iter().flatten().filter(|message| message["role"] == "tool").count()
}

/// A model on this machine, with a key of the user's own and without an account.
fn local_model(server: &Server) -> Arc<dyn Llm> {
    let description = ModelDescription {
        title: "Local".into(),
        provider: "openai".into(),
        model: "llama3".into(),
        api_key: Some("ollama".into()),
        api_base: Some(format!("http://{}/v1/", server.address)),
        ..Default::default()
    };
    Arc::new(Models::new(SessionKeys::default()).from_description(description, "local").unwrap())
}

/// The bodies of the requests for an answer.
fn completions(server: &Server) -> Vec<Value> {
    let requests = server.received().into_iter().filter(|(head, _)| head.starts_with("POST /v1/chat/completions"));
    requests.map(|(_, body)| serde_json::from_str(&body).unwrap()).collect()
}

/// Knox works without an account (P1-6): the model is the only server that is asked.
#[tokio::test]
async fn runs_a_turn_with_a_local_model() {
    let server = Server::start(|body| served(if results_in(body) == 0 { Err("a.ts") } else { Ok("all good") }));
    let host = Host::saying("export const a = 1;");
    let mut messages = vec![ChatMessage::user("read a.ts")];
    let options = LoopOptions { jev: Some(Arc::new(Jev::new(SessionKeys::default()))), ..Default::default() };
    let tools = vec![tool(names::READ_FILE, true)].into();
    let cancel = CancellationToken::new();
    let result =
        AgentLoop { llm: local_model(&server), messages: &mut messages, tools: &tools, host: &host, approval: &CheckedByHost, options, cancel }.run().await;
    assert_eq!((result.stopped, result.summary.as_str()), (StoppedReason::Completed, "all good"));
    assert_eq!(host.ran().len(), 1);
    assert_eq!(completions(&server).len(), 2);
    assert!(server.received().iter().all(|(head, _)| head.to_lowercase().contains("authorization: bearer ollama")));
}

/// The same for what the provider gets. What changes with the round (the turn context, a hold) comes after the earlier rounds.
#[tokio::test]
async fn the_provider_can_cache_what_it_had() {
    let server = Server::start(|body| {
        served(match (results_in(body), body.contains(PLAN_HOLD)) {
            (0, _) => Err("a.ts"),
            (1, _) => Err("b.ts"),
            (2, false) => Ok("All done."),
            (2, true) => Err("last.ts"),
            _ => Ok("Finished."),
        })
    });
    let plan = Steps::new(1);
    let options = LoopOptions { plan: Some(plan.clone()), ..Default::default() };
    let host = Host::new(move |_, args| {
        if args["filepath"] == "last.ts" {
            plan.0.store(0, Ordering::SeqCst);
        }
        output("text")
    });
    let mut messages = ["You are Knox.", "## Turn Context\nActive: a.ts", "## Codebase Card\nBuild: make"].map(ChatMessage::system).to_vec();
    messages.push(ChatMessage::user("read them"));
    let tools = vec![tool(names::READ_FILE, true), tool(names::EDIT_FILE, false)].into();
    let cancel = CancellationToken::new();
    let result =
        AgentLoop { llm: local_model(&server), messages: &mut messages, tools: &tools, host: &host, approval: &CheckedByHost, options, cancel }.run().await;
    assert_eq!((result.stopped, result.summary.as_str()), (StoppedReason::Completed, "Finished."));

    let requests = completions(&server);
    assert_eq!(requests.len(), 5);
    let bytes = |request: &Value| request["messages"].as_array().unwrap().iter().map(Value::to_string).collect::<Vec<_>>();
    for pair in requests.windows(2) {
        let (earlier, later) = (bytes(&pair[0]), bytes(&pair[1]));
        let volatile = earlier.iter().position(|message| message.contains("Turn Context")).unwrap();
        let last_calls = earlier.iter().rposition(|message| message.contains("tool_calls")).unwrap_or(volatile);
        let kept = volatile.min(last_calls);
        assert!(kept + 4 >= earlier.len(), "only the last round moves: {earlier:#?}");
        assert_eq!(later[..kept], earlier[..kept]);
        assert_eq!(pair[0]["tools"].to_string(), pair[1]["tools"].to_string());
    }
}

/// `cargo test -p knox_agent --release -- --ignored --nocapture turn_of_200_rounds`
#[tokio::test]
#[ignore = "a measurement"]
async fn turn_of_200_rounds() {
    let words = "the quick brown fox jumps over the lazy dog ".repeat(12);
    let model = Model::with_script(move |round, _| {
        if round == 200 {
            return vec![say("Finished.")];
        }
        let mut pieces: Vec<Piece> = words.split_inclusive(' ').map(say).collect();
        pieces.push(read(&format!("c{round}"), &format!("src/file{round}.ts")));
        pieces
    });
    let mut turn = setup([]);
    turn.model = Arc::new(model.without_requests().with_context_length(1_000_000));
    turn.options.compacts = true;
    turn.host =
        Host::new(|_, args| output(format!("{args}\n```ts\n{}```", (0..200).map(|line| format!("export const value{line} = {args};\n")).collect::<String>())));
    let started = Instant::now();
    let result = turn.run().await;
    let took = started.elapsed();
    assert_eq!((result.stopped, result.steps), (StoppedReason::Completed, 200));
    let bytes: usize = turn.messages.iter().map(|message| json!(message).to_string().len()).sum();
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let peak = status.lines().find(|line| line.starts_with("VmHWM")).unwrap_or_default();
    println!("200 rounds: {took:?}, {} events, a transcript of {bytes} bytes, {peak}", turn.host.events().len());
}
