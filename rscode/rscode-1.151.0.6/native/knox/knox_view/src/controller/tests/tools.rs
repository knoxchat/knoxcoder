// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Tool cards: questions, permissions and Stop.

use knox_types::ToolSetting;

use super::*;
use crate::state::chat::{Autonomous, AutonomousStatus};

fn status(view: &Controller, id: &str) -> ToolStatus {
    view.tool(id).unwrap().status
}

fn output(view: &Controller, id: &str) -> String {
    view.tool(id).unwrap().output.unwrap_or_default()
}

/// Shows a turn with these calls and lets the policy look at them.
async fn ask(view: &Arc<Controller>, calls: &[(&str, &str, &str)]) {
    view.show("s1", "", vec![user("u", "go"), calling(calls)]);
    view.sync_pending_tools().await;
}

/// KN-373.
#[tokio::test(start_paused = true)]
async fn answers_become_the_output_of_the_call() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    let args = r#"{"questions":[{"id":"q1","prompt":"Pick?","options":["a"]}]}"#;
    view.show("s1", "", vec![user("u", "go"), calling(&[("ask-1", "builtin_ask_user", args)])]);
    view.answer_questions("ask-1", [("q1".into(), "a".into())].into_iter().collect());
    let call = view.tool("ask-1").unwrap();
    assert_eq!((call.status, call.arguments.as_str(), call.output.as_deref()), (ToolStatus::Done, args, Some("Q: Pick?\nA: a")));
    assert_eq!(call.answers.unwrap()["q1"], "a");
    settle().await;
    let decision = window.sent("brain/store").remove(0);
    assert_eq!((&decision["category"], &decision["title"]), (&json!("decision"), &json!("User decision: Pick?")));
}

#[tokio::test(start_paused = true)]
async fn questions_that_cannot_be_read_do_not_block_the_turn() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    ask(&view, &[("ask-empty", "builtin_ask_user", "{}")]).await;
    assert_eq!(status(&view, "ask-empty"), ToolStatus::Done);
    assert!(output(&view, "ask-empty").contains("No valid questions were provided"));

    let args = r#"{"title":"Which syscall to add?","questions":[{"id":"syscall","options":[{"id":"a","label":"ENOSYS stub"}]}]}"#;
    ask(&view, &[("ask-cursor", "AskQuestion", args)]).await;
    let call = view.tool("ask-cursor").unwrap();
    assert_eq!((call.status, call.questions[0].prompt.as_str()), (ToolStatus::Generated, "Which syscall to add?"));
    assert_eq!(call.questions[0].options, ["ENOSYS stub"]);
}

/// Without a loop that waits, the denial starts the next round of the model.
#[tokio::test(start_paused = true)]
async fn a_denied_call_goes_on_with_the_turn() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    view.store.update(|state| state.models.tools_supported = false);
    view.show("s1", "", vec![user("u", "go"), calling(&[("w-1", "builtin_write_file", "{}")])]);
    view.deny_tool("w-1");
    assert_eq!(status(&view, "w-1"), ToolStatus::Done);
    assert!(output(&view, "w-1").starts_with("Blocked: this tool was not approved."));
    settle().await;
    let request = window.sent("llm/streamChat").remove(0);
    let messages = request["messages"].as_array().unwrap();
    assert!(messages.iter().any(|message| message["role"] == "tool" && message["toolCallId"] == "w-1"), "{messages:?}");
}

/// A-09.
#[tokio::test(start_paused = true)]
async fn the_policy_decides_first() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    window.reply("knox/evaluateToolPolicy", json!({ "hardDeny": true, "autoApproved": false, "reason": "Path ~/.ssh/id_rsa is denied" }));
    ask(&view, &[("r-1", "builtin_read_file", r#"{"filepath":"~/.ssh/id_rsa"}"#)]).await;
    assert_eq!(status(&view, "r-1"), ToolStatus::Done);
    assert!(output(&view, "r-1").starts_with("Blocked: this tool was not approved."));
    settle().await;
    let event = window.sent("brain/recordSoulEvent").remove(0);
    assert_eq!((&event["kind"], &event["summary"]), (&json!("tool_denied"), &json!("Path ~/.ssh/id_rsa is denied")));
    assert_eq!(window.sent("knox/evaluateToolPolicy")[0]["args"], json!({ "filepath": "~/.ssh/id_rsa" }));

    window.reply("knox/evaluateToolPolicy", json!({ "hardDeny": false, "autoApproved": false }));
    ask(&view, &[("w-1", "builtin_write_file", r#"{"filepath":"/etc/hosts"}"#)]).await;
    assert_eq!(status(&view, "w-1"), ToolStatus::Generated, "it asks, also in Auto");
}

#[tokio::test(start_paused = true)]
async fn without_the_policy_a_restore_still_asks() {
    let view = Window::new("file:///w").chat().await;
    ask(&view, &[("c-1", "builtin_workspace_checkpoint", r#"{"action":"restore"}"#)]).await;
    assert_eq!(status(&view, "c-1"), ToolStatus::Generated);
}

#[tokio::test(start_paused = true)]
async fn a_disabled_tool_is_not_available() {
    let view = Window::new("file:///w").chat().await;
    view.store.update(|state| state.tools.settings.insert("builtin_write_file".into(), ToolSetting::Disabled));
    ask(&view, &[("w-1", "builtin_write_file", "{}")]).await;
    assert_eq!(output(&view, "w-1"), "Tool \"builtin_write_file\" is not available.");
}

/// A-17: the core runs the loop, so the cards answer it.
#[tokio::test(start_paused = true)]
async fn an_autonomous_loop_gets_the_answers() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    view.show("s1", "", vec![user("u", "go"), calling(&[("auto-1", "builtin_run_terminal_command", "{}"), ("auto-2", "builtin_run_terminal_command", "{}")])]);
    view.store.update(|state| state.chat.autonomous = Some(Autonomous { status: AutonomousStatus::Running, ..Autonomous::default() }));
    view.approve_tool("auto-1", true);
    view.deny_tool("auto-2");
    settle().await;
    let answers: Vec<_> =
        window.sent("brain/resolveAutonomousTool").iter().map(|it| (it["callId"].clone(), it["allow"].clone(), it["always"].clone())).collect();
    assert_eq!(answers, [(json!("auto-1"), json!(true), json!(true)), (json!("auto-2"), json!(false), Value::Null)]);
    assert_eq!(view.store.read(|state| state.tools.session_allowlist.clone()), ["builtin_run_terminal_command"]);
}

/// "Always" under one name of a tool goes with a click on its badge under another.
#[tokio::test(start_paused = true)]
async fn the_badge_takes_always_back() {
    let view = Window::new("file:///w").chat().await;
    view.store.update(|state| {
        state.tools.settings.insert("builtin_edit_file".into(), ToolSetting::AllowedWithPermission);
        state.tools.session_allowlist = vec!["edit".into()];
    });
    view.cycle_tool_permission("builtin_edit_file");
    assert!(view.store.read(|state| state.tools.session_allowlist.is_empty()));
}

#[tokio::test(start_paused = true)]
async fn stop_cancels_a_running_tool() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    let mut running = calling(&[("t1", "builtin_run_terminal_command", "{}")]);
    running.tool_calls[0].status = ToolStatus::Calling;
    view.show("s1", "", vec![user("u", "go"), running]);
    view.store.update(|state| state.chat.is_streaming = true);
    window.forget_sent();
    view.cancel();
    settle().await;
    for name in ["abort", "tools/cancel", "agent/jobs"] {
        assert_eq!(window.sent(name).len(), 1, "{name}");
    }
    assert_eq!(window.sent("agent/jobs")[0]["action"], "killAll");
    assert_eq!((view.chat(|chat| chat.is_streaming), status(&view, "t1")), (false, ToolStatus::Canceled));
}

#[tokio::test(start_paused = true)]
async fn output_of_a_running_tool_is_drawn_every_50_ms() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    let mut running = calling(&[("t1", "builtin_run_terminal_command", "{}")]);
    running.tool_calls[0].status = ToolStatus::Calling;
    view.show("s1", "", vec![user("u", "go"), running]);
    let print = |content: &str| {
        let context_items = serde_json::from_value(json!([{ "name": "Terminal", "description": "", "content": content }])).unwrap();
        window.send(&UiEvent::PartialOutput { tool_call_id: "t1".into(), context_items });
    };
    print("one");
    print("one\ntwo");
    assert_eq!(output(&view, "t1"), "");
    wait(60).await;
    assert_eq!((output(&view, "t1").as_str(), status(&view, "t1")), ("one\ntwo", ToolStatus::Calling));
}

/// Files that git cannot open have a diff.
#[tokio::test(start_paused = true)]
async fn deleted_files_open_as_a_diff() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    view.open_git_file("file:///ws/a.ts", false).await;
    settle().await;
    assert!(window.sent("openGitChange").is_empty());
    view.open_git_file("file:///ws/gone.ts", true).await;
    settle().await;
    assert_eq!(window.sent("openGitChange")[0]["uri"], "file:///ws/gone.ts");
}

/// A setting that allows a tool also settles the calls of it that wait.
#[tokio::test(start_paused = true)]
async fn settings_of_tools() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    let tools = json!([
        { "type": "function", "function": { "name": "builtin_read_file" }, "displayTitle": "", "readonly": true, "group": "Built-In" },
        { "type": "function", "function": { "name": "builtin_write_file" }, "displayTitle": "", "readonly": false, "group": "Built-In" },
    ]);
    view.store.update(|state| state.tools.tools = serde_json::from_value(tools).unwrap());
    view.apply_tool_preset(crate::state::tools::ToolPreset::Safe);
    settle().await;
    let setting = |name: &str| view.store.read(|state| state.tools.settings[name]);
    assert_eq!((setting("builtin_read_file"), setting("builtin_write_file")), (ToolSetting::AllowedWithoutPermission, ToolSetting::AllowedWithPermission));
    view.cycle_tool_setting("builtin_write_file");
    assert_eq!(setting("builtin_write_file"), ToolSetting::Disabled);
}

#[tokio::test(start_paused = true)]
async fn canceling_one_tool_ends_the_turn() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    let mut running = calling(&[("t1", "builtin_run_terminal_command", "{}")]);
    running.tool_calls[0].status = ToolStatus::Calling;
    view.show("s1", "", vec![user("u", "go"), running]);
    view.cancel_tool("t1");
    settle().await;
    assert_eq!((status(&view, "t1"), output(&view, "t1").as_str()), (ToolStatus::Canceled, "Canceled"));
    assert_eq!(window.sent("tools/cancel")[0]["toolCallId"], "t1");
}
