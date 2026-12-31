// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

mod recorded;

use super::*;
use crate::testing::{Setup, TestHost, World, calls, chunk, in_turn, runs, says, turn, until};
use knox_llm::testing::Reply;
use knox_types::PermissionMode;
use knox_types::protocol::core::{ConfigUpdateSharedConfig, HistoryDelete, HistorySave, ToolsCancel};
use knox_types::protocol::turn::{DoomLoopCall, TurnCompletionOptions};
use knox_util::testing::Patience;
use serde_json::json;
use std::path::Path;

const READ: &str = "builtin_read_file";
const TERMINAL: &str = "builtin_run_terminal_command";

async fn world(replies: impl Into<Vec<Reply>>) -> World {
    with_config("", replies).await
}

async fn with_config(config: &str, replies: impl Into<Vec<Reply>>) -> World {
    let files = [("a.ts".to_string(), "let a = 1;\n".to_string())].into();
    World::new(Setup { files, config: config.into(), ..Default::default() }, &["fake"], in_turn(replies)).await
}

fn reads(id: &str) -> Reply {
    calls(id, READ, json!({ "filepath": "a.ts" }))
}

/// A turn that asks before a command runs.
fn asking() -> RunChatTurn {
    RunChatTurn { permission_mode: Some(PermissionMode::AcceptEdits), ..turn("go") }
}

fn kinds(events: &[ChatTurnEvent]) -> Vec<&'static str> {
    let kind = |event: &ChatTurnEvent| match event {
        ChatTurnEvent::Chunk(_) => "chunk",
        ChatTurnEvent::Retry(_) => "retry",
        ChatTurnEvent::Assistant { .. } => "assistant",
        ChatTurnEvent::ToolAsk { .. } => "tool_ask",
        ChatTurnEvent::ToolStart { .. } => "tool_start",
        ChatTurnEvent::ToolEnd { .. } => "tool_end",
        ChatTurnEvent::Step(_) => "step",
        ChatTurnEvent::PromptLog(_) => "prompt_log",
        ChatTurnEvent::Done { .. } => "done",
        ChatTurnEvent::Hold(_) => "hold",
    };
    events.iter().map(kind).collect()
}

async fn outcome(turn: tokio::task::JoinHandle<Result<ChatTurnOutcome>>) -> ChatTurnOutcome {
    tokio::time::timeout(Duration::from_secs(5), turn).await.expect("the turn ends").unwrap().unwrap()
}

/// A command that notes the ids of its shell and of a child in `pids`, and then waits. That of Windows has a child that would write
/// `survived` after three seconds.
const TREE: &str = if cfg!(windows) {
    r#"echo x>pids& cmd /c "ping -n 4 127.0.0.1 >nul & echo x>survived" & ping -n 60 127.0.0.1 >nul"#
} else {
    "sleep 60 & echo $$ $! > pids; wait"
};

/// Waits until [`TREE`] runs, and returns its processes.
async fn tree(world: &World) -> Vec<String> {
    let pids = until(|| world.read("pids").filter(|pids| pids.ends_with('\n'))).await;
    pids.split_whitespace().map(|pid| if cfg!(windows) { world.dir.path().join("survived").display().to_string() } else { pid.into() }).collect()
}

async fn have_ended(pids: &[String]) {
    if cfg!(windows) {
        tokio::time::sleep(Duration::from_secs(4)).await;
        return assert!(!pids.iter().any(|file| Path::new(file).exists()));
    }
    // A process that nobody has waited for yet is a zombie.
    let runs = |pid: &String| std::fs::read_to_string(Path::new("/proc").join(pid).join("stat")).is_ok_and(|stat| !stat.contains(") Z "));
    until(|| (!pids.iter().any(runs)).then_some(())).await;
}

#[tokio::test]
async fn fails_when_there_is_no_model() {
    let world = World::new(Setup::default(), &[], in_turn([says("x")])).await;
    let error = world.core.messenger.request(turn("go")).await.unwrap_err();
    assert_eq!(error.to_string(), "Model not found");
    assert!(!world.core.is_turn_running("s1"));
}

#[tokio::test]
async fn the_ui_chooses_the_id_of_the_run_and_the_effort() {
    let world = world([says("hi")]).await;
    let completion_options = Some(TurnCompletionOptions { reasoning_effort: Some("high".into()), ..Default::default() });
    world.ask(RunChatTurn { run_id: Some("run-abc".into()), completion_options, ..turn("go") }).await;
    let events = world.events.lock().unwrap().clone();
    let runs: Vec<_> = events.iter().filter_map(|event| if let UiEvent::ChatTurn { run_id, .. } = event { Some(run_id.as_deref()) } else { None }).collect();
    assert!(!runs.is_empty() && runs.iter().all(|run| *run == Some("run-abc")), "{runs:?}");
    assert_eq!(world.requests("fake")[0]["reasoning_effort"], "high");
}

#[tokio::test]
async fn stop_ends_a_question_and_a_second_stop_finds_nothing() {
    let world = world([runs("echo x")]).await;
    let turn = world.start(asking());
    world.asked("s1").await;
    assert!(world.core.is_turn_running("s1"));
    assert!(world.stop("s1").await);
    assert_eq!(outcome(turn).await.stopped_reason, "aborted");
    assert!(!world.stop("s1").await);
}

#[tokio::test]
async fn permissions_change_while_a_turn_runs() {
    let world = world([runs("echo one"), calls("c2", TERMINAL, json!({ "command": "echo two" })), says("done")]).await;
    let update = |session: &str, mode| UpdateTurnPermissions { session_id: session.into(), permission_mode: Some(mode), ..Default::default() };
    let turn = world.start(asking());
    let call_id = world.asked("s1").await;
    assert!(world.ask(update("s1", PermissionMode::FullAuto)).await);
    assert!(!world.ask(update("missing", PermissionMode::FullAuto)).await);
    world.ask(BrainResolveAutonomousTool { session_id: "s1".into(), call_id, allow: true, always: None }).await;
    assert_eq!(outcome(turn).await.stopped_reason, "completed");
    let asked = kinds(&world.turn_events("s1")).iter().filter(|kind| **kind == "tool_ask").count();
    assert_eq!(asked, 1, "the second command runs without asking");
    assert!(!world.ask(update("s1", PermissionMode::FullAuto)).await);
}

/// In 2.x the turn had no permissions before its request was ready, and a change until then was lost.
#[tokio::test]
async fn permissions_can_change_before_the_first_request() {
    let world = world([runs("echo x"), says("done")]).await;
    let turn = world.start(RunChatTurn { permission_mode: Some(PermissionMode::FullAuto), ..turn("go") });
    // `until` sleeps between two looks, and the request can go out meanwhile.
    let patience = Patience::default();
    while !world.core.is_turn_running("s1") {
        assert!(!turn.is_finished());
        patience.check();
        tokio::task::yield_now().await;
    }
    assert!(world.requests("fake").is_empty());
    let stricter = UpdateTurnPermissions { session_id: "s1".into(), permission_mode: Some(PermissionMode::AcceptEdits), ..Default::default() };
    assert!(world.ask(stricter).await);
    world.asked("s1").await;
    world.stop("s1").await;
    outcome(turn).await;
}

#[tokio::test]
async fn a_stopped_call_ends_the_turn() {
    let world = world([runs(TREE), says("x")]).await;
    let turn = world.start(turn("go"));
    let processes = tree(&world).await;
    world.ask(ToolsCancel { tool_call_id: Some("c1".into()), ..Default::default() }).await;
    assert_eq!(outcome(turn).await.stopped_reason, "aborted");
    assert_eq!(world.requests("fake").len(), 1);
    have_ended(&processes).await;
}

#[tokio::test]
async fn calls_from_before_a_question_count_for_a_loop() {
    let world = world([reads("c1"), says("stuck, summary")]).await;
    let args = Some(json!({ "filepath": "a.ts" }));
    let same = DoomLoopCall { name: READ.into(), args, output: Some("same".into()), ok: Some(true) };
    let outcome = world.ask(RunChatTurn { turn_tool_calls: Some(vec![same; 3]), ..turn("go") }).await;
    assert_eq!(outcome.stopped_reason, "doom_loop");
}

#[tokio::test]
async fn a_second_turn_takes_the_place_of_the_first() {
    let world = world([runs(TREE), says("fresh")]).await;
    let first = world.start(turn("go"));
    let processes = tree(&world).await;
    assert_eq!(world.ask(turn("again")).await.stopped_reason, "completed");
    assert_eq!(outcome(first).await.stopped_reason, "aborted");
    have_ended(&processes).await;
}

#[tokio::test]
async fn steps_from_before_a_question_count() {
    let world = with_config("agent:\n  maxSteps: 3\n", [reads("c1"), reads("c2"), reads("c3")]).await;
    let outcome = world.ask(RunChatTurn { prior_steps: Some(2), ..turn("go") }).await;
    assert_eq!((&*outcome.stopped_reason, outcome.steps), ("max_steps", 1));
}

#[tokio::test]
async fn stop_ends_a_request_without_an_answer() {
    let call = json!({ "index": 0, "id": "c1", "type": "function", "function": { "name": READ, "arguments": "{\"filepath\":\"a.ts\"}" } });
    let call = chunk(&json!({ "role": "assistant", "content": "", "tool_calls": [call] }));
    let refused = Reply::status(503, "{}");
    for reply in [Reply::Hang, Reply::sse_open(format!("data: {call}\n\n")), refused] {
        let world = world([reply.clone()]).await;
        let turn = world.start(turn("go"));
        until(|| (!world.requests("fake").is_empty()).then_some(())).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(world.stop("s1").await);
        assert_eq!(outcome(turn).await.stopped_reason, "aborted", "{reply:?}");
        let events = kinds(&world.turn_events("s1"));
        assert!(!events.contains(&"tool_start"), "{events:?}");
        if !matches!(reply, Reply::Full { .. }) {
            world.server.wait_for_closed(1).await;
        }
    }
}

#[tokio::test]
async fn the_other_model_takes_over_when_the_first_keeps_failing() {
    let setup = Setup { host: TestHost { fallback: Some(" spare ".into()), ..Default::default() }, ..Default::default() };
    let world = World::new(setup, &["fake", "spare"], |model, _, _| if model == "spare" { says("from the spare") } else { Reply::status(503, "{}") }).await;
    let outcome = world.ask(turn("go")).await;
    assert_eq!((&*outcome.stopped_reason, &*outcome.summary), ("completed", "from the spare"));
    let events = world.turn_events("s1");
    assert!(events.iter().any(|event| matches!(event, ChatTurnEvent::Retry(retry) if retry.using_fallback)));
}

/// Rules and instruction files of the project. In 2.x they were read after the models were made, so no model got them.
#[tokio::test]
async fn the_model_gets_the_instructions_of_the_project() {
    let files = [("AGENTS.md", "Answer in rhyme."), (".knoxrules", "Never use tabs.")].map(|(name, text)| (name.to_string(), text.to_string()));
    let world = World::new(Setup { files: files.into(), ..Default::default() }, &["fake"], in_turn([says("hi")])).await;
    world.ask(turn("go")).await;
    let system = world.requests("fake")[0]["messages"].to_string();
    assert!(system.contains("Answer in rhyme.") && system.contains("Never use tabs."), "{system}");
}

/// The view drops its request when it closes; the turn is not its own.
#[tokio::test]
async fn a_turn_goes_on_when_nobody_waits_for_it() {
    let world = world([runs("echo x > made"), says("done")]).await;
    let request = world.start(asking());
    let call_id = world.asked("s1").await;
    request.abort();
    assert!(request.await.unwrap_err().is_cancelled());
    assert!(world.ask(BrainResolveAutonomousTool { session_id: "s1".into(), call_id, allow: true, always: None }).await);
    world.wait_for("s1", |event| matches!(event, ChatTurnEvent::Done { .. }).then_some(())).await;
    assert!(world.read("made").is_some());
}

#[tokio::test]
async fn closing_the_window_ends_turns_with_their_processes_and_questions() {
    let world = World::new(Setup::default(), &["fake", "asks"], |model, _, _| if model == "asks" { runs("echo x > made") } else { runs(TREE) }).await;
    let first = world.start(turn("go"));
    let second = world.start(RunChatTurn { session_id: "s2".into(), model_title: "asks".into(), ..asking() });
    let processes = tree(&world).await;
    let call_id = world.asked("s2").await;
    world.core.close();
    assert_eq!(outcome(first).await.stopped_reason, "aborted");
    assert_eq!(outcome(second).await.stopped_reason, "aborted");
    have_ended(&processes).await;
    assert!(!approval::resolve("s2", &call_id, ApprovalDecision { allow: true, always: false }));
    assert!(world.read("made").is_none());
    let error = world.core.messenger.request(turn("again")).await.unwrap_err();
    assert_eq!(error.to_string(), "Knox was closed");
}

#[tokio::test]
async fn deleting_a_session_ends_its_turn_before_its_files_go() {
    let plan = calls("p1", "builtin_plan", json!({ "action": "create", "title": "Work", "steps": ["one", "two"] }));
    let world = world([plan, runs(TREE)]).await;
    let turn = world.start(turn("go"));
    let processes = tree(&world).await;
    assert!(world.core.tools.plans.get(Some("s1")).is_some());
    world.ask(HistorySave { session: knox_types::Session { session_id: "s1".into(), title: "Work".into(), ..Default::default() } }).await;
    world.ask(HistoryDelete { id: "s1".into() }).await;
    assert!(turn.is_finished());
    assert_eq!(outcome(turn).await.stopped_reason, "aborted");
    have_ended(&processes).await;
    let left: Vec<_> = std::fs::read_dir(world.home.path().join("sessions")).unwrap().map(|file| file.unwrap().file_name()).collect();
    assert!(!left.iter().any(|file| file.to_string_lossy().starts_with("s1")), "{left:?}");
}

/// What one session does is not the business of another.
#[tokio::test]
async fn stopping_one_session_leaves_the_others() {
    let world = World::new(Setup::default(), &["fake", "asks"], |model, before, _| match (model, before) {
        ("asks", 0) => runs("echo x > made"),
        ("asks", _) => says("done"),
        _ => runs(TREE),
    })
    .await;
    let first = world.start(turn("go"));
    let second = world.start(RunChatTurn { session_id: "s2".into(), model_title: "asks".into(), ..asking() });
    let processes = tree(&world).await;
    let call_id = world.asked("s2").await;
    assert!(world.stop("s1").await);
    assert_eq!(outcome(first).await.stopped_reason, "aborted");
    have_ended(&processes).await;
    world.ask(BrainResolveAutonomousTool { session_id: "s2".into(), call_id, allow: true, always: None }).await;
    assert_eq!(outcome(second).await.stopped_reason, "completed");
    assert!(world.read("made").is_some());
}

/// The turn keeps its model and its tools. A call takes the rules that are in force when it runs.
#[tokio::test]
async fn a_new_config_in_the_middle_of_a_turn() {
    let world = world([runs("echo x > made"), says("done")]).await;
    let turn = world.start(asking());
    let call_id = world.asked("s1").await;
    let values = json!({ "agentPolicyCommands": "deny echo *" }).as_object().unwrap().clone();
    world.ask(ConfigUpdateSharedConfig { values }).await;
    world.ask(BrainResolveAutonomousTool { session_id: "s1".into(), call_id, allow: true, always: None }).await;
    let outcome = outcome(turn).await;
    assert_eq!((&*outcome.stopped_reason, &*outcome.summary), ("completed", "done"));
    assert!(world.read("made").is_none());
    world.wait_for("s1", |event| matches!(event, ChatTurnEvent::ToolEnd { ok: false, .. }).then_some(())).await;
}

/// 2.x ran the commands of a subagent without a question.
#[tokio::test]
async fn a_subagent_asks_as_its_turn_does() {
    let task = calls("t1", "builtin_task", json!({ "prompt": "Make the file.", "profile": "general" }));
    let world = world([task, runs("echo x > made"), says("I made it."), says("all done")]).await;
    let turn = world.start(asking());
    let call_id = world.asked("s1").await;
    assert!(call_id.starts_with("t1/"), "{call_id}");
    assert!(world.read("made").is_none());
    world.ask(BrainResolveAutonomousTool { session_id: "s1".into(), call_id, allow: true, always: None }).await;
    let outcome = outcome(turn).await;
    assert_eq!((&*outcome.stopped_reason, &*outcome.summary), ("completed", "all done"));
    assert!(world.read("made").is_some());
}

#[tokio::test]
async fn a_call_runs_again_only_after_a_failure_that_may_pass() {
    for (failure, times, is_ok) in [("EBUSY: resource busy", 2, true), ("no such file", 1, false)] {
        let world = world([reads("c1"), says("done")]).await;
        world.failures.lock().unwrap().extend(vec![failure.to_string(); times]);
        assert_eq!(world.ask(turn("go")).await.stopped_reason, "completed");
        let ended = world.wait_for("s1", |event| if let ChatTurnEvent::ToolEnd { ok, error, .. } = event { Some((*ok, error.clone())) } else { None }).await;
        assert_eq!((ended.0, world.failures.lock().unwrap().len()), (is_ok, 0), "{failure}: {ended:?}");
    }
}

#[tokio::test]
async fn markup_that_a_model_leaks_is_not_shown() {
    let world = world([says("Let me look at the harness.\n<budget:token_budget>200000</budget:token_budget>")]).await;
    world.ask(turn("go")).await;
    let text = world.wait_for("s1", |event| if let ChatTurnEvent::Assistant { assistant, .. } = event { Some(assistant.content.clone()) } else { None }).await;
    assert_eq!(text, knox_types::MessageContent::Text("Let me look at the harness.".into()));
}
