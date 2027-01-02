// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Turns: on the agent's loop, without tools, `/autonomous`, in the background, and with a recipe.

use knox_types::protocol::events::{ChatTurnEvent, Hold, LoopStep, LoopToolCall, LoopToolResult, StoppedReason, StreamRetry};
use knox_types::{ContextItem, PermissionMode};

use super::*;
use crate::controller::recipes::RecipeChoice;
use crate::input::Doc;
use crate::state::chat::AutonomousStatus;
use crate::state::{ChatMode, CodeToEdit};

fn message(value: Value) -> ChatMessage {
    let mut value = value;
    value["role"] = json!("assistant");
    serde_json::from_value(value).unwrap()
}

fn text(content: &str) -> ChatTurnEvent {
    ChatTurnEvent::Chunk(message(json!({ "content": content })))
}

/// Text and a call, as they stream.
fn chunk(content: &str, call: &LoopToolCall) -> ChatTurnEvent {
    let function = json!({ "name": call.name, "arguments": call.raw_arguments });
    ChatTurnEvent::Chunk(message(json!({ "content": content, "toolCalls": [{ "index": 0, "id": call.id, "type": "function", "function": function }] })))
}

fn assistant(content: &str, tool_calls: &[&LoopToolCall]) -> ChatTurnEvent {
    let assistant = serde_json::from_value(json!({ "content": content })).unwrap();
    ChatTurnEvent::Assistant { assistant, tool_calls: tool_calls.iter().map(|call| (*call).clone()).collect() }
}

fn call(id: &str, name: &str, args: Value) -> LoopToolCall {
    let raw_arguments = Some(args.to_string());
    LoopToolCall { id: Some(id.into()), name: name.into(), args: serde_json::from_value(args).unwrap(), raw_arguments, args_error: None }
}

fn tool_ask(call: &LoopToolCall, awaits_user: bool) -> ChatTurnEvent {
    ChatTurnEvent::ToolAsk { call_id: call.id.clone().unwrap(), name: call.name.clone(), args: call.args.clone(), awaits_user }
}

fn items(content: &str) -> Vec<ContextItem> {
    serde_json::from_value(json!([{ "name": "f", "description": "ok", "content": content }])).unwrap()
}

fn step(call: &LoopToolCall, ok: bool, error: Option<&str>, output: Vec<ContextItem>) -> ChatTurnEvent {
    let result = LoopToolResult { call: call.clone(), output, ok, error: error.map(Into::into) };
    ChatTurnEvent::Step(Box::new(LoopStep { assistant: Default::default(), tool_calls: vec![call.clone()], results: vec![result] }))
}

fn done(stopped_reason: StoppedReason) -> ChatTurnEvent {
    ChatTurnEvent::Done { stopped_reason, steps: 1, summary: String::new() }
}

/// Sends an event of the turn that `request` started.
fn tell(window: &Window, request: &Value, event: ChatTurnEvent) {
    let text = |key: &str| request[key].as_str().unwrap().to_string();
    window.send(&UiEvent::ChatTurn { session_id: text("sessionId"), run_id: Some(text("runId")), event });
}

/// The host runs a turn with these events.
fn turn(window: &Window, events: Vec<ChatTurnEvent>) {
    window.reply_with("knox/runChatTurn", move |window, request| {
        events.iter().for_each(|event| tell(window, request, event.clone()));
        Ok(json!({ "stoppedReason": "completed", "steps": 1, "summary": "" }))
    });
}

/// A chat whose host runs these events for a turn, after the message `say`.
async fn after_turn(say: &str, events: Vec<ChatTurnEvent>) -> (Arc<Window>, Arc<Controller>) {
    let window = Window::new("file:///w");
    turn(&window, events);
    let view = window.chat().await;
    view.say(say).await;
    (window, view)
}

fn is_streaming(view: &Controller) -> bool {
    view.chat(|chat| chat.is_streaming)
}

/// K-010.
#[tokio::test(start_paused = true)]
async fn a_turn_on_the_loop() {
    let read = call("c1", "builtin_read_file", json!({ "filepath": "a.ts" }));
    let id = || "c1".to_string();
    let events = vec![
        chunk("Reading a.ts", &read),
        assistant("Reading a.ts", &[&read]),
        ChatTurnEvent::ToolStart { call_id: id(), name: read.name.clone(), args: read.args.clone() },
        ChatTurnEvent::ToolEnd { call_id: id(), name: read.name.clone(), ok: true, output: items("file body"), error: None },
        step(&read, true, None, items("file body")),
        text("It has a body."),
        assistant("It has a body.", &[]),
        done(StoppedReason::Completed),
    ];
    let (window, view) = after_turn("read a.ts", events).await;
    assert_eq!((window.sent("knox/runChatTurn").len(), window.sent("llm/streamChat").len()), (1, 0));
    let tool = view.tool("c1").unwrap();
    assert_eq!((tool.status, tool.output.as_deref()), (ToolStatus::Done, Some("file body")));
    assert_eq!(view.contents(), ["read a.ts", "Reading a.ts", "", "It has a body."], "the calls have a reply of their own");
    let finished = window.sent("knox/finishTurn");
    assert_eq!((finished.len(), &finished[0]["userMessage"], finished[0]["turnTools"].as_array().unwrap().len()), (1, &json!("read a.ts"), 1));
    assert_eq!((is_streaming(&view), view.is_shared_turn(), view.chat(|chat| chat.tool_loop_steps)), (false, false, 1));
}

/// The chat of 2.x did it when it drew the finished reply.
#[tokio::test(start_paused = true)]
async fn the_files_are_kept_as_each_turn_left_them() {
    let window = Window::new("file:///w");
    turn(&window, vec![text("Done."), assistant("Done.", &[]), done(StoppedReason::Completed)]);
    window.reply("getCheckpointForMessage", json!({ "success": false }));
    window.reply("getCheckpointForStableId", Value::Null);
    window.reply("createCheckpointForMessage", json!("cp-1"));
    let view = window.chat().await;
    view.say("go").await;
    let (id, checkpoint) = view.chat(|chat| chat.history.last().map(|reply| (reply.id.clone(), reply.checkpoint_id.clone()))).unwrap();
    assert_eq!(checkpoint.as_deref(), Some("cp-1"));
    let made = window.sent("createCheckpointForMessage");
    assert_eq!((made.len(), &made[0]["messageId"], &made[0]["conversationContext"]["messageContent"]), (1, &json!(id), &json!("Done.")));
    let saved = window.sent("history/save").pop().unwrap();
    assert_eq!(saved["session"]["history"][1]["checkpointId"], "cp-1", "{saved:#}");

    // One that the user stopped has changed files too.
    window.reply("createCheckpointForMessage", json!("cp-2"));
    window.reply_with("knox/runChatTurn", |window, request| {
        tell(window, request, text("Half"));
        anyhow::bail!("stopped")
    });
    view.say("more").await;
    assert_eq!(view.chat(|chat| chat.history.last().unwrap().checkpoint_id.clone()).as_deref(), Some("cp-2"));
}

#[tokio::test(start_paused = true)]
async fn a_retry_drops_what_came_before_it() {
    let remove = call("c2", "builtin_run_terminal_command", json!({ "command": "rm -rf x" }));
    let retry = |using_fallback| {
        let retry = StreamRetry { attempt: 2, max_attempts: 4, delay_ms: 1, error: "overloaded".into(), using_fallback, discarded_partial: true };
        ChatTurnEvent::Retry(retry)
    };
    let events = vec![
        text("partial that will be dropped"),
        retry(false),
        chunk("again, now with a call", &call("lost", "builtin_ls", json!({}))),
        retry(false),
        chunk("Running it.", &remove),
        assistant("Running it.", &[&remove]),
        tool_ask(&remove, false),
        step(&remove, false, Some("permission_denied"), items("Blocked: this tool was not approved.")),
        done(StoppedReason::Completed),
    ];
    let (_, view) = after_turn("clean up", events).await;
    assert_eq!(view.contents(), ["clean up", "Running it.", ""]);
    assert!(view.tool("lost").is_none());
    let tool = view.tool("c2").unwrap();
    assert_eq!((tool.status, tool.output.unwrap().as_str()), (ToolStatus::Done, "Blocked: this tool was not approved."));

    // The chat says so until the reply goes on.
    let window = Window::new("file:///w");
    turn(&window, Vec::new());
    let view = window.chat().await;
    view.say("hi").await;
    let request = window.sent("knox/runChatTurn").remove(0);
    let shown = || view.chat(|chat| chat.stream_retry.as_ref().map(|retry| (retry.attempt, retry.max_attempts, retry.using_fallback)));
    for (event, expected) in [(retry(true), Some((2, 4, true))), (text("ok"), None)] {
        tell(&window, &request, event);
        settle().await;
        assert_eq!((shown(), is_streaming(&view)), (expected, true));
    }
}

/// P0.4: the loop holds a reply that would end the turn too early.
#[tokio::test(start_paused = true)]
async fn holds() {
    for hold in [Hold::Plan { remaining: 2 }, Hold::Oracle { errors: 2 }] {
        let events =
            vec![text("Next."), assistant("Next.", &[]), ChatTurnEvent::Hold(hold), text("More."), assistant("More.", &[]), done(StoppedReason::Completed)];
        let (_, view) = after_turn("build snake", events).await;
        let replies: Vec<_> = view.chat(|chat| chat.history.iter().skip(1).map(|item| (item.content.clone(), item.hold)).collect());
        assert_eq!(replies, [("Next.".into(), Some(hold)), ("More.".into(), None)]);
    }
}

#[tokio::test(start_paused = true)]
async fn the_card_of_a_waiting_call_answers_the_loop() {
    let window = Window::new("file:///w");
    turn(&window, Vec::new());
    let view = window.chat().await;
    view.say("go").await;
    let request = window.sent("knox/runChatTurn").remove(0);
    let calls = ["p1", "p2"].map(|id| call(id, "builtin_run_terminal_command", json!({ "command": id })));
    tell(&window, &request, assistant("", &[&calls[0], &calls[1]]));
    calls.iter().for_each(|call| tell(&window, &request, tool_ask(call, false)));
    settle().await;
    let tool = view.tool("p1").unwrap();
    assert_eq!((tool.status, tool.awaiting_approval), (ToolStatus::Generated, true));
    view.approve_tool("p1", true);
    view.deny_tool("p2");
    settle().await;
    let answers: Vec<_> =
        window.sent("brain/resolveAutonomousTool").iter().map(|it| (it["callId"].clone(), it["allow"].clone(), it["always"].clone())).collect();
    assert_eq!(answers, [(json!("p1"), json!(true), json!(true)), (json!("p2"), json!(false), Value::Null)]);
    assert_eq!(view.tool("p2").unwrap().status, ToolStatus::Done);
    view.cancel();
    settle().await;
    assert_eq!(window.sent("knox/cancelChatTurn").len(), 1);
    assert!(!view.is_shared_turn() && !is_streaming(&view));
}

#[tokio::test(start_paused = true)]
async fn a_subagent_asks_in_the_chat() {
    let window = Window::new("file:///w");
    turn(&window, Vec::new());
    let view = window.chat().await;
    view.say("go").await;
    let request = window.sent("knox/runChatTurn").remove(0);
    let task = call("t1", "builtin_task", json!({}));
    tell(&window, &request, assistant("", &[&task]));
    let calls = ["t1/a", "t1/b", "t1/c", "t1/d"].map(|id| call(id, "builtin_run_terminal_command", json!({ "command": id })));
    calls.iter().for_each(|call| tell(&window, &request, tool_ask(call, false)));
    settle().await;
    let waiting = || view.store.read(|state| state.chat.child_calls.iter().map(|call| call.id.clone()).collect::<Vec<_>>());
    assert_eq!(waiting(), ["t1/a", "t1/b", "t1/c", "t1/d"]);
    view.approve_tool("t1/a", true);
    view.deny_tool("t1/b");
    let ended = ChatTurnEvent::ToolEnd { call_id: "t1/c".into(), name: String::new(), ok: true, output: Vec::new(), error: None };
    tell(&window, &request, ended);
    settle().await;
    let answers: Vec<_> = window.sent("brain/resolveAutonomousTool").iter().map(|it| (it["callId"].clone(), it["allow"].clone())).collect();
    assert_eq!(answers, [(json!("t1/a"), json!(true)), (json!("t1/b"), json!(false))]);
    assert_eq!(view.store.read(|state| state.tools.session_allowlist.clone()), ["builtin_run_terminal_command"]);
    assert_eq!(waiting(), ["t1/d"], "one was taken back");
    view.cancel();
    assert!(waiting().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_question_shows_the_rule_of_the_project() {
    let window = Window::new("file:///w");
    turn(&window, Vec::new());
    let rule = json!({ "folder": "file:///w", "file": "AGENTS.md", "pattern": "npm *", "project": "w", "shown": "AGENTS.md: always: npm *" });
    window.reply("knox/projectRuleFor", rule.clone());
    window.reply("knox/answerProjectRule", json!(true));
    let view = window.chat().await;
    let shown = |id: &str| view.tool(id).unwrap().project_rule;
    view.set_permission_mode(PermissionMode::AcceptEdits);
    view.say("go").await;
    let request = window.sent("knox/runChatTurn").remove(0);
    let calls = ["a", "b"].map(|id| call(id, "builtin_run_terminal_command", json!({ "command": "npm test" })));
    tell(&window, &request, assistant("", &calls.each_ref()));
    for call in &calls {
        tell(&window, &request, tool_ask(call, false));
    }
    tell(&window, &request, tool_ask(&call("t1/a", "builtin_run_terminal_command", json!({ "command": "npm test" })), false));
    settle().await;
    let asked = window.sent("knox/projectRuleFor");
    assert_eq!((asked.len(), &asked[0]["call"]["permissionMode"], &asked[0]["call"]["args"]), (3, &json!("acceptEdits"), &json!({ "command": "npm test" })));
    assert!(view.chat(|chat| chat.child_calls[0].project_rule.is_some()));

    // No keeps the question open, and yes lets the call run.
    view.answer_project_rule("a", shown("a").unwrap(), false);
    settle().await;
    assert!(shown("a").is_none() && window.sent("brain/resolveAutonomousTool").is_empty());
    view.answer_project_rule("b", shown("b").unwrap(), true);
    settle().await;
    let answers = window.sent("knox/answerProjectRule");
    assert_eq!((answers[0]["allow"].clone(), answers[1]["allow"].clone(), &answers[1]["rule"]), (json!(false), json!(true), &rule));
    let ran = window.sent("brain/resolveAutonomousTool");
    assert_eq!((ran.len(), &ran[0]["callId"], &ran[0]["allow"]), (1, &json!("b"), &json!(true)));

    // In Auto nothing is asked for.
    view.set_permission_mode(PermissionMode::FullAuto);
    tell(&window, &request, tool_ask(&calls[0], false));
    settle().await;
    assert_eq!(window.sent("knox/projectRuleFor").len(), 3);
}

/// The answer starts the next turn, also when it comes before the end of the first.
#[tokio::test(start_paused = true)]
async fn a_question_ends_the_turn_until_the_answer() {
    let question =
        call("q1", "builtin_ask_user", json!({ "questions": [{ "id": "which", "prompt": "Which file?", "options": [{ "id": "a", "label": "a.ts" }] }] }));
    let asked = || vec![assistant("", &[&question]), tool_ask(&question, true), step(&question, false, Some("cancelled"), Vec::new())];
    let answers = || [("which".to_string(), "a.ts".to_string())].into_iter().collect();
    let (window, view) = after_turn("do the thing", asked().into_iter().chain([done(StoppedReason::Aborted)]).collect()).await;
    assert_eq!(view.tool("q1").unwrap().status, ToolStatus::Generated);
    assert!(window.sent("knox/finishTurn").is_empty() && !is_streaming(&view));
    turn(&window, vec![text("Thanks."), assistant("Thanks.", &[]), done(StoppedReason::Completed)]);
    view.answer_questions("q1", answers());
    settle().await;
    assert_eq!((window.sent("knox/runChatTurn").len(), view.contents().pop().unwrap().as_str()), (2, "Thanks."));

    let (window, view) = after_turn("do the thing", asked()).await;
    let first = window.sent("knox/runChatTurn").remove(0);
    turn(&window, vec![text("Thanks."), assistant("Thanks.", &[]), done(StoppedReason::Completed)]);
    view.answer_questions("q1", answers());
    settle().await;
    assert_eq!(window.sent("knox/runChatTurn").len(), 1, "the first one is not over");
    tell(&window, &first, done(StoppedReason::Aborted));
    settle().await;
    assert_eq!((window.sent("knox/runChatTurn").len(), view.contents().pop().unwrap().as_str(), is_streaming(&view)), (2, "Thanks.", false));
}

#[tokio::test(start_paused = true)]
async fn events_of_another_run_are_ignored() {
    let window = Window::new("file:///w");
    window.reply_with("knox/runChatTurn", |window, request| {
        let stale = json!({ "sessionId": request["sessionId"], "runId": "stale-run" });
        tell(window, &stale, text("LEAKED"));
        for event in [text("ok"), assistant("ok", &[]), done(StoppedReason::Completed)] {
            tell(window, request, event);
        }
        Ok(json!({ "stoppedReason": "completed", "steps": 0, "summary": "ok" }))
    });
    let view = window.chat().await;
    view.say("go").await;
    assert_eq!(view.contents(), ["go", "ok"]);
    assert!(window.sent("knox/hydrateAssistant").is_empty(), "the loop did that");
}

/// Text is drawn every 50 ms, and nothing of it is lost at the end.
#[tokio::test(start_paused = true)]
async fn text_is_drawn_in_steps() {
    let window = Window::new("file:///w");
    turn(&window, Vec::new());
    let view = window.chat().await;
    view.say("hi").await;
    let request = window.sent("knox/runChatTurn").remove(0);
    let mut changes = view.store.changes();
    changes.mark_unchanged();
    for part in ["a", "b", "c"] {
        tell(&window, &request, text(part));
        settle().await;
    }
    assert!(!changes.has_changed().unwrap());
    wait(50).await;
    assert_eq!((changes.has_changed().unwrap(), view.contents().pop().unwrap().as_str()), (true, "abc"));
    tell(&window, &request, text("d"));
    tell(&window, &request, done(StoppedReason::Completed));
    settle().await;
    assert_eq!((view.contents().pop().unwrap().as_str(), is_streaming(&view)), ("abcd", false));
}

#[tokio::test(start_paused = true)]
async fn errors_of_a_turn() {
    // The request itself: there is no answer to it.
    let window = Window::new("file:///w");
    let view = window.chat().await;
    view.say("go").await;
    assert!(view.chat(|chat| chat.stream_error.is_some()) && !is_streaming(&view));
    // The loop.
    let (_, view) = after_turn("go", vec![text("Well"), done(StoppedReason::Error)]).await;
    assert!(view.chat(|chat| chat.stream_error.is_some()));
    assert_eq!((view.contents(), is_streaming(&view)), (vec!["go".into(), "Well".into()], false));
}

/// Stop in the middle keeps the text. The queue waits, and a message in it can go at once.
#[tokio::test(start_paused = true)]
async fn stopping_and_the_queue() {
    let window = Window::new("file:///w");
    turn(&window, Vec::new());
    let view = window.chat().await;
    view.say("one").await;
    let first = window.sent("knox/runChatTurn").remove(0);
    tell(&window, &first, text("Half a"));
    settle().await;
    view.say("two").await;
    assert_eq!(view.chat(|chat| chat.queue.len()), 1);
    view.cancel();
    settle().await;
    assert_eq!((view.contents(), is_streaming(&view), view.chat(|chat| chat.queue.len())), (vec!["one".into(), "Half a".into()], false, 1));

    // Late events of the stopped turn change nothing.
    tell(&window, &first, text(" sentence"));
    wait(60).await;
    assert_eq!(view.contents(), ["one", "Half a"]);

    turn(&window, vec![text("Yes."), assistant("Yes.", &[]), done(StoppedReason::Completed)]);
    let id = view.chat(|chat| chat.queue[0].id.clone());
    view.send_queued_now(&id);
    settle().await;
    assert_eq!((view.contents(), view.chat(|chat| chat.queue.len())), (["one", "Half a", "two", "Yes."].map(String::from).to_vec(), 0));
}

#[tokio::test(start_paused = true)]
async fn a_turn_that_ends_sends_the_next_message() {
    let window = Window::new("file:///w");
    turn(&window, Vec::new());
    let view = window.chat().await;
    view.say("one").await;
    view.say("two").await;
    let first = window.sent("knox/runChatTurn").remove(0);
    tell(&window, &first, text("1"));
    turn(&window, vec![text("2"), assistant("2", &[]), done(StoppedReason::Completed)]);
    tell(&window, &first, done(StoppedReason::Completed));
    settle().await;
    assert_eq!((view.contents(), is_streaming(&view)), (["one", "1", "two", "2"].map(String::from).to_vec(), false));
    // The record of the first turn is not that of the second.
    let recorded: Vec<_> = window.sent("knox/finishTurn").iter().map(|it| (it["userMessage"].clone(), it["assistantMessage"].clone())).collect();
    assert_eq!(recorded, [(json!("one"), json!("1")), (json!("two"), json!("2"))]);
}

/// An edited message stops what waits and replaces everything after it.
#[tokio::test(start_paused = true)]
async fn an_edited_message_starts_over() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    view.show("s1", "", vec![user("u0", "old"), calling(&[("t1", "builtin_edit_file", "{}")])]);
    view.begin_edit(0);
    view.store.update(|state| state.composer.edited_doc = Doc::from_text("new"));
    view.submit_edit(false);
    settle().await;
    assert!(!window.sent("abort").is_empty());
    assert_eq!(view.contents()[0], "new");
    assert!(view.tool("t1").is_none() && view.chat(|chat| chat.editing_user.is_none()));
}

#[tokio::test(start_paused = true)]
async fn a_reply_without_tools() {
    let window = Window::new("file:///w");
    window.reply("knox/buildAgentRequest", json!({ "messages": [{ "role": "system", "content": "sys" }, { "role": "user", "content": "hi" }], "tools": [] }));
    window.reply("knox/hydrateAssistant", json!({ "content": "Hello", "toolCalls": [] }));
    locked(&window.streams)
        .push_back(vec![ChatStreamItem::Chunk(message(json!({ "content": "Hel" }))), ChatStreamItem::Chunk(message(json!({ "content": "lo<tool_call>" })))]);
    let view = window.chat().await;
    view.store.update(|state| state.models.tools_supported = false);
    view.say("hi").await;
    assert_eq!(window.sent("knox/buildAgentRequest")[0]["includeTools"], false);
    let sent = window.sent("llm/streamChat").remove(0);
    assert_eq!(sent["messages"], json!([{ "role": "system", "content": "sys" }, { "role": "user", "content": "hi" }]));
    assert_eq!(sent["completionOptions"].get("tools"), None);
    assert_eq!((view.contents(), is_streaming(&view)), (vec!["hi".into(), "Hello".into()], false));
    assert_eq!(window.sent("knox/finishTurn")[0]["assistantMessage"], "Hello");
}

/// KN-374.
#[tokio::test(start_paused = true)]
async fn commands_run_as_code_and_prompts_as_messages() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    view.say("/commit").await;
    let command = window.sent("llm/streamChat").remove(0)["slashCommand"].clone();
    assert_eq!((&command["command"]["name"], &command["input"], &command["historyIndex"]), (&json!("commit"), &json!("/commit"), &json!(0)));
    assert_eq!((&command["contextItems"], &command["selectedCode"]), (&json!([]), &json!([])));

    window.forget_sent();
    view.use_config(json!({ "slashCommands": [{ "name": "ship", "description": "Ship it", "prompt": "Ship {{{ input }}}" }] }));
    view.say("/ship the feature").await;
    assert!(view.contents().contains(&"Ship the feature".into()));
    assert_eq!((window.sent("knox/runChatTurn").len(), window.sent("llm/streamChat").len()), (1, 0));
}

/// A-17.
#[tokio::test(start_paused = true)]
async fn autonomous_runs_in_the_core() {
    let window = Window::new("file:///w");
    let outcome = json!({ "success": true, "iterations": 2, "final_result": "Fixed the panic.", "cancelled": false, "checkpoints_created": 0 });
    window.reply_with("brain/runAutonomousLoop", move |window, request| {
        let data = json!({ "session_id": request["sessionId"], "iteration": 1, "max_iterations": 9 });
        let event = |kind: &str, data: &Value| UiEvent::MemoryEvent {
            kind: kind.into(),
            timestamp: String::new(),
            data: serde_json::from_value(data.clone()).unwrap(),
        };
        window.send(&event("autonomous:iteration", &data));
        window.send(&event("autonomous:iteration", &json!({ "session_id": "other", "iteration": 7 })));
        Ok(outcome.clone())
    });
    let view = window.chat().await;
    view.set_permission_mode(PermissionMode::AcceptEdits);
    view.say("/autonomous fix boot panic").await;
    let sent = window.sent("brain/runAutonomousLoop").remove(0);
    assert_eq!((&sent["goal"], &sent["permissionMode"]), (&json!("fix boot panic"), &json!("acceptEdits")));
    assert!(window.sent("llm/streamChat").is_empty() && window.sent("knox/runChatTurn").is_empty());
    assert_eq!(view.contents().pop().unwrap(), "Fixed the panic.");
    let autonomous = view.chat(|chat| chat.autonomous.clone()).unwrap();
    assert_eq!((autonomous.status, autonomous.iteration, autonomous.max), (AutonomousStatus::Completed, 2, Some(9)));

    let window = Window::new("file:///w");
    let view = window.chat().await;
    view.say("/autonomous").await;
    assert!(window.sent("brain/runAutonomousLoop").is_empty());
    assert!(view.chat(|chat| format!("{:?}", chat.stream_error)).contains("Usage: /autonomous <goal description>"));
}

/// The loop's calls are cards in the reply, and one that asks waits for the answer.
#[tokio::test(start_paused = true)]
async fn cards_of_an_autonomous_loop() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    view.show("s1", "", vec![user("u", "go"), reply("a", "")]);
    let send = |kind: &str, data: Value| {
        let data = serde_json::from_value(data).unwrap();
        window.send(&UiEvent::MemoryEvent { kind: format!("autonomous:{kind}"), timestamp: String::new(), data });
    };
    let status = |id: &str| view.tool(id).map(|call| call.status);
    send("started", json!({ "session_id": "", "goal": "boot panic", "max_iterations": 10 }));
    let started = view.chat(|chat| chat.autonomous.clone()).unwrap();
    assert_eq!((started.status, started.iteration, started.max, started.goal.as_deref()), (AutonomousStatus::Running, 0, Some(10), Some("boot panic")));
    send("tool_start", json!({ "session_id": "s1", "call_id": "c1", "name": "builtin_read_file", "args": { "filepath": "mm/filemap.c" } }));
    assert_eq!(status("c1"), Some(ToolStatus::Calling));
    send("tool_end", json!({ "call_id": "c1", "ok": true, "output": [{ "name": "f", "description": "", "content": "body" }] }));
    assert_eq!((status("c1"), view.tool("c1").unwrap().output.as_deref()), (Some(ToolStatus::Done), Some("body")));
    send("tool_ask", json!({ "call_id": "c2", "name": "builtin_run_terminal_command", "args": { "command": "make" } }));
    assert!(view.store.read(|state| crate::chrome::asks_permission(state, &view_call(state, "c2"))));
    send("tool_start", json!({ "call_id": "c2", "name": "builtin_run_terminal_command" }));
    send("tool_end", json!({ "call_id": "c2", "ok": false }));
    assert_eq!((status("c2"), view.chat(|chat| chat.tool_loop_steps)), (Some(ToolStatus::Canceled), 2));
    for text in ["Found it.", "Found it."] {
        send("assistant", json!({ "content": text }));
    }
    send("cancelled", json!({ "iteration": 3 }));
    // What comes after the end.
    send("iteration", json!({ "iteration": 4 }));
    send("tool_start", json!({ "call_id": "c3", "name": "builtin_ls" }));
    assert_eq!((view.contents(), status("c3")), (vec!["go".into(), "Found it.".into()], None));
    let ended = view.chat(|chat| chat.autonomous.clone()).unwrap();
    assert_eq!((ended.status, ended.iteration), (AutonomousStatus::Cancelled, 3));
}

fn view_call(state: &crate::state::State, id: &str) -> ToolCall {
    state.chat.history.tool(id).unwrap().clone()
}

#[tokio::test(start_paused = true)]
async fn a_compaction_shows_when_it_saved_something() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    for (saved, before, after, shows) in [(0, 2, 2, false), (1200, 40, 18, true)] {
        let compaction =
            json!({ "tokensSaved": saved, "originalMessageCount": before, "compactedMessageCount": after, "summarized": true, "summarizationMethod": "none" });
        window.send(&UiEvent::CompactionApplied(serde_json::from_value(compaction).unwrap()));
        assert_eq!(view.chat(|chat| chat.compaction.is_some()), shows);
    }
}

/// P0.2.
#[tokio::test(start_paused = true)]
async fn files_that_fit_the_message() {
    let window = Window::new("file:///w");
    window.reply(
        "context/getAutoContext",
        json!([{ "name": "stream.ts", "description": "", "content": "export async function gatherContext", "uri": { "type": "file", "value": "/repo/stream.ts" } }]),
    );
    let view = window.chat().await;
    view.say("fix gatherContext submit path").await;
    assert_eq!(window.sent("context/getAutoContext")[0]["message"], "fix gatherContext submit path");
    let attached = view.chat(|chat| chat.history.get(0).unwrap().context_items.clone());
    assert_eq!((attached[0].uri.as_deref(), attached[0].provider.as_deref()), (Some("/repo/stream.ts"), Some("auto")));
    let history = &window.sent("knox/runChatTurn")[0]["history"];
    assert_eq!(history[0]["contextItems"][0]["content"], "export async function gatherContext", "the model gets it");

    window.forget_sent();
    view.show("s2", "", Vec::new());
    view.store.update(|state| {
        state.chat.mode = ChatMode::Edit;
        state.edit.code = vec![CodeToEdit { filepath: "a.ts".into(), contents: Some("x".into()), range: None }];
    });
    view.say("fix this").await;
    assert!(window.sent("context/getAutoContext").is_empty(), "not in Edit mode");
}

/// P3.1.
#[tokio::test(start_paused = true)]
async fn a_job_in_the_background() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    window.reply("agent/jobs", json!({ "ok": true, "jobs": [{ "id": "bg:abc", "kind": "bg", "title": "fix tests", "status": "running" }] }));
    window.forget_sent();
    view.type_text("fix tests in a worktree");
    view.start_background_job().await;
    let sent = window.sent("agent/jobs").remove(0);
    assert_eq!((&sent["action"], &sent["task"]), (&json!("start"), &json!("fix tests in a worktree")));
    assert_eq!(view.store.read(|state| (state.panels.jobs_open, state.panels.jobs[0].id.clone())), (true, "bg:abc".into()));
}

fn recipe_decision(needs_confirmation: bool, change: Value) -> Value {
    let mut decision = json!({
        "mode": "exact", "why": "", "needsConfirmation": needs_confirmation,
        "recipe": { "id": "r1", "title": "Add lint script", "uses": 3, "reverts": 0, "score": 0.9 },
    });
    decision.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
    json!({ "memoryBuildTimeoutMs": 1000, "recipeDecision": decision, "recipeHint": "a worked example" })
}

/// MC-30, MC-35.
#[tokio::test(start_paused = true)]
async fn a_recipe_answers_the_turn() {
    // The host applied it already.
    let window = Window::new("file:///w");
    window.reply("knox/startTurn", recipe_decision(false, json!({ "replay": { "status": "applied", "appliedPaths": ["a.ts", "b.ts"] } })));
    let view = window.chat().await;
    view.say("add a lint script").await;
    assert!(window.sent("knox/runChatTurn").is_empty());
    let answer = view.contents().pop().unwrap();
    assert!(answer.contains("Add lint script") && answer.ends_with("Last recipe decision: reused \"Add lint script\" id=r1"), "{answer}");

    // It asks first.
    window.reply("knox/startTurn", recipe_decision(true, json!({ "preview": "1 file(s), +1 -0" })));
    let ask = async |choice: RecipeChoice| {
        window.forget_sent();
        view.say("again").await;
        assert!(view.store.read(|state| state.recipes.current.as_ref().unwrap().awaiting_choice));
        assert!(window.sent("knox/runChatTurn").is_empty());
        view.answer_recipe(choice);
        settle().await;
    };
    window.reply("knox/recipeReplay", json!({ "status": "applied", "recipeId": "r1", "checkpointId": "cp1", "restored": false, "appliedPaths": ["a.ts"] }));
    ask(RecipeChoice::Apply).await;
    assert_eq!((window.sent("knox/recipeReplay").len(), window.sent("knox/runChatTurn").len()), (1, 0));
    assert_eq!(view.store.read(|state| state.recipes.current.clone()).unwrap().decision.undo_checkpoint_id.as_deref(), Some("cp1"));

    // Without it the model answers. A failure is in what it gets.
    turn(&window, vec![text("Done."), assistant("Done.", &[]), done(StoppedReason::Completed)]);
    window.reply("knox/recipeReplay", json!({ "status": "drifted", "recipeId": "r1", "restored": false, "reason": "a.ts changed", "appliedPaths": [] }));
    ask(RecipeChoice::Apply).await;
    let inject = window.sent("knox/runChatTurn")[0]["injectedContext"].as_str().unwrap().to_string();
    assert!(inject.contains("Reason: a.ts changed\nNo files were changed by it.\n\na worked example"), "{inject}");
    ask(RecipeChoice::Skip).await;
    assert_eq!((window.sent("knox/recipeReplay").len(), window.sent("knox/runChatTurn")[0]["injectedContext"].as_str()), (0, Some("a worked example")));
    assert_eq!(window.sent("brain/recordSoulEvent")[0]["summary"], "not this: skipped recipe \"Add lint script\"");
    assert!(view.store.read(|state| state.recipes.current.is_some()));
    view.new_session(false, false).await;
    assert!(view.store.read(|state| state.recipes.current.is_none()), "a new chat says nothing about it");
}

/// The recipe that a turn leaves is shown.
#[tokio::test(start_paused = true)]
async fn a_finished_turn_can_become_a_recipe() {
    let window = Window::new("file:///w");
    window.reply("knox/finishTurn", json!({ "captured": true, "title": "Add lint script", "status": "candidate", "at": "2026-10-24T00:00:00.000Z" }));
    turn(&window, vec![text("done"), assistant("done", &[]), done(StoppedReason::Completed)]);
    let view = window.chat().await;
    view.say("add a lint script").await;
    let capture = view.store.read(|state| state.recipes.capture.clone()).unwrap();
    assert_eq!((capture.captured, capture.title.as_deref(), capture.status.as_deref()), (true, Some("Add lint script"), Some("candidate")));
}

/// ORG-045.
#[tokio::test(start_paused = true)]
async fn the_department_takes_large_messages() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    view.toggle_department_mode();
    window.reply("org/run", json!({ "kind": "started", "runId": "r", "level": "L2", "reasons": [] }));
    view.say("build a snake game").await;
    assert!(window.sent("knox/startTurn").is_empty() && window.sent("knox/runChatTurn").is_empty());
    assert!(view.contents().pop().unwrap().contains("L2") && !is_streaming(&view));
    window.reply("org/run", json!({ "kind": "fast_path", "level": "L0", "reasons": [] }));
    view.say("fix a typo").await;
    assert_eq!(window.sent("knox/runChatTurn").len(), 1);
}

/// The first reply after a slow memory still comes, and the chat says what is missing.
#[tokio::test(start_paused = true)]
async fn memories_go_along_or_are_missed() {
    let window = Window::new("file:///w");
    window.reply("memory/buildContext", json!({ "context": "Use tabs.", "items": [{ "id": 7, "kind": "semantic", "title": "Tabs", "reason": "" }] }));
    turn(&window, vec![text("ok"), assistant("ok", &[]), done(StoppedReason::Completed)]);
    let view = window.chat().await;
    view.say("format this").await;
    assert!(window.sent("knox/runChatTurn")[0]["injectedContext"].as_str().unwrap().contains("Use tabs."));
    assert_eq!(view.chat(|chat| chat.injected_memories.iter().map(|item| item.id).collect::<Vec<_>>()), [Some(7)]);
    window.reply_with("memory/buildContext", |_, _| anyhow::bail!("locked"));
    window.forget_sent();
    view.say("again").await;
    assert_eq!(window.sent("knox/runChatTurn")[0].get("injectedContext"), None);
    assert_eq!(view.chat(|chat| chat.injected_memories[0].kind.clone()), "timeout");
}

#[tokio::test(start_paused = true)]
async fn a_message_of_the_host_is_sent_without_the_open_file() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    window.send(&UiEvent::UserInput { input: "explain this".into() });
    settle().await;
    assert_eq!(view.contents()[0], "explain this");
    assert_eq!(window.sent("knox/runChatTurn")[0]["skipTurnContext"], true);
    assert!(!window.sent("context/getContextItems").iter().any(|sent| sent["name"] == "currentFile"));
    window.forget_sent();
    window.send(&UiEvent::NewSession { prompt: Some("review it".into()) });
    settle().await;
    assert_eq!((view.contents()[0].as_str(), window.sent("knox/runChatTurn").len()), ("review it", 1));
}

/// KN-303, K-066.
#[tokio::test(start_paused = true)]
async fn executing_a_plan() {
    let window = Window::new("file:///w");
    turn(&window, vec![text("ok"), assistant("ok", &[]), done(StoppedReason::Completed)]);
    let view = window.chat().await;
    let plan = |first: &str| format!("Task Execution Plan\nTitle: Ship\n1. [{first}] Build it (build)\n2. [x] Read it (read)\n");
    let show = |view: &Controller, plan: &str| {
        let mut planned = calling(&[("p", "builtin_plan", "{}")]);
        planned.tool_calls[0]
            .settle(ToolStatus::Done, vec![crate::state::ToolOutputItem { name: Some("Plan".into()), description: None, content: plan.into() }]);
        view.show("s1", "", vec![user("u", "plan it"), planned]);
    };
    show(&view, &plan("x"));
    view.execute_plan();
    settle().await;
    assert!(window.sent("knox/runChatTurn").is_empty(), "nothing is left to do");
    show(&view, &plan(" "));
    view.set_plan_mode(true);
    view.execute_plan();
    settle().await;
    let request = window.sent("knox/runChatTurn").remove(0);
    assert_eq!(request["planMode"], false);
    assert_eq!(view.contents()[2], "Execute the approved plan. Remaining 1: Build it.");
    assert!(!request["turnToolCalls"].as_array().unwrap().is_empty(), "loops are looked for in the whole session");
}

#[tokio::test(start_paused = true)]
async fn small_things_of_a_reply() {
    let window = Window::new("file:///w");
    turn(&window, vec![text("the rest"), assistant("the rest", &[]), done(StoppedReason::Completed)]);
    let view = window.chat().await;
    view.store.update(|state| state.models.selected = Some("GPT-4o".into()));
    view.show("s1", "", vec![user("u", "write it"), reply("a", "One:\n```ts src/a.ts\nconst a = 1;\n```\nTwo:\n```ts src/b.ts\nconst b = 2;\n```\n")]);
    window.send(&UiEvent::ApplyCodeFromChat);
    settle().await;
    let applied = window.sent("applyToFile").remove(0);
    assert_eq!((applied["text"].as_str().unwrap().trim(), &applied["filepath"]), ("const a = 1;", &json!("src/a.ts")));
    let apply = json!({ "streamId": applied["streamId"], "filepath": "src/a.ts", "status": "done", "numDiffs": 1 });
    window.send(&UiEvent::ApplyState(serde_json::from_value(apply).unwrap()));
    view.apply_next_code();
    settle().await;
    assert_eq!(window.sent("applyToFile")[1]["filepath"], "src/b.ts", "the next block");
    view.reject_all();
    settle().await;
    assert_eq!(window.sent("rejectDiff"), [json!({ "filepath": "src/a.ts", "streamId": applied["streamId"] })]);

    view.continue_reply();
    settle().await;
    assert_eq!(view.contents().pop().unwrap(), "the rest");
    view.delete_message(3);
    assert_eq!(view.contents().len(), 3);
    window.reply_with("knox/runChatTurn", |_, _| anyhow::bail!("overloaded"));
    view.send_text("again");
    settle().await;
    assert!(view.chat(|chat| chat.stream_error.is_some()));
    view.clear_error();
    assert!(view.chat(|chat| chat.stream_error.is_none()));
}
