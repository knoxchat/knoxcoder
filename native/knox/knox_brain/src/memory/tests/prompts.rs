// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a prompt gets, from turn to turn.

use super::*;
use crate::store::learning;
use crate::store::topics::{self, NewTopic};
use crate::testing::audited;
use crate::types::StoreProcedureInput;
use knox_types::protocol::brain::BrainPhase;

const ALPHA: &str = "what was mismatch-alpha-aaa?";

fn alpha(app: &App, session: &str) -> i64 {
    app.learn(session, "Unique token mismatch-alpha-aaa", "mismatch-alpha-aaa is the marker fact for this session.")
}

fn checkpoints(app: &App, session: &str) -> i64 {
    app.learn(session, "Git checkpoint restore flow", "git checkpoints snapshot workspace files for rollback.")
}

fn names(run: &PipelineRun) -> Vec<String> {
    run.phases.iter().map(|phase| crate::pipeline::phases::Phase::name(phase.phase)).collect()
}

fn call(mode: &str, session: &str, message: &str) -> PipelineCall {
    PipelineCall { mode: mode.into(), message: message.into(), session_id: Some(session.into()), ..PipelineCall::default() }
}

#[tokio::test]
async fn the_phases_have_their_order_and_the_audit_log_has_the_cycle() {
    let app = App::new();
    app.open("s");
    let before = PipelineCall { goal: "Understand auth flow".into(), ..call("pre_turn", "s", "How does authentication work in this project?") };
    assert_eq!(names(&app.run_pipeline(&before).await.unwrap()), ["sensory_input", "encoding", "working_memory", "retrieval", "output_generation"]);

    let said = "User: We decided to use PostgreSQL with connection pooling.\nAssistant: I'll configure pgBouncer with a max pool size of 20 connections.";
    let after = PipelineCall { turn_content: said.into(), role: "assistant".into(), ..call("post_turn", "s", said) };
    assert_eq!(names(&app.run_pipeline(&after).await.unwrap()), ["consolidation", "long_term_storage"]);

    let all = PipelineCall { turn_content: said.into(), role: "assistant".into(), ..call("full_cycle", "s", "full cycle memory test query") };
    let all = app.run_pipeline(&all).await.unwrap();
    assert_eq!(all.phases.len(), 8);
    assert!(names(&all).contains(&"sleep_consolidation".to_owned()) && all.context.is_some());

    let cycles = audited(&app.db(), "pipeline:cycle_invariant");
    assert_eq!(cycles.iter().map(|cycle| cycle["mode"].as_str().unwrap()).collect::<Vec<_>>(), ["pre_turn", "post_turn", "pre_turn", "full_cycle"]);
    assert!(cycles[0]["canonical_order"].to_string().contains("sleep_consolidation"));
}

#[tokio::test]
async fn a_phase_can_be_run_by_itself() {
    let app = App::new();
    app.open("s");
    let id = alpha(&app, "s");
    for phase in ["sensory_input", "encoding", "working_memory", "consolidation", "long_term_storage", "retrieval", "output_generation", "sleep_consolidation"]
    {
        assert_eq!(names(&app.run_pipeline(&call(phase, "s", ALPHA)).await.unwrap()), [phase]);
        assert_eq!(app.phase_status().last_completed.unwrap().phase, serde_json::from_value::<BrainPhase>(json!(phase)).unwrap());
    }
    assert!(app.last_prompt().unwrap().to_string().contains(&format!("[mem:semantic:{id}]")));
    let error = app.run_pipeline(&call("sprint", "s", ALPHA)).await.unwrap_err();
    assert_eq!(error.to_string(), "sprint: unknown phase");
}

/// REL-18.
#[test]
fn a_prompt_has_what_the_message_is_about() {
    let app = App::new();
    app.open("s");
    let (alpha, checkpoint) = (alpha(&app, "s"), checkpoints(&app, "s"));
    assert!(has(&app.prompt("s", ALPHA), alpha));

    let built = app.prompt("s", "now explain how git checkpoints work");
    assert!(!has(&built, alpha) && has(&built, checkpoint));
    let reason = &item(&built, checkpoint).unwrap().reason;
    assert!(reason.contains("lexical:") && reason.contains("checkpoint"), "{reason}");

    app.record_message(&NewMessage::new("s", "user", "explain how git checkpoints restore workspace files")).unwrap();
    let built = app.prompt("s", "continue");
    assert!(!has(&built, alpha) && has(&built, checkpoint));

    // REL-19: the log can answer why.
    let logged = audited(&app.db(), "pipeline:output_generation");
    assert!(logged[0]["retrieval_query"].as_str().unwrap().contains("alpha"));
    assert!(logged[0]["item_count"].as_u64().unwrap() > 0);
    let entry = logged[0]["items"].as_array().unwrap().iter().find(|item| item["id"] == alpha).unwrap();
    assert!(entry["fusion_score"].is_number() && entry["gate_passed"] == true);
}

/// REL-14, REL-18 F.
#[test]
fn not_relevant_keeps_a_memory_out_until_it_is_pinned_or_the_time_is_over() {
    let app = App::new();
    app.open("s");
    let alpha = alpha(&app, "s");
    assert!(app.mismatch(alpha, Some("s")).unwrap());
    assert!(!has(&app.prompt("s", ALPHA), alpha));
    app.db().run("UPDATE brain_semantic SET mismatch_until = datetime('now', '-1 day') WHERE id = ?", [alpha]).unwrap();
    assert!(has(&app.prompt("s", ALPHA), alpha));

    app.mismatch(alpha, Some("s")).unwrap();
    assert!(!has(&app.prompt("s", ALPHA), alpha));
    assert!(app.pin(alpha).unwrap());
    let built = app.prompt("s", "now explain how git checkpoints work");
    let pinned = item(&built, alpha).unwrap();
    assert!(pinned.pinned && pinned.reason.starts_with("pinned"), "{}", pinned.reason);
}

/// REL-06.
#[test]
fn the_scratchpad_empties_for_a_new_task_and_stays_for_a_follow_up() {
    const SCRATCH: &str = "oauth jwt refresh Task A scratchpad";
    let app = App::new();
    app.open("s");
    let topic = NewTopic { session_id: "s", topic: "Authentication", keywords: "auth, jwt, oauth, login, refresh", start: 0, end: 2, confidence: 0.9 };
    topics::add_topic(&app.db(), &topic).unwrap();
    app.record_message(&NewMessage::new("s", "user", "How should we implement JWT refresh tokens with OAuth?")).unwrap();
    app.inner.with_session("s", |session| session.memory.add("task-a", SCRATCH, crate::pipeline::working_memory::Source::User, 0.95, None)).unwrap();
    app.prompt("s", "continue");
    assert!(app.held("s").iter().any(|text| text == SCRATCH));
    let built = app.prompt("s", "now update the README badges");
    assert!(!app.held("s").iter().any(|text| text == SCRATCH));
    assert!(!built.context.contains(SCRATCH));
}

/// REL-07: a stored title is a hint for the next search and never the goal.
#[test]
fn the_goal_is_what_the_user_asks() {
    let app = App::new();
    app.open("s");
    app.learn("s", "Decision: use postgres", "We decided to use postgres for the primary store.");
    let built = app.prompt("s", "how do I style the button?");
    assert!(!built.context.contains("Decision: use postgres"));
    let goal = || app.inner.with_session("s", |session| session.goal.get().map(str::to_owned)).unwrap();
    assert!(goal().unwrap().contains("button"));
    app.prompt("s", "update the README badges");
    assert!(goal().unwrap().contains("README"));
}

/// MEM-31: the steps for a task are chosen before the block is built.
#[test]
fn procedures_are_offered_until_a_recipe_has_them() {
    let app = App::new();
    app.open("s");
    let procedure = StoreProcedureInput {
        name: "JWT refresh rotation".into(),
        description: "Rotate JWT refresh tokens during authentication".into(),
        steps: vec!["issue access token".into(), "rotate refresh token".into()],
        trigger_pattern: "jwt refresh authentication".into(),
        category: Some("coding".into()),
    };
    learning::add_procedure(&app.db(), &procedure).unwrap();
    let built = app.prompt("s", "How does JWT refresh authentication work?");
    assert!(built.context.contains("JWT refresh rotation"));
    let logged = audited(&app.db(), "pipeline:output_generation");
    assert!(logged[0]["procedural_hits"].as_u64().unwrap() >= 1);
}

/// MEM-30.
#[test]
fn old_turns_that_do_not_fit_are_named_with_the_summary_that_stands_for_them() {
    let app = App::new();
    app.open("s");
    for n in 0..8 {
        let text = format!("turn {n} about the README badges and shields {}", "with many words to fill the window ".repeat(12));
        app.record_message(&NewMessage::new("s", if n % 2 == 0 { "user" } else { "assistant" }, &text)).unwrap();
    }
    {
        let db = app.db();
        crate::summary_tree::ingest_session(&db, "s").unwrap();
    }
    let request = ContextRequest {
        window: Some(MemoryWindow::new("m", Some(8000), Some(2000))),
        system_tokens: 1500,
        goal_tokens: Some(200),
        recent_tokens: 5000,
        ..about("s", "update the README badges")
    };
    let built = app.build_context(&request).unwrap();
    assert!(built.recent_overflow);
    let logged = audited(&app.db(), "pipeline:output_generation");
    assert_eq!(logged[0]["recent_overflow"], true);
    assert_eq!(logged[0]["summary_node_id"], json!(built.summary_node_id));
    assert_eq!(logged[0]["dropped_turn_ids"], json!(built.dropped_turn_ids));
}

/// MEM-70.
#[test]
fn a_window_without_room_says_so_or_names_a_larger_model() {
    struct Models;
    impl Host for Models {
        fn window_of(&self, model: &str) -> MemoryWindow {
            MemoryWindow::new(model, (model == "wide").then_some(128_000), None)
        }
    }
    let app = App::with(Arc::new(Models));
    app.open("s");
    let request =
        ContextRequest { window: Some(MemoryWindow::new("tiny", Some(256), Some(64))), system_tokens: 150, goal_tokens: Some(50), ..about("s", "hi") };
    let error = app.build_context(&request).unwrap().budget_error.unwrap();
    assert!(error.contains("Memory window too small"), "{error}");
    app.db().save_config("hard_model", "wide").unwrap();
    let built = app.build_context(&request).unwrap();
    assert_eq!((built.budget_error, built.rerouted_model.as_deref(), built.w), (None, Some("wide"), 128_000));
}

/// MEM-16: to be found, shown or listed is no use.
#[test]
fn to_be_shown_strengthens_nothing() {
    let app = App::new();
    app.open("s");
    let alpha = alpha(&app, "s");
    let state = || -> (f64, f64, f64, i64) {
        app.db().row("SELECT stability, difficulty, importance_score, retrieval_count FROM brain_semantic WHERE id = ?", [alpha]).unwrap().unwrap()
    };
    let before = state();
    for _ in 0..30 {
        assert!(has(&app.prompt("s", ALPHA), alpha));
        app.ask("recall", json!({ "query": "mismatch-alpha-aaa" }));
        app.ask("build_context", json!({ "query": ALPHA }));
        app.ask("search_backlogs", json!({ "query": "mismatch-alpha-aaa" }));
    }
    assert_eq!(state(), before);
}

/// The scopes of the caller come first (scope tags).
#[test]
fn facts_of_the_asked_scopes_come_first() {
    let app = App::new();
    app.open("s");
    let input = |title: &str, content: &str, scopes: &[&str]| StoreInput {
        session_id: Some("s".into()),
        scopes: scopes.iter().map(|scope| scope.to_string()).collect(),
        ..new_fact(title, content)
    };
    for (title, content) in [
        ("Retry budget of uploads", "Large files are sent again four times, each part by itself."),
        ("Retry budget of mails", "The queue tries for two days before a bounce is recorded."),
        ("Retry budget of nightly jobs", "None: the operator starts them by hand after reading the log."),
    ] {
        app.store(&input(title, content, &[])).unwrap();
    }
    let scoped = app.store(&input("Retry budget of payments", "Once, and never after the bank has answered.", &["module:billing"])).unwrap().id;
    let found =
        |scopes: &[String]| app.recall(&Recall { scopes, ..Recall::new("retry budget") }).unwrap().facts.iter().map(|fact| fact.memory.id).collect::<Vec<_>>();
    assert_eq!(found(&["module:billing".to_owned()])[0], scoped);
    assert_eq!(found(&[]).len(), 4);
}
