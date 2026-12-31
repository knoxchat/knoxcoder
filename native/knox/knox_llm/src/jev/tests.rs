// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `fixtures/jev.json` has what the TypeScript asked and concluded for the same inputs and answers. Requests are compared by the
//! hash of their body.

use super::answer::Answers;
use super::guardrail::Side;
use super::*;
use crate::testing::{Received, Reply, Server};
use knox_config::agent_profile::WorkspaceHints;
use knox_types::{AgentProfile, CancellationToken, ChatMessage, ChatRole, CompletionOptions};
use serde_json::json;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicUsize, Ordering};

static FIXTURE: LazyLock<Value> = LazyLock::new(|| serde_json::from_str(include_str!("../../fixtures/jev.json")).unwrap());

fn cases(name: &str) -> &'static [Value] {
    FIXTURE[name].as_array().unwrap()
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

/// As JavaScript prints it, where 1 and 1.0 are the same.
fn js_text(value: &impl serde::Serialize) -> String {
    js::stringify(value).unwrap()
}

fn config(value: Value) -> JevConfig {
    serde_json::from_value(value).unwrap()
}

async fn jev_at(server: &Server, settings: Value) -> Jev {
    let jev = Jev::with_origin(SessionKeys::default(), Some(server.url("")));
    let mut all = json!({ "enabled": true, "apiKey": "k" });
    all.as_object_mut().unwrap().extend(settings.as_object().unwrap().clone());
    jev.configure(Some(&config(all)), &[]);
    jev
}

/// Jev at a server that gives one reply after the other. `null` is a failure.
async fn scripted(replies: &Value, settings: Value) -> (Jev, Server) {
    let (replies, next) = (replies.as_array().unwrap().clone(), AtomicUsize::new(0));
    let server = Server::start(move |_| match replies.get(next.fetch_add(1, Ordering::SeqCst)) {
        Some(answers) if !answers.is_null() => Reply::json(json!({ "model": "m", "answers": answers })),
        _ => Reply::status(400, "down"),
    })
    .await;
    (jev_at(&server, settings).await, server)
}

fn assert_sent(server: &Server, case: &Value) {
    let sent: Vec<String> = server.all().iter().map(|request| knox_util::crypto::sha256_hex(request.body.as_bytes())).collect();
    assert_eq!(json!(sent), case["sent"], "{}", server.all().iter().map(|request| request.body.as_str()).collect::<Vec<_>>().join("\n"));
}

fn hints(value: &Value) -> WorkspaceHints {
    WorkspaceHints { systems: value["systems"] == true, cargo: value["cargo"] == true }
}

fn skills(roster: &Value) -> Vec<Skill<'_>> {
    roster
        .as_array()
        .unwrap()
        .iter()
        .map(|skill| Skill { name: text(skill, "name"), description: text(skill, "description"), content: text(skill, "content") })
        .collect()
}

fn recent() -> Vec<(ChatRole, String)> {
    let long = format!("ok {}", "y".repeat(700));
    let turns = [
        (ChatRole::User, "one"),
        (ChatRole::Assistant, "  "),
        (ChatRole::User, "two  \n words"),
        (ChatRole::Assistant, &long),
        (ChatRole::User, "three"),
        (ChatRole::Assistant, "done"),
    ];
    turns.map(|(role, text)| (role, text.to_string())).into()
}

#[tokio::test]
async fn turns() {
    let none = CancellationToken::new();
    for case in cases("turns") {
        let settings = if case["model"].is_string() { json!({ "model": case["model"], "apiKey": "sk-or-x" }) } else { json!({}) };
        let (jev, server) = scripted(&case["replies"], settings).await;
        let skills = skills(&cases("rosters")[case["skills"].as_u64().unwrap() as usize]);
        let turn = Turn {
            user_message: text(case, "userMessage").into(),
            recent: if case["recent"] == true { recent() } else { Vec::new() },
            images: serde_json::from_value(case.get("images").cloned().unwrap_or(json!([]))).unwrap(),
            has_context: case["hasContext"] == true,
            skills: &skills,
            auto_profile: (case["agentProfileSetting"] == "auto").then(|| hints(&case["workspaceHints"])),
        };
        let judged = jev.judge_turn(&turn, &none).await.unwrap();
        assert_sent(&server, case);
        let pick = if let SkillAdvice::Use(name) = &judged.skill { Some(name.as_str()) } else { None };
        assert_eq!((pick, judged.skill == SkillAdvice::NoneFits), (case["pick"].as_str(), case["quiet"] == true), "{case}");
        let guardrail_hint = Some(text(case, "guardrail")).filter(|hint| !hint.is_empty());
        let expected_hints: Vec<&str> = (case["clarify"] == true).then_some(CLARIFY_HINT).into_iter().chain(guardrail_hint).collect();
        assert_eq!(judged.hints().collect::<Vec<_>>(), expected_hints);
        assert_eq!(js_text(&prompt_log(Some(&judged), pick, None)), js_text(&case["log"]), "{case}");
    }
}

#[tokio::test]
async fn guardrails() {
    for case in cases("guardrails") {
        let judged = if case["result"]["side"] == "output" {
            let (jev, server) = scripted(&json!([case["answers"]]), json!({})).await;
            let judged = jev.screen_answer("  sure, here ", &"x".repeat(2500), &CancellationToken::new()).await.unwrap();
            assert_sent(&server, case);
            judged
        } else {
            Guardrail::new(&Answers::parse(&json!({ "answers": case["answers"] }).to_string()).unwrap(), Side::Input)
        };
        assert_eq!(js_text(&judged), js_text(&case["result"]));
        assert_eq!(judged.hint().unwrap_or_default(), text(case, "hint"));
        assert_eq!(judged.warning().unwrap_or_default(), text(case, "warning"));
    }
}

fn messages(value: &Value) -> Vec<ChatMessage> {
    serde_json::from_value(value.clone()).unwrap()
}

#[tokio::test]
async fn citations() {
    for case in cases("citations") {
        // The screening of the answer runs at the same time, so it gets answers of its own.
        let (answers, next) = (case["replies"][0].clone(), AtomicUsize::new(0));
        let server = Server::start(move |request: &Received| {
            let screening = request.json()["questions"].get("leaked_secrets").is_some();
            match (screening, next.load(Ordering::SeqCst)) {
                (true, _) => Reply::json(json!({ "answers": {} })),
                (false, 0) if !answers.is_null() => {
                    next.fetch_add(1, Ordering::SeqCst);
                    Reply::json(json!({ "answers": answers }))
                }
                _ => Reply::status(400, ""),
            }
        })
        .await;
        let jev = jev_at(&server, json!({})).await;
        let review =
            jev.review(&messages(&cases("sources")[case["messages"].as_u64().unwrap() as usize]), text(case, "completion"), &CancellationToken::new()).await;
        let review = review.unwrap();
        let sent: Vec<String> = server
            .all()
            .iter()
            .filter(|request| !request.body.contains("leaked_secrets"))
            .map(|request| knox_util::crypto::sha256_hex(request.body.as_bytes()))
            .collect();
        assert_eq!(json!(sent), case["sent"], "{case}");
        assert_eq!(js_text(&review.citations), js_text(&case["log"]), "{case}");
        assert_eq!(review.warning().unwrap_or_default(), text(case, "warning"));
    }
}

#[tokio::test]
async fn profiles() {
    for case in cases("profiles") {
        let (jev, server) = scripted(&case["replies"], json!({})).await;
        let profile = jev.confirm_auto_profile(hints(&case["workspaceHints"]), "Fix it", &CancellationToken::new()).await.unwrap();
        assert_sent(&server, case);
        assert_eq!(json!(profile), case["profile"], "{case}");
    }
}

fn steps(value: &Value) -> Vec<Step> {
    let step =
        |step: &Value| Step { name: text(step, "name").into(), args: step.get("args").cloned(), ok: step["ok"] != false, output: text(step, "output").into() };
    value.as_array().unwrap().iter().map(step).collect()
}

#[tokio::test]
async fn repeated_strategies() {
    for case in cases("loops") {
        let (jev, server) = scripted(&case["replies"], json!({})).await;
        let hit = jev.repeated_strategy(&steps(&case["calls"]), " find it ", &CancellationToken::new()).await.unwrap();
        assert_sent(&server, case);
        let hit = hit.map(
            |hit| json!({ "kind": "same_strategy", "threshold": hit.threshold, "count": hit.count, "fingerprint": hit.fingerprint, "toolName": hit.tool_name }),
        );
        assert_eq!(json!(hit), case["hit"], "{case}");
    }
}

#[tokio::test]
async fn relevance_of_old_messages() {
    for case in cases("relevance") {
        let (jev, server) = scripted(&case["replies"], json!({})).await;
        let texts: Vec<(&str, &str)> = case["texts"].as_array().unwrap().iter().map(|text| ("user", text.as_str().unwrap())).collect();
        let scores = jev.relevance(" go on ", &texts, &CancellationToken::new()).await.unwrap();
        assert_sent(&server, case);
        let blended: Vec<f64> = scores.into_iter().map(|score| score.map_or(0.0, |score| blend_relevance(0.0, score))).collect();
        assert_eq!(js_text(&blended), js_text(&case["blended"]));
    }
}

#[tokio::test]
async fn traces() {
    for case in cases("traces") {
        let (jev, server) = scripted(&case["replies"], json!({})).await;
        let input = &case["input"];
        let steps = steps(&input["steps"]);
        let trace =
            Trace { user_message: text(input, "userMessage"), steps: &steps, stopped_reason: "completed", summary: text(input, "summary"), oracle_summary: "" };
        let score = jev.score_trace(&trace, &CancellationToken::new()).await.unwrap();
        assert_sent(&server, case);
        assert_eq!(js_text(&score), js_text(&case["result"]));
    }
}

#[test]
fn configs() {
    let keys = SessionKeys::default();
    let jev = Jev::new(keys.clone());
    for case in cases("configs") {
        let models: Vec<ModelDescription> = case["models"]
            .as_array()
            .unwrap()
            .iter()
            .map(|model| {
                let mut model = model.clone();
                model["title"] = "t".into();
                model["model"] = "m".into();
                serde_json::from_value(model).unwrap()
            })
            .collect();
        jev.configure(Some(&config(case["config"].clone())), &models.iter().collect::<Vec<_>>());
        // The sign-in comes after the config was read, and counts all the same.
        keys.knoxchat.set(case["live"][0].as_str());
        keys.openrouter.set(case["live"][1].as_str());
        let runtime = jev.runtime();
        let found = json!({
            "enabled": runtime.enabled,
            "model": runtime.model,
            "timeoutMs": runtime.timeout.as_millis() as u64,
            "failOpen": runtime.fail_open,
            "apiKey": runtime.key.unwrap_or_default(),
            "provider": runtime.provider.name(),
        });
        for (key, value) in found.as_object().unwrap() {
            assert_eq!(value, &case[key], "{key} of {case}");
        }
    }
    for case in cases("bases") {
        jev.configure(Some(&config(json!({ "enabled": true, "apiKey": "k", "baseUrl": case["baseUrl"] }))), &[]);
        assert_eq!(jev.runtime().provider.name(), text(case, "provider"), "{case}");
    }
    jev.configure(None, &[]);
    assert!(!jev.runtime().enabled);
}

#[test]
fn model_names() {
    for case in cases("modelIds") {
        for provider in [Provider::KnoxChat, Provider::OpenRouter] {
            assert_eq!(provider.model(text(case, "id")), text(case, provider.name()), "{case}");
        }
        assert_eq!(json!(config::is_gemini(text(case, "id"))), case["gemini"], "{case}");
    }
    for case in cases("images") {
        assert_eq!(
            json!([turn::accepts_image(js::trim(text(case, "url")), false), turn::accepts_image(js::trim(text(case, "url")), true)]),
            json!([case["jev"], case["gemini"]])
        );
    }
}

#[test]
fn texts() {
    for case in cases("texts") {
        let message = text(case, "text");
        assert_eq!(json!(turn::is_cjk_heavy(message)), case["cjk"], "{message}");
        let heuristic = [false, true].map(|has_context| turn::heuristic_route(message, has_context));
        assert_eq!(js_text(&heuristic), js_text(&case["heuristic"]), "{message}");
    }
    for case in cases("denials") {
        assert_eq!(omit_tool_denials(text(case, "text")), text(case, "kept"));
    }
}

#[tokio::test]
async fn answers_and_errors() {
    for case in cases("answers") {
        let (status, body) = (case["status"].as_u64().unwrap() as u16, text(case, "text").to_string());
        let server = Server::start(move |_| Reply::status(status, body.clone())).await;
        let jev = jev_at(&server, json!({ "failOpen": false, "apiKey": if case["provider"] == "openrouter" { "sk-or-x" } else { "k" } })).await;
        let runtime = jev.runtime();
        let answers = jev.ask(&runtime, Purpose::Unspecified, json!("x"), questions::questions(&["route"]), None, &CancellationToken::new()).await;
        match answers {
            Err(error) => assert_eq!(error.to_string(), text(case, "error"), "{case}"),
            Ok(answers) => {
                for (key, answer) in answers.0 {
                    let answer = match answer {
                        answer::Answer::Noul(noul) => json!({ "type": "noul", "noul": noul }),
                        answer::Answer::Choice { choice, confidence, probabilities: Some(probabilities) } => {
                            json!({ "type": "choice", "choice": choice, "confidence": confidence, "probabilities": probabilities })
                        }
                        answer::Answer::Choice { choice, confidence, probabilities: None } => {
                            json!({ "type": "choice", "choice": choice, "confidence": confidence })
                        }
                        answer::Answer::Score { score, confidence } => json!({ "type": "score", "score": score, "confidence": confidence }),
                    };
                    assert_eq!(js_text(&answer), js_text(&case["result"][&key]), "{key} of {case}");
                }
            }
        }
    }
}

#[tokio::test]
async fn the_request() {
    let answers = json!([{ "profile": { "type": "choice", "choice": "rust", "confidence": 0.9 } }]);
    for (key, model, agent) in [("k", "jev-1.13.0", "KnoxStudio"), ("sk-or-x", "typesafe/jev-1.14", "KnoxCoder")] {
        let (jev, server) = scripted(&answers, json!({ "apiKey": key })).await;
        jev.confirm_auto_profile(WorkspaceHints::default(), "Fix it", &CancellationToken::new()).await.unwrap();
        let request = server.last();
        assert_eq!((request.method.as_str(), request.path.as_str()), ("POST", "/v1/systemone"));
        assert_eq!(request.headers("authorization"), [format!("Bearer {key}")]);
        assert_eq!((request.headers("content-type"), request.headers("user-agent")), (vec!["application/json"], vec![agent]));
        assert_eq!(request.header("x-openrouter-title"), (agent == "KnoxCoder").then_some("KnoxCoder"));
        assert_eq!(request.json()["model"], model);
    }
    assert_eq!([Provider::KnoxChat, Provider::OpenRouter].map(Provider::origin), ["https://api.knoxos.com", "https://openrouter.ai/api"]);
}

async fn profile(jev: &Jev, cancel: &CancellationToken) -> String {
    jev.confirm_auto_profile(WorkspaceHints::default(), "Fix it", cancel).await.map_or_else(|error| error.to_string(), |profile| format!("{profile:?}"))
}

#[tokio::test]
async fn passing_errors_are_tried_again() {
    let good = json!({ "answers": { "profile": { "type": "choice", "choice": "rust", "confidence": 0.9 } } });
    for (status, requests, result) in [(429, 3, "Rust"), (529, 3, "Rust"), (500, 3, "Rust"), (401, 1, "Jev HTTP 401: invalid or missing Knox API key. no")] {
        let (count, good) = (AtomicUsize::new(0), good.clone());
        let server = Server::start(move |_| match count.fetch_add(1, Ordering::SeqCst) {
            0 | 1 => Reply::status(status, "no").with_header("retry-after-ms", "1"),
            _ => Reply::json(&good),
        })
        .await;
        let jev = jev_at(&server, json!({ "failOpen": false })).await;
        assert_eq!(profile(&jev, &CancellationToken::new()).await, result);
        assert_eq!(server.count(), requests);
    }
    let server = Server::start(|_| Reply::status(503, "").with_header("retry-after-ms", "1")).await;
    let jev = jev_at(&server, json!({ "failOpen": false })).await;
    assert_eq!(profile(&jev, &CancellationToken::new()).await, "Jev HTTP 503: request failed");
    assert_eq!(server.count(), 3);
}

#[tokio::test]
async fn rests_after_three_failures() {
    let server = Server::start(|request: &Received| {
        if request.body.contains("hang") {
            Reply::Hang
        } else {
            Reply::json(json!({ "answers": { "profile": { "type": "choice", "choice": "rust", "confidence": 0.9 } } }))
        }
    })
    .await;
    let jev = jev_at(&server, json!({ "failOpen": false, "timeoutMs": 60 })).await;
    let events = Arc::new(Mutex::new(Vec::new()));
    let seen = events.clone();
    jev.observe(move |event| lock(&seen).push(if let Event::Asked(entry) = event { format!("{:?}", entry.outcome) } else { format!("{event:?}") }));
    let ask = async |message: &str| {
        let cancel = CancellationToken::new();
        jev.confirm_auto_profile(WorkspaceHints::default(), message, &cancel).await.map_or_else(|error| error.to_string(), |profile| format!("{profile:?}"))
    };
    let start = clock::now_ms();
    clock::set_for_test(Some(start));
    assert_eq!(ask("hang").await, "Jev exceeded 60ms budget");
    assert_eq!(ask("hang").await, "Jev exceeded 60ms budget");
    assert_eq!(ask("fine").await, "Rust", "a success starts the count again");
    assert_eq!(jev.activity().failures, 0);

    // The user stopping the turn says nothing about the network.
    let cancel = CancellationToken::new();
    let (stopped, ()) = tokio::join!(jev.confirm_auto_profile(WorkspaceHints::default(), "hang", &cancel), async {
        tokio::time::sleep(Duration::from_millis(20)).await;
        cancel.cancel();
    });
    assert!(crate::is_cancelled(&stopped.unwrap_err()));
    assert_eq!(jev.activity().failures, 0);

    for _ in 0..3 {
        ask("hang").await;
    }
    let requests = server.count();
    clock::set_for_test(Some(start + 1_500));
    assert_eq!(ask("fine").await, "Jev skipped: circuit open for 299s more");
    assert_eq!(server.count(), requests);
    assert_eq!(jev.activity(), Activity { in_flight: 0, resting_until: start + 300_000, failures: 0, last_call_at: Some(start) });
    clock::set_for_test(Some(start + 300_000));
    assert_eq!(ask("fine").await, "Rust");
    clock::set_for_test(None);

    let log = jev.log();
    let outcomes: Vec<Outcome> = log.iter().map(|entry| entry.outcome).collect();
    use Outcome::{Ok as Fine, Skipped, Timeout};
    assert_eq!(outcomes, [Timeout, Timeout, Fine, Timeout, Timeout, Timeout, Timeout, Skipped, Fine]);
    assert_eq!(
        log[7].to_string(),
        format!("{} skipped unspecified 0ms [profile,difficulty] jev-1.13.0 circuit open for 299s more", js::iso_string(start + 1_500))
    );
    assert_eq!(lock(&events)[..3], ["Activity", "Timeout", "Activity"].map(String::from));
}

#[tokio::test]
async fn a_failure_falls_back_to_the_heuristics() {
    let turn = Turn { user_message: "What does it do?".into(), auto_profile: Some(WorkspaceHints { systems: true, cargo: true }), ..Turn::default() };
    let (jev, server) = scripted(&json!([null, {}]), json!({})).await;
    for _ in 0..2 {
        let judged = jev.judge_turn(&turn, &CancellationToken::new()).await.unwrap();
        assert_eq!((judged.source, judged.route, judged.profile), (Source::Heuristic, Route::ViewRead, Some(AgentProfile::Systems)));
    }
    assert_eq!(server.count(), 2);

    let (jev, _server) = scripted(&json!([null, {}]), json!({ "failOpen": false })).await;
    for expected in ["Jev HTTP 400: down", "Jev turn is missing route"] {
        assert_eq!(jev.judge_turn(&turn, &CancellationToken::new()).await.unwrap_err().to_string(), expected);
    }

    // Off, or on without a key: nothing is sent.
    for settings in [json!({ "enabled": false }), json!({ "apiKey": "" })] {
        let (jev, server) = scripted(&json!([]), settings).await;
        assert_eq!(jev.judge_turn(&turn, &CancellationToken::new()).await.unwrap().source, Source::Heuristic);
        let steps = steps(&json!([{ "name": "a", "ok": false }, { "name": "a", "ok": false }, { "name": "a", "ok": false }]));
        assert_eq!(jev.repeated_strategy(&steps, "x", &CancellationToken::new()).await.unwrap(), None);
        assert_eq!(
            jev.review(&[ChatMessage::user("x")], "```a/b\nfn special() {}\n```", &CancellationToken::new()).await.unwrap().warning().is_some(),
            jev.runtime().enabled
        );
        assert_eq!(server.count(), 0);
    }
}

#[test]
fn a_turn_from_the_chat() {
    let image = json!({ "role": "user", "content": [{ "type": "text", "text": "see" }, { "type": "imageUrl", "imageUrl": { "url": "data:image/png;base64,a" } }, { "type": "text", "text": "this" }] });
    let chat = messages(&json!([{ "role": "system", "content": "s" }, { "role": "user", "content": "one" }, { "role": "assistant", "content": "two" }, image]));
    let turn = Turn::of_chat(&chat, false).unwrap();
    assert_eq!((turn.user_message.as_str(), turn.images.len(), turn.has_context), ("see this", 1, true));
    assert_eq!(turn.recent, [(ChatRole::User, "one".to_string()), (ChatRole::Assistant, "two".to_string())]);
    assert!(Turn::of_chat(&chat[..3], false).is_none());
    for (message, has_tools, has_context) in [("hi", false, false), ("hi", true, true), ("my FILE", false, true), ("code", false, true)] {
        assert_eq!(Turn::of_chat(&[ChatMessage::user(message)], has_tools).unwrap().has_context, has_context, "{message}");
    }
}

#[test]
fn what_a_route_changes() {
    let judged = |route| Judgment { route, ..Turn::of_chat(&[ChatMessage::user("x")], false).unwrap().heuristic() };
    let options = CompletionOptions { tools: Some(Vec::new()), reasoning_effort: Some("low".into()), ..CompletionOptions::default() };
    for (route, tools, effort) in [(Route::Chat, true, "low"), (Route::ViewRead, true, "low"), (Route::ChatHigh, true, "high"), (Route::Clarify, false, "low")]
    {
        let mut options = options.clone();
        judged(route).apply(&mut options);
        assert_eq!((options.tools.is_some(), options.reasoning_effort.as_deref()), (tools, Some(effort)), "{route:?}");
    }
    for (current, expected) in
        [(None, "high"), (Some(" Medium"), "high"), (Some("minimal"), "high"), (Some("none"), "none"), (Some("xhigh"), "xhigh"), (Some("max"), "max")]
    {
        assert_eq!(escalate_reasoning_effort(current), expected);
    }
}

/// Whatever is judged, no secret goes along, also none that the limit of a text cuts in two.
#[tokio::test]
async fn nothing_that_is_sent_has_a_secret() {
    let server = Server::start(|request: &Received| match request.json()["questions"].get("skill") {
        Some(_) => Reply::json(json!({ "answers": { "route": { "type": "choice", "choice": "chat", "confidence": 0.9 },
            "acts_on_user_system": { "type": "noul", "noul": 1.0 }, "skill": { "type": "choice", "choice": "deploy", "confidence": 0.9 } } })),
        None => Reply::json(json!({ "answers": {} })),
    })
    .await;
    let (jev, cancel) = (jev_at(&server, json!({ "timeoutMs": 8000 })).await, CancellationToken::new());
    let secret = "API_KEY=\"fake-secret-0123456789\"";
    // The limits of the texts lie between 240 and 8,000 characters. Each is reached in the middle of the value.
    let at = |limit: usize| format!("{} {secret} the rest", "x".repeat(limit - 16));
    let all: Vec<String> = [240, 400, 600, 700, 800, 1_500, 2_000, 4_000, 8_000].map(at).into_iter().chain([format!("Use {secret} here")]).collect();
    for text in &all {
        let skill = [Skill { name: "deploy", description: text, content: text }];
        let turn = Turn {
            user_message: text.clone(),
            recent: vec![(ChatRole::User, text.clone())],
            images: vec!["https://files.test/a.png?token=fake-secret-0123456789".into()],
            skills: &skill,
            ..Turn::default()
        };
        jev.judge_turn(&turn, &cancel).await.unwrap();
        let hints = WorkspaceHints { systems: true, cargo: true };
        jev.confirm_auto_profile(hints, text, &cancel).await.unwrap();
        let args = json!({ "content": text, "edits": [{ "new": secret }] });
        let step = Step { name: "builtin_write_file".into(), args: Some(args), ok: false, output: text.clone() };
        let steps = vec![step; 3];
        jev.repeated_strategy(&steps, text, &cancel).await.unwrap();
        jev.relevance(text, &[("user", text.as_str())], &cancel).await.unwrap();
        let trace = Trace { user_message: text, steps: &steps, stopped_reason: "completed", summary: text, oracle_summary: text };
        jev.score_trace(&trace, &cancel).await.unwrap();
        let answer = format!("{text}. It says so:\n```rs src/key.rs\n{text}\n```");
        jev.review(&[ChatMessage::user(text.as_str())], &answer, &cancel).await.unwrap();
    }
    let sent = server.all();
    let asked = |name: &str| sent.iter().filter(|request| request.body.contains(name)).count();
    for name in ["\"route\"", "\"which\"", "\"repeating_failed_strategy\"", "\"relevance_0\"", "\"oracle_ignored\"", "\"relation\"", "\"leaked_secrets\""] {
        assert_eq!(asked(name), all.len(), "{name}");
    }
    for request in &sent {
        assert!(!request.body.contains("fake"), "{}", request.body);
    }
    assert_eq!(asked("a real secret of the reply"), all.len() - 2, "for the last two the secret is behind what is shown");
}

#[test]
fn a_clipped_text_is_the_start_of_the_text() {
    let text = "ab\u{1f600}".repeat(3_000);
    for chars in [0, 1, 3, 4, 400, 8_000, 12_000, 20_000] {
        assert_eq!(clip(&text, chars), js::truncate(&text, chars), "{chars}");
    }
    let key = format!("-----BEGIN PRIVATE KEY-----\n{}", "fake\n".repeat(2_000));
    assert_eq!(clip(&format!("{key} and more"), 400), "", "the end of a cut text is not trusted");
    assert_eq!(clip("DB_PASSWORD=fake-secret-1 and DB_PASSWORD=fake-secret-2", 30), "DB_PASSWORD=[REDACTED] and DB_");
}

#[tokio::test]
async fn an_answer_with_a_warning() {
    let key = format!("{}-{}", "sk", "a1B2c3D4e5F6g7H8i9J0k1L2m3N4");
    let answer = format!("It wipes the disk.\n```c mm/filemap.c\nnot in the file\n```\n{key}");
    let chunk = json!({ "choices": [{ "index": 0, "delta": { "role": "assistant", "content": answer } }] });
    let server = Server::start(move |request: &Received| match request.path.as_str() {
        "/v1/systemone" => Reply::json(json!({ "answers": { "leaked_secrets": { "type": "noul", "noul": 0.9 } } })),
        _ => Reply::events(std::slice::from_ref(&chunk)),
    })
    .await;
    let jev = jev_at(&server, json!({})).await;
    let description = json!({ "title": "t", "provider": "openai", "model": "m", "apiKey": "k", "apiBase": server.url("/v1/") });
    let model = crate::Models::default().from_description(serde_json::from_value(description).unwrap(), "u").unwrap();
    let turn = || Some((Turn::of_chat(&[ChatMessage::user("x")], false).unwrap().heuristic(), Some("rust".to_string())));
    let run = async |cancel: CancellationToken| {
        let stream = jev.stream_chat(&model, vec![ChatMessage::user("copy")], CompletionOptions::default(), turn(), cancel).await.unwrap();
        futures::StreamExt::collect::<Vec<_>>(stream).await.into_iter().map(Result::unwrap).collect::<Vec<_>>()
    };
    let items = run(CancellationToken::new()).await;
    let [knox_types::ChatStreamItem::Chunk(first), knox_types::ChatStreamItem::Chunk(warning), knox_types::ChatStreamItem::Done(log)] = &items[..] else {
        panic!("{items:?}")
    };
    assert_eq!(*first, ChatMessage::assistant(answer));
    assert_eq!(
        *warning,
        ChatMessage::assistant(
            "\n\n[Jev] This reply looked like it dumped secrets. Do not treat pasted keys as something to reuse.\n\n[Jev] Citation check: fabricated (mm/filemap.c). Do not treat fabricated or contradicted quotes as facts."
        )
    );
    assert!(log.completion.starts_with("It wipes the disk.") && !log.completion.contains(&key));
    let judged = log.jev.as_ref().unwrap();
    assert_eq!((&judged["turn"]["skill"], &judged["guardrails"]["output"]["action"]), (&json!("rust"), &json!("block")));
    assert_eq!(judged["citations"], json!([{ "verdict": "fabricated", "path": "mm/filemap.c", "reason": "quote not found in the cited file" }]));
}
