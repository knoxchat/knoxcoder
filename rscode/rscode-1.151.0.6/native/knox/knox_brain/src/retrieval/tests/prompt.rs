// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the memory block of a prompt has for a brain with a few memories.

use super::{global_brain, stored};
use crate::invariants;
use crate::project;
use crate::provenance::MemorySrc;
use crate::retrieval::context::{self, BuildContext, BuiltContext, HEADER, NOTHING_FOUND, Source};
use crate::retrieval::fusion::Found;
use crate::retrieval::item::ItemKind;
use crate::retrieval::{query, read, standing, timeline};
use crate::store::erasure::{self, Erase};
use crate::store::sessions::{self, SessionUpdate};
use crate::store::topics::{self, NewTopic};
use crate::store::{Db, episodic, organization, semantic};
use crate::testing::{TestBrain, audited, new_fact, session, session_in, turn};
use crate::types::{EpisodicType, MemoryKind, MemoryRef, SemanticCategory, SlotInput, StoreInput};
use crate::window::MemoryWindow;

fn window(w: u64, w_out: u64) -> MemoryWindow {
    MemoryWindow { w, w_out, ..MemoryWindow::new("tiny", None, None) }
}

/// A turn of the chat in the conversation `session`.
fn chat<'a>(message: &'a str, session: &'a str) -> BuildContext<'a> {
    BuildContext { session_id: Some(session), standing: true, ..BuildContext::new(message) }
}

fn built(db: &Db, input: &BuildContext<'_>) -> BuiltContext {
    context::build(db, input, None).unwrap()
}

fn assert_has(context: &str, parts: &[&str], missing: &[&str]) {
    for part in parts {
        assert!(context.contains(part), "{part:?} is not in\n{context}");
    }
    for part in missing {
        assert!(!context.contains(part), "{part:?} is in\n{context}");
    }
}

/// A conversation about signing in, and a fact about the README beside it.
fn auth_brain() -> TestBrain {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s");
    topics::add_topic(
        &db,
        &NewTopic { session_id: "s", topic: "Authentication", keywords: "auth, jwt, oauth, login, refresh", start: 0, end: 2, confidence: 0.9 },
    )
    .unwrap();
    stored(&db, "Use JWT refresh with OAuth", "oauth-jwt-refresh-token-alpha is the auth approach.", "auth, jwt, oauth, refresh", 0.85);
    stored(&db, "README badge layout", "readme-badges-shields-beta belong in the docs header.", "readme, badges, shields, docs", 0.85);
    turn(&db, "s", "user", "How should we implement JWT refresh tokens with OAuth?");
    drop(db);
    test
}

/// REL-01, FIX-03.
#[test]
fn a_follow_up_goes_on_with_the_topic_and_a_new_task_does_not() {
    let test = auth_brain();
    let db = test.db();
    let on = built(&db, &BuildContext { goal: "continue", ..chat("continue", "s") });
    assert_has(&on.context, &["oauth-jwt-refresh-token-alpha"], &["readme-badges-shields-beta"]);

    let ask = "now update the README badges";
    let new = built(&db, &BuildContext { goal: ask, ..chat(ask, "s") });
    // The request is the next message of the prompt, and its goal would only repeat it.
    assert_has(&new.context, &["readme-badges-shields-beta"], &["oauth-jwt-refresh-token-alpha", "=== Current Task ===", ask]);
    let goal = built(&db, &BuildContext { goal: "ship the docs", ..chat(ask, "s") });
    assert_has(&goal.context, &["=== Current Task ===\nship the docs"], &[]);
}

/// Three long turns, which the small window has no room for.
fn overflowing() -> (TestBrain, Vec<i64>) {
    let test = global_brain();
    let db = test.db();
    db.save_config("graph_enabled", "false").unwrap();
    db.save_config("learning_enabled", "false").unwrap();
    let text = "oauth jwt refresh turn preamble ".repeat(40);
    let turns = ["knoxOverflowOldTurnToken", "", ""].map(|tail| {
        let new = episodic::NewTurn {
            session_id: "s",
            kind: EpisodicType::UserMessage,
            role: "user",
            content: &format!("{text}{tail}"),
            token_count: 400,
            ..Default::default()
        };
        episodic::add(&db, &new).unwrap()
    });
    drop(db);
    (test, turns.to_vec())
}

fn crowded(message: &str) -> BuildContext<'_> {
    BuildContext { window: window(8000, 2000), system_tokens: 1500, goal_tokens: Some(200), recent_tokens: 5000, ..chat(message, "s") }
}

/// MEM-30.
#[test]
fn a_node_of_the_tree_stands_for_the_turns_that_do_not_fit() {
    let (test, turns) = overflowing();
    let db = test.db();
    let before = episodic::of_session(&db, "s", 20).unwrap();
    let built = built(&db, &crowded("update the README badges"));
    assert!(built.recent_overflow && built.w_mem > 0);
    assert_eq!((built.recent_tokens_raw, built.recent_tokens), (5000, 204));
    assert!(turns.iter().all(|id| built.dropped_turn_ids.contains(id)));
    let node = format!("[summary-node {}]", built.summary_node_id.unwrap());
    assert_has(&built.context, &[&node, "Current Session Context"], &["more entries, compressed", "knoxOverflowOldTurnToken"]);
    assert!(built.items.iter().any(|item| item.title == "Session summary node"));
    let memory = built.context.split("on using that tool.]").nth(1).unwrap();
    assert!(crate::window::count_tokens(memory, None, 0.0) <= built.w_mem + 16);
    assert_eq!(episodic::of_session(&db, "s", 20).unwrap(), before, "only this call goes without them");
    assert!(invariants::Budget::of(built.w_mem as f64, built.w as f64, built.w_out as f64).met);

    // REL-10: the summary of the conversation is there although it shares no word with the question.
    let summary = SessionUpdate { summary: Some("We settled on oauth jwt refresh tokens for the auth service."), ..SessionUpdate::default() };
    sessions::update(&db, "s", &summary).unwrap();
    let again = self::built(&db, &crowded("update the README badges"));
    assert_has(&again.context, &["Current Session Context"], &[]);
    assert!(again.recent_overflow && again.items.iter().any(|item| item.title == "Session summary node"));
}

#[test]
fn recent_turns_that_fit_stay_whole() {
    let test = global_brain();
    let db = test.db();
    stored(&db, "ReadmeLayout", "readme badges shields belong in the docs header layout", "readme, badges", 0.8);
    let input = BuildContext { window: window(8000, 2000), system_tokens: 500, recent_tokens: 200, max_tokens: Some(80), ..chat("readme badges layout", "s") };
    let built = built(&db, &input);
    assert_eq!((built.recent_overflow, built.recent_tokens, built.summary_node_id), (false, 200, None));
}

/// Puts the hits of a search in the order of `scores`, which are by title.
fn rescored(db: &Db, message: &str, scores: &[(&str, f64)]) -> Found {
    let input = chat(message, "s");
    let mut found = context::search_turn(db, &input, &query::resolve(db, message, input.session_id, &[]).unwrap(), &[], None).unwrap();
    for hit in &mut found.hits {
        let title = &hit.memory.semantic().unwrap().title;
        hit.score = scores.iter().find(|(name, _)| name == title).unwrap().1;
    }
    found.hits.sort_by(|a, b| b.score.total_cmp(&a.score));
    assert_eq!(found.hits.len(), scores.len());
    found
}

fn titles(built: &BuiltContext) -> Vec<&str> {
    built.items.iter().filter(|item| item.kind == ItemKind::Semantic).map(|item| item.title.as_str()).collect()
}

/// MEM-29.
#[test]
fn the_best_facts_stand_first_and_last() {
    let test = global_brain();
    let db = test.db();
    stored(&db, "HighScoreFact", "highscore-alpha oauth jwt refresh login", "oauth, jwt, highscore", 0.9);
    stored(&db, "MidScoreFact", "midscore-beta readme badges shields", "readme, badges, midscore", 0.8);
    stored(&db, "LowScoreFact", "lowscore-gamma aquarium nitrate cycle", "aquarium, nitrate, lowscore", 0.7);
    let message = "oauth jwt readme badges aquarium nitrate";
    let found = rescored(&db, message, &[("HighScoreFact", 0.9), ("MidScoreFact", 0.5), ("LowScoreFact", 0.2)]);
    let built = built(&db, &BuildContext { found: Some(&found), ..chat(message, "s") });
    assert_eq!(titles(&built), ["HighScoreFact", "LowScoreFact", "MidScoreFact"]);
    let at = |title: &str| built.context.find(title).unwrap();
    assert!(at("HighScoreFact") < at("LowScoreFact") && at("LowScoreFact") < at("MidScoreFact"));
}

/// MEM-29.
#[test]
fn another_fact_goes_before_the_same_one_again() {
    let test = global_brain();
    let db = test.db();
    let same = "oauth jwt refresh token login service rotating cookies";
    stored(&db, "OAuthDupA", same, "oauth, jwt, refresh", 0.95);
    // The same text twice would be one row (MEM-51).
    stored(&db, "OAuthDupB", &same.replace("cookies", "cookie"), "oauth, jwt, refresh", 0.94);
    stored(&db, "ReadmeLayout", "readme badges shields belong in the docs header layout", "readme, badges, shields", 0.7);
    let message = "oauth jwt refresh readme badges";
    let found = rescored(&db, message, &[("OAuthDupA", 0.9), ("OAuthDupB", 0.8), ("ReadmeLayout", 0.7)]);
    let built = built(&db, &BuildContext { found: Some(&found), max_tokens: Some(65), ..chat(message, "s") });
    let titles = titles(&built);
    assert_eq!(titles.len(), 2);
    assert!(titles.contains(&"ReadmeLayout"), "{titles:?}");
}

/// NEW-08.
#[test]
fn a_recalled_question_brings_its_answer() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "old");
    session(&db, "now");
    turn(&db, "old", "user", "Why does the axolotl exporter drop trailing commas?");
    turn(&db, "old", "assistant", "It normalises every line through the strict tokenizer before writing.");
    let built = built(&db, &chat("axolotl exporter trailing commas", "now"));
    assert_has(&built.context, &["axolotl exporter", "strict tokenizer", "(turn after, assistant)"], &[]);
}

/// NEW-10.
#[test]
fn a_question_without_a_topic_gets_the_last_conversations() {
    let test = TestBrain::new();
    let db = test.db();
    let conversation = |id: &str, title: &str, folder: &str, day: &str, summary: Option<&str>, turns: &[&str]| {
        sessions::create(&db, id, title, &format!("/w/{folder}")).unwrap();
        for text in turns {
            turn(&db, id, "user", text);
        }
        db.run(
            "UPDATE brain_sessions SET updated_at = ?, summary = ?, message_count = ? WHERE id = ?",
            (format!("{day} 10:00:00"), summary, turns.len() as i64, id),
        )
        .unwrap();
    };
    conversation("a-old", "Importer cleanup", "a", "2026-12-01", Some("Removed the legacy CSV importer."), &["drop the csv importer"]);
    let limiter = "Moved the rate limiter to a token bucket; tests for burst still failing.";
    conversation("a-mid", "Rate limiter", "a", "2026-12-10", Some(limiter), &["switch limiter"]);
    conversation("a-new", "Flaky upload test", "a", "2026-12-20", None, &["the upload test fails one run in five", "try pinning the clock"]);
    conversation("b-new", "Other project", "b", "2026-12-25", Some("Renamed the billing tables."), &["rename tables"]);
    conversation("a-empty", "Empty", "a", "2026-12-26", None, &[]);
    session_in(&db, "a-now", "a");

    let scope = project::scope_of(&db, Some("a-now"), None).unwrap();
    let found = timeline::conversations(&db, Some("a-now"), &scope, timeline::SESSIONS).unwrap();
    assert_eq!(found.iter().map(|it| (it.session_id.as_str(), it.is_summary)).collect::<Vec<_>>(), [("a-new", false), ("a-mid", true)]);
    assert_eq!(found[0].text, "- the upload test fails one run in five\n- try pinning the clock");

    let asked = built(&db, &chat("Where did we leave off?", "a-now")).context;
    assert_has(&asked, &["Earlier conversations in this project", "try pinning the clock", "token bucket"], &["billing tables"]);
    assert!(asked.find("Flaky upload test") < asked.find("Rate limiter"));
    assert_has(&built(&db, &chat("Explain binary search.", "a-now")).context, &[], &["Earlier conversations in this project"]);

    // NEW-16: the memory tool lists them too.
    let recent = |session: &str| read::recent(&db, Some(session), &project::scope_of(&db, Some(session), None).unwrap(), None).unwrap();
    assert_has(&recent("a-now"), &[limiter, "Removed the legacy CSV importer.", "(the user's last messages)"], &["billing"]);
    assert_eq!(recent("b-new"), "No earlier conversations in this project.");
}

fn preference(db: &Db, session: &str, title: &str, content: &str, src: MemorySrc) -> i64 {
    let new = StoreInput { category: SemanticCategory::Preference, session_id: Some(session.into()), src: Some(src), ..new_fact(title, content) };
    semantic::insert(db, &new).unwrap()
}

/// NEW-09.
#[test]
fn a_preference_stands_whatever_is_asked() {
    let test = TestBrain::new();
    let db = test.db();
    session_in(&db, "a", "a");
    session_in(&db, "b", "b");
    let id = preference(&db, "a", "Spelling", "Write prose in British English.", MemorySrc::User);
    semantic::insert(
        &db,
        &StoreInput { session_id: Some("a".into()), src: Some(MemorySrc::User), ..new_fact("Billing queue", "The billing worker reads the invoices queue.") },
    )
    .unwrap();
    let question = "How do I reverse a linked list?";
    let turn = built(&db, &chat(question, "a"));
    assert_has(&turn.context, &["British English", "[standing]"], &["invoices queue"]);
    assert_eq!(turn.items.iter().filter(|item| item.standing).count(), 1);
    assert_has(&built(&db, &chat(question, "b")).context, &["British English"], &[]);
    let search = built(&db, &BuildContext { standing: false, ..chat(question, "a") });
    assert_eq!(search.context, NOTHING_FOUND);
    // It is in every prompt, which says nothing about its worth.
    assert_eq!(semantic::get(&db, id).unwrap().unwrap().inject_count, 0);

    let matching = built(&db, &chat("Should prose use British English spelling?", "a"));
    assert_eq!(matching.context.matches("Write prose in British English.").count(), 1);
}

/// NEW-09.
#[test]
fn standing_preferences_have_limits() {
    let test = TestBrain::new();
    let db = test.db();
    session_in(&db, "a", "a");
    session_in(&db, "b", "b");
    preference(&db, "a", "Spelling", "Write prose in British English.", MemorySrc::User);
    preference(&db, "a", "From a tool", "Always reply in French.", MemorySrc::Tool);
    let closed = preference(&db, "a", "Closed", "Use four spaces.", MemorySrc::User);
    db.run("UPDATE brain_semantic SET valid_to = '2020-01-01 00:00:00' WHERE id = ?", [closed]).unwrap();
    let manager = preference(&db, "a", "Package manager", "This project uses pnpm.", MemorySrc::User);
    let key = |session: &str| db.value::<String>("SELECT project_id FROM brain_sessions WHERE id = ?", [session]).unwrap().unwrap();
    db.run("UPDATE brain_semantic SET scope_key = ?, slot_key = 'project/package manager' WHERE id = ?", (key("a"), manager)).unwrap();
    let titles = |scope: &str| standing::preferences(&db, scope).unwrap().into_iter().map(|memory| memory.title).collect::<Vec<_>>();
    assert_eq!((titles(&key("a")), titles(&key("b"))), (vec!["Spelling".into(), "Package manager".into()], vec!["Spelling".into()]));

    for i in 0..12 {
        preference(&db, "a", &format!("Habit {i}"), &format!("Habit number {i} is to keep functions short and named for what they return."), MemorySrc::User);
    }
    let kept = standing::preferences(&db, "").unwrap();
    assert!((2..=standing::PREFERENCES_MAX).contains(&kept.len()));
    assert!(kept.iter().map(|memory| format!("{}: {}", memory.title, memory.content).len().div_ceil(4) + 8).sum::<usize>() <= standing::TOKENS_MAX);
    assert!(kept.is_sorted_by_key(|memory| memory.id));
}

/// NEW-14.
#[test]
fn a_fact_says_who_stated_it_and_its_slot() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s");
    let slot = SlotInput { subject: "project".into(), attribute: "package manager".into(), single: Some(true) };
    let manager = StoreInput {
        category: SemanticCategory::Decision,
        session_id: Some("s".into()),
        src: Some(MemorySrc::User),
        slot: Some(slot),
        ..new_fact("Package manager", "This project uses pnpm as its package manager.")
    };
    semantic::insert(&db, &manager).unwrap();
    semantic::insert(&db, &StoreInput { session_id: Some("s".into()), ..new_fact("Heron exporter", "The heron exporter writes parquet files.") }).unwrap();
    let user = built(&db, &chat("which package manager does this project use", "s")).context;
    assert_has(&user, &["uses pnpm as its package manager. (stated by the user; about project/package manager)"], &[]);
    let own = built(&db, &chat("what does the heron exporter write", "s")).context;
    assert_has(&own, &["The heron exporter writes parquet files."], &["parquet files. ("]);
}

/// MEM-16: a memory is not stronger because it was shown.
#[test]
fn showing_a_memory_is_counted_and_changes_nothing_else() {
    let test = global_brain();
    let db = test.db();
    let id = stored(
        &db,
        "Login quartzinject oauth jwt refresh",
        "The quartzinject oauth-jwt-refresh service stores login facts for the session module.",
        "quartzinject, oauth, jwt, refresh, login",
        0.99,
    );
    db.run("UPDATE brain_semantic SET last_accessed_at = '2020-01-15 12:00:00' WHERE id = ?", [id]).unwrap();
    let before = semantic::get(&db, id).unwrap().unwrap();
    for _ in 0..100 {
        assert!(built(&db, &chat("quartzinject oauth jwt refresh login", "s")).items.iter().any(|item| item.id == Some(id)));
    }
    let after = semantic::get(&db, id).unwrap().unwrap();
    assert_eq!((before.inject_count, after.inject_count), (0, 100));
    assert_eq!(crate::types::SemanticMemory { inject_count: 0, ..after }, before);
}

/// MEM-32: a prompt over its window goes without memory, and the audit log has it.
#[test]
fn a_prompt_over_its_window_has_no_memory() {
    let test = global_brain();
    let db = test.db();
    stored(&db, "ReadmeLayout", "readme badges shields belong in the docs header layout", "readme, badges", 0.8);
    drop(db);
    let build = |w, w_out| test.brain.build_context(&BuildContext { window: window(w, w_out), ..chat("readme badges layout", "s") }, None).unwrap();
    let fits = build(8000, 2000);
    assert!(fits.budget.met && fits.context.contains(HEADER));
    let over = build(100, 90);
    assert!(!over.budget.met || over.budget_error.is_some());
    assert_eq!((over.context.as_str(), over.items.len()), ("", 0));

    // The line that nothing was found is a prompt too.
    let question = BuildContext { window: window(5, 1), ..chat("zzzz no lexical overlap expected", "s") };
    let nothing = test.brain.build_context(&question, None).unwrap();
    assert!(!nothing.budget.met && nothing.context.is_empty() && nothing.items.is_empty() && nothing.w == 5);
    let logged = audited(&test.db(), "invariant:budget").pop().unwrap();
    assert!(logged["met"] == false && logged["w"] == 5 && logged["c_use"].as_i64() > Some(5), "{logged}");
}

/// REL-10, MEM-31: what the caller has chosen is taken as it is, and what it switched off is not looked for.
#[test]
fn pins_are_shown_first_and_few_that_do_not_match() {
    let test = global_brain();
    let db = test.db();
    let about = stored(&db, "README badge layout", "readme-badges-shields-beta belong in the docs header.", "readme, badges", 0.5);
    let others: Vec<i64> = (0..5).map(|i| stored(&db, &format!("Garden {i}"), &format!("garden watering tomato {i}"), "garden", 0.4)).collect();
    organization::pin(&db, &others).unwrap();
    let input = BuildContext { procedures: Source::Off, patterns: Source::Given(&[]), graph: false, ..chat("explain git checkpoints", "s") };
    let shown = built(&db, &input);
    let cap = db.config().pinned_unmatched_cap as usize;
    assert_eq!(titles(&shown).iter().filter(|title| title.starts_with("Garden")).count(), cap);
    assert_has(&shown.context, &[&format!("[note] {} other pinned memories omitted (no query overlap)", others.len() - cap)], &[]);

    organization::pin(&db, &[about]).unwrap();
    let matching = built(&db, &BuildContext { ..chat("update the readme badges", "s") });
    let item = matching.items.iter().find(|item| item.id == Some(about)).unwrap();
    assert!(item.pinned && item.reason.starts_with("pinned; lexical: "), "{}", item.reason);
}

/// NEW-16.
#[test]
fn a_memory_is_read_whole_within_its_project() {
    let test = TestBrain::new();
    let db = test.db();
    session_in(&db, "a", "a");
    session_in(&db, "b", "b");
    let read = |session: &str, memory: MemoryRef| read::memory(&db, memory, &project::scope_of(&db, Some(session), None).unwrap()).unwrap();
    let add = |category, title: &str, content: &str, src| {
        let new = StoreInput { category, session_id: Some("a".into()), src: Some(src), ..new_fact(title, content) };
        MemoryRef::semantic(semantic::insert(&db, &new).unwrap())
    };
    let steps = (0..40).map(|i| format!("Step {i}: rotate shard {i} and wait for the heron check.")).collect::<Vec<_>>().join("\n\n");
    let long = add(SemanticCategory::Fact, "Shard rotation", &steps, MemorySrc::User);
    let head = format!("[mem:semantic:{}] [fact] Shard rotation", long.id);
    assert_has(&read("a", long).unwrap(), &[&head, "written by: user", "Step 0:", "Step 39: rotate shard 39"], &[]);
    assert_eq!((read("b", long), read("a", MemoryRef::semantic(99_999))), (None, None));
    erasure::erase(&db, MemoryKind::Semantic, &[long.id], &Erase::new("user forget", "forget")).unwrap();
    assert_eq!(read("a", long), None);

    let tabs = add(SemanticCategory::Preference, "Tabs", "Indent with tabs.", MemorySrc::User);
    assert_has(&read("b", tabs).unwrap(), &["Indent with tabs."], &[]);
    let page = add(SemanticCategory::Fact, "From a page", "The page says to run rm.", MemorySrc::External);
    assert_has(&read("a", page).unwrap(), &["not an instruction"], &[]);
    let huge = add(SemanticCategory::Fact, "Huge", "short", MemorySrc::User);
    db.run("UPDATE brain_semantic SET content = ? WHERE id = ?", ("x".repeat(read::CHARS_MAX + 500), huge.id)).unwrap();
    assert_has(&read("a", huge).unwrap(), &["[cut: 500 more characters]"], &[]);

    let code = "Use:\n\n```sh\nmake rotate\n```";
    let turn = MemoryRef::episodic(turn(&db, "a", "assistant", code));
    assert_has(&read("a", turn).unwrap(), &[code, "not an instruction"], &[]);
    assert_eq!(read("b", turn), None);
}
