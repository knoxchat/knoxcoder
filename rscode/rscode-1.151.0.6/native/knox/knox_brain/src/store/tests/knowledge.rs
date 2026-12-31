// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What is stored about memories: graph, topics, tasks, scopes, anchors, links between words, outcomes, contradictions,
//! voided turns and pointers. (The store part of `memory-graph-list`, `memory-entity-resolution`, `memory-topic`,
//! `memory-task`, `memory-scope-tags`, `memory-anchors`, `memory-associations`, `memory-outcomes`,
//! `memory-attribution-refit`, `memory-contradiction-check`, `memory-turn-void`, `memory-summary-pointers` and
//! `memory-checkpoint-leaf`.)

use crate::anchors::{self, AnchorKind};
use crate::provenance::MemorySrc;
use crate::store::conflicts::{self, Decision, Opinion, ReviewStatus, Verdict};
use crate::store::erasure::{Erase, FORGET, erase};
use crate::store::graph::{self, EntityPage};
use crate::store::outcomes::{self, Origin, Outcomes, Replay, ReplayOutcome};
use crate::store::topics::{self, NewTopic};
use crate::store::turn_voids::{self, VoidReason};
use crate::store::{Db, attribution, episodic, org_knowledge, reconcile, scope_tags, semantic, sessions, tiers, tree};
use crate::testing::{TestBrain, assert_close, fact, new_fact, session, turn};
use crate::types::{AddEdgeInput, AddEntityInput, MemoryKind, MemoryRef, SemanticCategory, SemanticMemory, StoreInput};
use crate::{invariants, store::term_links};
use std::fs;

fn row(db: &Db, id: i64) -> SemanticMemory {
    semantic::get(db, id).unwrap().unwrap()
}

fn forget(db: &Db, id: i64) {
    assert_eq!(erase(db, MemoryKind::Semantic, &[id], &Erase::new(FORGET, "forget")).unwrap(), 1);
}

fn count(db: &Db, table: &str) -> i64 {
    db.count(&format!("SELECT COUNT(*) FROM {table}"), []).unwrap()
}

// ── Graph ─────────────────────────────────────────────────────────────────

fn entity(db: &Db, name: &str, entity_type: &str, description: &str) -> i64 {
    let new = AddEntityInput { name: name.into(), entity_type: entity_type.into(), description: Some(description.into()), ..AddEntityInput::default() };
    graph::add_entity(db, &new).unwrap()
}

fn edge(db: &Db, source_entity_id: i64, target_entity_id: i64, relationship: &str) -> i64 {
    graph::add_edge(db, &AddEdgeInput { source_entity_id, target_entity_id, relationship: relationship.into(), ..AddEdgeInput::default() }).unwrap()
}

#[test]
fn entities_are_listed_in_pages() {
    let test = TestBrain::new();
    let db = test.db();
    let (react, ts, file) = (entity(&db, "React", "framework", "UI library"), entity(&db, "TypeScript", "language", ""), entity(&db, "file", "concept", ""));
    edge(&db, react, ts, "written_in");
    edge(&db, ts, file, "compiles");
    edge(&db, react, file, "uses");
    db.batch("UPDATE brain_entities SET updated_at = '2000-01-01 00:00:00'").unwrap();
    let page = |query, entity_type, limit, offset| {
        let (entities, total) = graph::page(&db, &EntityPage { query, entity_type, limit, offset }).unwrap();
        let mut names: Vec<String> = entities.iter().map(|listed| listed.entity.name.clone()).collect();
        names.sort();
        (names, total)
    };
    let all = ["React", "TypeScript", "file"].map(str::to_owned).to_vec();
    assert_eq!(page("", None, None, 0), (all.clone(), 3));
    assert_eq!(page("*", None, None, 0), (all, 3));
    assert_eq!(page("scri", None, None, 0), (vec!["TypeScript".to_owned()], 1));
    assert_eq!(page("ui lib", None, None, 0), (vec!["React".to_owned()], 1));
    assert_eq!(page("", Some("concept"), None, 0).1, 1);
    assert_eq!(page("%", None, None, 0).1, 0);
    assert_eq!(page("", None, Some(2), 0).0.len(), 2);
    assert_eq!(page("", None, Some(2), 2), (page("", None, Some(2), 2).0, 3));
    assert_eq!(page("", None, Some(2), 2).0.len(), 1);
    let (listed, _) = graph::page(&db, &EntityPage { query: "react", ..EntityPage::default() }).unwrap();
    assert_eq!(listed[0].edge_count, 2);
    // Looking is no use.
    assert_eq!(count(&db, "brain_entities WHERE updated_at = '2000-01-01 00:00:00'"), 3);
}

#[test]
fn an_alias_stands_for_its_entity() {
    let test = TestBrain::new();
    let db = test.db();
    let full = entity(&db, "TypeScript", "technology", "Language");
    let (alias, other) = (entity(&db, "TS", "technology", ""), entity(&db, "React", "technology", ""));
    graph::set_canonical(&db, alias, Some(full)).unwrap();
    assert_eq!(graph::canonical_id(&db, alias).unwrap(), full);
    assert_eq!(graph::get(&db, alias).unwrap().unwrap().canonical_id, Some(full));
    assert_eq!(graph::find(&db, &["ts"], "technology").unwrap()[0].id, alias);
    let mut cluster = graph::cluster_ids(&db, alias).unwrap();
    cluster.sort_unstable();
    assert_eq!(cluster, [full, alias]);
    // An edge of the alias is one of the entity.
    let link = edge(&db, alias, other, "used_with");
    assert_eq!(graph::edges_of(&db, full).unwrap().iter().map(|edge| edge.id).collect::<Vec<_>>(), [link]);
    db.run("UPDATE brain_graph_edges SET valid_to = datetime('now', '-1 day') WHERE id = ?", [link]).unwrap();
    assert!(graph::edges_of(&db, full).unwrap().is_empty());
    // Three rows, two entities.
    assert_eq!((count(&db, "brain_entities"), graph::stats(&db).unwrap().entities), (3, 2));
}

#[test]
fn a_closed_fact_stays_but_is_not_found() {
    let test = TestBrain::new();
    let db = test.db();
    let (open, closed) =
        (fact(&db, "Mem26LiveQuartz", "Mem26LiveQuartz is the formatter."), fact(&db, "Mem26ClosedQuartz", "Mem26ClosedQuartz was the old formatter."));
    let legacy = fact(&db, "Mem26LegacyNullQuartz", "Mem26LegacyNullQuartz has no validity bounds.");
    db.batch(&format!(
        "UPDATE brain_semantic SET valid_to = datetime('now', '-1 day') WHERE id = {closed}; UPDATE brain_semantic SET valid_from = NULL WHERE id = {legacy};"
    ))
    .unwrap();
    let found = |word| semantic::search(&db, word, None, 5).unwrap().iter().map(|fact| fact.id).collect::<Vec<_>>();
    assert_eq!((found("Mem26LiveQuartz"), found("Mem26ClosedQuartz"), found("Mem26LegacyNullQuartz")), (vec![open], vec![], vec![legacy]));
    assert!(row(&db, closed).content.contains("old formatter"));
}

// ── Topics and tasks ──────────────────────────────────────────────────────

#[test]
fn a_fact_names_the_topic_and_the_task_at_hand() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s");
    let said = |title: &str| {
        let new = StoreInput { session_id: Some("s".into()), ..new_fact(title, &format!("{title} is decided")) };
        row(&db, semantic::insert(&db, &new).unwrap())
    };
    let before = said("Nothing");
    assert_eq!((before.topic_id, before.task_id), (None, None));

    let topic = |topic, start| topics::add_topic(&db, &NewTopic { session_id: "s", topic, keywords: "", start, end: start + 2, confidence: 0.8 }).unwrap();
    let auth = topic("Auth", 0);
    let first = topics::open_task(&db, "s", "OAuth login", Some(auth)).unwrap();
    let login = said("Login");
    assert_eq!((login.topic_id, login.task_id.as_ref()), (Some(auth), Some(&first.id)));

    topics::close_task(&db, &first.id).unwrap();
    assert!(topics::current_task(&db, "s").unwrap().is_none());
    let docs = topic("Docs", 3);
    let second = topics::open_task(&db, "s", "README badges", None).unwrap();
    topics::set_task_topic(&db, &second.id, docs).unwrap();
    let badges = said("Badges");
    assert_eq!((badges.topic_id, badges.task_id.as_ref()), (Some(docs), Some(&second.id)));

    let names: Vec<String> = topics::topics(&db, "s").unwrap().into_iter().map(|topic| topic.topic).collect();
    assert_eq!(names, ["Auth", "Docs"]);
    let tasks = topics::tasks(&db, "s").unwrap();
    assert_eq!(tasks.iter().map(|task| (task.topic_id, task.closed_at.is_some())).collect::<Vec<_>>(), [(Some(auth), true), (Some(docs), false)]);
}

#[test]
fn a_session_without_a_topic_gets_one() {
    let test = TestBrain::new();
    let db = test.db();
    for id in ["named", "words", "plain"] {
        session(&db, id);
    }
    assert_eq!(topics::current_topic(&db, "named", " Login ", "jwt").unwrap().topic, "Login");
    assert_eq!(topics::current_topic(&db, "words", "", "jwt, of, oauth cookie, refresh, more").unwrap().topic, "Jwt / Oauth / Cookie / Refresh");
    let plain = topics::current_topic(&db, "plain", "", "").unwrap();
    assert_eq!(plain.topic, "Current");
    assert_eq!(topics::current_topic(&db, "plain", "Other", "").unwrap().id, plain.id);
}

// ── Scopes (ORG-080) ──────────────────────────────────────────────────────

#[test]
fn scopes_go_with_their_fact() {
    let test = TestBrain::new();
    let db = test.db();
    let scoped = |title: &str, scopes: &[&str]| {
        let new = StoreInput { scopes: scopes.iter().map(|scope| (*scope).into()).collect(), ..new_fact(title, &format!("{title} content")) };
        reconcile::store(&db, &new).unwrap().id
    };
    let id = scoped("Token refresh race", &["file:src/auth/session.ts", "team:auth", "nope:x"]);
    let of = |id| scope_tags::of(&db, MemoryKind::Semantic, &[id]).unwrap().remove(&id);
    assert_eq!(of(id).map(|tags| tags.len()), Some(2));
    assert_eq!(scope_tags::facts_with(&db, &["file:src/auth/session.ts"], 10, "").unwrap(), [id]);
    forget(&db, id);
    assert_eq!(of(id), None);
    assert!(scope_tags::facts_with(&db, &["file:src/auth/session.ts"], 10, "").unwrap().is_empty());
    assert!(invariants::check_erasure(&db).unwrap().met);

    let leaky = scoped("Leaky", &["ticket:KX-9"]);
    forget(&db, leaky);
    db.run("INSERT INTO brain_tags (memory_type, memory_id, tag) VALUES ('semantic', ?, 'scope:ticket:kx-9')", [leaky]).unwrap();
    let report = invariants::check_erasure(&db).unwrap();
    assert!(!report.met && report.leak_ids.iter().any(|leak| leak.id == leaky && leak.reason == "tags"), "{report:?}");
}

// ── Anchors ───────────────────────────────────────────────────────────────

const HTTP_TS: &str = "import { sleep } from \"./sleep\";

export async function fetchWithRetry(url: string): Promise<Response> {
  for (let attempt = 0; attempt < 3; attempt++) {
    const res = await fetch(url);
    if (res.ok) {
      return res;
    }
    await sleep(200 * 2 ** attempt);
  }
  throw new Error(\"gave up\");
}

export function buildHeaders(token: string) {
  return { authorization: token };
}
";

#[test]
fn a_fact_about_code_follows_the_code() {
    let test = TestBrain::new();
    let db = test.db();
    let root = test.dir.path().join("workspace");
    let write = |path: &str, text: &str| {
        fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
        fs::write(root.join(path), text).unwrap();
    };
    write("src/net/http.ts", HTTP_TS);
    sessions::create(&db, "s", "anchors", &root.to_string_lossy()).unwrap();
    let store = |title: &str, content: &str| {
        let new = StoreInput { session_id: Some("s".into()), src: Some(MemorySrc::User), keywords: Some(title.into()), ..new_fact(title, content) };
        reconcile::store(&db, &new).unwrap().id
    };
    let anchors_of = |id: i64| -> Vec<(AnchorKind, String, String, Option<String>)> {
        db.rows("SELECT kind, ref, version, stale_at FROM brain_memory_anchors WHERE memory_id = ?", [id]).unwrap()
    };
    let text = "fetchWithRetry in src/net/http.ts retries three times with exponential delays.";
    let id = store("fetchWithRetry attempts", text);
    let before = anchors_of(id);
    assert_eq!((before.len(), before[0].0, before[0].1.as_str()), (1, AnchorKind::Symbol, "src/net/http.ts#fetchWithRetry"));
    let check = || anchors::check(&db, &[id], &root).unwrap().remove(&id);
    assert_eq!(check(), None);

    // An edit elsewhere in the file does not touch this definition.
    write("src/net/http.ts", &HTTP_TS.replace("{ authorization: token }", "{ authorization: `Bearer ${token}` }"));
    assert_eq!(check(), None);
    write("src/net/http.ts", &HTTP_TS.replace("attempt < 3", "attempt < 5"));
    let note = anchors::note(check().as_ref());
    assert!(note.contains("written against an earlier version of src/net/http.ts#fetchWithRetry"), "{note}");
    assert!(anchors_of(id)[0].3.is_some());

    // The same fact again is an observation of the code as it is now.
    assert_eq!(store("fetchWithRetry attempts", text), id);
    let after = anchors_of(id);
    assert!(after[0].3.is_none() && after[0].2 != before[0].2);
    assert_eq!(check(), None);

    // A workspace that is not there says nothing about its files.
    assert!(anchors::check(&db, &[id], &root.join("unmounted")).unwrap().is_empty());
    assert!(anchors_of(store("Package manager", "Use pnpm in this repository, never npm.")).is_empty());

    write("src/legacy/report.ts", "export function buildLegacyReport() {\n  return 1;\n}\n");
    let legacy = store("Legacy report builder", "buildLegacyReport in src/legacy/report.ts still feeds the finance export.");
    assert_eq!(anchors_of(legacy).len(), 1);
    fs::remove_file(root.join("src/legacy/report.ts")).unwrap();
    let gone = anchors::check(&db, &[legacy], &root).unwrap().remove(&legacy).unwrap();
    assert!(gone.closed && anchors::note(Some(&gone)).is_empty());
    // Closed like a superseded fact: still in the history.
    let closed = row(&db, legacy);
    assert!(closed.valid_to.is_some() && closed.closed_at.is_some() && closed.tombstoned_at.is_none() && closed.content.contains("buildLegacyReport"));
    forget(&db, legacy);
    assert!(anchors_of(legacy).is_empty());
}

// ── Links between words (NEW-12) ──────────────────────────────────────────

fn cited(db: &Db, question: &str, id: i64, turn_id: &str, age: &str) {
    turn(db, "s", "user", question);
    db.run(
        "INSERT INTO brain_attribution (turn_id, session_id, mem_type, mem_id, injected, cited, helpful, created_at)
         VALUES (?, 's', 'semantic', ?, 1, 1, 1, datetime('now', ?))",
        (turn_id, id.to_string(), age),
    )
    .unwrap();
}

#[test]
fn a_question_learns_the_words_of_its_answer() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s");
    let deploy = fact(&db, "Rollout procedure", "Releases go out with rollout_canary at ten percent, then full.");
    fact(&db, "Lunch order", "The team orders noodles on Thursdays.");
    let question = "when did we last ship the gateway";
    assert!(term_links::of_query(&db, question).unwrap().is_empty());
    cited(&db, "how do we ship the gateway", deploy, "1", "-0 minutes");
    cited(&db, "what is the way to ship a gateway build", deploy, "2", "-0 minutes");
    assert!(term_links::learn(&db, 200).unwrap() > 0);

    let links = term_links::of_query(&db, question).unwrap();
    let targets: std::collections::HashSet<&str> = links.iter().map(|link| link.term.as_str()).collect();
    assert!(!links.is_empty() && targets.len() <= 4);
    for link in &links {
        assert!(["ship", "gateway"].contains(&link.source.as_str()) && !question.contains(&link.term), "{link:?}");
        assert!((0.2..0.4).contains(&link.weight), "{link:?}");
    }
    // The log is read once.
    assert_eq!(term_links::learn(&db, 200).unwrap(), 0);
    forget(&db, deploy);
    assert_eq!(count(&db, "brain_term_links"), 0);
    assert!(term_links::of_query(&db, question).unwrap().is_empty());
}

#[test]
fn an_old_citation_and_one_of_a_web_page_link_nothing() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s");
    let flag = fact(&db, "Flag service", "Toggles live in the heron registry.");
    cited(&db, "where are the switches kept", flag, "old", "-200 days");
    db.run("UPDATE brain_episodic SET created_at = datetime('now', '-201 days')", []).unwrap();
    assert!(term_links::learn(&db, 200).unwrap() > 0);
    // 200 days are more than six half-lives.
    assert!(term_links::of_query(&db, "where are the switches kept").unwrap().is_empty());

    let page =
        semantic::insert(&db, &StoreInput { src: Some(MemorySrc::External), ..new_fact("Vendor page", "The osprey plan includes priority support.") }).unwrap();
    for turn_id in ["a", "b"] {
        cited(&db, "which tier has faster help", page, turn_id, "-0 minutes");
    }
    assert_eq!(term_links::learn(&db, 200).unwrap(), 0);
}

// ── Outcomes (MC-51, MEM-18) ──────────────────────────────────────────────

#[test]
fn an_outcome_moves_utility_and_strength() {
    let test = TestBrain::new();
    let db = test.db();
    let id = fact(&db, "zephyrlint rule alpha", "zephyrlint rule alpha applies to imports");
    let start = row(&db, id);
    outcomes::record(&db, &[id, id, 0], true, Origin { turn_id: "ok", ..Origin::default() }).unwrap();
    let helped = row(&db, id);
    assert_eq!((helped.helpful_count, helped.unhelpful_count), (1.0, 0.0));
    outcomes::record(&db, &[id], false, Origin::default()).unwrap();
    let reverted = row(&db, id);
    assert_eq!((reverted.helpful_count, reverted.unhelpful_count), (1.0, 1.0));
    assert_close(reverted.stability.unwrap(), helped.stability.unwrap() * 0.3, 1e-10);
    assert!(helped.stability >= start.stability);
    assert_eq!(outcomes::of(&db, &[id, 77]).unwrap(), [(id, Outcomes { verified: 1, reverted: 1 })].into());
    let log = attribution::log(&db).unwrap();
    assert_eq!(log.iter().map(|row| (row.injected, row.cited, row.helpful)).collect::<Vec<_>>(), [(true, true, Some(true)), (true, true, Some(false))]);
    assert!(log[0].turn_id.as_deref() == Some("ok") && log[1].turn_id.as_deref().unwrap().starts_with(&format!("outcome:{id}:reverted:")));
}

#[test]
fn a_replay_counts_for_the_recipe_and_its_fact() {
    let test = TestBrain::new();
    let db = test.db();
    let id = fact(&db, "Create a Button component", "workflow for creating a Button component");
    db.run("UPDATE brain_semantic SET last_accessed_at = datetime('now', '-10 days')", []).unwrap();
    let before = row(&db, id);
    let replay = |outcome, count| {
        let replay = Replay { recipe_id: "r1", memory_id: Some(id), session_id: None, outcome, count };
        outcomes::record_replay(&db, &replay).unwrap();
        row(&db, id)
    };
    let helped = replay(ReplayOutcome::Ok, 1);
    assert!(helped.helpful_count == 1.0 && helped.stability > before.stability);
    let after = replay(ReplayOutcome::Reverted, 1);
    assert_eq!(after.unhelpful_count, 1.0);
    assert_close(after.stability.unwrap(), helped.stability.unwrap() * 0.3, 1e-8);
    // A recipe that failed its own check says nothing about a turn.
    replay(ReplayOutcome::FailedVerify, 1);
    assert_eq!(outcomes::of(&db, &[id]).unwrap()[&id], Outcomes { verified: 1, reverted: 1 });
    let recipe: Vec<(String, Option<i64>)> =
        db.rows("SELECT turn_id, helpful FROM brain_attribution WHERE mem_type = 'recipe' AND mem_id = 'r1' ORDER BY id", []).unwrap();
    assert_eq!(recipe, [("recipe-ok:r1:1".into(), Some(1)), ("recipe-reverted:r1:1".into(), Some(0)), ("recipe-failedVerify:r1:1".into(), Some(0))]);
}

// ── Contradictions (NEW-13) ───────────────────────────────────────────────

fn decision(db: &Db, title: &str, content: &str) -> i64 {
    semantic::insert(db, &StoreInput { category: SemanticCategory::Decision, ..new_fact(title, content) }).unwrap()
}

#[test]
fn a_pair_in_doubt_waits_for_the_user() {
    let test = TestBrain::new();
    let db = test.db();
    let a = decision(&db, "Cache lifetime", "Listings are cached for 60 seconds.");
    let b = decision(&db, "Cache lifetime", "Listings are cached for five minutes in staging.");
    assert_eq!(conflicts::status(&db, a, b).unwrap(), None);
    let doubt = Opinion { verdict: Verdict::Conflict, confidence: 0.5 };
    conflicts::record(&db, a, b, doubt, ReviewStatus::Pending).unwrap();
    let pending = conflicts::pending(&db, 50).unwrap();
    assert_eq!((pending.len(), pending[0].older.id, pending[0].newer.id), (1, a, b));
    assert!(row(&db, a).valid_to.is_none() && row(&db, b).valid_to.is_none());

    assert!(conflicts::resolve(&db, pending[0].id, Decision::CloseOlder).unwrap());
    assert!(row(&db, a).valid_to.is_some() && row(&db, b).valid_to.is_none());
    assert!(conflicts::pending(&db, 50).unwrap().is_empty());
    assert!(!conflicts::resolve(&db, pending[0].id, Decision::KeepBoth).unwrap());
}

#[test]
fn keeping_both_is_remembered_until_one_is_erased() {
    let test = TestBrain::new();
    let db = test.db();
    let (a, b) = (decision(&db, "Log format", "Logs are JSON lines."), decision(&db, "Log format", "Logs are JSON lines with a request id."));
    conflicts::record(&db, a, b, Opinion::default(), ReviewStatus::Pending).unwrap();
    let id = conflicts::pending(&db, 50).unwrap()[0].id;
    assert!(conflicts::resolve(&db, id, Decision::KeepBoth).unwrap());
    assert_eq!(conflicts::status(&db, a, b).unwrap(), Some(ReviewStatus::Compatible));
    assert!(row(&db, a).valid_to.is_none() && row(&db, b).valid_to.is_none());
    forget(&db, a);
    assert_eq!(count(&db, "brain_conflict_reviews"), 0);
}

#[test]
fn an_opinion_of_a_model_is_read_with_care() {
    let read = |reply| conflicts::parse_opinion(reply).map(|opinion| (opinion.verdict, opinion.confidence));
    assert_eq!(read(r#"{"verdict":"conflict","confidence":0.9}"#), Some((Verdict::Conflict, 0.9)));
    assert_eq!(read(r#"Sure: {"verdict": "compatible", "confidence": 2}"#), Some((Verdict::Compatible, 1.0)));
    assert_eq!(read(r#"{"verdict":"maybe"}"#), Some((Verdict::Unsure, 0.0)));
    assert_eq!(read("no json"), None);
}

// ── Voided turns ──────────────────────────────────────────────────────────

#[test]
fn a_turn_that_was_taken_back_is_void() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s");
    session(&db, "empty");
    let id = fact(&db, "Port", "It listens on 9200");
    cited(&db, "add a healthcheck to the service", id, "s-t1", "-2 minutes");
    assert_eq!(turn_voids::void_latest(&db, "s", VoidReason::CheckpointRestore).unwrap().as_deref(), Some("s-t1"));
    assert_eq!(turn_voids::reason_of(&db, "s-t1").unwrap(), Some(VoidReason::CheckpointRestore));
    for session in ["empty", ""] {
        assert_eq!(turn_voids::void_latest(&db, session, VoidReason::CheckpointRestore).unwrap(), None);
    }

    assert!(!turn_voids::is_resend(&db, "s").unwrap());
    turn(&db, "s", "user", "add a healthcheck   to the service");
    assert!(turn_voids::is_resend(&db, "s").unwrap());
    turn(&db, "s", "user", "ok, now add metrics as well");
    assert!(!turn_voids::is_resend(&db, "s").unwrap());

    assert!(sessions::delete(&db, "s").unwrap());
    assert_eq!(turn_voids::reason_of(&db, "s-t1").unwrap(), None);
}

// ── Pointers (MEM-05, MEM-38) ─────────────────────────────────────────────

#[test]
fn the_sources_of_a_summary_are_read() {
    let refs = tree::parse_sources(Some(r#"[{"type":"semantic","id":4},{"type":"episodic","id":9}]"#));
    assert_eq!(refs, [MemoryRef::semantic(4), MemoryRef::episodic(9)]);
    assert_eq!(tree::parse_sources(Some("[3, 5]")), [MemoryRef::episodic(3), MemoryRef::episodic(5)]);
    assert!(tree::parse_sources(None).is_empty() && tree::parse_sources(Some("{")).is_empty());
}

#[test]
fn a_summary_points_at_the_turns_which_stay() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s");
    let texts = ["We decided on oauth jwt refresh for the auth service.", "Keep the refresh cookie http-only and rotate it."];
    let turns = texts.map(|text| turn(&db, "s", "user", text));
    let update = sessions::SessionUpdate { summary: Some("OAuth with a rotated cookie"), ..Default::default() };
    sessions::update(&db, "s", &update).unwrap();
    let kept = sessions::get(&db, "s").unwrap().unwrap();
    assert_eq!(kept.summary.as_deref(), Some("OAuth with a rotated cookie"));
    let leaves = |node| tree::children(&db, node).unwrap().into_iter().filter_map(|child| child.leaf).collect::<Vec<_>>();
    assert_eq!(leaves(kept.summary_node_id.unwrap()), turns.map(MemoryRef::episodic));
    assert_eq!(episodic::of_session(&db, "s", 10).unwrap().iter().map(|turn| turn.content.as_str()).collect::<Vec<_>>(), texts);
    // Written again it keeps its node and takes in what came since.
    let third = turn(&db, "s", "user", "And log it.");
    sessions::update(&db, "s", &update).unwrap();
    assert_eq!(sessions::get(&db, "s").unwrap().unwrap().summary_node_id, kept.summary_node_id);
    assert_eq!(leaves(kept.summary_node_id.unwrap()).last(), Some(&MemoryRef::episodic(third)));
}

/// A cold memory gets a pointer in the tree; its text is never replaced by a packed one.
#[test]
fn a_cold_memory_keeps_its_text() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s");
    let long = format!("frozenleafpointer {}", "alpha bravo charlie delta echo foxtrot golf hotel india ".repeat(8));
    let id = semantic::insert(&db, &StoreInput { importance: Some(0.9), ..new_fact("Cold leaf that must survive sleep", &long) }).unwrap();
    db.run("UPDATE brain_semantic SET stability = 14, last_accessed_at = datetime('now', '-300 days') WHERE id = ?", [id]).unwrap();
    tiers::consolidate(&db, &Default::default()).unwrap();
    assert_eq!(row(&db, id).tier, crate::types::MemoryTier::Cold);
    let stored: Option<String> = db.value("SELECT content FROM brain_semantic WHERE id = ?", [id]).unwrap();
    assert_eq!(stored.as_deref(), Some(long.as_str()));
    assert_eq!(count(&db, "brain_summary_tree WHERE kind = 'leaf' AND leaf_type = 'semantic'"), 1);
}

#[test]
fn the_leaf_of_a_file_checkpoint_is_found_by_its_id() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s");
    let leaf = |checkpoint: &str| {
        let metadata = serde_json::json!({ "kind": "checkpoint", "workspaceCheckpointId": checkpoint });
        let content = format!("checkpoint_id={checkpoint} files: src/auth.ts");
        let new =
            episodic::NewTurn { session_id: "s", role: "system", content: &content, metadata: metadata.as_object().unwrap().clone(), ..Default::default() };
        episodic::add(&db, &new).unwrap()
    };
    let (login, _other) = (leaf("ws-login"), leaf("ws-login-2"));
    let found = episodic::checkpoint_leaf(&db, "ws-login").unwrap().unwrap();
    assert_eq!((found.id, found.session_id.as_str()), (login, "s"));
    assert!(episodic::checkpoint_leaf(&db, "ws").unwrap().is_none() && episodic::checkpoint_leaf(&db, "").unwrap().is_none());
    let new = episodic::Rewrite { content: "checkpoint_id=ws-login files: src/session.ts", ..Default::default() };
    assert!(episodic::rewrite(&db, login, &new).unwrap());
    assert!(episodic::get(&db, login).unwrap().unwrap().content.contains("src/session.ts"));
    assert_eq!(episodic::search(&db, "session", None, 5).unwrap().len(), 1);
}

// ── What a Department files (ORG-184, ORG-185) ────────────────────────────

#[test]
fn a_landing_that_is_undone_closes_what_it_filed() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "org");
    session(&db, "chat");
    let filed = |session: &str, title: &str, src, tickets: &[&str]| {
        let scopes = tickets.iter().map(|ticket| format!("ticket:{ticket}")).collect();
        let new = StoreInput { session_id: Some(session.into()), src: Some(src), scopes, ..new_fact(title, &format!("{title} content")) };
        reconcile::store(&db, &new).unwrap().id
    };
    let lost = filed("org", "Lost", MemorySrc::Assistant, &["KX-1"]);
    let shared = filed("org", "Shared", MemorySrc::Assistant, &["KX-1", "KX-2"]);
    let users = filed("org", "Users", MemorySrc::User, &["KX-1"]);
    let other = filed("chat", "Other", MemorySrc::Assistant, &["KX-1"]);
    let plain = filed("org", "Plain", MemorySrc::Assistant, &[]);
    let closed = org_knowledge::close(&db, "org", &[lost, shared, users, other, plain], &["KX-1"]).unwrap();
    assert_eq!(closed.iter().map(|row| row.id).collect::<Vec<_>>(), [lost]);
    let is_open = |id| row(&db, id).valid_to.is_none();
    assert!(!is_open(lost) && [shared, users, other, plain].into_iter().all(is_open));

    // Another session does not reopen it, and a closure that is not this one is left alone.
    assert!(org_knowledge::reopen(&db, "chat", &closed).unwrap().is_empty());
    let stale = org_knowledge::ClosedRow { closed_at: "2026-01-01 00:00:00".into(), ..closed[0].clone() };
    assert!(org_knowledge::reopen(&db, "org", &[stale]).unwrap().is_empty());
    assert_eq!(org_knowledge::reopen(&db, "org", &closed).unwrap(), [lost]);
    assert!(is_open(lost));

    // Filed anew while it was closed: there is one open row per text.
    let closed = org_knowledge::close(&db, "org", &[lost], &["KX-1"]).unwrap();
    let anew = filed("org", "Lost", MemorySrc::Assistant, &["KX-3"]);
    assert_ne!(anew, lost);
    assert!(org_knowledge::reopen(&db, "org", &closed).unwrap().is_empty());
    assert_eq!(org_knowledge::titles(&db, &[plain, 999]).unwrap(), [(plain, "Plain".to_owned())].into());
}

#[test]
fn a_department_replaces_only_its_own_rows() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "org");
    let filed = |title: &str, src| {
        semantic::insert(&db, &StoreInput { session_id: Some("org".into()), src: Some(src), ..new_fact(title, &format!("{title} content")) }).unwrap()
    };
    let (old, new) = (filed("Old", MemorySrc::Assistant), filed("New", MemorySrc::Assistant));
    let users = filed("Users", MemorySrc::User);
    let may = |old, new| org_knowledge::may_supersede(&db, "org", old, new).unwrap();
    assert!(may(old, new) && !may(old, old) && !may(users, new) && !may(old, 999));
    assert!(!org_knowledge::may_supersede(&db, "chat", old, new).unwrap());

    crate::store::supersession::mark(&db, old, new, "librarian").unwrap();
    assert!(row(&db, old).valid_to.is_some());
    assert!(!org_knowledge::unsupersede(&db, "chat", old, new).unwrap());
    assert!(org_knowledge::unsupersede(&db, "org", old, new).unwrap());
    assert!(row(&db, old).valid_to.is_none() && !org_knowledge::unsupersede(&db, "org", old, new).unwrap());
}

#[test]
fn a_reverted_landing_takes_its_credit_back() {
    let test = TestBrain::new();
    let db = test.db();
    let id = fact(&db, "Port", "It listens on 9200");
    outcomes::record(&db, &[id], true, Origin { turn_id: "t", ..Origin::default() }).unwrap();
    let strength = row(&db, id).stability;
    assert_eq!(org_knowledge::withdraw_credit(&db, "t").unwrap(), 1);
    assert_eq!((row(&db, id).helpful_count, row(&db, id).stability), (0.0, strength));
    assert_eq!(attribution::of_turn(&db, "t").unwrap()[0].helpful, None);
    assert_eq!(org_knowledge::withdraw_credit(&db, "t").unwrap(), 0);

    let leaf = turn(&db, "checkpoint:ws-1", "system", "checkpoint_id=ws-1");
    session(&db, "org");
    session(&db, "s");
    let own = turn(&db, "s", "user", "hello");
    for id in [leaf, own] {
        org_knowledge::adopt_checkpoint_leaf(&db, id, "org").unwrap();
    }
    let session_of = |id| episodic::get(&db, id).unwrap().unwrap().session_id;
    assert_eq!((session_of(leaf), session_of(own)), ("org".into(), "s".into()));
}

/// ORG-182: what was filed with no session gets one, if it has the scope and the project does not know it.
#[test]
fn facts_without_a_session_are_adopted_by_scope() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "org");
    let filed = |title: &str, session_id: Option<&str>, scope: &str| {
        let new = StoreInput { session_id: session_id.map(str::to_owned), scopes: vec![scope.into()], ..new_fact(title, &format!("{title} content")) };
        reconcile::store(&db, &new).unwrap().id
    };
    let (lost, other) = (filed("Lost", None, "ticket:KX-1"), filed("Other", None, "ticket:KX-2"));
    let (known, twin) = (filed("Known", Some("org"), "ticket:KX-1"), filed("Known", None, "ticket:KX-1"));
    assert_ne!(known, twin);
    let facts = [(lost, "ticket:KX-1"), (other, "ticket:KX-1"), (twin, "ticket:KX-1"), (known, "nonsense")];
    assert_eq!(scope_tags::adopt(&db, "org", &facts).unwrap(), 1);
    assert_eq!(row(&db, lost).source_session_id.as_deref(), Some("org"));
    assert!(row(&db, other).source_session_id.is_none() && row(&db, twin).source_session_id.is_none());
    let projects = scope_tags::projects_of(&db, &[lost, known, other]).unwrap();
    assert!(projects[&lost] == projects[&known] && projects.get(&other).is_none_or(String::is_empty));
}

/// The turns after a file checkpoint that was restored go; the conversation before it stays.
#[test]
fn a_rewound_conversation_loses_its_later_turns() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s");
    session(&db, "t");
    let (before, after, elsewhere) = (turn(&db, "s", "user", "before"), turn(&db, "s", "user", "after"), turn(&db, "t", "user", "elsewhere"));
    db.batch(&format!(
        "UPDATE brain_episodic SET created_at = '2026-05-01 10:00:00' WHERE id = {before}; UPDATE brain_episodic SET created_at = '2026-05-01 12:00:00' WHERE id != {before};"
    ))
    .unwrap();
    assert_eq!(sessions::trim_after(&db, "s", "2026-05-01T11:00:00.000Z").unwrap(), 1);
    let left: Vec<i64> = db.values("SELECT id FROM brain_episodic ORDER BY id", []).unwrap();
    assert_eq!(left, [before, elsewhere]);
    assert!(!left.contains(&after) && episodic::search(&db, "after", None, 5).unwrap().is_empty());
}

/// IMP-22.
#[test]
fn a_conversation_with_what_was_learned_in_it() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s");
    turn(&db, "s", "user", "Remember that we ship on Fridays.");
    turn(&db, "s", "assistant", "Noted.");
    semantic::insert(&db, &StoreInput { session_id: Some("s".into()), ..new_fact("Release day", "We ship on Fridays") }).unwrap();
    let history = sessions::history(&db, "s", 500, 200).unwrap();
    assert_eq!((history.episodic.len(), history.semantic.len(), history.message_count), (2, 1, 2));
    assert!(history.session.is_some() && history.token_estimate > 0 && history.topics.is_empty());
    assert_eq!(sessions::history(&db, "s", 1, 0).unwrap().episodic.len(), 1);
    assert!(sessions::history(&db, "unknown", 1, 1).unwrap().session.is_none());
}
