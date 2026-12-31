// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use crate::testing::{Received, Reply, Server};
use futures::TryStreamExt;
use knox_util::testing::GlobalDir;
use serde_json::json;
use std::sync::Mutex;

fn describe(value: Value) -> ModelDescription {
    serde_json::from_value(value).unwrap()
}

fn openai(server: &Server) -> Model {
    let description = describe(json!({"title": "T", "provider": "openai", "model": "m", "apiKey": "k", "apiBase": server.url("/v1")}));
    Models::default().from_description(description, "id").unwrap()
}

fn chat() -> Vec<ChatMessage> {
    vec![ChatMessage::user("hi")]
}

fn text(content: &str) -> Value {
    json!({"choices": [{"delta": {"content": content}}]})
}

async fn answer(model: &Model, messages: Vec<ChatMessage>, options: Value) -> Result<ChatMessage> {
    model.chat(messages, CancellationToken::new(), serde_json::from_value(options)?).await
}

/// `JSON.stringify` writes `1.0` as `1`, and the order of an answer's fields does not matter.
fn plain(value: &impl serde::Serialize) -> Value {
    serde_json::from_str(&js::stringify(value).unwrap()).unwrap()
}

const HEADERS: [&str; 11] = [
    "accept",
    "content-type",
    "authorization",
    "api-key",
    "x-api-key",
    "anthropic-version",
    "anthropic-beta",
    "http-referer",
    "x-title",
    "x-openrouter-title",
    "x-own",
];

/// Runs each case of `fixtures/models.json` and compares what goes over the wire, byte for byte in the bodies, and what comes
/// back with what the TypeScript classes did.
#[tokio::test]
async fn models_do_what_the_typescript_classes_did() {
    let cases: Vec<Value> = serde_json::from_str(include_str!("../../fixtures/models.json")).unwrap();
    assert!(cases.len() > 40);
    for case in cases {
        let _lists = GlobalDir::new();
        let name = case["name"].as_str().unwrap().to_string();
        let served = case.clone();
        let server = Server::start(move |request: &Received| {
            let reply = &served["reply"];
            match () {
                () if request.method == "GET" => match &served["list"] {
                    Value::Null => Reply::status(404, "{}"),
                    list => Reply::json(list),
                },
                () if reply["status"].is_u64() => Reply::status(reply["status"].as_u64().unwrap() as u16, reply["body"].as_str().unwrap()),
                () if reply["json"].is_object() => Reply::json(&reply["json"]),
                () => Reply::events(reply["events"].as_array().unwrap()),
            }
        })
        .await;
        let host = server.url("").replace("http://", "");
        let clean = |text: &str| re!(r"knoxchat-vscode-\d{8}").replace_all(&text.replace(&host, "HOST"), "knoxchat-vscode-DATE").into_owned();

        let logs = Arc::new(Mutex::new(Vec::new()));
        let kept = logs.clone();
        let models = Models { prompt_log: Some(Arc::new(move |line: &str| kept.lock().unwrap().push(line.to_string()))), ..Default::default() };
        let mut description = case["model"].clone();
        description["title"] = "Title".into();
        description["apiBase"] = server.url(&format!("/{}", description["base"].as_str().unwrap_or("v1/"))).into();
        let model = models.from_description(describe(description), "id").unwrap();
        let options: CompletionOptions = serde_json::from_value(case["options"].clone()).unwrap_or_default();
        let cancel = CancellationToken::new();

        let (mut items, mut log, mut error) = (Vec::new(), None, None);
        if let Some(prompt) = case["prompt"].as_str() {
            match model.stream_complete(prompt.into(), cancel, options).await {
                Err(failure) => error = Some(failure),
                Ok(mut stream) => {
                    while let Some(item) = stream.next().await {
                        match item {
                            Ok(TextStreamItem::Chunk(text)) => items.push(Value::from(text)),
                            Ok(TextStreamItem::Done(done)) => log = Some(done),
                            Err(failure) => error = Some(failure),
                        }
                    }
                }
            }
        } else {
            match model.stream_chat(serde_json::from_value(case["messages"].clone()).unwrap(), cancel, options).await {
                Err(failure) => error = Some(failure),
                Ok(mut stream) => {
                    while let Some(item) = stream.next().await {
                        match item {
                            Ok(ChatStreamItem::Chunk(message)) => items.push(plain(&message)),
                            Ok(ChatStreamItem::Done(done)) => log = Some(done),
                            Err(failure) => error = Some(failure),
                        }
                    }
                }
            }
        }

        let sent = server.all();
        let expected = case["sent"].as_array().unwrap();
        assert_eq!(sent.len(), expected.len(), "{name}: requests");
        for (sent, expected) in sent.iter().zip(expected) {
            assert_eq!((sent.method.as_str(), sent.path.as_str()), (expected["method"].as_str().unwrap(), expected["path"].as_str().unwrap()), "{name}");
            assert_eq!(clean(&sent.body), expected["body"].as_str().unwrap(), "{name}: body of {}", sent.path);
            for header in HEADERS {
                // The TypeScript version could send a header twice; the last one was the user's.
                let expected = expected["headers"][header].as_str().and_then(|value| value.split(", ").last());
                assert_eq!(sent.headers(header), Vec::from_iter(expected), "{name}: header {header} of {}", sent.path);
            }
        }
        // The number in an invented id counts the calls of the process.
        let numbered = |items: &Value| re!(r"call_text_\d+").replace_all(&items.to_string(), "call_text_N").into_owned();
        assert_eq!(numbered(&items.into()), numbered(&case["items"]), "{name}: answer");
        assert_eq!(error.map(|error| clean(&error.to_string())), case["error"].as_str().map(str::to_string), "{name}: error");
        assert_eq!(log.map(|log| plain(&log)), case.get("log").cloned(), "{name}: prompt log");
        let logs: Vec<String> = logs
            .lock()
            .unwrap()
            .iter()
            .map(|line| line.split_once("\n##### Prompt #####\n").map_or(line.clone(), |(_, prompt)| format!("PROMPT {prompt}")))
            .collect();
        assert_eq!(Value::from(logs), case["logs"], "{name}: log");
        assert_eq!(Some(model.context_length()), case["contextLength"].as_u64(), "{name}: context");
    }
}

/// The log holds the prompt, the answer and the names of the headers, and no key from any of them.
#[tokio::test]
async fn the_prompt_log_holds_no_keys() {
    let secret = |name: &str| format!("fake-{name}-0123456789");
    let answer = format!("Use API_KEY={} then.", secret("answer"));
    let server = Server::start(move |_| Reply::events(&[json!({"choices": [{"delta": {"content": answer}}]})])).await;
    let logs = Arc::new(Mutex::new(String::new()));
    let kept = logs.clone();
    let models = Models { prompt_log: Some(Arc::new(move |line: &str| *kept.lock().unwrap() += line)), ..Default::default() };
    let description = json!({"title": "T", "provider": "openai", "model": "gpt-4.1", "apiBase": server.url("/v1/"), "apiKey": secret("api"),
    "requestOptions": {
        "headers": {"Authorization": secret("authorization"), "X-Team": secret("team"), "cf": "short", "Content-Type": "application/json"},
        "noProxy": ["127.0.0.1"], "proxy": format!("http://{}:{}@proxy.test:8080", secret("user"), secret("password")),
        "extraBodyProperties": {"api_key": secret("body"), "top_k": 7},
    }});
    let model = models.from_description(describe(description), "id").unwrap();
    let prompt = ChatMessage::user(format!("Why does DB_PASSWORD={} not work?", secret("prompt")));
    let mut stream = model.stream_chat(vec![prompt], CancellationToken::new(), CompletionOptions::default()).await.unwrap();
    while let Some(item) = stream.next().await {
        item.unwrap();
    }
    let log = logs.lock().unwrap().clone();
    assert!(!log.contains("fake-") && !log.contains("short"), "{log}");
    for kept in ["\"Authorization\"", "\"X-Team\"", "\"cf\"", "\"Content-Type\": \"application/json\"", "proxy.test:8080", "\"top_k\": 7"] {
        assert!(log.contains(kept), "{kept}: {log}");
    }
    assert!(log.contains("Why does DB_PASSWORD=[REDACTED] not work?") && log.contains("Completion:\nUse API_KEY=[REDACTED] then."), "{log}");
}

/// An address may hold a key, and the error goes to the chat and to the log.
#[tokio::test]
async fn an_error_names_the_address_without_its_key() {
    let (http, cancel) = (Http::new(None), CancellationToken::new());
    let ask = |url: &str| http.send(Request::get(url), &cancel);
    let unreachable = ask("http://127.0.0.1:1/v1?key=fake-key-0123456789").await.unwrap_err();
    assert!(unreachable.to_string().contains("/v1?key=[REDACTED] failed"), "{unreachable}");
    let invalid = ask("no-url?key=fake-key-0123456789").await.unwrap_err();
    assert_eq!(invalid.to_string(), "Invalid URL: no-url?key=[REDACTED]");
}

#[test]
fn a_description_becomes_a_model() {
    let models = Models::default();
    let build = |value: Value| models.from_description(describe(value), "id").unwrap();
    for provider in ["openai", "anthropic", "knoxchat", "openrouter", "mock", "test"] {
        let model = build(json!({"title": "", "provider": provider, "model": "test-model", "apiKey": "k"}));
        assert_eq!((model.provider(), model.title(), model.unique_id()), (provider, provider, "id"));
        assert_eq!(model.supports_prefill(), provider == "anthropic");
        assert_eq!(model.context_length(), DEFAULT_CONTEXT_LENGTH);
    }
    for (provider, base, expected) in [
        ("knoxchat", None, "https://api.knoxos.com/v1/"),
        ("knoxchat", Some("https://api.knoxstudio.ai/v1/"), "https://api.knoxos.com/v1/"),
        ("knoxchat", Some("https://api.knox.chat/v1/"), "https://api.knoxos.com/v1/"),
        ("knoxchat", Some("http://localhost:4000/v1/"), "http://localhost:4000/v1/"),
        ("openai", Some("http://127.0.0.1:11434/v1"), "http://127.0.0.1:11434/v1/"),
        ("openrouter", None, "https://openrouter.ai/api/v1/"),
        ("anthropic", Some(""), "https://api.anthropic.com/v1/"),
    ] {
        let model = build(json!({"title": "", "provider": provider, "model": "", "apiBase": base}));
        assert_eq!(model.description().api_base.as_deref(), Some(expected));
        assert_eq!(model.description().model, DEFAULT_MODEL);
    }
    let unknown = models.from_description(describe(json!({"title": "", "provider": "not-a-provider", "model": "m"})), "id").err().unwrap();
    assert!(unknown.to_string().contains("Unknown LLM provider type \"not-a-provider\""), "{unknown}");
}

#[test]
fn the_key_of_the_session_is_used_when_the_config_has_none() {
    let models = Models::default();
    models.keys.openrouter.set(Some("session-key"));
    let key = |api_key: Value| {
        let description = describe(json!({"title": "", "provider": "openrouter", "model": "m", "apiKey": api_key}));
        models.from_description(description, "id").unwrap().description().api_key.clone()
    };
    assert_eq!((key(Value::Null).as_deref(), key("own".into()).as_deref()), (Some("session-key"), Some("own")));
}

#[test]
fn legacy_completions_can_be_turned_off() {
    let supports = |provider: &str, env: Value| {
        let description = describe(json!({"title": "", "provider": provider, "model": "m", "env": env}));
        Models::default().from_description(description, "id").unwrap().supports_completions()
    };
    assert!(supports("openai", json!({})) && supports("knoxchat", json!({"useLegacyCompletionsEndpoint": false})));
    assert!(!supports("openai", json!({"useLegacyCompletionsEndpoint": false})));
}

/// The old reasoning models. The adapter of the TypeScript version lost their token limit.
#[tokio::test]
async fn the_o_series_has_its_own_rules() {
    let server = Server::start(|request| match request.method.as_str() {
        "GET" => Reply::status(404, ""),
        _ => Reply::json(json!({"choices": [{"message": {"content": "ok"}}]})),
    })
    .await;
    let model = openai(&server);
    let ask = |name: &'static str| json!({"model": name, "maxTokens": 9, "stream": name != "openai/o3"});
    for name in ["o1", "openai/o3"] {
        let messages = vec![ChatMessage::system("rules"), ChatMessage::user("hi")];
        assert_eq!(answer(&model, messages, ask(name)).await.unwrap(), ChatMessage::assistant("ok"));
        let body = server.last().json();
        let roles: Vec<&str> = body["messages"].as_array().unwrap().iter().map(|message| message["role"].as_str().unwrap()).collect();
        assert_eq!((roles, &body["max_completion_tokens"], body.get("max_tokens"), &body["stream"]), (vec!["user", "user"], &json!(9), None, &json!(false)));
    }
}

/// Turned off, a search must not start because the model knows only the options of a search.
#[tokio::test]
async fn no_web_search_unless_asked_for() {
    let server = Server::start(|request| match request.method.as_str() {
        "GET" => Reply::json(json!({"data": [{"id": "m", "supported_parameters": ["web_search_options"]}]})),
        _ => Reply::events(&[text("ok")]),
    })
    .await;
    let model = openai(&server);
    for (wanted, sent) in [(false, false), (true, true)] {
        answer(&model, chat(), json!({"webSearch": wanted})).await.unwrap();
        let body = server.last().json();
        assert_eq!((body.get("web_search_options").is_some(), body.get("web_search")), (sent, None));
    }
}

#[tokio::test]
async fn openai_takes_four_stop_words() {
    let description = json!({"title": "", "provider": "openai", "model": "m", "apiKey": "k"});
    let model = Models::default().from_description(describe(description), "id").unwrap();
    let body = body::chat_body(chat(), &CompletionOptions { stop: Some(["a", "b", "c", "d", "e"].map(String::from).into()), ..Default::default() }).unwrap();
    assert_eq!(model.0.finalize(body, None)["stop"], json!(["a", "b", "c", "d"]));
}

#[tokio::test]
async fn a_chat_is_tried_three_times() {
    let server = Server::start(|request| match request.method.as_str() {
        "GET" => Reply::status(404, ""),
        _ => Reply::status(429, r#"{"error": {"message": "slow down", "code": "rate"}}"#).with_header("retry-after-ms", "1"),
    })
    .await;
    let error = answer(&openai(&server), chat(), json!({})).await.unwrap_err();
    let error = error.downcast_ref::<LlmError>().unwrap();
    assert_eq!((error.message.as_str(), error.status, error.code.as_deref()), ("429 slow down", Some(429), Some("rate")));
    assert_eq!(server.count(), 4);
}

#[tokio::test]
async fn a_failure_before_the_answer_is_tried_again() {
    let calls = Mutex::new(0);
    let server = Server::start(move |request| {
        if request.method == "GET" {
            return Reply::status(404, "");
        }
        let mut calls = calls.lock().unwrap();
        *calls += 1;
        if *calls == 1 { Reply::status(503, "").with_header("retry-after-ms", "1") } else { Reply::events(&[text("ok")]) }
    })
    .await;
    assert_eq!(answer(&openai(&server), chat(), json!({})).await.unwrap(), ChatMessage::assistant("ok"));
}

#[tokio::test]
async fn cancelling_closes_the_connection() {
    let server = Server::start(|request| match (request.method.as_str(), request.body.contains("hang")) {
        ("GET", _) => Reply::status(404, ""),
        (_, true) => Reply::Hang,
        _ => Reply::sse_open(format!("data: {}\n\n", text("partial"))),
    })
    .await;
    let model = openai(&server);

    let cancel = CancellationToken::new();
    let early = model.stream_chat(vec![ChatMessage::user("hang")], cancel.clone(), CompletionOptions::default());
    let (early, ()) = tokio::join!(early, async {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        cancel.cancel();
    });
    assert!(crate::is_cancelled(&early.err().unwrap()));
    server.wait_for_closed(1).await;

    // What has arrived is kept.
    let cancel = CancellationToken::new();
    let mut stream = model.stream_chat(chat(), cancel.clone(), CompletionOptions::default()).await.unwrap();
    assert!(matches!(stream.next().await, Some(Ok(ChatStreamItem::Chunk(_)))));
    cancel.cancel();
    let rest: Vec<ChatStreamItem> = stream.try_collect().await.unwrap();
    let [ChatStreamItem::Done(log)] = &rest[..] else { panic!("{rest:?}") };
    assert_eq!(log.completion, "partial");
    server.wait_for_closed(2).await;

    // So is a stream that nobody reads any more.
    let mut stream = model.stream_chat(chat(), CancellationToken::new(), CompletionOptions::default()).await.unwrap();
    stream.next().await.unwrap().unwrap();
    drop(stream);
    server.wait_for_closed(3).await;
}

fn anthropic(server: &Server, behavior: Value) -> Model {
    let description = json!({"title": "", "provider": "anthropic", "model": "claude-opus-5.5", "apiKey": "k", "apiBase": server.url("/v1"), "systemMessage": "be brief", "cacheBehavior": behavior});
    Models::default().from_description(describe(description), "id").unwrap()
}

/// The TypeScript version sent only the first system message, and only the rules when they were to be cached.
#[tokio::test]
async fn claude_gets_every_system_message() {
    let server = Server::start(|_| Reply::events(&[])).await;
    let messages = || vec![ChatMessage::system("stable"), ChatMessage::user("a"), ChatMessage::system("## Turn Context\nActive: a.rs"), ChatMessage::user("b")];
    answer(&anthropic(&server, json!({})), messages(), json!({})).await.unwrap();
    let plain = server.last().json()["system"].as_str().unwrap().to_string();
    assert!(plain.contains("stable") && plain.contains("be brief") && plain.contains("Active: a.rs"), "{plain}");

    answer(&anthropic(&server, json!({"cacheSystemMessage": true})), messages(), json!({})).await.unwrap();
    let request = server.last();
    let system = request.json()["system"].clone();
    assert_eq!(request.header("anthropic-beta"), Some("prompt-caching-2024-07-31"));
    assert_eq!((system.as_array().unwrap().len(), &system[0]["cache_control"]["type"], system[1].get("cache_control")), (2, &json!("ephemeral"), None));
    assert_eq!(system[1]["text"], "## Turn Context\nActive: a.rs");
}

/// The API takes no messages that end with an answer.
#[tokio::test]
async fn claude_reads_a_reason_to_go_on_as_the_last_message() {
    let server = Server::start(|_| Reply::events(&[])).await;
    let messages = vec![ChatMessage::user("a"), ChatMessage::assistant("Done."), ChatMessage::system("[Task plan] 1 of 2 steps still open.")];
    answer(&anthropic(&server, json!({})), messages, json!({})).await.unwrap();
    let sent = server.last().json();
    assert_eq!(sent["messages"][2], json!({"role": "user", "content": "[Task plan] 1 of 2 steps still open."}));
    assert_eq!(sent["system"], "be brief", "it is not said twice");
}

/// They answer with an error to what older models take.
#[tokio::test]
async fn claude_since_4_7_gets_only_what_it_takes() {
    let server = Server::start(|_| Reply::events(&[])).await;
    let thought = json!({"role": "thinking", "content": "Hm.", "signature": "s"});
    let messages = json!([{"role": "user", "content": "a"}, thought, {"role": "assistant", "content": "b"}, {"role": "user", "content": "c"}]);
    let options = json!({"temperature": 0.1, "topP": 0.9, "topK": 5, "reasoning": true, "reasoningBudgetTokens": 2048, "reasoningEffort": "xhigh",
        "toolChoice": {"type": "function", "function": {"name": "f"}}});
    let ask = async |model: &str, options: Value| {
        let mut options = options;
        options["model"] = model.into();
        answer(&anthropic(&server, json!({})), serde_json::from_value(messages.clone()).unwrap(), options).await.unwrap();
        server.last().json()
    };
    let new = ask("claude-opus-5-5", options.clone()).await;
    for refused in ["temperature", "top_p", "top_k", "tool_choice"] {
        assert_eq!(new.get(refused), None, "{refused}");
    }
    assert_eq!((&new["thinking"], &new["output_config"]), (&json!({"type": "adaptive", "display": "summarized"}), &json!({"effort": "xhigh"})));
    assert_eq!(new["messages"].as_array().unwrap().len(), 3, "without the thought");

    let old = ask("claude-haiku-4-5", options).await;
    assert_eq!((&old["temperature"], &old["thinking"]), (&json!(0.1), &json!({"type": "enabled", "budget_tokens": 2048})));
    assert_eq!((old["tool_choice"]["name"].as_str(), old["messages"].as_array().unwrap().len(), old.get("output_config")), (Some("f"), 4, None));

    let suggestion = ask("claude-haiku-5-5", json!({"maxTokens": 128})).await;
    assert_eq!((&suggestion["output_config"], suggestion.get("thinking")), (&json!({"effort": "low"}), None));
}

/// One broken call must not make every later request of a chat fail.
#[tokio::test]
async fn claude_gets_an_object_for_broken_arguments() {
    let server = Server::start(|_| Reply::events(&[])).await;
    let call = json!({"id": "c1", "type": "function", "function": {"name": "builtin_glob", "arguments": "{\"pattern\": \"*"}});
    let messages = json!([{"role": "user", "content": "a"}, {"role": "assistant", "content": "", "toolCalls": [call]}, {"role": "tool", "toolCallId": "c1", "content": "bad arguments"}]);
    answer(&anthropic(&server, json!({})), serde_json::from_value(messages).unwrap(), json!({})).await.unwrap();
    let sent = server.last().json()["messages"].clone();
    assert_eq!(sent[1]["content"], json!([{"type": "tool_use", "id": "c1", "name": "builtin_glob", "input": {}}]));
    assert_eq!(sent[2]["content"][0]["tool_use_id"], "c1");
}

#[test]
fn a_missing_endpoint_says_what_to_check() {
    let message = |url: &str, text: &str| match explain(404, url, text.into()) {
        Explained::Whole(message) => format!("whole: {message}"),
        Explained::Text(message) => message,
    };
    assert_eq!(message("http://127.0.0.1:11434/api/chat", r#"{"error": "model \"x\" not found"}"#), "whole: The model \"x\" was not found.");
    assert_eq!(message("http://h/chat", "no /api/chat here"), "The /api/chat endpoint was not found.");
    assert!(message("http://h/chat", "nope").contains("add '/v1' to the end"));
    assert!(message("https://api.openai.com/v1/chat/completions", "nope").contains("pre-paid credits"));
    assert_eq!(message("http://h/v1/chat/completions", "nope"), "nope");
}

#[tokio::test]
async fn models_of_a_server() {
    let server = Server::start(|_| Reply::json(json!({"data": [{"id": "a"}, {"id": "b"}]}))).await;
    assert_eq!(openai(&server).list_models().await.unwrap(), ["a", "b"]);
    assert_eq!((server.last().path.as_str(), server.last().header("authorization")), ("/v1/models", Some("Bearer k")));
}

#[test]
fn stop_words_and_tools_add_up() {
    let options = |value: Value| serde_json::from_value::<CompletionOptions>(value).unwrap();
    let merged = merge(options(json!({"stop": ["a"], "temperature": 1, "model": "m"})), options(json!({"stop": ["b"], "temperature": 0, "log": false})));
    assert_eq!(merged, options(json!({"stop": ["a", "b"], "temperature": 0, "model": "m"})));
}

#[tokio::test]
async fn a_local_server_needs_no_key() {
    let server = Server::start(|_| Reply::events(&[text("ok")])).await;
    let description = json!({"title": "", "provider": "openai", "model": "llama3", "apiBase": server.url("/v1")});
    let model = Models::default().from_description(describe(description), "id").unwrap();
    answer(&model, chat(), json!({})).await.unwrap();
    assert!(server.all().iter().all(|request| request.header("authorization").is_none()));
}
