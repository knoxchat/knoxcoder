// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the fixes of the write path keep true (`memory-fix-write.test.ts`). The cases that need sleep or the turn pipeline
//! are with those.

use crate::provenance::MemorySrc::{self, Assistant, Tool, User};
use crate::store::erasure::{Erase, FORGET, erase, forget_expired};
use crate::store::reconcile::{Action, Stored, content_hash, store};
use crate::store::{Db, archive, episodic, fts, lex_backfill, semantic, sessions, tiers};
use crate::testing::{TestBrain, audited, new_fact, session_in, turn};
use crate::types::SemanticCategory::{self, Decision, Fact, Insight, Preference};
use crate::types::{MemoryKind, MemoryRef, SemanticMemory, StoreInput, UpdateSemanticInput};

fn brain() -> TestBrain {
    let test = TestBrain::new();
    for (id, folder) in [("a", "project-a"), ("b", "project-b")] {
        session_in(&test.db(), id, folder);
    }
    test
}

fn said(db: &Db, category: SemanticCategory, title: &str, content: &str, session: &str, src: MemorySrc) -> Stored {
    let new = StoreInput { category, keywords: Some(title.to_lowercase()), session_id: Some(session.into()), src: Some(src), ..new_fact(title, content) };
    store(db, &new).unwrap()
}

fn row(db: &Db, id: i64) -> SemanticMemory {
    semantic::get(db, id).unwrap().unwrap()
}

fn text(db: &Db, column: &str, id: i64) -> Option<String> {
    db.value(&format!("SELECT {column} FROM brain_semantic WHERE id = ?"), [id]).unwrap()
}

fn superseded_by(db: &Db, id: i64) -> Option<i64> {
    db.value("SELECT new_id FROM brain_memory_supersessions WHERE old_id = ?", [id]).unwrap()
}

fn indexed(db: &Db, words: &str) -> Vec<i64> {
    db.values("SELECT rowid FROM brain_semantic_fts WHERE brain_semantic_fts MATCH ?", [words]).unwrap()
}

// ── FIX-12: trust on near-duplicates ──────────────────────────────────────

#[test]
fn the_assistant_never_rewrites_a_fact_of_the_user() {
    let test = brain();
    let db = test.db();
    let title = "quokkabuild cache location";
    let first = said(&db, Fact, title, "quokkabuild cache lives in the tmp folder", "a", User);
    let longer = "quokkabuild cache lives in the tmp folder and the assistant added a much longer paraphrase of the same thing";
    let second = said(&db, Fact, title, longer, "a", Assistant);
    assert_eq!((second.id, second.verdict.action), (first.id, Action::Merge));
    let kept = row(&db, first.id);
    assert_eq!((kept.content.as_str(), kept.src), ("quokkabuild cache lives in the tmp folder", Some(User)));
}

#[test]
fn a_longer_text_of_equal_trust_replaces_the_shorter() {
    let test = brain();
    let db = test.db();
    let title = "wombatlint config file";
    let first = said(&db, Fact, title, "wombatlint reads wombat.toml", "a", Assistant);
    let longer = "wombatlint reads wombat.toml from the repository root first";
    assert_eq!(said(&db, Fact, title, longer, "a", Assistant).verdict.action, Action::Update);
    assert_eq!(row(&db, first.id).content, longer);
    assert_eq!(text(&db, "content_hash", first.id), Some(content_hash(Fact, longer)));
    // The same text again is the same fact, found by its hash.
    let third = said(&db, Fact, title, longer, "a", Assistant);
    assert_eq!((third.id, third.verdict.action), (first.id, Action::Noop));
}

#[test]
fn the_user_replaces_what_the_assistant_guessed() {
    let test = brain();
    let db = test.db();
    let title = "numbatctl default region";
    let first = said(&db, Fact, title, "numbatctl default region is probably eu-west", "a", Assistant);
    let second = said(&db, Fact, title, "numbatctl default region is eu-west-2", "a", User);
    assert!(second.verdict.action == Action::Supersede && second.id != first.id);
    assert_eq!(superseded_by(&db, first.id), Some(second.id));
    assert!(row(&db, first.id).valid_to.is_some());
    assert_eq!(row(&db, second.id).src, Some(User));
}

#[test]
fn the_same_words_from_the_user_make_it_the_users() {
    let test = brain();
    let db = test.db();
    let mut ids = Vec::new();
    for (src, action, now) in [(Assistant, Action::Add, Assistant), (User, Action::Noop, User), (Tool, Action::Noop, User)] {
        let stored = said(&db, Fact, "bilbyfmt width", "bilbyfmt line width is 100", "a", src);
        assert_eq!(stored.verdict.action, action);
        assert_eq!(row(&db, stored.id).src, Some(now));
        ids.push(stored.id);
    }
    assert!(ids.iter().all(|id| *id == ids[0]));
}

// ── FIX-13: reconcile stays inside a project ──────────────────────────────

#[test]
fn a_decision_belongs_to_its_project() {
    let test = brain();
    let db = test.db();
    let title = "Package manager choice";
    let a = said(&db, Decision, title, "This repository uses npm.", "a", User);
    let b = said(&db, Decision, title, "This repository uses pnpm.", "b", User);
    assert!(b.verdict.action == Action::Add && b.id != a.id);
    let next = said(&db, Decision, title, "This repository uses yarn now.", "b", User);
    assert_eq!(next.verdict.action, Action::Supersede);
    assert_eq!((superseded_by(&db, a.id), superseded_by(&db, b.id)), (None, Some(next.id)));
    assert!(row(&db, a.id).valid_to.is_none());

    // A preference follows the user into every project.
    let a = said(&db, Preference, "Indent style", "Indent with tabs.", "a", User);
    let b = said(&db, Preference, "Indent style", "Indent with two spaces.", "b", User);
    assert_eq!((b.verdict.action, superseded_by(&db, a.id)), (Action::Supersede, Some(b.id)));
}

// ── FIX-14, FIX-17: no secrets, no copies ─────────────────────────────────

#[test]
fn a_supersession_holds_no_text() {
    let test = brain();
    let db = test.db();
    said(&db, Decision, "Log format", "Logs are plain text with the secretword zanzibar.", "a", User);
    said(&db, Decision, "Log format", "Logs are JSON lines.", "a", User);
    let reasons: Vec<String> = db.values("SELECT reason FROM brain_memory_supersessions", []).unwrap();
    assert!(reasons.len() == 1 && !reasons[0].contains("zanzibar"), "{reasons:?}");
}

#[test]
fn a_credential_is_not_stored() {
    let test = brain();
    let db = test.db();
    let content = "taipanctl staging uses postgres://svc:hunter2hunter2@db.internal:5432/app and pool size 5";
    let stored = said(&db, Fact, "taipanctl staging database", content, "a", User);
    let saved = row(&db, stored.id).content;
    assert!(!saved.contains("hunter2hunter2") && saved.contains("REDACTED") && saved.contains("pool size 5"), "{saved}");
}

#[test]
fn an_insight_is_forgotten_with_the_turn_it_quotes() {
    let test = brain();
    let db = test.db();
    let quoted = turn(&db, "a", "user", "the platypus exporter must never log the wallaby header");
    let new = StoreInput {
        category: Insight,
        session_id: Some("a".into()),
        summary_of: vec![MemoryRef::episodic(quoted)],
        ..new_fact("Recurring pattern: platypus", "Key references:\n  1. the platypus exporter must never log the wallaby header")
    };
    let insight = semantic::insert(&db, &new).unwrap();
    db.run("UPDATE brain_episodic SET parent_id = ? WHERE id = ?", (insight, quoted)).unwrap();
    assert_eq!(erase(&db, MemoryKind::Episodic, &[quoted], &Erase::new(FORGET, "test")).unwrap(), 1);
    let gone = row(&db, insight);
    assert!(gone.tombstoned_at.is_some() && gone.content.is_empty());
}

// ── FIX-15, FIX-18: conversations ─────────────────────────────────────────

#[test]
fn a_deleted_conversation_leaves_its_facts_to_the_project() {
    let test = brain();
    let db = test.db();
    session_in(&db, "gone", "project-a");
    turn(&db, "gone", "user", "the kookaburra service listens on port 7443 in staging");
    let fact = said(&db, Fact, "kookaburra staging port", "kookaburra listens on 7443 in staging", "gone", User);
    assert!(sessions::delete(&db, "gone").unwrap());
    assert!(!sessions::delete(&db, "gone").unwrap());

    assert!(!db.exists("SELECT 1 FROM brain_episodic WHERE content LIKE '%kookaburra%'", []).unwrap());
    assert!(!db.exists("SELECT 1 FROM brain_episodic_fts WHERE brain_episodic_fts MATCH 'kookaburra'", []).unwrap());
    let entries = audited(&db, "session:deleted");
    assert_eq!(entries[0]["turns_erased"], 1);
    assert!(!entries[0].to_string().contains("kookaburra"));

    // The fact lost its session, not its project.
    assert_eq!(row(&db, fact.id).source_session_id, None);
    for (session, seen) in [("a", 1), ("b", 0)] {
        let scope = crate::project::scope_of(&db, Some(session), None).unwrap();
        let mut filter = crate::store::Filter::new("id = ?");
        filter.params.push(fact.id.into());
        scope.limit_semantic(&mut filter, "");
        assert_eq!(db.count(&format!("SELECT COUNT(*) FROM brain_semantic WHERE {}", filter.sql()), filter.params([])).unwrap(), seen, "{session}");
    }
}

#[test]
fn a_session_that_is_created_late_keeps_its_turns() {
    let test = brain();
    let db = test.db();
    // The first message arrives before the session is known.
    let first = turn(&db, "late", "user", "galahlint needs the --strict flag on CI");
    sessions::create(&db, "late", "Late", "/w/project-a").unwrap();
    assert!(episodic::get(&db, first).unwrap().is_some());
    let session = sessions::get(&db, "late").unwrap().unwrap();
    assert_eq!((session.title.as_str(), session.workspace_directory.as_str()), ("Late", "/w/project-a"));
    assert!(!session.project_id.is_empty());
}

// ── FIX-21, FIX-31: time and the archive ──────────────────────────────────

#[test]
fn a_fact_whose_time_is_over_is_erased() {
    let test = brain();
    let db = test.db();
    let new = |title: &str| StoreInput { ttl_days: Some(1.0), session_id: Some("a".into()), ..new_fact(title, &format!("{title} rotates monthly")) };
    let (due, later) = (semantic::insert(&db, &new("dugong token")).unwrap(), semantic::insert(&db, &new("manatee token")).unwrap());
    // Over since an hour, in either form of the time.
    for over in ["datetime('now', '-1 hour')", "strftime('%Y-%m-%dT%H:%M:%fZ', 'now', '-1 hour')"] {
        db.run(&format!("UPDATE brain_semantic SET expires_at = {over} WHERE id = ?"), [due]).unwrap();
        assert_eq!(semantic::search(&db, "token rotates", None, 5).unwrap().iter().map(|fact| fact.id).collect::<Vec<_>>(), [later]);
    }
    assert_eq!(forget_expired(&db).unwrap(), 1);
    let gone = row(&db, due);
    assert!(gone.tombstoned_at.is_some() && gone.content.is_empty());
    assert!(row(&db, later).tombstoned_at.is_none());
}

#[test]
fn what_the_user_archived_stays_archived() {
    let test = brain();
    let db = test.db();
    let id = said(&db, Fact, "bandicoot shard count", "the bandicoot index has 12 shards", "a", User).id;
    let found = || semantic::search(&db, "bandicoot shard count", None, 5).unwrap().iter().any(|fact| fact.id == id);
    assert!(found());
    assert_eq!(archive::archive(&db, MemoryKind::Semantic, &[id], "test").unwrap(), 1);
    assert_eq!(archive::archive(&db, MemoryKind::Semantic, &[id], "test").unwrap(), 0);
    assert!(!found());
    assert_eq!(fts::frozen_ids(&db, MemoryKind::Semantic).unwrap(), [id]);
    // The forgetting model reads tiers again; it must not thaw what the user archived.
    tiers::recompute(&db, &Default::default()).unwrap();
    assert!(row(&db, id).archived_at.is_some() && !found());
    assert!(archive::restore(&db, MemoryKind::Semantic, id, None).unwrap());
    assert!(row(&db, id).archived_at.is_none() && found());
    assert!(fts::frozen_ids(&db, MemoryKind::Semantic).unwrap().is_empty());
}

// ── FIX-27: the parts of an identifier ────────────────────────────────────

#[test]
fn the_parts_of_a_name_follow_the_text() {
    let test = brain();
    let db = test.db();
    let id = said(&db, Fact, "Cache layer", "TileCacheWarmer preloads the top tiles.", "a", User).id;
    assert_eq!(text(&db, "lex_extra", id).as_deref(), Some("tile cache warmer"));
    assert_eq!(text(&db, "lex_extra", said(&db, Fact, "Paging", "The exporter pages with a cursor.", "a", User).id).as_deref(), Some(""));
    let content = "MapPrefetcher preloads the top tiles.";
    let edit = UpdateSemanticInput { id, category: Fact, title: "Cache layer".into(), content: content.into(), keywords: Some("cache".into()) };
    assert!(semantic::update(&db, &edit).unwrap());
    assert_eq!(text(&db, "lex_extra", id).as_deref(), Some("map prefetcher"));
    assert_eq!(text(&db, "content_hash", id), Some(content_hash(Fact, content)));
    assert!(indexed(&db, "\"tile cache warmer\"").is_empty());
    assert_eq!(indexed(&db, "\"map prefetcher\""), [id]);

    erase(&db, MemoryKind::Semantic, &[id], &Erase::new(FORGET, "test")).unwrap();
    assert_eq!(text(&db, "lex_extra", id).as_deref(), Some(""));
    assert!(indexed(&db, "prefetcher").is_empty());
}

#[test]
fn rows_without_the_parts_get_them() {
    let test = brain();
    let db = test.db();
    let id = db.insert("INSERT INTO brain_semantic (title, content) VALUES ('Old row', 'The QuotaLedgerSync job runs nightly.')", []).unwrap();
    assert_eq!(text(&db, "lex_extra", id), None);
    while lex_backfill::run(&db, 5000).unwrap() {}
    assert_eq!(text(&db, "lex_extra", id).as_deref(), Some("quota ledger sync"));
    assert_eq!(indexed(&db, "\"ledger sync\""), [id]);
}
