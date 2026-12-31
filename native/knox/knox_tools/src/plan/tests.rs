// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use crate::context::{Services, ToolContext, Turn};
use crate::testing::{MemoryIde, TestLlm, args, context};
use crate::tool::BuiltinTool;
use crate::tools::plan::Plan;
use knox_types::{ChatHistoryItem, ChatMessage, ContextItem, Soul};
use knox_util::clock;
use knox_util::testing::TempDir;
use serde_json::json;
use std::fs;
use std::sync::{Arc, Mutex};

const S: Option<&str> = Some("s");

fn plan_context(plans: &PlanStore, session: &str, user_task: &str, answer: Option<&str>) -> ToolContext {
    let llm = answer.map_or_else(|| TestLlm::with([]), |answer| TestLlm::with([answer]));
    let services = Services { plans: plans.clone(), ..Services::default() };
    let soul = Soul { session_id: Some(session.into()), ..Soul::default() };
    let turn = Arc::new(Turn { user_task: user_task.into(), ..Turn::default() });
    ToolContext { llm, soul, turn, services: Arc::new(services), ..context(MemoryIde::with([])) }
}

/// A call of a session: the user's message, the answer of the model, the arguments, the result, and the plan and the text of the
/// loop after it.
type Call = (String, Option<String>, Value, Vec<ContextItem>, Option<TaskPlan>, Option<String>);

#[derive(Deserialize)]
struct Fixture {
    sessions: Vec<Vec<Call>>,
    lists: Vec<(Value, Vec<Value>)>,
}

/// Every result, every plan and every text is that of 2.x.
#[tokio::test]
async fn the_tool_answers_as_before() {
    clock::set_for_test(Some(1_700_000_000_000));
    let fixture: Fixture = serde_json::from_str(include_str!("../../fixtures/plans.json")).unwrap();
    let plans = PlanStore::default();
    for (session, calls) in fixture.sessions.into_iter().enumerate() {
        let session = format!("fixture-{session}");
        for (user_task, answer, raw, items, plan, hold) in calls {
            let cx = plan_context(&plans, &session, &user_task, answer.as_deref());
            assert_eq!(Plan.run(args(raw.clone()), &cx).await.unwrap(), items, "{session} {raw}");
            let now = plans.get(Some(&session));
            assert_eq!(now.as_ref().map(TaskPlan::hold_instruction), hold, "{session} {raw}");
            if let Some(now) = &now {
                let read = TaskPlan::parse(&now.to_text()).unwrap();
                assert_eq!((&read.title, &read.steps), (&now.title, &now.steps), "the text can be read back");
            }
            assert_eq!(now, plan, "{session} {raw}");
        }
    }
    for (raw, steps) in fixture.lists {
        assert_eq!(draft::coerce_steps(&raw), steps, "{raw}");
    }
    clock::set_for_test(None);
}

#[tokio::test]
async fn a_draft_is_asked_for_with_a_small_answer() {
    let llm = TestLlm::with([r#"{"steps":["a"]}"#]);
    let cx = ToolContext { llm: llm.clone(), ..plan_context(&PlanStore::default(), "s", &"é".repeat(5000), None) };
    Plan.run(args(json!({"action": "create"})), &cx).await.unwrap();
    let options = llm.options.lock().unwrap();
    assert_eq!((options.max_tokens, options.temperature), (Some(400), Some(0.0)));
    let prompts = llm.prompts.lock().unwrap();
    assert!(prompts[0].starts_with("Draft a short task execution plan") && prompts[0].ends_with(&format!("\n\nRequest:\n{}", "é".repeat(4000))));
}

#[test]
fn sessions_have_their_own_plans() {
    let plans = PlanStore::default();
    plans.create(Some(" a "), Some("A"), &[json!("one")]);
    assert_eq!((plans.prompt(Some("b")).as_str(), plans.get(Some("a")).unwrap().title.as_str()), ("", "A"));
    plans.create(None, None, &[]);
    assert_eq!(plans.get(Some("default")).unwrap().title, "Task plan");
    assert_eq!(plans.update(Some("b"), StepRef::default(), StepStatus::Done.into()).unwrap_err().to_string(), "No plan step matching (missing step_id).");
    assert!(plans.get(Some("b")).is_none(), "a change that fails makes no plan");
}

fn said(content: &str) -> ChatHistoryItem {
    serde_json::from_value(json!({"message": {"role": "assistant", "content": content}, "contextItems": []})).unwrap()
}

#[test]
fn a_plan_comes_back_from_the_chat() {
    let text = PlanStore::default().create(S, Some("Snake"), &[json!("Cargo.toml"), json!("main.rs")]).to_text();
    let mut shown = said("done");
    shown.context_items = vec![ContextItem::new("Plan", "created", &text)];
    let cleared = ChatHistoryItem { context_items: vec![ContextItem::new("Plan", "cleared", "")], ..said("") };

    let plans = PlanStore::default();
    assert_eq!(plans.prompt(S), "");
    assert_eq!(plans.prompt_from_history(None, std::slice::from_ref(&shown)), text);
    assert!(plans.get(None).is_none(), "without a session there is nobody to keep it for");
    assert_eq!(plans.prompt_from_history(S, &[shown.clone(), said("and then")]), text);
    let plan = plans.complete(S, StepRef { id: Some("1"), title: None }).unwrap();
    assert_eq!((plan.remaining(), plan.current().unwrap().title.as_str()), (1, "main.rs"));

    for end in [cleared, said(CLEARED)] {
        assert_eq!(PlanStore::default().prompt_from_history(S, &[shown.clone(), end]), "");
    }
}

#[test]
fn a_turn_is_held_open_for_the_newest_plan() {
    let plans = PlanStore::default();
    let old = PlanStore::default().create(S, None, &[json!("old")]).to_text();
    let new = PlanStore::default().create(S, None, &[json!("new")]).to_text();
    let parts: ChatMessage = serde_json::from_value(json!({"role": "user", "content": [
        {"type": "imageUrl", "imageUrl": {"url": "x"}}, {"type": "text", "text": new}]}))
    .unwrap();
    let messages = [ChatMessage::tool("1", old), parts, ChatMessage::assistant("ok")];
    assert_eq!(plans.open_plan(S, &messages).unwrap().steps[0].title, "new");
    assert!(plans.open_plan(S, &[&messages[..], &[ChatMessage::tool("2", CLEARED)]].concat()).is_none());
    plans.create(S, None, &[]);
    assert!(plans.open_plan(S, &messages).is_none(), "the plan of the session counts, also an empty one");
}

/// K-060. The file is what 2.x writes and reads.
#[test]
fn a_saved_session_keeps_its_plan() {
    let dir = TempDir::new("plans");
    let file = dir.path().join("s.plan.json");
    clock::set_for_test(Some(5));
    PlanStore::in_folder(dir.path().into()).create(S, None, &[json!("one")]);
    assert!(!file.exists(), "the session is not saved");

    fs::write(dir.path().join("s.json"), "{}").unwrap();
    let plans = PlanStore::in_folder(dir.path().into());
    plans.create(S, Some("Snake"), &[json!("Cargo.toml"), json!("main.rs")]);
    let saved = r#"{"title":"Snake","steps":[{"id":"1-cargo-toml","title":"Cargo.toml","status":"in_progress"},{"id":"2-main-rs","title":"main.rs","status":"pending"}],"updatedAt":5}"#;
    assert_eq!(fs::read_to_string(&file).unwrap(), saved);
    assert_eq!(PlanStore::in_folder(dir.path().into()).get(S), plans.get(S));

    plans.clear(S);
    assert_eq!(fs::read_to_string(&file).unwrap(), r#"{"cleared":true,"updatedAt":5}"#);
    assert!(plans.get(S).is_none() && PlanStore::in_folder(dir.path().into()).get(S).is_none());

    for (text, title) in [
        (r#"{"title":"T","steps":[]}"#, Some("T")),
        (r#"{"title":"T","steps":[{"id":"a","title":"b","status":"later"}]}"#, None),
        (r#"{"steps":[]}"#, None),
        ("{", None),
    ] {
        fs::write(&file, text).unwrap();
        assert_eq!(PlanStore::in_folder(dir.path().into()).get(S).map(|plan| plan.title).as_deref(), title, "{text}");
    }
    plans.delete("s");
    assert!(!file.exists() && plans.get(S).is_none());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "no lock is left");
    clock::set_for_test(None);
}

#[test]
fn listeners_hear_every_change() {
    let plans = PlanStore::default();
    let heard: Arc<Mutex<Vec<String>>> = Arc::default();
    let subscription = plans.subscribe({
        let (heard, plans) = (heard.clone(), plans.clone());
        move |session| heard.lock().unwrap().push(format!("{session} {}", plans.get(Some(session)).map_or(0, |plan| plan.remaining())))
    });
    plans.create(S, None, &[json!("one"), json!("two")]);
    plans.complete(S, StepRef::default()).unwrap();
    plans.clear(S);
    assert!(plans.complete(S, StepRef::default()).is_err());
    drop(subscription);
    plans.create(S, None, &[json!("one")]);
    assert_eq!(*heard.lock().unwrap(), ["s 2", "s 1", "s 0"]);
}
