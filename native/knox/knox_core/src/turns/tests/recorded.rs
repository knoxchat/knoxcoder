// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Whole turns as 2.x ran them: `fixtures/turns.json` has what the model answers and what the user does, and with it the requests, the
//! events and the results of `runSharedChatTurn` over the 2.x core.

use crate::testing::{Setup, World, answer, until};
use knox_llm::messages::system_prompt::SystemPrompt;
use knox_llm::testing::Reply;
use knox_types::ChatMessage;
use knox_types::protocol::core::BrainResolveAutonomousTool;
use knox_types::protocol::events::{ChatTurnEvent, LoopStep, LoopToolCall, LoopToolResult};
use knox_types::protocol::turn::{CancelChatTurn, RunChatTurn};
use knox_util::testing::value_like_fixture;
use knox_util::uri;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::time::Duration;

#[derive(Deserialize)]
struct Recorded {
    /// The system prompt that the requests have; `<system>` in the messages.
    system: String,
    turns: Vec<Scenario>,
}

#[derive(Deserialize)]
struct Scenario {
    name: String,
    files: BTreeMap<String, String>,
    #[serde(default)]
    config: String,
    /// The turns run at the same time.
    #[serde(default)]
    together: bool,
    replies: BTreeMap<String, Vec<Answer>>,
    turns: Vec<RunChatTurn>,
    #[serde(default)]
    actions: Vec<Action>,
    expected: Expected,
}

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
struct Answer {
    deltas: Vec<Value>,
    hangs: bool,
    status: Option<u16>,
    body: Value,
}

impl Answer {
    fn reply(&self) -> Reply {
        if let Some(status) = self.status {
            return Reply::status(status, self.body.to_string()).with_header("content-type", "application/json");
        }
        match answer(&self.deltas) {
            Reply::Full { body, .. } if self.hangs => Reply::sse_open(body.replace("data: [DONE]\n\n", "")),
            reply => reply,
        }
    }
}

/// What the user does at the first event of a kind.
#[derive(Clone, Deserialize)]
struct Action {
    session: String,
    on: String,
    #[serde(rename = "do")]
    act: String,
    /// Milliseconds after the event.
    #[serde(default)]
    after: u64,
}

#[derive(Deserialize)]
struct Expected {
    requests: BTreeMap<String, Vec<Value>>,
    events: BTreeMap<String, Vec<Value>>,
    outcomes: Vec<Value>,
    checkpoints: Vec<Value>,
    files: BTreeMap<String, String>,
}

fn object<const N: usize>(fields: [(&str, Option<Value>); N]) -> Value {
    fields.into_iter().filter_map(|(name, value)| Some((name.to_string(), value?))).collect::<Map<_, _>>().into()
}

fn call_json(call: &LoopToolCall) -> Value {
    object([
        ("id", call.id.clone().map(Value::from)),
        ("name", Some(json!(call.name))),
        ("args", Some(json!(call.args))),
        ("rawArguments", call.raw_arguments.clone().map(Value::from)),
    ])
}

fn result_json(result: &LoopToolResult) -> Value {
    object([
        ("name", Some(json!(result.call.name))),
        ("args", Some(json!(result.call.args))),
        ("output", Some(json!(result.output))),
        ("ok", Some(json!(result.ok))),
        ("error", result.error.clone().map(Value::from)),
    ])
}

/// The event as 2.x sent it to its webview.
fn event_json(event: &ChatTurnEvent) -> Value {
    let calls = |calls: &[LoopToolCall]| calls.iter().map(call_json).collect::<Vec<_>>();
    match event {
        ChatTurnEvent::Chunk(chunk) => json!({ "type": "chunk", "chunk": chunk }),
        ChatTurnEvent::Assistant { assistant, tool_calls } => {
            json!({ "type": "assistant", "assistant": ChatMessage::Assistant(assistant.clone()), "toolCalls": calls(tool_calls) })
        }
        ChatTurnEvent::ToolAsk { call_id, name, args, awaits_user } => object([
            ("type", Some(json!("tool_ask"))),
            ("callId", Some(json!(call_id))),
            ("name", Some(json!(name))),
            ("args", Some(json!(args))),
            ("awaitsUser", awaits_user.then(|| json!(true))),
        ]),
        ChatTurnEvent::ToolStart { call_id, name, args } => json!({ "type": "tool_start", "callId": call_id, "name": name, "args": args }),
        ChatTurnEvent::ToolEnd { call_id, name, ok, output, error } => object([
            ("type", Some(json!("tool_end"))),
            ("callId", Some(json!(call_id))),
            ("name", Some(json!(name))),
            ("ok", Some(json!(ok))),
            ("output", Some(json!(output))),
            ("error", error.clone().map(Value::from)),
        ]),
        ChatTurnEvent::Step(step) => {
            let LoopStep { assistant, tool_calls, results } = &**step;
            let results: Vec<_> = results.iter().map(result_json).collect();
            json!({
                "type": "step",
                "step": { "assistant": ChatMessage::Assistant(assistant.clone()), "toolCalls": calls(tool_calls), "results": results }
            })
        }
        ChatTurnEvent::Done { stopped_reason, steps, summary } => {
            json!({ "type": "done", "stoppedReason": stopped_reason.as_str(), "steps": steps, "summary": summary })
        }
        ChatTurnEvent::Hold(hold) => {
            let mut event = json!(hold);
            event["type"] = json!("hold");
            event
        }
        ChatTurnEvent::Retry(_) => json!({ "type": "retry" }),
        ChatTurnEvent::PromptLog(log) => json!({ "type": "prompt_log", "log": log }),
    }
}

/// What 2.x sent in the place of the last result of a tool.
const NO_RESULT: &str = "This tool call did not produce a result. Continue with another approach.";

/// 2.x put the system prompt before the last message. When that was the result of a tool, the result came after it as a message of the user, and
/// the model was told that the call had none. Here a result follows its call, and what has to go on after an answer comes after it.
fn in_order(messages: &mut Vec<Value>) {
    let tools = messages.iter_mut().filter(|message| message["role"] == "tool");
    tools.for_each(|tool| tool["content"] = tool["content"].as_str().unwrap().trim_end().into());
    if messages.last().unwrap()["role"] == "assistant" {
        let end = messages.len();
        messages.swap(end - 2, end - 1);
        // Nothing is between the answers any more, so they are one.
        while messages[messages.len() - 3]["role"] == "assistant" {
            let last = messages.remove(messages.len() - 2);
            let at = messages.len() - 2;
            messages[at]["content"] = format!("{}\n\n{}", messages[at]["content"].as_str().unwrap(), last["content"].as_str().unwrap()).into();
        }
    }
    let Some(tool) = messages.iter().position(|message| message["content"] == NO_RESULT) else { return };
    let sign = format!("[tool_result {}]\n", messages[tool]["tool_call_id"].as_str().unwrap());
    let result = messages.iter().position(|message| message["content"].as_str().is_some_and(|text| text.starts_with(&sign))).unwrap();
    messages[tool]["content"] = messages.remove(result)["content"].as_str().unwrap()[sign.len()..].into();
    let system = messages.iter().position(|message| message["role"] == "system").unwrap();
    let system = messages.remove(system);
    messages.insert(tool - 1, system);
}

/// 2.x took its own instructions for something that changes with the turn, because they speak of the plan, and put them behind the chat. So
/// nothing of a request was ever in the cache of a provider. Here they come first, and only the rest stays there.
fn prompt_first(messages: &mut Vec<Value>) {
    let at = messages.iter().position(|message| message["role"] == "system").unwrap();
    let mut system = messages.remove(at);
    let text = system["content"].as_str().unwrap();
    let (changing, mut prompt): (Vec<_>, Vec<_>) = text.split("\n\n").partition(|part| part.starts_with("Oracle still red") || part.starts_with("[Agent "));
    prompt.sort_by_key(|part| *part != "<system>");
    if !changing.is_empty() {
        messages.insert(at, json!({ "role": "system", "content": changing.join("\n\n") }));
    }
    system["content"] = prompt.join("\n\n").into();
    messages.insert(0, system);
}

/// 2.x had no name for a file that the model named by a relative path. The tools here name it.
fn name_files(value: &mut Value) {
    if value["name"] == ""
        && let Some(uri) = value["uri"]["value"].as_str()
    {
        value["name"] = uri::basename(uri).into();
    }
    match value {
        Value::Array(values) => values.iter_mut().for_each(name_files),
        Value::Object(fields) => fields.values_mut().for_each(name_files),
        _ => {}
    }
}

/// Without what is another one in every run: folders, the names of jobs and how long they took.
fn steady(value: &Value, world: &World) -> Value {
    let value = value_like_fixture(value, world.home.path(), "/tmp/knox-fixture-home");
    let text = value_like_fixture(&value, world.dir.path(), "/tmp/knox-fixture").to_string();
    // What `cmd` prints.
    let text = if cfg!(windows) { text.replace(r"\r\n", r"\n") } else { text };
    let text = re!(r"sh_\d+_[a-z0-9]+").replace_all(&text, "sh_1");
    let text = re!(r"Duration: [\d.]+m?s").replace_all(&text, "Duration: 1ms");
    serde_json::from_str(&text).unwrap()
}

fn only_names(tools: Option<&mut Value>) {
    tools.and_then(Value::as_array_mut).into_iter().flatten().for_each(|tool| *tool = tool["function"]["name"].take());
}

/// The body of a request with only the names of its tools, and a sign for the system prompt.
fn shorten(mut body: Value, system: &str) -> Value {
    only_names(body.get_mut("tools"));
    for message in body["messages"].as_array_mut().unwrap() {
        let text = message["content"].as_str().unwrap_or_default();
        match message["role"].as_str() {
            Some("system") => message["content"] = text.replace(system, "<system>").into(),
            // As in the messages that 2.x made of results.
            Some("tool") => message["content"] = text.trim_end().into(),
            _ => {}
        }
    }
    body
}

async fn act(world: &World, action: Action) {
    let is_it = |event: &ChatTurnEvent| event_json(event)["type"] == action.on;
    let event = until(|| world.turn_events(&action.session).into_iter().find(is_it)).await;
    tokio::time::sleep(Duration::from_millis(action.after)).await;
    let session_id = action.session;
    let messenger = &world.core.messenger;
    if action.act == "stop" {
        assert!(messenger.request(CancelChatTurn { session_id }).await.unwrap());
        return;
    }
    let ChatTurnEvent::ToolAsk { call_id, .. } = event else { panic!("no question to answer") };
    let answer = BrainResolveAutonomousTool { session_id, call_id, allow: action.act != "refuse", always: Some(action.act == "always") };
    assert!(messenger.request(answer).await.unwrap(), "the turn waits when it shows the question");
}

async fn check(scenario: Scenario, system: &str) {
    let Scenario { name, files, config, together, replies, turns, actions, mut expected } = scenario;
    for event in expected.events.values_mut().flatten() {
        name_files(event);
        if event["log"]["completionOptions"]["tools"] == json!([]) {
            event["log"]["completionOptions"].as_object_mut().unwrap().remove("tools");
        }
    }
    for request in expected.requests.values_mut().flatten() {
        let messages = request["messages"].as_array_mut().unwrap();
        in_order(messages);
        prompt_first(messages);
    }
    let models: Vec<String> = replies.keys().cloned().collect();
    let models: Vec<&str> = models.iter().map(String::as_str).collect();
    let setup = Setup { files, config, ..Default::default() };
    let world = World::new(setup, &models, move |model, before, _| replies[model][before].reply()).await;

    let run = async |turn: RunChatTurn| match world.core.messenger.request(turn).await {
        Ok(outcome) => json!(outcome),
        Err(error) => json!({ "error": format!("{error:#}") }),
    };
    let run_all = async {
        if together {
            return futures::future::join_all(turns.into_iter().map(&run)).await;
        }
        let mut outcomes = Vec::new();
        for turn in turns {
            outcomes.push(run(turn).await);
        }
        outcomes
    };
    let act_all = futures::future::join_all(actions.into_iter().map(|action| act(&world, action)));
    let (outcomes, _) = tokio::time::timeout(Duration::from_secs(20), async { tokio::join!(run_all, act_all) }).await.expect(&name);

    assert_eq!(json!(outcomes), json!(expected.outcomes), "{name}");
    for (session, expected) in &expected.events {
        let shorten = |mut event: Value| {
            if let Some(log) = event.get_mut("log") {
                only_names(log["completionOptions"].get_mut("tools"));
                log["prompt"] = log["prompt"].as_str().unwrap().replace(system, "<system>").into();
            }
            event
        };
        let events: Vec<_> = world.turn_events(session).iter().map(|event| steady(&shorten(event_json(event)), &world)).collect();
        for (at, expected) in expected.iter().enumerate() {
            let mut event = events.get(at).cloned().unwrap_or_default();
            if expected["log"]["prompt"].as_str().is_some_and(|prompt| !prompt.starts_with("<system>\n<system>\n\n<user>\n")) {
                // It is made of the messages of the request, whose order is compared below.
                event["log"]["prompt"] = expected["log"]["prompt"].clone();
            }
            assert_eq!(event, *expected, "{name}: event {at} of {session}");
        }
        assert_eq!(events.len(), expected.len(), "{name}: {session}");
    }
    for (model, expected) in &expected.requests {
        let requests: Vec<_> = world.requests(model).into_iter().map(|body| steady(&shorten(body, system), &world)).collect();
        assert_eq!(requests.len(), expected.len(), "{name}: requests of {model}");
        for (at, (request, expected)) in requests.iter().zip(expected).enumerate() {
            for (field, expected) in expected.as_object().unwrap() {
                assert_eq!(&request[field], expected, "{name}: {field} of request {at} of {model}");
            }
            assert_eq!(request.as_object().unwrap().len(), expected.as_object().unwrap().len(), "{name}: request {at} of {model}: {request}");
        }
    }
    let checkpoints = world.checkpoints.calls.lock().unwrap().clone();
    let made = checkpoints.iter().filter_map(|call| call.strip_prefix("ensure_turn_checkpoint ")?.split_once(' '));
    let made: Vec<_> = made.map(|(reason, of)| json!({ "turnId": of.split_once(' ').unwrap().1, "reason": reason })).collect();
    assert_eq!(made, expected.checkpoints, "{name}");
    for (file, text) in &expected.files {
        // `echo made > made.txt` of cmd.
        let read = world.read(file).map(|text| if cfg!(windows) { text.replace(" \r\n", "\n") } else { text });
        assert_eq!(read.as_ref(), Some(text), "{name}: {file}");
    }
    assert_eq!(std::fs::read_dir(world.dir.path()).unwrap().count(), expected.files.len(), "{name}: files");
}

#[tokio::test]
async fn turns_run_as_they_did_in_2_x() {
    let recorded = include_str!("../../../fixtures/turns.json");
    // Windows has no `sleep`.
    let recorded = if cfg!(windows) { recorded.replace("sleep 30", "ping -n 30 127.0.0.1 >nul") } else { recorded.into() };
    let mut recorded: Recorded = serde_json::from_str(&recorded).unwrap();
    // The prompt's rule for edits is another one than in 2.x.
    let rule = |prompt: &str| prompt.lines().find(|line| line.starts_with("- builtin_edit_file ")).unwrap().to_string();
    recorded.system = recorded.system.replace(&rule(&recorded.system), &rule(&SystemPrompt::default().build()));
    for scenario in recorded.turns {
        check(scenario, &recorded.system).await;
    }
}
