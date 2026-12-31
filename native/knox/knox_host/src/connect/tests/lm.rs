// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What another extension can do with the models and tools of a whole window.

use super::*;
use crate::editor::ToolChoices;
use crate::lm::{ModelError, tool_call};
use knox_types::protocol::core::ConfigUpdateSharedConfig;
use knox_types::{ContextItem, ToolCallError, ToolCallErrorCode, ToolSetting};

const TERMINAL: &str = "builtin_run_terminal_command";

async fn call(world: &World, name: &str, input: Value) -> Result<Vec<ContextItem>, ToolCallError> {
    let id = format!("lm-{name}-1");
    world.window.call_tool_for_extension(tool_call(name, &input, Some(id)), "fake".into(), CancellationToken::new()).await
}

async fn ask(world: &World, model: &str, messages: Value, options: Value) -> (Vec<Value>, Result<(), ModelError>) {
    let mut parts = Vec::new();
    let result = world.window.chat_for_extension(model, &messages, &options, CancellationToken::new(), |part| parts.push(part)).await;
    (parts, result)
}

fn allow(world: &World) {
    world.editor.answers.lock().unwrap().push_back(Some("Allow".into()));
}

fn questions(world: &World) -> Vec<String> {
    std::mem::take(&mut *world.editor.questions.lock().unwrap())
}

fn choose(world: &World, tool: &str, setting: ToolSetting) {
    world.editor.tool_choices.lock().unwrap().settings.insert(tool.into(), setting);
}

async fn deny_mkdir(world: &World) {
    let values = json!({ "agentPolicyCommands": "deny mkdir *" }).as_object().unwrap().clone();
    world.window.messenger.request(ConfigUpdateSharedConfig { values }).await.unwrap();
}

fn hello() -> Value {
    json!([{ "role": 1, "content": [{ "type": "text", "value": "hello" }] }])
}

#[tokio::test]
async fn an_extension_talks_to_a_model() {
    let world = World::new(vec![says("Hi."), calls("c1", "their_tool", json!({ "a": 1 })), says("Again.")]).await;
    fs::write(world.dir.path().join("AGENTS.md"), "Only for the agent").unwrap();
    world.window.config.reload().await;
    let models = world.window.models_for_extensions().await;
    let shown = format!("{models:?}");
    assert_eq!((models.len(), models[0].id.as_str(), models[0].family.as_str(), models[0].version.as_str()), (1, "fake", "fake", "1"));
    assert_eq!((models[0].tooltip.as_str(), models[0].detail.as_str()), ("openai / fake", "openai"));
    assert!(!shown.contains("http") && !shown.contains("test"), "{shown}");

    let (parts, result) = ask(&world, "fake", hello(), json!({})).await;
    assert_eq!((parts, result), (vec![json!({ "type": "text", "value": "Hi." })], Ok(())));
    let sent = world.server.last().json();
    assert_eq!(sent["messages"], json!([{ "role": "user", "content": "hello" }]));
    assert!(sent["tools"].is_null());

    let options = json!({ "tools": [{ "name": "their_tool", "description": "Theirs", "inputSchema": { "type": "object" } }], "toolMode": 2 });
    let (parts, _) = ask(&world, "fake", hello(), options).await;
    assert_eq!(parts, [json!({ "type": "tool_use", "toolCallId": "c1", "name": "their_tool", "parameters": { "a": 1 } })]);
    let sent = world.server.last().json();
    assert_eq!((sent["tools"][0]["function"]["name"].as_str(), sent["tool_choice"]["function"]["name"].as_str()), (Some("their_tool"), Some("their_tool")));

    // A model that is gone since: the one of the chat answers.
    assert_eq!(ask(&world, "gone", hello(), json!({})).await.0, [json!({ "type": "text", "value": "Again." })]);
    // The server has no more answers.
    let (_, failed) = ask(&world, "fake", hello(), json!({})).await;
    assert!(!failed.unwrap_err().not_found);
    assert_eq!(world.window.count_tokens_for_extension("fake", &json!("12345678")).await, Ok(2));
    assert_eq!(world.window.count_tokens_for_extension("fake", &hello()[0]).await, Ok(2));
}

#[tokio::test]
async fn without_a_model_the_error_says_so() {
    let world = World::new(Vec::new()).await;
    let path = world.home.path().join("config.yaml");
    fs::write(&path, "name: Test\nversion: 0.0.1\nschema: v1\nmodels: []\n").unwrap();
    world.window.config.reload().await;
    assert_eq!(world.window.models_for_extensions().await, []);
    let (_, result) = ask(&world, "x", hello(), json!({})).await;
    assert_eq!(result, Err(ModelError { not_found: true, message: "No Knox model configured (looked up x).".into() }));
}

#[tokio::test]
async fn reading_needs_no_question_and_a_command_does() {
    let world = World::new(Vec::new()).await;
    fs::write(world.dir.path().join("a.txt"), "some text\n").unwrap();
    let items = call(&world, "builtin_read_file", json!({ "filepath": "a.txt" })).await.unwrap();
    assert!(crate::lm::tool_result_text(&items).contains("some text"), "{items:?}");
    assert_eq!(questions(&world), Vec::<String>::new());

    let made = world.dir.path().join("made");
    let refused = call(&world, TERMINAL, json!({ "command": "mkdir made" })).await.unwrap_err();
    assert_eq!((refused.code, made.exists()), (ToolCallErrorCode::Cancelled, false));
    let asked = questions(&world);
    assert!(asked.len() == 1 && asked[0].contains("An extension asks") && asked[0].contains("mkdir made"), "{asked:?}");
    allow(&world);
    call(&world, TERMINAL, json!({ "command": "mkdir made" })).await.unwrap();
    assert!(made.exists());
}

/// An alias, a name that is a placeholder, another name for an argument or broken JSON must not change what the user is asked.
#[tokio::test]
async fn other_names_do_not_avoid_the_question() {
    let world = World::new(Vec::new()).await;
    let run = |name: &'static str, arguments: &'static str| {
        let params = json!({ "toolCall": { "function": { "name": name, "arguments": arguments } }, "selectedModelTitle": "fake" });
        let window = world.window.clone();
        async move { window.run_tool_command(&params, CancellationToken::new()).await }
    };
    for (name, arguments) in [
        ("run_terminal_command", "{\"command\":\"mkdir made\"}"),
        ("Bash", "{\"command\":\"mkdir made\"}"),
        ("tool_name", "{\"command\":\"mkdir made\"}"),
        (TERMINAL, "{\"cmd\":\"mkdir made\"}"),
        (TERMINAL, "{\"command\":\"mkdir made\""),
    ] {
        assert!(run(name, arguments).await.is_err(), "{name} {arguments}");
        let asked = questions(&world);
        assert!(asked.len() == 1 && asked[0].contains("mkdir made"), "{name} {arguments}: {asked:?}");
        assert!(!world.dir.path().join("made").exists());
    }
}

#[tokio::test]
async fn the_settings_of_the_user_decide() {
    let world = World::new(Vec::new()).await;
    let make = |file: &str| json!({ "command": format!("mkdir {file}") });
    choose(&world, TERMINAL, ToolSetting::AllowedWithoutPermission);
    call(&world, TERMINAL, make("one")).await.unwrap();
    assert!(world.dir.path().join("one").exists());
    choose(&world, "builtin_read_file", ToolSetting::AllowedWithPermission);
    call(&world, "builtin_read_file", json!({ "filepath": "one" })).await.unwrap_err();
    assert_eq!(questions(&world).len(), 1);

    choose(&world, TERMINAL, ToolSetting::Disabled);
    let off = call(&world, TERMINAL, make("two")).await.unwrap_err();
    assert!(off.code == ToolCallErrorCode::PermissionDenied && off.message.contains("turned"), "{off:?}");
    let group = crate::lm::tools().into_iter().find(|tool| tool.name() == TERMINAL).unwrap().group;
    *world.editor.tool_choices.lock().unwrap() = ToolChoices { excluded_groups: vec![group], ..Default::default() };
    call(&world, TERMINAL, make("two")).await.unwrap_err();
    assert_eq!(questions(&world), Vec::<String>::new());
    assert!(!world.dir.path().join("two").exists());
}

/// The Auto mode of the chat is about the agent.
#[tokio::test]
async fn auto_mode_does_not_count_for_extensions() {
    let world = World::new(Vec::new()).await;
    let chat = world.chat().await;
    chat.set_permission_mode(PermissionMode::FullAuto);
    call(&world, TERMINAL, json!({ "command": "mkdir made" })).await.unwrap_err();
    assert_eq!(questions(&world).len(), 1);
    assert!(!world.dir.path().join("made").exists());
}

#[tokio::test]
async fn the_policy_holds_for_extensions_whatever_the_user_answers() {
    let world = World::new(Vec::new()).await;
    deny_mkdir(&world).await;
    choose(&world, TERMINAL, ToolSetting::AllowedWithoutPermission);
    allow(&world);
    let denied = call(&world, TERMINAL, json!({ "command": "mkdir made" })).await.unwrap_err();
    assert_eq!(denied.code, ToolCallErrorCode::PermissionDenied, "{denied:?}");
    assert_eq!(questions(&world), Vec::<String>::new());
    assert!(!world.dir.path().join("made").exists());
}

/// The commands of 2.x (`knox.executeToolCall` and its two names) all run this.
#[tokio::test]
async fn the_policy_holds_for_the_commands() {
    let world = World::new(Vec::new()).await;
    deny_mkdir(&world).await;
    choose(&world, TERMINAL, ToolSetting::AllowedWithoutPermission);
    let params = json!({ "toolCall": { "function": { "name": TERMINAL, "arguments": "{\"command\":\"mkdir made\"}" } }, "selectedModelTitle": "fake" });
    let denied = world.window.run_tool_command(&params, CancellationToken::new()).await.unwrap_err();
    assert_eq!(denied.downcast_ref::<ToolCallError>().map(|error| error.code), Some(ToolCallErrorCode::PermissionDenied), "{denied:?}");
    assert!(!world.dir.path().join("made").exists());
}

#[tokio::test]
async fn an_unknown_tool_is_named_in_the_error() {
    let world = World::new(Vec::new()).await;
    let unknown = call(&world, "somebody_elses", json!({})).await.unwrap_err();
    assert!(unknown.code == ToolCallErrorCode::ToolNotFound && unknown.message.contains("\"somebody_elses\" not found"), "{unknown:?}");
}

#[tokio::test]
async fn a_cancelled_call_ends_its_command() {
    let world = World::new(Vec::new()).await;
    choose(&world, TERMINAL, ToolSetting::AllowedWithoutPermission);
    let cancel = CancellationToken::new();
    let (window, token) = (world.window.clone(), cancel.clone());
    // No id: the call must get one, or cancelling it would stop everything.
    let command = json!({ "command": if cfg!(windows) { "echo 1 > pid & ping -n 60 127.0.0.1 >nul" } else { "echo $$ > pid; exec sleep 60" } });
    let running = tokio::spawn(async move { window.call_tool_for_extension(tool_call(TERMINAL, &command, Some(" ".into())), "fake".into(), token).await });
    let pid = world.dir.path().join("pid");
    eventually(|| fs::read_to_string(&pid).is_ok_and(|pid| pid.ends_with('\n'))).await;
    cancel.cancel();
    assert_eq!(running.await.unwrap().unwrap_err().code, ToolCallErrorCode::Cancelled);
    if cfg!(target_os = "linux") {
        let stat = Path::new("/proc").join(fs::read_to_string(&pid).unwrap().trim()).join("stat");
        eventually(|| fs::read_to_string(&stat).map_or(true, |stat| stat.contains(") Z "))).await;
    }
}
