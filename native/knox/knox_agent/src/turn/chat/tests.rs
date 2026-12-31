// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use crate::testing::{fixture, hook_log};
use crate::turn::plan::{OpenPlan, Plan};
use crate::turn::retry::RetryPolicy;
use crate::turn::testing::{Host, Model, Piece, answering, call, fail, output, say, tool};
use crate::turn::{CANCELLED_CALL, agent_loop::render_items};
use anyhow::anyhow;
use knox_llm::messages::content::render;
use knox_tools::deferred::ToolSet;
use knox_types::protocol::events::Hold;
use knox_types::{AssistantMessage, ContextItem, FunctionCallDelta, FunctionTag, PermissionMode, ToolCallDelta, ToolSetting};
use serde::Deserialize;
use serde_json::json;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

struct Setup {
    session_id: &'static str,
    model: Arc<Model>,
    host: Host,
    tools: LoopTools,
    messages: Vec<ChatMessage>,
    permissions: Permissions,
    hooks: Option<Hooks>,
    starts_session: bool,
    options: LoopOptions,
    cancel: CancellationToken,
}

fn setup(script: impl IntoIterator<Item = Vec<Piece>>) -> Setup {
    Setup {
        session_id: "chat",
        model: Arc::new(Model::new(script)),
        host: Host::saying("ok"),
        tools: vec![tool(names::READ_FILE, true)].into(),
        messages: vec![ChatMessage::user("go")],
        permissions: Permissions::default(),
        hooks: None,
        starts_session: false,
        options: LoopOptions { compacts: false, ..Default::default() },
        cancel: CancellationToken::new(),
    }
}

impl Setup {
    /// Asks before it reads a file.
    fn asking(mut self, session_id: &'static str, answers: &[(bool, bool)]) -> Self {
        self.session_id = session_id;
        self.permissions = asks_for(names::READ_FILE);
        self.host = self.host.when(answering(session_id, answers));
        self
    }

    async fn run(&mut self) -> LoopResult {
        ChatTurn {
            session_id: self.session_id,
            llm: self.model.clone(),
            messages: &mut self.messages,
            tools: &self.tools,
            host: &self.host,
            permissions: &self.permissions,
            hooks: self.hooks.as_ref(),
            starts_session: self.starts_session,
            options: self.options.clone(),
            cancel: self.cancel.clone(),
        }
        .run()
        .await
    }

    fn asked(&self) -> Vec<(String, String, bool)> {
        let ask = |event| if let ChatTurnEvent::ToolAsk { call_id, name, awaits_user, .. } = event { Some((call_id, name, awaits_user)) } else { None };
        self.host.events().into_iter().filter_map(ask).collect()
    }

    fn tool_texts(&self) -> Vec<String> {
        self.messages.iter().filter(|message| matches!(message, ChatMessage::Tool(_))).map(|message| render(message).into_owned()).collect()
    }
}

fn asks_for(name: &str) -> Permissions {
    let tool_settings = [(name.to_string(), ToolSetting::AllowedWithPermission)].into_iter().collect();
    Allowed { gate: PermissionGate { mode: PermissionMode::AcceptEdits, tool_settings, ..Default::default() }, plan_mode: false }.into()
}

fn read(id: &str) -> Piece {
    call(id, names::READ_FILE, json!({"filepath": "x.ts"}))
}

fn edit(id: &str) -> Piece {
    call(id, names::EDIT_FILE, json!({"filepath": "a.ts", "old_string": "a", "new_string": "b"}))
}

fn kind(event: &ChatTurnEvent) -> &'static str {
    match event {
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
    }
}

#[tokio::test]
async fn tells_what_happens_in_order() {
    let mut turn = setup([vec![read("c1")], vec![say("done")]]);
    assert_eq!(turn.run().await.stopped, StoppedReason::Completed);
    let events = turn.host.events();
    assert_eq!(events.iter().map(kind).collect::<Vec<_>>(), ["chunk", "assistant", "tool_start", "tool_end", "step", "chunk", "assistant", "done"]);
    assert!(events.iter().any(|event| matches!(event, ChatTurnEvent::ToolEnd { call_id, ok: true, .. } if call_id == "c1")));
}

/// Remembers when the place for a checkpoint is.
struct Checkpoints(Host);

#[async_trait]
impl LoopHost for Checkpoints {
    async fn before_tools(&self, _: &AssistantMessage, calls: &[LoopToolCall]) {
        self.0.ran.lock().unwrap().push(("checkpoint".into(), json!(calls.len())));
    }
    async fn run(&self, tool: &Tool, call: &LoopToolCall) -> Result<Vec<ContextItem>, ToolCallError> {
        self.0.run(tool, call).await
    }
}

#[tokio::test]
async fn a_checkpoint_comes_before_the_tools_of_each_answer() {
    let turn = &mut setup([vec![read("c1")], vec![say("ok")]]);
    let host = Checkpoints(Host::saying("x"));
    let chat = ChatTurn {
        session_id: "s",
        llm: turn.model.clone(),
        messages: &mut turn.messages,
        tools: &turn.tools,
        host: &host,
        permissions: &turn.permissions,
        hooks: None,
        starts_session: false,
        options: turn.options.clone(),
        cancel: CancellationToken::new(),
    };
    chat.run().await;
    assert_eq!(host.0.ran(), ["checkpoint", names::READ_FILE, "checkpoint"]);
}

#[tokio::test]
async fn auto_does_not_ask() {
    let mut turn = setup([vec![read("c1")], vec![say("ok")]]);
    turn.run().await;
    assert_eq!((turn.host.ran().len(), turn.asked()), (1, vec![]));
}

#[tokio::test]
async fn runs_after_the_user_allows_it_and_remembers_always() {
    let mut turn = setup([vec![read("c1")], vec![read("c2")], vec![say("ok")]]).asking("chat-always", &[(true, true)]);
    assert_eq!(turn.run().await.stopped, StoppedReason::Completed);
    assert_eq!(turn.asked(), [("c1".to_string(), names::READ_FILE.to_string(), false)]);
    assert_eq!(turn.host.ran().len(), 2);
    assert_eq!(*turn.permissions.now().gate.session_allowlist.lock().unwrap(), [names::READ_FILE]);
}

#[tokio::test]
async fn a_denied_call_does_not_run() {
    let mut turn = setup([vec![read("c1")], vec![say("ok")]]).asking("chat-deny", &[(false, false)]);
    turn.run().await;
    assert!(turn.host.ran().is_empty());
    assert!(turn.tool_texts()[0].contains("not approved"));
}

#[tokio::test]
async fn cancelling_a_question_ends_the_turn() {
    let mut turn = setup([vec![read("c1")]]).asking("chat-cancel", &[]);
    let cancel = turn.cancel.clone();
    turn.host = Host::saying("x").when(move |event| {
        if matches!(event, ChatTurnEvent::ToolAsk { .. }) {
            cancel.cancel();
        }
    });
    assert_eq!(turn.run().await.stopped, StoppedReason::Aborted);
    assert!(turn.host.ran().is_empty());
}

/// Every way in which a call can come about without the user having seen it as it is.
#[tokio::test]
async fn no_way_leads_around_the_question() {
    let raw = |id: &str, name: &str, args: &str| Piece::Call(Some(id.into()), name.into(), args.into());
    let ways: [(&str, Vec<Vec<Piece>>); 7] = [
        ("another name", vec![vec![raw("c1", "Read", "{\"filepath\": \"x.ts\"}")]]),
        ("a placeholder for the name", vec![vec![raw("c1", "tool_name", "{\"filepath\": \"x.ts\"}")]]),
        ("repaired arguments", vec![vec![raw("c1", names::READ_FILE, "{'filepath': 'x.ts',}")]]),
        ("a second attempt", vec![vec![read("c1"), fail("socket hang up")], vec![read("c1")]]),
        ("side by side", vec![vec![read("c1"), call("c2", names::READ_FILE, json!({"filepath": "y.ts"}))]]),
        ("the same id again", vec![vec![read("c1")], vec![call("c1", names::READ_FILE, json!({"filepath": "y.ts"}))]]),
        ("no id", vec![vec![Piece::Call(None, names::READ_FILE.into(), "{\"filepath\": \"x.ts\"}".into())]]),
    ];
    for (way, mut script) in ways {
        script.push(vec![say("ok")]);
        for allow in [false, true] {
            let mut turn = setup(script.clone()).asking("chat-ways", &[(allow, false)]);
            turn.options.retry = RetryPolicy { base_delay: Duration::ZERO, ..Default::default() };
            assert_eq!(turn.run().await.stopped, StoppedReason::Completed, "{way}");
            let (asked, ran) = (turn.asked().len(), turn.host.ran().len());
            assert!(asked > 0, "{way}");
            assert_eq!(ran, if allow { asked } else { 0 }, "{way}");
            let shown = turn
                .host
                .events()
                .into_iter()
                .filter_map(|event| if let ChatTurnEvent::ToolAsk { name, args, .. } = event { Some((name, json!(args))) } else { None });
            assert!(!allow || shown.collect::<Vec<_>>() == *turn.host.ran.lock().unwrap(), "{way}: the user has seen what ran");
        }
    }
}

#[tokio::test]
async fn a_tool_that_is_loaded_later_needs_its_permission_too() {
    let search = call("s", names::TOOL_SEARCH, json!({"names": ["git_commit"]}));
    for script in [vec![vec![search], vec![call("c", names::GIT_COMMIT, json!({}))]], vec![vec![call("c", "git_commit", json!({}))]]] {
        let mut turn = setup(script.into_iter().chain([vec![say("ok")]])).asking("chat-later", &[(false, false)]);
        turn.permissions = asks_for(names::GIT_COMMIT);
        turn.tools = ToolSet { active: vec![tool(names::TOOL_SEARCH, true)], deferred: vec![tool(names::GIT_COMMIT, false)] }.into();
        turn.run().await;
        assert_eq!(turn.asked(), [("c".to_string(), names::GIT_COMMIT.to_string(), false)]);
        assert!(turn.host.ran().is_empty());
    }
}

#[tokio::test]
async fn a_resumed_turn_asks_again() {
    let mut turn = setup([vec![read("c1")], vec![say("ok")]]).asking("chat-resume", &[(false, false)]);
    turn.run().await;
    turn.messages.push(ChatMessage::user("go on"));
    turn.model = Arc::new(Model::new([vec![read("c1")], vec![say("ok")]]));
    turn.run().await;
    assert_eq!((turn.asked().len(), turn.host.ran().len()), (2, 0));
}

#[tokio::test]
async fn the_policy_counts_before_the_mode_and_the_user() {
    let policy: knox_types::AgentPolicy = serde_json::from_value(json!({"paths": [{"pattern": "**/x.ts", "action": "deny"}]})).unwrap();
    let mut turn = setup([vec![read("c1")], vec![say("ok")]]).asking("chat-policy", &[(true, true)]);
    turn.permissions.update(|allowed| {
        allowed.gate.policy = Some(policy);
        allowed.gate.mode = PermissionMode::FullAuto;
        allowed.gate.session_allowlist.lock().unwrap().push(names::READ_FILE.into());
    });
    turn.run().await;
    assert_eq!((turn.asked().len(), turn.host.ran().len()), (0, 0));
    assert!(turn.tool_texts()[0].contains("not approved"));
}

#[tokio::test]
async fn work_that_nobody_watches_does_not_ask() {
    let mut turn = setup([vec![read("c1")], vec![say("ok")]]).asking("chat-unattended", &[]);
    turn.permissions.update(|allowed| allowed.gate.unattended = true);
    assert_eq!(turn.run().await.stopped, StoppedReason::Completed);
    assert_eq!((turn.asked().len(), turn.host.ran().len()), (0, 0));

    let mut turn = setup([vec![read("r1")], vec![read("r2")], vec![say("should not run")]]);
    turn.permissions.update(|allowed| allowed.gate.unattended = true);
    turn.options.max_steps = Some(1);
    assert_eq!(turn.run().await.stopped, StoppedReason::MaxSteps);
    assert_eq!(turn.host.ran().len(), 1);
}

#[tokio::test]
async fn new_permissions_count_from_the_next_call() {
    let mut turn = setup([vec![read("c1")], vec![read("c2")], vec![edit("c3")], vec![say("ok")]]).asking("chat-live", &[(true, false)]);
    turn.tools = vec![tool(names::READ_FILE, true), tool(names::EDIT_FILE, false)].into();
    let permissions = turn.permissions.clone();
    let answer = answering("chat-live", &[(true, false)]);
    turn.host = Host::saying("x").when(move |event| {
        answer(event);
        if matches!(event, ChatTurnEvent::ToolEnd { call_id, .. } if call_id == "c1") {
            permissions.update(|allowed| (allowed.gate.mode, allowed.gate.tool_settings) = (PermissionMode::FullAuto, Default::default()));
        }
        if matches!(event, ChatTurnEvent::ToolEnd { call_id, .. } if call_id == "c2") {
            permissions.update(|allowed| allowed.plan_mode = true);
        }
    });
    turn.run().await;
    assert_eq!((turn.asked().len(), turn.host.ran()), (1, vec![names::READ_FILE.to_string(); 2]));
}

#[tokio::test]
async fn plan_mode_does_not_write() {
    let mut turn = setup([vec![edit("e1")], vec![say("held")]]);
    turn.tools = vec![tool(names::EDIT_FILE, false)].into();
    turn.permissions = Allowed { plan_mode: true, ..Default::default() }.into();
    assert_eq!(turn.run().await.stopped, StoppedReason::Completed);
    assert!(turn.host.ran().is_empty());
    assert!(turn.tool_texts()[0].contains("leave Plan mode to execute"));
}

#[tokio::test]
async fn a_failed_tool_does_not_end_the_turn() {
    let mut turn = setup([vec![read("c1")], vec![say("ok")]]);
    turn.host = Host::new(|name, _| Err(ToolCallError::from_error(&anyhow!("boom"), name)));
    assert_eq!(turn.run().await.stopped, StoppedReason::Completed);
    let ends = turn.host.events().into_iter().filter(|event| matches!(event, ChatTurnEvent::ToolEnd { ok: false, error: Some(error), .. } if error == "boom"));
    assert_eq!(ends.count(), 1);
}

#[tokio::test]
async fn a_call_without_an_id_gets_one_before_anyone_sees_it() {
    let anonymous = || Piece::Call(None, names::READ_FILE.into(), "{\"filepath\": \"x.ts\"}".into());
    let mut turn = setup([vec![anonymous(), call("call_1", names::READ_FILE, json!({"filepath": "y.ts"}))], vec![anonymous()], vec![say("ok")]]);
    turn.run().await;
    let events = turn.host.events();
    let started: Vec<&str> =
        events.iter().filter_map(|event| if let ChatTurnEvent::ToolStart { call_id, .. } = event { Some(call_id.as_str()) } else { None }).collect();
    let mut unique = started.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), 3, "{started:?}");
    let ids = |message: &ChatMessage| match message {
        ChatMessage::Assistant(assistant) => assistant.tool_calls.iter().flatten().filter_map(|call| call.id.clone()).collect(),
        _ => Vec::new(),
    };
    assert_eq!(turn.messages.iter().flat_map(ids).collect::<Vec<_>>(), started);
    let results = turn.messages.iter().filter_map(|message| if let ChatMessage::Tool(result) = message { Some(result.tool_call_id.as_str()) } else { None });
    assert_eq!(results.collect::<Vec<_>>(), started);
}

#[tokio::test]
async fn a_question_to_the_user_ends_the_turn() {
    let mut turn = setup([vec![call("q1", names::ASK_USER, json!({}))]]);
    turn.tools = vec![tool(names::ASK_USER, false)].into();
    assert_eq!(turn.run().await.stopped, StoppedReason::Aborted);
    assert!(turn.host.ran().is_empty());
    assert_eq!(turn.asked(), [("q1".to_string(), names::ASK_USER.to_string(), true)]);
}

#[tokio::test]
async fn a_deferred_tool_is_loaded_when_it_is_called() {
    let log = |id: &str| call(id, names::GIT_LOG, json!({}));
    let mut turn = setup([vec![log("1")], vec![call("2", names::TOOL_SEARCH, json!({"names": ["git_log"]}))], vec![log("3")], vec![say("done")]]);
    turn.tools = ToolSet { active: vec![tool(names::READ_FILE, true), tool(names::TOOL_SEARCH, true)], deferred: vec![tool(names::GIT_LOG, true)] }.into();
    assert_eq!(turn.run().await.stopped, StoppedReason::Completed);
    assert_eq!(turn.host.ran(), [names::GIT_LOG; 2], "the search runs in the loop");
    assert!(turn.tools.active().iter().any(|tool| tool.name() == names::GIT_LOG));
    assert_eq!(turn.model.requests()[1].tools().unwrap().last(), Some(&names::GIT_LOG));
}

#[tokio::test]
async fn hooks_can_stop_a_turn_or_add_to_it() {
    let _log = hook_log().await;
    let hooks = |config: serde_json::Value| Some(Hooks::parse(&config, Some(Path::new("/"))));
    let mut turn = setup([vec![say("hi")]]);
    let refuse = if cfg!(windows) { "echo no way >&2& exit 2" } else { "echo no way >&2; exit 2" };
    turn.hooks = hooks(json!({"UserPromptSubmit": [{"command": refuse}]}));
    let result = turn.run().await;
    assert_eq!((result.stopped, turn.model.count()), (StoppedReason::Aborted, 0));
    assert!(result.summary.starts_with("Blocked by hook: ") && result.summary.contains("no way"), "{}", result.summary);
    assert_eq!(turn.host.events().iter().map(kind).collect::<Vec<_>>(), ["done"]);

    let config = json!({"SessionStart": [{"command": "echo branch: main"}], "UserPromptSubmit": [{"command": "echo ticket: K-1"}]});
    for starts_session in [true, false] {
        let mut turn = setup([vec![say("hi")]]);
        turn.messages = vec![ChatMessage::user("hello")];
        turn.hooks = hooks(config.clone());
        turn.starts_session = starts_session;
        turn.run().await;
        let texts: Vec<String> = turn.messages.iter().map(|message| render(message).into_owned()).collect();
        let context = if starts_session { "branch: main\n\nticket: K-1" } else { "ticket: K-1" };
        assert!(texts.contains(&"hello".to_string()));
        assert!(texts.contains(&format!("<hook_context>\n{context}\n</hook_context>")), "{texts:?}");
    }

    let folder = std::env::temp_dir().join(format!("knox-stop-hook-{}", std::process::id()));
    let mut turn = setup([vec![say("bye")]]);
    let copy = if cfg!(windows) { "findstr :" } else { "cat" };
    turn.hooks = hooks(json!({"Stop": [{"command": format!("{copy} > \"{}\"", folder.display())}]}));
    turn.run().await;
    let input: serde_json::Value = serde_json::from_slice(&std::fs::read(&folder).unwrap()).unwrap();
    std::fs::remove_file(&folder).unwrap();
    assert_eq!((&input["event"], &input["result"]), (&json!("Stop"), &json!("bye")));
}

// The rest compares whole turns with 2.x: the events, the requests and the transcript.

#[derive(Deserialize)]
#[serde(default)]
struct PermissionCase {
    mode: PermissionMode,
    settings: indexmap::IndexMap<String, ToolSetting>,
    answers: Vec<String>,
    plan: bool,
    unattended: bool,
}

impl Default for PermissionCase {
    fn default() -> Self {
        Self { mode: PermissionMode::FullAuto, settings: Default::default(), answers: vec!["allow".into()], plan: false, unattended: false }
    }
}

#[derive(Deserialize)]
struct Script {
    say: Option<String>,
    think: Option<String>,
    #[serde(default)]
    calls: Vec<(String, String, Option<String>)>,
    error: Option<String>,
    usage: Option<u64>,
}

#[derive(Deserialize)]
struct Outcome {
    stopped: StoppedReason,
    steps: u32,
    summary: String,
    events: Vec<String>,
    requests: Vec<(usize, Option<Vec<String>>)>,
    messages: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
struct Case {
    id: String,
    script: Vec<Vec<Script>>,
    tools: Vec<String>,
    deferred: Option<Vec<String>>,
    max_steps: Option<u32>,
    #[serde(default = "Case::threshold", deserialize_with = "Case::given")]
    threshold: Option<u32>,
    #[serde(default)]
    oracle: bool,
    #[serde(default)]
    compact: bool,
    context: Option<u64>,
    plan: Option<u32>,
    builds: Vec<String>,
    #[serde(default)]
    permission: PermissionCase,
    out: Outcome,
}

impl Case {
    fn threshold() -> Option<u32> {
        Some(3)
    }

    /// `null` is not the default.
    fn given<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<u32>, D::Error> {
        Option::deserialize(deserializer)
    }
}

/// Each call comes in two pieces.
fn pieces(script: &[Script]) -> Vec<Piece> {
    let mut pieces = Vec::new();
    for part in script {
        pieces.extend(part.say.iter().map(|text| say(text)));
        pieces.extend(part.think.iter().map(|text| Piece::Think(text.clone())));
        for (index, (name, args, id)) in part.calls.iter().enumerate() {
            let (start, end) = args.split_at(args.len() / 2);
            let chunk = |id: Option<String>, kind, name, arguments: &str| {
                let function = FunctionCallDelta { name, arguments: Some(arguments.into()) };
                let call = ToolCallDelta { id, kind, index: Some(index as u32), function: Some(function) };
                Piece::Chunk(ChatMessage::Assistant(AssistantMessage { tool_calls: Some(vec![call]), ..Default::default() }))
            };
            pieces.push(chunk(id.clone(), Some(FunctionTag::Function), Some(name.clone()), start));
            pieces.push(chunk(None, None, None, end));
        }
        pieces.extend(part.error.iter().map(|error| fail(error)));
        pieces.extend(part.usage.map(Piece::Usage));
    }
    pieces
}

struct Steps(AtomicU32);

impl Plan for Steps {
    fn open(&self, _: &[ChatMessage]) -> Option<OpenPlan> {
        let remaining = self.0.load(Ordering::SeqCst);
        (remaining > 0).then(|| OpenPlan { remaining, instruction: format!("[Task plan] {remaining}") })
    }
    fn prompt_text(&self, _: &[ChatMessage]) -> Option<String> {
        None
    }
}

fn event_text(event: &ChatTurnEvent) -> String {
    let call = |call: &LoopToolCall| {
        let error = call.args_error.as_ref().map(|error| format!(" !{}: {}", error.code, error.message)).unwrap_or_default();
        format!("{} {} {}{error}", call.id.as_deref().unwrap_or("undefined"), call.name, json!(call.args))
    };
    match event {
        ChatTurnEvent::Chunk(chunk) => {
            let calls = if let ChatMessage::Assistant(assistant) = chunk { assistant.tool_calls.as_ref().map_or(0, Vec::len) } else { 0 };
            let text = if let ChatMessage::Assistant(assistant) = chunk { text_of(&assistant.content) } else { render(chunk) };
            format!("chunk {} {text} {calls}", json!(chunk.role()).as_str().unwrap())
        }
        ChatTurnEvent::Retry(retry) => {
            format!("retry {}/{} {} {} {}", retry.attempt, retry.max_attempts, retry.using_fallback, retry.discarded_partial, retry.error)
        }
        ChatTurnEvent::Assistant { assistant, tool_calls } => {
            format!("assistant {} [{}]", text_of(&assistant.content), tool_calls.iter().map(call).collect::<Vec<_>>().join("; "))
        }
        ChatTurnEvent::ToolAsk { call_id, name, awaits_user, .. } => format!("ask {call_id} {name} {awaits_user}"),
        ChatTurnEvent::ToolStart { call_id, name, args } => format!("start {call_id} {name} {}", json!(args)),
        ChatTurnEvent::ToolEnd { call_id, name, ok, output, error } => {
            let texts: Vec<&str> = output.iter().map(|item| item.content.as_str()).collect();
            format!("end {call_id} {name} {ok} {} {}", texts.join("|"), error.as_deref().unwrap_or_default())
        }
        ChatTurnEvent::Step(step) => {
            let result = |result: &knox_types::protocol::events::LoopToolResult| {
                let items: Vec<String> = result.output.iter().map(|item| format!("{}/{}", item.name, item.description)).collect();
                format!("{} {} {} {}", result.call.name, result.ok, result.error.as_deref().unwrap_or_default(), items.join(","))
            };
            format!("step {}", step.results.iter().map(result).collect::<Vec<_>>().join("; "))
        }
        ChatTurnEvent::PromptLog(log) => format!("log {}", log.usage.as_ref().unwrap().prompt_tokens.unwrap()),
        ChatTurnEvent::Done { stopped_reason, steps, summary } => format!("done {} {steps} {summary}", stopped_reason.as_str()),
        ChatTurnEvent::Hold(Hold::Oracle { errors }) => format!("hold oracle {errors}"),
        ChatTurnEvent::Hold(Hold::Plan { remaining }) => format!("hold plan {remaining}"),
    }
}

async fn replay(case: Case, catalog: &[Tool]) {
    let id: &'static str = case.id.clone().leak();
    let tools = |names: &[String]| {
        let find = |name: &String| catalog.iter().find(|tool| tool.name().strip_prefix("builtin_") == Some(name)).unwrap().clone();
        names.iter().map(find).collect::<Vec<Tool>>()
    };
    let plan = case.plan.map(|steps| Arc::new(Steps(AtomicU32::new(steps))));
    let (steps, builds, next) = (plan.clone(), case.builds.clone(), AtomicU32::new(0));
    let host = Host::new(move |name, args| {
        let path = args["filepath"].as_str().unwrap_or("undefined");
        match name {
            names::READ_FILE if path.starts_with("missing") => Err(ToolCallError::from_error(&anyhow!("ENOENT: {path}"), name)),
            names::READ_FILE if path.starts_with("denied") => {
                Err(ToolCallError::new(ToolCallErrorCode::PermissionDenied, name, format!("{path} is denied")).retryable(false))
            }
            names::READ_FILE if path.starts_with("cancel") => Err(ToolCallError::cancelled(name, "cancelled")),
            names::READ_FILE if path.starts_with("big") => output(format!("{path}\n```c\n{}```", format!("int {} = 1;\n", path.replace('.', "_")).repeat(200))),
            names::READ_FILE => output(format!("text of {path}")),
            names::EXACT_SEARCH => Err(ToolCallError::from_error(&anyhow!("no hits for {}", args["query"].as_str().unwrap()), name)),
            names::BUILD => output(builds[(next.fetch_add(1, Ordering::SeqCst) as usize).min(builds.len() - 1)].clone()),
            names::PLAN => match &steps {
                None => output("No plan."),
                Some(steps) => {
                    let left = steps.0.load(Ordering::SeqCst).saturating_sub(1);
                    steps.0.store(left, Ordering::SeqCst);
                    output(format!("Plan updated. {left} remaining."))
                }
            },
            names::EDIT_FILE => Ok(vec![ContextItem::new("a", "b", "edited"), ContextItem::new("c", "d", "verified")]),
            _ => output("ok"),
        }
    });
    let cancel = CancellationToken::new();
    let (answers, asked, stop) = (case.permission.answers.clone(), AtomicU32::new(0), cancel.clone());
    let host = host.when(move |event| {
        if let ChatTurnEvent::ToolAsk { call_id, awaits_user: false, .. } = event {
            let answer = answers[asked.fetch_add(1, Ordering::SeqCst) as usize % answers.len()].as_str();
            if answer == "cancel" {
                return stop.cancel();
            }
            use knox_config::permissions::approval::{ApprovalDecision, resolve};
            assert!(resolve(id, call_id, ApprovalDecision { allow: answer != "deny", always: answer == "always" }));
        }
    });
    let script: Vec<Vec<Piece>> = case.script.iter().map(|round| pieces(round)).collect();
    let model = Arc::new(Model::new(script).with_context_length(case.context.unwrap_or(32_000)));
    let mut messages = vec![ChatMessage::user("Do it.")];
    let mut tool_settings = case.permission.settings;
    // 2.x never asked about a build. Now Edits asks about a `make`, unless the user has allowed the tool.
    tool_settings.entry(names::BUILD.into()).or_insert(ToolSetting::AllowedWithoutPermission);
    let gate = PermissionGate { mode: case.permission.mode, tool_settings, unattended: case.permission.unattended, ..Default::default() };
    let options = LoopOptions {
        max_steps: case.max_steps,
        doom_loop_threshold: case.threshold,
        holds_on_red_oracle: case.oracle,
        plan: plan.map(|plan| plan as Arc<dyn Plan>),
        compacts: case.compact,
        ..Default::default()
    };
    let result = ChatTurn {
        session_id: id,
        llm: model.clone(),
        messages: &mut messages,
        tools: &ToolSet { active: tools(&case.tools), deferred: tools(case.deferred.as_deref().unwrap_or_default()) }.into(),
        host: &host,
        permissions: &Allowed { gate, plan_mode: case.permission.plan }.into(),
        hooks: None,
        starts_session: false,
        options,
        cancel,
    }
    .run()
    .await;

    let events: Vec<String> = host.events().iter().map(event_text).map(|event| if case.compact { js::truncate(&event, 100).into() } else { event }).collect();
    pretty_eq(id, "events", &events, &case.out.events);
    assert_eq!(result, LoopResult { stopped: case.out.stopped, steps: case.out.steps, summary: case.out.summary }, "{id}");
    let requests: Vec<(usize, Option<Vec<String>>)> =
        model.requests().iter().map(|request| (request.messages.len(), request.tools().map(|tools| tools.into_iter().map(String::from).collect()))).collect();
    assert_eq!(requests, case.out.requests, "{id}");
    // 2.x left calls without a result when a turn was cancelled.
    let answered = messages.iter().filter(|message| !matches!(message, ChatMessage::Tool(result) if result.content == CANCELLED_CALL));
    let transcript: Vec<serde_json::Value> = answered
        .map(|message| {
            let mut message = json!(message);
            let text = message["content"].as_str().unwrap();
            if case.compact {
                message["content"] = format!("{}: {}", js::len(text), js::truncate(text, 200)).into();
            }
            message
        })
        .collect();
    let lines = |messages: &[serde_json::Value]| messages.iter().map(|message| message.to_string()).collect::<Vec<_>>();
    let sorted = |messages: Vec<serde_json::Value>| {
        lines(&serde_json::from_value::<Vec<ChatMessage>>(json!(messages)).unwrap().iter().map(|message| json!(message)).collect::<Vec<_>>())
    };
    pretty_eq(id, "messages", &lines(&transcript), &sorted(case.out.messages));
}

fn pretty_eq(id: &str, what: &str, left: &[String], right: &[String]) {
    for (index, (left, right)) in left.iter().zip(right).enumerate() {
        assert_eq!(left, right, "{id}: {what} {index}");
    }
    assert_eq!(left.len(), right.len(), "{id}: {what}\n{left:#?}\n{right:#?}");
}

#[tokio::test(start_paused = true)]
async fn whole_turns_are_as_in_2x() {
    #[derive(Deserialize)]
    struct Cases {
        tools: Vec<Tool>,
        cases: Vec<Case>,
    }
    let Cases { tools, cases } = fixture("agent_loop.json");
    assert!(cases.len() > 150);
    for case in cases {
        replay(case, &tools).await;
    }
}

#[test]
fn results_are_one_text() {
    assert_eq!(render_items(&[ContextItem::new("a", "", "one"), ContextItem::new("b", "", "two")]), "one\n\ntwo");
}
