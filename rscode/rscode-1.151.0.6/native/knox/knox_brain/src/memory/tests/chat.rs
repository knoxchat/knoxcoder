// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Conversations and their turns: what is written, when, and for whom.

use super::*;
use crate::credit::Feedback;
use crate::store::sessions;
use crate::testing::audited;

const ASKED: &str = "how does the rate limiter handle a burst of requests?";
const PORT: &str = "The staging proxy listens on port 9100.";

/// A brain with a conversation and a fact that the prompt for [`ASKED`] has, and an answer that cites it.
fn limiter() -> (App, i64, String) {
    let app = App::new();
    app.open("s");
    let id = app.learn("s", "Rate limiter", "The rate limiter uses a token bucket with a burst of forty requests.");
    (app, id, format!("It is a token bucket with a burst of forty requests [mem:semantic:{id}]."))
}

fn asks(app: &App, session: &str, message: &str) {
    app.start_turn(&Start { session_id: session, title: session, folder: "/w/app", user_message: message }).unwrap();
}

const TURNS: &str = "SELECT COUNT(*) FROM brain_episodic";
const LOGGED: &str = "SELECT COUNT(*) FROM brain_attribution";

#[tokio::test]
async fn a_turn_is_written_once_however_often_its_end_is_told() {
    let (app, id, answer) = limiter();
    for (turn_id, helpful) in [(Some("t1"), 1.0), (None, 2.0)] {
        asks(&app, "s", ASKED);
        assert!(has(&app.build_context(&ContextRequest { turn_id: turn_id.unwrap_or_default().into(), ..about("s", ASKED) }).unwrap(), id));
        let mut end = ended("s", ASKED, &answer);
        end.turn.turn_id = turn_id;
        assert!(!app.finish_turn(&end).await.unwrap().skipped);
        let (turns, logged) = (app.count(TURNS), app.count(LOGGED));
        assert_eq!(app.uses(id).0, helpful);
        assert!(app.finish_turn(&end).await.unwrap().skipped);
        assert_eq!((app.count(TURNS), app.count(LOGGED), app.uses(id).0), (turns, logged, helpful));
    }
    // The same question again and the same answer is another turn.
    assert_eq!(app.count(TURNS), 4);
}

#[tokio::test]
async fn a_stopped_turn_credits_and_teaches_nothing() {
    let (app, id, answer) = limiter();
    asks(&app, "s", ASKED);
    app.prompt("s", ASKED);
    let facts = app.count("SELECT COUNT(*) FROM brain_semantic");
    let end = FinishedTurn { is_cancelled: true, ..ended("s", ASKED, &answer) };
    assert!(app.finish_turn(&end).await.unwrap().skipped);
    assert_eq!((app.count(TURNS), app.count(LOGGED), app.uses(id).0), (2, 0, 0.0));
    assert_eq!(app.count("SELECT COUNT(*) FROM brain_semantic"), facts);
    // The next message has nothing to accept.
    app.prompt("s", "now add a healthcheck to the service");
    assert_eq!(app.uses(id).0, 0.0);
}

#[tokio::test]
async fn a_deleted_conversation_gets_no_late_answer() {
    let (app, id, answer) = limiter();
    asks(&app, "s", ASKED);
    app.prompt("s", ASKED);
    assert!(app.delete_session("s").await.unwrap());
    assert!(!app.delete_session("s").await.unwrap());
    assert!(app.finish_turn(&ended("s", ASKED, &answer)).await.unwrap().skipped);
    assert_eq!(app.record_message(&NewMessage::new("s", "assistant", &answer)).unwrap(), None);
    assert_eq!((app.count(TURNS), app.count("SELECT COUNT(*) FROM brain_sessions"), app.count(LOGGED)), (0, 0, 0));
    assert_eq!(app.count("SELECT COUNT(*) FROM brain_config WHERE key LIKE 'working_memory:%'"), 0);
    assert_eq!(app.active_session(), None);
    assert_eq!(app.uses(id).0, 0.0);
    // The user can begin it anew.
    asks(&app, "s", ASKED);
    assert_eq!(app.count(TURNS), 1);
}

/// It is deleted while the model of memory answers.
#[tokio::test]
async fn a_conversation_that_is_deleted_during_the_write_stays_deleted() {
    let (app, _, answer) = limiter();
    app.set_config("extract_on_idle", "false").unwrap();
    let model = Script::new([("", Ok("[]"))]);
    app.set_model(Some(model.clone()));
    asks(&app, "s", ASKED);
    let other = app.memory.clone();
    model.meanwhile(move || drop(other.act("batch_delete", json!({ "target_type": "session", "ids": ["s"] }).as_object().unwrap()).unwrap()));
    let _ = app.finish_turn(&ended("s", ASKED, &answer)).await;
    assert!(model.asked() > 0);
    assert_eq!((app.count(TURNS), app.count("SELECT COUNT(*) FROM brain_sessions")), (0, 0));
}

/// FIX-05.
#[tokio::test]
async fn nothing_is_written_while_memory_is_off() {
    let (app, _, answer) = limiter();
    let all = || (app.count(TURNS), app.count(LOGGED), app.count("SELECT COUNT(*) FROM brain_semantic"), app.count("SELECT COUNT(*) FROM brain_sessions"));
    let before = all();
    app.brain().set_enabled(false);
    asks(&app, "other", ASKED);
    assert_eq!(app.record_message(&NewMessage::new("s", "user", ASKED)).unwrap(), None);
    assert!(app.prompt("s", ASKED).context.is_empty());
    assert!(app.build_context_in_time(about("s", ASKED), &CancellationToken::new()).await.built.is_none());
    assert!(app.finish_turn(&ended("s", ASKED, &answer)).await.unwrap().skipped);
    assert!(!app.is_worth_offering());
    assert_eq!(all(), before);
}

#[tokio::test]
async fn a_model_that_refuses_costs_nothing_but_its_answer() {
    let (app, id, answer) = limiter();
    app.set_config("extract_on_idle", "false").unwrap();
    let model = Script::new([("", Err("400 I will not"))]);
    app.set_model(Some(model.clone()));
    asks(&app, "s", ASKED);
    app.prompt("s", ASKED);
    let said = format!("{answer} We decided to use Redis for the counters because the limits have to hold for all servers.");
    let written = app.finish_turn(&ended("s", ASKED, &said)).await.unwrap();
    assert!(model.asked() > 0);
    assert!(written.heuristic_used && !written.skipped, "{written:?}");
    assert_eq!(app.uses(id).0, 1.0);
}

/// FIX-07.
#[test]
fn a_prompt_of_a_child_or_of_another_conversation_replaces_nothing() {
    let (app, id, answer) = limiter();
    app.open("other");
    app.build_context(&ContextRequest { turn_id: "parent".into(), ..about("s", ASKED) }).unwrap();
    let held = app.held("s");
    app.build_context(&ContextRequest { turn_id: "child".into(), ephemeral: true, ..about("s", "list the notes about parquet files") }).unwrap();
    assert_eq!(app.held("s"), held);
    app.build_context(&ContextRequest { turn_id: "other".into(), ..about("other", ASKED) }).unwrap();
    let settle = |answer| app.inner.settle(&ended("s", "", answer).turn).unwrap();
    let settled = settle(&*answer);
    assert_eq!((settled.turn_id.as_str(), settled.applied.helpful), ("parent", 1));
    assert_eq!(app.uses(id).0, 1.0);
    let again = settle("More.");
    assert!(again.turn_id != "parent" && again.injected == 0);
}

/// FIX-06: a prompt that nobody waited for was not shown.
#[tokio::test]
async fn a_block_that_comes_too_late_counts_as_not_shown() {
    let (app, ..) = limiter();
    for is_cancelled in [false, true] {
        app.set_config("memory_build_timeout_ms", if is_cancelled { "60000" } else { "20" }).unwrap();
        let cancel = CancellationToken::new();
        if is_cancelled {
            cancel.cancel();
        }
        let before = app.count("SELECT COUNT(*) FROM brain_audit_log WHERE action = 'pipeline:cycle_invariant'");
        let (enter, entered) = std::sync::mpsc::channel();
        let (leave, left) = std::sync::mpsc::channel::<()>();
        let inner = app.inner.clone();
        let busy = std::thread::spawn(move || {
            inner
                .with_session("s", |_| {
                    enter.send(()).unwrap();
                    left.recv().unwrap();
                })
                .unwrap()
        });
        entered.recv().unwrap();
        let built = app.build_context_in_time(about("s", ASKED), &cancel).await;
        assert!(built.built.is_none());
        assert_eq!(built.timed_out, !is_cancelled);
        leave.send(()).unwrap();
        busy.join().unwrap();
        while app.count("SELECT COUNT(*) FROM brain_audit_log WHERE action = 'pipeline:cycle_invariant'") == before {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // It has finished once the conversation is free again.
        app.held("s");
        assert_eq!(app.last_prompt(), None);
    }
    app.set_config("memory_build_timeout_ms", "60000").unwrap();
    let built = app.build_context_in_time(about("s", ASKED), &CancellationToken::new()).await;
    assert!(!built.timed_out && !built.built.unwrap().context.is_empty());
    assert!(app.last_prompt().is_some());
}

#[tokio::test]
async fn conversations_do_not_see_each_other_and_end_when_they_are_closed() {
    let app = App::new();
    for (id, text) in [("a", PORT), ("b", "The nightly export writes parquet files.")] {
        asks(&app, id, text);
    }
    assert_eq!(app.held("a"), [PORT]);
    assert_eq!(app.held("b"), ["The nightly export writes parquet files."]);
    assert_eq!(app.active_session().as_deref(), Some("b"));

    app.close_session("a").await.unwrap();
    assert!(!app.inner.is_open("a"));
    assert_eq!(app.inner.active().len(), 1);
    // What it had in mind was saved.
    assert_eq!(app.held("a"), [PORT]);
    app.inner.put_away("a").unwrap();

    // An answer that comes after the end does not open it for good.
    app.finish_turn(&ended("a", PORT, "Noted, the staging proxy listens on port 9100.")).await.unwrap();
    assert!(!app.inner.is_open("a"));
    assert_eq!(app.active_session().as_deref(), Some("b"));
}

#[test]
fn only_so_many_conversations_are_held_and_none_is_lost() {
    let app = App::new();
    asks(&app, "first", PORT);
    for n in 0..OPEN_MAX + 5 {
        app.open(&format!("s{n}"));
    }
    assert_eq!(app.inner.open.lock().sessions.len(), OPEN_MAX);
    assert!(!app.inner.is_open("first"));
    assert_eq!(app.held("first"), [PORT]);
}

#[test]
fn quitting_saves_what_is_held() {
    let app = App::new();
    asks(&app, "s", PORT);
    app.quit().unwrap();
    let again = Memory::new(Arc::new(Brain::new(app.brain().path().to_owned())));
    let held = again.inner.with_session("s", |session| session.memory.items()).unwrap();
    assert_eq!(held.iter().map(|item| item.content.as_str()).collect::<Vec<_>>(), [PORT]);
}

/// `useSessionAsContext`.
#[test]
fn another_conversation_can_be_brought_along() {
    let app = App::new();
    app.open("old");
    let id = app.learn("old", "Staging proxy", PORT);
    app.db().run("UPDATE brain_sessions SET summary = 'We moved the proxy.' WHERE id = 'old'", []).unwrap();
    app.open("new");
    let used = app.use_session_as_context("old").unwrap();
    assert_eq!((used.ok, used.pinned, used.working_memory), (true, 1, 2));
    assert!(semantic::is_pinned(&app.db(), id).unwrap());
    let held = app.held("new");
    assert!(held.contains(&"We moved the proxy.".to_owned()) && held.contains(&format!("Staging proxy: {PORT}")), "{held:?}");
    let nothing = app.use_session_as_context("nobody").unwrap();
    assert_eq!((nothing.pinned, nothing.working_memory), (0, 0));
}

#[test]
fn a_change_is_told_once() {
    let app = App::new();
    app.open("s");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let for_listener = seen.clone();
    let listener = app.listen(move |notice| for_listener.lock().push(notice.clone()));
    app.stop_listening(listener);
    app.notices();
    let id = app.learn("s", "Staging proxy", PORT);
    let told = app.notices();
    assert_eq!(told.len(), 2, "{told:?}");
    assert!(matches!(&told[0], Notice::Event(event) if event.name == "memory:stored" && event.data["id"] == id));
    assert_eq!(told[1], Notice::Changed);
    assert!(seen.lock().is_empty(), "it does not listen any more");

    assert!(app.pin(id).unwrap());
    assert_eq!(app.events().iter().map(|(name, _)| *name).collect::<Vec<_>>(), ["tag:added"]);
    // Nothing changed, so nothing is told.
    assert!(!app.forget(999).unwrap() && !app.unpin(999).unwrap());
    app.feedback(&Feedback { id: "999", helpful: Some(true), ..Feedback::default() }).unwrap();
    assert!(app.notices().is_empty());
    // Looking something up is told, and no page has to be drawn again for it.
    app.recall(&Recall::new("staging proxy")).unwrap();
    assert!(matches!(&app.notices()[..], [Notice::Event(event)] if event.name == "memory:recalled"));
}

/// Nothing is locked while it is told.
#[test]
fn a_listener_may_use_and_change_memory() {
    let app = App::new();
    app.open("s");
    let memory = app.memory.clone();
    app.listen(move |notice| {
        if let Notice::Event(event) = notice
            && event.name == "memory:stored"
        {
            memory.pin(event.data["id"].as_i64().unwrap()).unwrap();
            memory.build_context(&about("s", "staging proxy port")).unwrap();
        }
    });
    let id = app.learn("s", "Staging proxy", PORT);
    assert!(semantic::is_pinned(&app.db(), id).unwrap());
}

#[tokio::test]
async fn going_back_clears_what_the_conversations_had_in_mind() {
    let app = App::new();
    app.open("s");
    app.learn("s", "Staging proxy", PORT);
    let checkpoint = app.create_checkpoint("before", None, false).unwrap().id;
    let late = app.learn("s", "Rate limiter", "The rate limiter uses a token bucket.");
    asks(&app, "s", ASKED);
    assert_eq!(app.held("s"), [ASKED]);
    app.notices();
    app.roll_back(checkpoint).await.unwrap();
    assert!(app.held("s").is_empty() && semantic::get(&app.db(), late).unwrap().is_none());
    assert_eq!(app.events(), [("checkpoint:rolled_back", json!({ "id": checkpoint }))]);
}

/// MEM-59: [`crate::retrieval::ablation`] has the cases of the judge.
#[tokio::test]
async fn a_probe_asks_again_without_a_memory_that_was_not_cited() {
    let (app, id, _) = limiter();
    let answer = "Requests over the limit wait in a queue.";
    let turn = async |turn_id: &'static str| {
        asks(&app, "s", ASKED);
        assert!(has(&app.prompt("s", ASKED), id));
        let mut end = ended("s", ASKED, answer);
        end.turn.turn_id = Some(turn_id);
        app.finish_turn(&end).await.unwrap();
        app.inner.run_probes(&CancellationToken::new()).await;
        while app.inner.probes.len() > 0 || app.inner.probes.is_at_work() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let model = Script::new([
        ("token bucket", Ok("The rate limiter uses a token bucket with a burst of forty requests.")),
        ("", Ok("Nobody knows, look into the code.")),
    ]);
    app.set_model(Some(model.clone()));
    turn("off").await;
    assert_eq!(model.asked(), 0);

    app.set_config("ablation_enabled", "true").unwrap();
    app.set_config("ablation_rate", "1").unwrap();
    let before = app.uses(id);
    turn("yes").await;
    assert_eq!(model.asked(), 2);
    let after = app.uses(id);
    // What the turn had charged is given back.
    assert_eq!(after.0, before.0 + 1.0);
    assert!((after.1 - before.1).abs() < 1e-9 && after.2 > before.2);
    assert_eq!(audited(&app.db(), "ablation")[0]["status"], "changed");

    app.set_model(Some(Script::new([("", Err("400 no"))])));
    turn("refused").await;
    assert_eq!((app.uses(id).0, audited(&app.db(), "ablation").len()), (after.0, 1));

    // A conversation that is gone asks nothing.
    let gone = Script::new([("", Ok("The same."))]);
    app.set_model(Some(gone.clone()));
    asks(&app, "s", ASKED);
    app.prompt("s", ASKED);
    let end = ended("s", ASKED, answer);
    {
        let settled = app.inner.settle(&end.turn).unwrap();
        app.inner.plan_probe(&end.turn, &settled);
    }
    assert_eq!(app.inner.probes.len(), 1);
    app.delete_session("s").await.unwrap();
    assert_eq!(app.inner.probes.len(), 0);
}

#[test]
fn a_conversation_that_is_opened_again_keeps_its_folder_and_messages() {
    let app = App::new();
    asks(&app, "s", PORT);
    app.open_session("s", "Proxy", "/w/app").unwrap();
    let row = sessions::get(&app.db(), "s").unwrap().unwrap();
    assert_eq!((row.title.as_str(), row.message_count), ("Proxy", 1));
}
