// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use crate::channel_cost::Channel;
use crate::recipes::store;
use crate::recipes::tests::{recipe, write};
use crate::recipes::{NewRecipe, Recipe, Status, hint};
use crate::store::semantic;
use crate::testing::{TestBrain, assert_close, audited, fact, new_fact, session, turn as said};
use crate::types::AttributionSource;
use serde_json::{Value, json};

const TITLE: &str = "Rate limiter";
const TEXT: &str = "The rate limiter uses a token bucket with a burst of forty requests.";

fn none() -> HashSet<MemoryRef> {
    HashSet::new()
}

fn shown(id: i64) -> InjectedMemoryItem {
    InjectedMemoryItem { id: Some(id), score: Some(0.03), ..InjectedMemoryItem::new(ItemKind::Semantic, "", "test") }
}

fn turn<'a>(id: &'a str, answer: &'a str) -> Turn<'a> {
    Turn { id, session_id: Some("s"), answer, ..Turn::default() }
}

fn passed<'a>(id: &'a str, answer: &'a str) -> Turn<'a> {
    Turn { succeeded: Some(true), ..turn(id, answer) }
}

fn next(db: &Db, message: &str) -> Applied {
    settle_previous(db, Some("s"), message, false, "", &none()).unwrap()
}

/// h, u and S.
fn counts(db: &Db, id: i64) -> (f64, f64, f64) {
    db.row("SELECT helpful_count + 0.0, unhelpful_count + 0.0, stability FROM brain_semantic WHERE id = ?", [id]).unwrap().unwrap()
}

/// Shown, cited and helpful, of each memory of a turn.
fn rows(db: &Db, turn_id: &str) -> Vec<(bool, bool, Option<bool>)> {
    attribution::of_turn(db, turn_id).unwrap().iter().map(|row| (row.injected, row.cited, row.helpful)).collect()
}

/// A brain with a conversation and a fact, and an answer that cites the fact.
fn brain() -> (TestBrain, i64, String) {
    let brain = TestBrain::new();
    let id = {
        let db = brain.db();
        session(&db, "s");
        fact(&db, TITLE, TEXT)
    };
    (brain, id, format!("It is a token bucket with a burst of forty [mem:semantic:{id}]."))
}

fn hinted(db: &Db) -> Recipe {
    let new = NewRecipe {
        project_id: "p".into(),
        title: "Add button".into(),
        intent_fingerprint: "create button".into(),
        steps: vec![write("src/a.ts", "h")],
        oracle: recipe("x").oracle,
        ..NewRecipe::default()
    };
    store::transition(db, &store::create(db, &new).unwrap().0.id, Status::Verified).unwrap()
}

#[test]
fn flags_and_targets_are_read() {
    for (value, flag) in [
        (json!(true), Some(true)),
        (json!("false"), Some(false)),
        (json!(" Helpful "), Some(true)),
        (json!("unhelpful"), Some(false)),
        (json!(1), Some(true)),
        (json!(0), Some(false)),
        (json!(2), None),
        (json!("maybe"), None),
        (Value::Null, None),
    ] {
        assert_eq!(helpful_flag(&value), flag, "{value}");
    }
    let read = |id: &str, kind| target(id, kind).map(|cite| cite.to_string());
    assert_eq!(read("42", None).as_deref(), Some("[mem:semantic:42]"));
    assert_eq!(read("42", Some("episodic")).as_deref(), Some("[mem:episodic:42]"));
    assert_eq!(read("[mem:recipe:deadbeef]", None).as_deref(), Some("[mem:recipe:deadbeef]"));
    assert_eq!(read("episodic:7", None).as_deref(), Some("[mem:episodic:7]"));
    assert_eq!(read("0", None), None);
    assert_eq!(read("episodic:7", Some("semantic")), None);
}

/// FIX-34: a failed read or a cancelled command says nothing about the answer.
#[test]
fn tests_and_builds_say_how_a_turn_went() {
    let of = |tool_summary: &str, answer: &str| outcome(&Turn { tool_summary, answer, ..Turn::default() });
    assert_eq!(of("- builtin_read_file fail\n- builtin_edit_file ok", ""), Outcome::Unknown);
    assert_eq!(of("- builtin_run_terminal_command fail", ""), Outcome::Unknown);
    assert_eq!(of("- builtin_build fail", ""), Outcome::Failed);
    assert_eq!(of("- builtin_build fail\n- builtin_edit_file ok\n- builtin_build ok", ""), Outcome::Succeeded);
    assert_eq!(of("- builtin_build ok\n- builtin_generate_tests fail", ""), Outcome::Failed);
    assert_eq!(of("", "The tests failed on the first run. I fixed the import and now all tests pass."), Outcome::Succeeded);
    assert_eq!(of("", "All tests passed before; after the rebase the build failed."), Outcome::Failed);
    assert_eq!(of("- builtin_build fail", "tests passed"), Outcome::Failed);
    assert_eq!(of("", "Renamed the helper."), Outcome::Unknown);
    let told = Turn { succeeded: Some(true), tool_summary: "- builtin_build fail", ..Turn::default() };
    assert_eq!(outcome(&told), Outcome::Succeeded);
    assert_eq!(outcome(&Turn { user_corrected: true, ..told }), Outcome::Failed);
}

#[test]
fn a_cited_memory_of_a_turn_that_worked_is_credited_once() {
    let (brain, id, answer) = brain();
    let db = brain.db();
    let before = counts(&db, id);
    let settled = settle(&db, &passed("t", &answer), &[shown(id)], &none()).unwrap();
    assert_eq!((settled.injected, settled.cited, settled.outcome), (1, 1, Outcome::Succeeded));
    assert_eq!(settled.applied, Applied { helpful: 1, ..Applied::default() });
    let after = counts(&db, id);
    assert_eq!((after.0, after.1), (1.0, 0.0));
    assert!(after.2 > before.2);
    // MEM-56: D − 0.5, then D ← 0.95 D + 0.05 D₀.
    let difficulty: f64 = db.value("SELECT difficulty FROM brain_semantic WHERE id = ?", [id]).unwrap().unwrap();
    assert_close(difficulty, 0.95 * 4.5 + 0.25, 1e-10);
    assert_eq!(rows(&db, "t"), [(true, true, Some(true))]);

    let again = settle(&db, &passed("t", &answer), &[shown(id)], &none()).unwrap();
    assert_eq!(again.applied, Applied::default());
    assert_eq!(counts(&db, id), after);
}

/// MEM-57.
#[test]
fn a_memory_that_was_not_cited_is_charged_a_little_once() {
    let (brain, id, _) = brain();
    let db = brain.db();
    let before = counts(&db, id);
    for _ in 0..2 {
        let settled = settle(&db, &passed("t", "I will look at the files."), &[shown(id)], &none()).unwrap();
        assert_eq!((settled.injected, settled.cited, settled.applied.helpful), (1, 0, 0));
    }
    assert_eq!(counts(&db, id), (before.0, before.1 + 0.1, before.2));
    assert_eq!(rows(&db, "t"), [(true, false, None)]);
}

/// FIX-07, FIX-36.
#[test]
fn pinned_memories_and_missing_answers_charge_nobody() {
    let (brain, id, _) = brain();
    let db = brain.db();
    settle(&db, &turn("pinned", "Done, see the diff."), &[InjectedMemoryItem { pinned: true, ..shown(id) }], &none()).unwrap();
    settle(&db, &turn("standing", "Done, see the diff."), &[InjectedMemoryItem { standing: true, ..shown(id) }], &none()).unwrap();
    settle(&db, &turn("no answer", " "), &[shown(id)], &none()).unwrap();
    assert_eq!(counts(&db, id).1, 0.0);
}

/// NEW-19.
#[test]
fn a_citation_has_to_be_borne_out() {
    let (brain, id, _) = brain();
    let db = brain.db();
    let other = fact(&db, "Export format", "Exports are written as parquet files partitioned by day.");
    let answer = format!("It is a token bucket with a burst of forty [mem:semantic:{id}]. Tests pass [mem:semantic:{other}].");
    let settled = settle(&db, &passed("t", &answer), &[shown(id), shown(other)], &none()).unwrap();
    assert_eq!((settled.cited, settled.unsupported_cites), (1, 1));
    assert_eq!((counts(&db, id).0, counts(&db, other).0), (1.0, 0.0));
    assert_eq!(rows(&db, "t"), [(true, true, Some(true)), (true, false, None)]);
    assert_eq!(audited(&db, "attribution")[0]["unsupported_cites"], 1);
}

/// A model cannot raise a memory that it was not shown.
#[test]
fn a_citation_of_something_that_was_not_shown_is_only_noted() {
    let (brain, id, answer) = brain();
    let db = brain.db();
    let settled = settle(&db, &passed("t", &answer), &[], &none()).unwrap();
    assert_eq!((settled.injected, settled.cited, settled.applied.helpful), (0, 1, 0));
    assert_eq!(rows(&db, "t"), [(false, true, None)]);
    assert_eq!(next(&db, "now add a healthcheck"), Applied::default());
    assert_eq!(counts(&db, id).0, 0.0);
}

#[test]
fn the_next_message_accepts_or_corrects() {
    let (brain, id, answer) = brain();
    let db = brain.db();
    let settled = settle(&db, &turn("t", &answer), &[shown(id)], &none()).unwrap();
    assert_eq!((settled.outcome, settled.applied.pending), (Outcome::Unknown, 1));
    let pending = counts(&db, id);
    assert_eq!((pending.0, pending.1), (0.0, 0.0));

    assert_eq!(next(&db, "next, add rate limiting to that login path").helpful, 1);
    assert_eq!(next(&db, "and another thing").helpful, 0);
    let helped = counts(&db, id);
    assert_eq!(helped.0, 1.0);
    assert!(helped.2 > pending.2);

    // What was accepted can still turn out to be wrong.
    assert_eq!(next(&db, "that's wrong, we have no token bucket").unhelpful, 1);
    let harmed = counts(&db, id);
    assert_eq!((harmed.0, harmed.1), (1.0, 1.0));
    assert_close(harmed.2, helped.2 * 0.3, 1e-8);
    assert_eq!(rows(&db, "t"), [(true, true, Some(false))]);
}

#[test]
fn a_correction_is_about_what_it_names() {
    let (brain, id, _) = brain();
    let db = brain.db();
    let other = fact(&db, "Export format", "Exports are written as parquet files partitioned by day.");
    let answer = format!("A token bucket with a burst of forty [mem:semantic:{id}]. Exports are parquet files partitioned by day [mem:semantic:{other}].");
    let charged = |turn_id: &str, message: &str| {
        let before = (counts(&db, id).1, counts(&db, other).1);
        settle(&db, &turn(turn_id, &answer), &[shown(id), shown(other)], &none()).unwrap();
        next(&db, message);
        (counts(&db, id).1 - before.0, counts(&db, other).1 - before.1)
    };
    assert_eq!(charged("words", "that's wrong, parquet is long gone"), (0.0, 1.0));
    assert_eq!(charged("cite", &format!("[mem:semantic:{id}] is wrong")), (1.0, 0.0));
    assert_eq!(charged("nothing", "you are wrong"), (1.0, 1.0));
}

/// FIX-36.
#[test]
fn the_next_day_accepts_nothing_but_corrects() {
    let (brain, id, answer) = brain();
    let db = brain.db();
    settle(&db, &turn("t", &answer), &[shown(id)], &none()).unwrap();
    db.run("UPDATE brain_attribution SET created_at = datetime('now', '-2 days')", []).unwrap();
    assert_eq!(next(&db, "ok, now add a healthcheck"), Applied::default());
    assert_eq!(next(&db, "that's wrong, it is a leaky bucket").unhelpful, 1);
}

/// NEW-18.
#[test]
fn an_answer_that_was_thrown_away_is_neither_credited_nor_charged() {
    let (brain, id, answer) = brain();
    let db = brain.db();
    settle(&db, &turn("restored", &answer), &[shown(id)], &none()).unwrap();
    assert_eq!(turn_voids::void_latest(&db, "s", VoidReason::CheckpointRestore).unwrap().as_deref(), Some("restored"));
    assert_eq!(next(&db, "try a different approach please"), Applied::default());
    assert_eq!((counts(&db, id).0, counts(&db, id).1), (0.0, 0.0));
    assert_eq!(next(&db, "that's wrong, it is a leaky bucket").unhelpful, 1);

    settle(&db, &turn("again", &answer), &[shown(id)], &none()).unwrap();
    said(&db, "s", "user", "add a healthcheck to the service");
    said(&db, "s", "user", "add a healthcheck   to the service");
    assert_eq!(next(&db, "add a healthcheck to the service"), Applied::default());
    assert_eq!(turn_voids::reason_of(&db, "again").unwrap(), Some(VoidReason::Regenerated));
}

/// A probe is written after the turn that it asks about, and must not stand for it.
#[test]
fn a_probe_does_not_hide_the_turn() {
    let (brain, id, answer) = brain();
    let db = brain.db();
    settle(&db, &passed("t", &answer), &[shown(id)], &none()).unwrap();
    let probe = NewAttribution {
        turn_id: "ablation:t",
        session_id: Some("s"),
        mem_id: "77",
        injected: true,
        source: AttributionSource::Ablation,
        ..NewAttribution::default()
    };
    attribution::upsert(&db, &probe).unwrap();
    assert_eq!(next(&db, "that's wrong, it is a leaky bucket").unhelpful, 1);
    assert_eq!(turn_voids::void_latest(&db, "s", VoidReason::CheckpointRestore).unwrap().as_deref(), Some("t"));
}

/// MEM-18, MEM-60.
#[test]
fn how_a_memory_was_found_is_kept() {
    let (brain, id, answer) = brain();
    let db = brain.db();
    let features = AttributionFeatures { rel: 0.5, u: 0.6, r: 0.7 };
    let item = InjectedMemoryItem { channel: Some(Channel::Graph), score: Some(0.72), propensity: Some(0.4), features: Some(features), ..shown(id) };
    // The same memory in another section has less to say.
    let twice = InjectedMemoryItem { score: None, ..shown(id) };
    settle(&db, &passed("t", &answer), &[twice, item], &none()).unwrap();
    let row = &attribution::of_turn(&db, "t").unwrap()[0];
    assert_eq!((row.channel.as_deref(), row.score, row.propensity, row.helpful), (Some("graph"), Some(0.72), Some(0.4), Some(true)));
    assert_eq!((row.source, row.features), (AttributionSource::Turn, Some(features)));
}

/// MEM-39: the hint of a recipe counts for the recipe, in no other row and not as a replay.
#[test]
fn the_hint_of_a_recipe_is_credited_and_corrected() {
    let (brain, id, _) = brain();
    let db = brain.db();
    let before = counts(&db, id);
    let recipe = hinted(&db);
    let uses = || {
        let recipe = store::must_get(&db, &recipe.id).unwrap();
        (recipe.helpful_count.unwrap_or(0.0), recipe.unhelpful_count.unwrap_or(0.0), recipe.stats.ok)
    };
    let hint = hint::stub(&recipe, Some("similar intent")).unwrap();
    let answer = format!("I reuse the add button recipe [mem:recipe:{}].", recipe.id);
    let item = recipe_item(&recipe.id, "Add button", "recipe-hint");

    let skipped = settle(&db, &passed("skipped", "I will write it from scratch."), &[], &none()).unwrap();
    assert_eq!(skipped.rows, 0);
    let uncited = Turn { recipe_hint: &hint, ..passed("uncited", "I will write it from scratch.") };
    assert_eq!(settle(&db, &uncited, std::slice::from_ref(&item), &none()).unwrap().injected, 1);
    assert_eq!((uses().0, rows(&db, "uncited")), (0.0, vec![(true, false, None)]));

    for _ in 0..2 {
        let cited = Turn { recipe_hint: &hint, ..passed("cited", &answer) };
        settle(&db, &cited, std::slice::from_ref(&item), &none()).unwrap();
    }
    assert_eq!((uses().0, uses().2), (1.0, 0));
    assert_eq!(rows(&db, "cited"), [(true, true, Some(true))]);
    let unhelpful = uses().1;
    assert_eq!(next(&db, "that's wrong, we do not use the add button recipe").unhelpful, 1);
    assert_close(uses().1, unhelpful + 1.0, 1e-9);
    assert_eq!(counts(&db, id), before);
}

/// MEM-19.
#[test]
fn feedback_counts_as_a_turn_does() {
    let (brain, id, _) = brain();
    let db = brain.db();
    let before = counts(&db, id);
    let (number, cite) = (id.to_string(), format!("[mem:semantic:{id}]"));
    let say = |id: &str, helpful, turn_id| feedback(&db, &Feedback { id, helpful, session_id: Some("s"), turn_id, ..Feedback::default() }, &none()).unwrap();

    let helped = say(&number, Some(true), "tool-help");
    assert_eq!((helped.ok, helped.applied, helped.message), (true, Some(true), format!("Memory {cite} marked helpful.")));
    assert_eq!(say(&number, Some(true), "tool-help").applied, None);
    let after = counts(&db, id);
    assert_eq!(after.0, 1.0);
    assert!(after.2 > before.2);
    assert_eq!(say(&cite, Some(false), "").applied, Some(false));
    assert_close(counts(&db, id).2, after.2 * 0.3, 1e-8);

    for (heard, message) in [
        (say(&number, None, ""), "attribute needs helpful: true or false."),
        (say("", Some(true), ""), "attribute needs id (memory number or [mem:type:id] cite)."),
        (say("999", Some(true), ""), "Memory [mem:semantic:999] not found."),
    ] {
        assert_eq!((heard.ok, heard.applied, heard.message.as_str()), (false, None, message));
    }

    let recipe = hinted(&db);
    assert_eq!(recipe_feedback(&db, &recipe.id, true, Some("s"), "").unwrap().applied, Some(true));
    assert_eq!(store::must_get(&db, &recipe.id).unwrap().helpful_count, Some(1.0));
}

/// FIX-39.
#[test]
fn a_model_praises_only_what_it_was_shown() {
    let (brain, id, _) = brain();
    let db = brain.db();
    let number = id.to_string();
    let say = |helpful| {
        feedback(&db, &Feedback { id: &number, helpful: Some(helpful), session_id: Some("s"), from_model: true, ..Feedback::default() }, &none()).unwrap()
    };
    let refused = say(true);
    assert_eq!(refused.message, format!("Memory [mem:semantic:{id}] was never shown in a prompt, so it cannot be credited as helpful."));
    assert_eq!((refused.ok, counts(&db, id).0), (false, 0.0));
    settle(&db, &turn("t", "Done."), &[shown(id)], &none()).unwrap();
    assert!(say(true).ok);
    // Praise is no turn of its own: what the user says next is about the turn.
    let latest = crate::store::attribution::latest_turn_id(&db, "s").unwrap();
    assert_eq!(latest.as_deref(), Some("t"));
    // It may always say that a memory is wrong.
    let other = semantic::insert(&db, &new_fact("Other", "Something else.")).unwrap().to_string();
    assert_eq!(feedback(&db, &Feedback { id: &other, helpful: Some(false), from_model: true, ..Feedback::default() }, &none()).unwrap().applied, Some(false));
}
