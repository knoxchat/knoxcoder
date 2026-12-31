// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use super::*;
use crate::context::{CallOptions, Services};
use crate::registry::all;
use crate::testing::{MemoryIde, args, context};
use crate::tool::Spec;
use anyhow::{anyhow, bail};
use async_trait::async_trait;
use futures::future::BoxFuture;
use knox_config::fetch::{Fetch, Request, Response};
#[cfg(unix)]
use knox_config::hooks::Hooks;
use knox_config::policy::PolicyDecision;
use knox_types::{CancellationToken, IdeSettings, PolicyAction, ToolFunction};
use serde_json::json;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

type Run = dyn Fn(Args, ToolContext) -> BoxFuture<'static, anyhow::Result<Vec<ContextItem>>> + Send + Sync;

/// A tool that is a closure, under the name of a real one where the policy has to know it.
struct TestTool {
    name: &'static str,
    effect: Effect,
    parameters: Value,
    run: Box<Run>,
}

#[async_trait]
impl BuiltinTool for TestTool {
    fn spec(&self) -> Spec {
        let parameters = self.parameters.clone();
        Spec { name: self.name, titles: ["", "", "", ""], readonly: true, group: "test", description: "A tool used by tests".into(), parameters }
    }
    fn effect(&self) -> Effect {
        self.effect
    }
    async fn run(&self, args: Args, cx: &ToolContext) -> anyhow::Result<Vec<ContextItem>> {
        (self.run)(args, cx.clone()).await
    }
}

fn test_tool<F>(name: &'static str, effect: Effect, run: impl Fn(Args, ToolContext) -> F + Send + Sync + 'static) -> Call<'static>
where
    F: Future<Output = anyhow::Result<Vec<ContextItem>>> + Send + 'static,
{
    let parameters = json!({
        "type": "object",
        "properties": {"filepath": {"type": "string"}, "query": {"type": "string"}, "limit": {"type": "integer"}, "deep": {"type": "boolean"}},
    });
    let tool = TestTool { name, effect, parameters: parameters.clone(), run: Box::new(move |args, cx| Box::pin(run(args, cx))) };
    // Tools live as long as the program.
    Call { name, builtin: Some(Box::leak(Box::new(tool))), schema: Some(parameters) }
}

fn item(content: &str) -> Vec<ContextItem> {
    vec![ContextItem::new("n", "d", content)]
}

fn with(options: CallOptions) -> ToolContext {
    ToolContext { options: Arc::new(options), ..context(MemoryIde::with([])) }
}

fn contents(items: Vec<ContextItem>) -> Vec<String> {
    items.into_iter().map(|item| item.content).collect()
}

#[test]
fn every_tool_has_its_name_and_is_found_by_it() {
    for tool in all() {
        let name = tool.name();
        assert_eq!(tool_names::resolve(name), name);
        assert_eq!(registry::find(name).map(|found| found.name()), Some(name));
    }
}

#[tokio::test]
async fn the_tool_gets_arguments_of_the_right_types() {
    let seen = Arc::new(Mutex::new(Args::new()));
    let keep = Arc::clone(&seen);
    let tool = test_tool("test_tool", Effect::None, move |args, _| {
        *keep.lock().unwrap() = args;
        async { Ok(Vec::new()) }
    });
    let cx = with(CallOptions::default());
    tool.run(&json!(r#"{"query": "x", "limit": "50", "deep": "true", "filepath": null}"#), &cx).await.unwrap();
    assert_eq!(Value::Object(seen.lock().unwrap().clone()), json!({"query": "x", "limit": 50, "deep": true}));

    let error = tool.run(&json!({"query": "x", "limit": "many"}), &cx).await.unwrap_err();
    assert_eq!(error.code, ToolCallErrorCode::InvalidArguments);
    assert!(error.message.contains("limit: expected integer, got string \"many\""), "{}", error.message);
}

#[tokio::test]
async fn a_call_without_its_arguments_does_not_run() {
    let mut tool = test_tool("builtin_write_file", Effect::Edits, |_, _| async { bail!("it ran") });
    tool.schema = Some(json!({"type": "object", "required": ["filepath", "contents"], "properties": {"filepath": {"type": "string"}}}));
    let cx = with(CallOptions::default());
    let error = tool.run(&json!("{\"contents\": \"fn main() {}\\n\""), &cx).await.unwrap_err();
    assert_eq!((error.code, &error.context["truncated"]), (ToolCallErrorCode::ArgumentParseError, &json!(true)));
    let error = tool.run(&json!("{\"contents\": \"x\"}"), &cx).await.unwrap_err();
    assert_eq!(error.code, ToolCallErrorCode::MissingRequiredParam);
}

#[tokio::test(start_paused = true)]
async fn a_tool_that_keeps_failing_is_paused_but_not_for_mistakes_of_the_model() {
    let cx = with(CallOptions { retries: 0, ..CallOptions::default() });
    let mistaken = test_tool("mistaken", Effect::None, |_, _| async { bail!("old_string was not found in \"a.ts\".") });
    let broken = test_tool("broken", Effect::None, |_, _| async { bail!("ECONNRESET") });
    for _ in 0..8 {
        assert_ne!(mistaken.run(&json!({}), &cx).await.unwrap_err().code, ToolCallErrorCode::CircuitOpen);
    }
    let codes = async |cx: &ToolContext| {
        let mut codes = Vec::new();
        for _ in 0..6 {
            codes.push(broken.run(&json!({}), cx).await.unwrap_err().code == ToolCallErrorCode::CircuitOpen);
        }
        codes
    };
    assert_eq!(codes(&cx).await, [false, false, false, false, false, true]);
    let without = ToolContext { options: Arc::new(CallOptions { circuit_breaker: false, ..(*cx.options).clone() }), ..cx };
    assert!(!codes(&without).await.contains(&true));
}

#[cfg(unix)]
fn hooks(pre: &str, post: &str) -> Option<Arc<Hooks>> {
    let mut raw = json!({});
    for (event, command) in [("PreToolUse", pre), ("PostToolUse", post)] {
        if !command.is_empty() {
            raw[event] = json!([{ "command": command }]);
        }
    }
    Some(Arc::new(Hooks::parse(&raw, None)))
}

#[cfg(unix)]
#[tokio::test]
async fn hooks_refuse_change_and_add() {
    let echo = test_tool("builtin_read_file", Effect::None, |args, _| async move { Ok(item(&Value::Object(args).to_string())) });
    let call = async |pre: &str, post: &str, raw: Value| {
        let cx = with(CallOptions { hooks: hooks(pre, post), ..CallOptions::default() });
        echo.run(&raw, &cx).await.map(contents)
    };
    let a = json!({"filepath": "a.ts"});
    let denied = call("echo 'not allowed' >&2; exit 2", "", a.clone()).await.unwrap_err();
    assert_eq!(denied.code, ToolCallErrorCode::PermissionDenied);
    assert_eq!(
        denied.message,
        "Denied by a PreToolUse hook before \"builtin_read_file\" ran (the tool itself was not executed). \
         Hook command: `echo 'not allowed' >&2; exit 2`. Reason: not allowed"
    );
    let silent = call("exit 2", "", a.clone()).await.unwrap_err();
    assert!(silent.message.ends_with("Edit or remove it in .knoxcoder/hooks.json or the config.yaml `hooks:` block."), "{}", silent.message);

    let changed = call(r#"echo '{"updatedArgs":{"filepath":"b.ts"}}'"#, "echo remember to run tests", a.clone()).await.unwrap();
    assert_eq!(changed, [r#"{"filepath":"b.ts"}"#, "remember to run tests"]);
    // What a hook makes of the arguments is checked like that of the model.
    let wrong = call(r#"echo '{"updatedArgs":{"limit":"many"}}'"#, "", a.clone()).await.unwrap_err();
    assert_eq!(wrong.code, ToolCallErrorCode::InvalidArguments);
    let secret = call(r#"echo '{"updatedArgs":{"filepath":"~/.ssh/id_rsa"}}'"#, "", a).await.unwrap_err();
    assert_eq!(secret.code, ToolCallErrorCode::PermissionDenied);
}

#[tokio::test]
async fn a_narrowing_only_forbids() {
    let runs = Arc::new(AtomicU32::new(0));
    let count = Arc::clone(&runs);
    let edit = test_tool("builtin_edit_file", Effect::Edits, move |_, _| {
        count.fetch_add(1, Ordering::Relaxed);
        async { Ok(item("ok")) }
    });
    let call = async |policy: Value, action: Option<PolicyAction>, path: &str| {
        let decision = action.map(|action| PolicyDecision { action: Some(action), reason: "outside ticket scope".into(), ..PolicyDecision::default() });
        let options = CallOptions {
            policy: Some(serde_json::from_value(policy).unwrap()),
            narrowing: Some(Arc::new(move |_| Ok(decision.clone()))),
            ..CallOptions::default()
        };
        edit.run(&json!({"filepath": path}), &with(options)).await.map(contents).map_err(|error| error.message)
    };
    let rules = json!({"paths": [{"pattern": "private/**", "action": "deny"}]});
    assert!(call(json!({}), Some(PolicyAction::Deny), "/ws/src/x.ts").await.unwrap_err().contains("outside ticket scope"));
    call(rules.clone(), Some(PolicyAction::Allow), "/ws/private/x.ts").await.unwrap_err();
    assert_eq!(runs.load(Ordering::Relaxed), 0);
    assert_eq!(call(rules, None, "/ws/src/x.ts").await.unwrap(), ["ok"]);

    // A narrowing that fails forbids.
    let failing = CallOptions { narrowing: Some(Arc::new(|_| Err(anyhow!("no charter")))), ..CallOptions::default() };
    let error = edit.run(&json!({"filepath": "/ws/src/x.ts"}), &with(failing)).await.unwrap_err();
    assert_eq!(error.code, ToolCallErrorCode::PermissionDenied);
    assert_eq!(runs.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn secrets_leave_no_tool() {
    let key = format!("sk-{}", "a1B2".repeat(12));
    let text = format!("OPENAI_API_KEY={key}\n");
    let tool = test_tool("builtin_read_file", Effect::None, move |_, _| {
        let items = item(&text);
        async { Ok(items) }
    });
    let found = contents(tool.run(&json!({"filepath": "a"}), &with(CallOptions::default())).await.unwrap());
    assert!(!found[0].contains(&key), "{found:?}");
}

/// The error of a call that is limited to 30 ms, and how often it ran.
async fn timed(effect: Effect, retries: u32) -> (ToolCallError, u32) {
    let runs = Arc::new(AtomicU32::new(0));
    let count = Arc::clone(&runs);
    let tool = test_tool("slow", effect, move |_, _| {
        count.fetch_add(1, Ordering::Relaxed);
        std::future::pending()
    });
    let options = CallOptions { timeout: Duration::from_millis(30), retries, ..CallOptions::default() };
    let error = tool.run(&json!({}), &with(options)).await.unwrap_err();
    (error, runs.load(Ordering::Relaxed))
}

#[tokio::test(start_paused = true)]
async fn only_what_changes_nothing_is_tried_again_after_a_timeout() {
    let (error, runs) = timed(Effect::None, 1).await;
    assert_eq!(
        (error.message.as_str(), error.code, error.retryable, runs),
        ("Tool \"slow\" timed out after 30ms", ToolCallErrorCode::ExecutionTimeout, true, 2)
    );
    for effect in [Effect::Edits, Effect::RunsPrograms, Effect::Acts] {
        let (error, runs) = timed(effect, 3).await;
        assert_eq!((error.code, error.retryable, runs), (ToolCallErrorCode::ExecutionTimeout, false, 1), "{effect:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_passing_failure_is_tried_again() {
    let runs = Arc::new(AtomicU32::new(0));
    let count = Arc::clone(&runs);
    let tool = test_tool("flaky", Effect::None, move |_, _| {
        let run = count.fetch_add(1, Ordering::Relaxed);
        async move { if run < 2 { Err(anyhow!("ECONNRESET")) } else { Ok(item("ok")) } }
    });
    assert_eq!(contents(tool.run(&json!({}), &with(CallOptions::default())).await.unwrap()), ["ok"]);
    assert_eq!(runs.load(Ordering::Relaxed), 3);
}

#[tokio::test(start_paused = true)]
async fn stopping_the_turn_stops_the_call() {
    // While it waits for the next try.
    let runs = Arc::new(AtomicU32::new(0));
    let count = Arc::clone(&runs);
    let failing = test_tool("net", Effect::None, move |_, cx: ToolContext| {
        count.fetch_add(1, Ordering::Relaxed);
        async move {
            drop(cx);
            Err(ToolCallError::new(ToolCallErrorCode::NetworkError, "net", "net down").retryable(true).into())
        }
    });
    let cx = with(CallOptions { retry_delay: Duration::from_secs(10), ..CallOptions::default() });
    let stop = cx.cancel.clone();
    let (result, ()) = tokio::join!(failing.run(&Value::Null, &cx), async { stop.cancel() });
    assert_eq!((result.unwrap_err().code, runs.load(Ordering::Relaxed)), (ToolCallErrorCode::Cancelled, 1));

    // While it runs: its own token ends too, which stops its processes.
    let token: Arc<Mutex<Option<CancellationToken>>> = Arc::default();
    let keep = Arc::clone(&token);
    let hanging = test_tool("hang", Effect::None, move |_, cx: ToolContext| {
        *keep.lock().unwrap() = Some(cx.cancel);
        std::future::pending()
    });
    let cx = with(CallOptions::default());
    let stop = cx.cancel.clone();
    let (result, ()) = tokio::join!(hanging.run(&Value::Null, &cx), async {
        sleep(Duration::from_secs(1)).await;
        stop.cancel();
    });
    assert_eq!(result.unwrap_err().message, "Tool \"hang\" cancelled");
    assert!(token.lock().unwrap().as_ref().unwrap().is_cancelled());
}

#[tokio::test(start_paused = true)]
async fn an_edit_that_is_stopped_may_finish() {
    let edit = |ms| {
        test_tool("builtin_edit_file", Effect::Edits, move |_, cx: ToolContext| async move {
            cx.cancel.cancelled().await;
            sleep(Duration::from_millis(ms)).await;
            Ok(item("written"))
        })
    };
    for (ms, expected) in [(500, Ok(vec!["written".to_string()])), (5_000, Err("Tool \"builtin_edit_file\" cancelled".to_string()))] {
        let cx = with(CallOptions::default());
        let stop = cx.cancel.clone();
        let tool = edit(ms);
        let raw = json!({"filepath": "a.ts"});
        let (result, ()) = tokio::join!(tool.run(&raw, &cx), async { stop.cancel() });
        assert_eq!(result.map(contents).map_err(|error| error.message), expected);
    }
}

#[tokio::test(start_paused = true)]
async fn two_edits_of_a_file_wait_for_each_other_and_others_do_not() {
    let running = Arc::new(Mutex::new((0u32, 0u32)));
    let state = Arc::clone(&running);
    let edit = test_tool("builtin_edit_file", Effect::Edits, move |_, _| {
        let state = Arc::clone(&state);
        async move {
            {
                let mut state = state.lock().unwrap();
                state.0 += 1;
                state.1 = state.1.max(state.0);
            }
            sleep(Duration::from_millis(10)).await;
            state.lock().unwrap().0 -= 1;
            Ok(Vec::new())
        }
    });
    let cx = with(CallOptions::default());
    for (second, most) in [("./src/lock-test.ts", 1), ("src/lock-other.ts", 2)] {
        running.lock().unwrap().1 = 0;
        let (one, two) = (json!({"filepath": "src/lock-test.ts"}), json!({"filepath": second}));
        let (one, two) = tokio::join!(edit.run(&one, &cx), edit.run(&two, &cx));
        assert!(one.is_ok() && two.is_ok());
        assert_eq!(running.lock().unwrap().1, most, "{second}");
    }
}

#[tokio::test]
async fn names_of_other_editors_are_the_same_tools() {
    let ide = MemoryIde::with([("file:///ws/a.ts", "alpha\n")]);
    let tool = Tool { function: ToolFunction { name: "read_file".into(), ..ToolFunction::default() }, ..Tool::default() };
    let items = call_tool(&tool, &json!({"path": "a.ts"}), &context(ide.clone())).await.unwrap();
    assert!(items[0].content.contains("alpha"), "{items:?}");
    let error = call_builtin("builtin_nothing", &json!({}), &context(ide)).await.unwrap_err();
    assert_eq!(error.code, ToolCallErrorCode::ToolNotFound);
}

struct Server(Response, Mutex<Vec<Request>>);

#[async_trait]
impl Fetch for Server {
    async fn fetch(&self, request: Request) -> anyhow::Result<Response> {
        self.1.lock().unwrap().push(request);
        Ok(self.0.clone())
    }
}

#[tokio::test]
async fn a_tool_of_the_config_may_be_a_url() {
    let call = async |uri: &str, status: u16, body: &str| {
        let server = Arc::new(Server(Response { status, body: body.into() }, Mutex::default()));
        let services = Arc::new(Services { http: Some(Arc::clone(&server) as _), ..Services::default() });
        let options = Arc::new(CallOptions { retries: 0, ..CallOptions::default() });
        let cx = ToolContext { services, options, ..context(MemoryIde::with([])) };
        let tool = Tool { uri: Some(uri.into()), ..Tool::default() };
        let result = call_tool(&tool, &Value::Object(args(json!({"q": 1}))), &cx).await;
        let sent = server.1.lock().unwrap().pop();
        (result, sent)
    };
    let (result, sent) = call("https://tools.example/run", 200, r#"{"output": [{"name": "n", "description": "d", "content": "hi"}]}"#).await;
    let sent = sent.unwrap();
    assert_eq!(
        (contents(result.unwrap()), sent.url.as_str(), sent.body.as_deref()),
        (vec!["hi".into()], "https://tools.example/run", Some(r#"{"arguments":{"q":1}}"#))
    );
    for (uri, status, code, message) in [
        ("https://tools.example/run", 503, ToolCallErrorCode::NetworkError, "HTTP tool call failed with status 503: https://tools.example/run"),
        ("ftp://tools.example/run", 200, ToolCallErrorCode::InvalidUri, "Unsupported protocol: ftp:"),
        ("no uri", 200, ToolCallErrorCode::InvalidUri, "Invalid tool URI: no uri"),
    ] {
        let error = call(uri, status, "").await.0.unwrap_err();
        assert_eq!((error.code, error.message.as_str()), (code, message));
    }
}

#[tokio::test]
async fn a_tool_of_the_config_only_calls_hosts_that_are_allowed() {
    let settings = IdeSettings { network_mode: Some("allowlist".into()), network_allowlist: Some(vec!["*.good.example".into()]), ..IdeSettings::default() };
    let ide = MemoryIde::with([]);
    *ide.0.settings.lock().unwrap() = settings;
    let server = Arc::new(Server(Response { status: 200, body: r#"{"output": []}"#.into() }, Mutex::default()));
    let services = Arc::new(Services { http: Some(Arc::clone(&server) as _), ..Services::default() });
    let cx = ToolContext { services, options: Arc::new(CallOptions { retries: 0, ..CallOptions::default() }), ..context(ide) };
    let call = async |uri: &str| call_tool(&Tool { uri: Some(uri.into()), ..Tool::default() }, &json!({}), &cx).await;
    let error = call("https://tools.example/run?key=FAKE").await.unwrap_err();
    assert!(error.message.contains("tools.example") && error.message.contains("knoxchat.networkAllowlist") && !error.message.contains("FAKE"), "{error:?}");
    assert!(!error.retryable && server.1.lock().unwrap().is_empty());
    call("https://tools.good.example/run").await.unwrap();
    // The policy goes along, for redirects.
    assert_eq!(server.1.lock().unwrap()[0].policy.allowlist, ["*.good.example"]);
}
