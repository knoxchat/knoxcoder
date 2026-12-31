// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Writing facts and turns (`memory-write-path.test.ts`, the store part of `memory-fix-write.test.ts`).

use crate::provenance::MemorySrc;
use crate::store::filters::{AsOf, Bitemporal};
use crate::store::reconcile::{self, Action, content_hash};
use crate::store::{Db, episodic, semantic};
use crate::testing::{TestBrain, audited, fact, new_fact, session, session_in, turn};
use crate::types::{SemanticCategory, StoreInput};

/// The facts of a title that are valid.
fn valid(db: &Db, title: &str) -> i64 {
    db.count(
        "SELECT COUNT(*) FROM brain_semantic WHERE tombstoned_at IS NULL AND valid_to IS NULL
           AND id NOT IN (SELECT old_id FROM brain_memory_supersessions) AND title = ?",
        [title],
    )
    .unwrap()
}

fn src_of(db: &Db, id: i64) -> Option<MemorySrc> {
    semantic::get(db, id).unwrap().unwrap().src
}

#[test]
fn case_and_spacing_make_no_other_fact() {
    let hash = |text| content_hash(SemanticCategory::Fact, text);
    assert_eq!(hash("Use  Bun\nfor scripts"), hash("use bun for scripts"));
    assert_ne!(hash("x"), content_hash(SemanticCategory::Decision, "x"));
}

#[test]
fn a_memory_says_who_said_it() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s");
    let said = fact(&db, "Default src", "default src fact");
    let read = semantic::insert(&db, &StoreInput { src: Some(MemorySrc::Tool), ..new_fact("Tool src", "tool src fact") }).unwrap();
    assert_eq!((src_of(&db, said), src_of(&db, read)), (Some(MemorySrc::Assistant), Some(MemorySrc::Tool)));
    assert!(semantic::get(&db, said).unwrap().unwrap().recorded_at.is_some());
    for (role, src) in [("user", MemorySrc::User), ("assistant", MemorySrc::Assistant), ("tool", MemorySrc::Tool)] {
        let id = turn(&db, "s", role, "hello");
        assert_eq!(episodic::get(&db, id).unwrap().unwrap().src, Some(src), "{role}");
    }
}

/// What a version from before MEM-47 writes while this one runs gets its source when the brain is opened again.
#[test]
fn rows_of_an_older_version_get_a_source() {
    let test = TestBrain::new();
    test.db()
        .batch(
            "INSERT INTO brain_sessions (id) VALUES ('s');
             INSERT INTO brain_semantic (category, title, content, source_session_id, src, recorded_at) VALUES ('fact', 'legacy', 'legacy row', 's', NULL, NULL);
             INSERT INTO brain_episodic (session_id, role, content, src) VALUES ('s', 'user', 'legacy turn', NULL), ('s', 'tool', 'legacy tool', NULL);",
        )
        .unwrap();
    test.brain.close();
    let db = test.db();
    let row: Option<(String, Option<String>)> = db.row("SELECT src, recorded_at FROM brain_semantic", []).unwrap();
    assert!(matches!(row, Some((src, Some(_))) if src == "assistant"));
    assert_eq!(db.values::<String>("SELECT src FROM brain_episodic ORDER BY id", []).unwrap(), ["user", "tool"]);
}

#[test]
fn a_tool_cannot_close_a_decision_of_the_user() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s");
    let say = |content: &str, src| {
        let new = StoreInput {
            category: SemanticCategory::Decision,
            keywords: Some("indentation, style".into()),
            session_id: Some("s".into()),
            src: Some(src),
            ..new_fact("Indentation style", content)
        };
        reconcile::store(&db, &new).unwrap()
    };
    let first = say("Use tabs for indentation", MemorySrc::User);
    assert_eq!(first.verdict.action, Action::Add);
    let blocked = say("Use spaces for indentation", MemorySrc::Tool);
    assert!(blocked.verdict.action == Action::Add && blocked.verdict.trust_blocked && blocked.id != first.id);
    assert!(!db.exists("SELECT 1 FROM brain_memory_supersessions WHERE old_id = ?", [first.id]).unwrap());
    let confirmed = say("Use spaces for indentation everywhere", MemorySrc::Assistant);
    assert!(matches!(confirmed.verdict.action, Action::Supersede | Action::Update | Action::Merge), "{:?}", confirmed.verdict);
}

#[test]
fn every_verdict() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s");
    let store = |category, title: &str, keywords: &str, content: &str| {
        let new =
            StoreInput { category, keywords: Some(keywords.into()), session_id: Some("s".into()), src: Some(MemorySrc::User), ..new_fact(title, content) };
        let stored = reconcile::store(&db, &new).unwrap();
        (stored.id, stored.verdict.action, stored.is_duplicate())
    };
    let say = |content| store(SemanticCategory::Fact, "Reconcile alpha", "alpha, bravo", content);
    let (first, action, known) = say("alpha bravo base content");
    assert_eq!((action, known), (Action::Add, false));
    assert_eq!(say("Alpha  Bravo base Content"), (first, Action::Noop, true));
    assert_eq!(say("alpha bravo base content with a much longer explanation attached"), (first, Action::Update, true));
    assert_eq!(say("alpha bravo"), (first, Action::Merge, true));

    let prefer = |content| store(SemanticCategory::Preference, "Editor theme", "editor, theme", content);
    let (light, ..) = prefer("Prefer the light editor theme");
    let (dark, action, _) = prefer("Prefer the dark editor theme");
    assert!(action == Action::Supersede && dark != light);
    // The row stays, closed: an earlier state can still be asked for.
    let old = semantic::get(&db, light).unwrap().unwrap();
    assert!(old.valid_to.is_some() && old.closed_at.is_some());

    let actions: Vec<_> = audited(&db, "reconcile").iter().map(|entry| entry["action"].as_str().unwrap().to_owned()).collect();
    assert_eq!(actions, ["NOOP", "UPDATE", "MERGE", "SUPERSEDE"]);
}

#[test]
fn facts_as_they_were() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "s");
    let store = |title: &str, content: &str| semantic::insert(&db, &StoreInput { session_id: Some("s".into()), ..new_fact(title, content) }).unwrap();
    let (a, b) = (store("Theme", "theme is light"), store("Theme next", "theme is dark"));
    db.run("UPDATE brain_semantic SET valid_from = '2026-01-01 00:00:00', recorded_at = '2026-01-01 00:00:00', valid_to = '2026-02-01 00:00:00', closed_at = '2026-02-05 00:00:00' WHERE id = ?", [a]).unwrap();
    db.run("UPDATE brain_semantic SET valid_from = '2026-02-01 00:00:00', recorded_at = '2026-02-05 00:00:00' WHERE id = ?", [b]).unwrap();
    let ids = |at: &str, known: Option<&str>| {
        let time = Bitemporal { as_of: AsOf::At(at.into()), known_at: known.map(str::to_owned) };
        semantic::as_of(&db, &time, Some(&["s".into()]), 100).unwrap().iter().map(|fact| fact.id).collect::<Vec<_>>()
    };
    assert_eq!(ids("2026-01-15 00:00:00", None), [a]);
    assert_eq!(ids("2026-03-01 00:00:00", None), [b]);
    // On 3 February the end of A was not known yet, nor was B.
    assert_eq!(ids("2026-02-03 00:00:00", Some("2026-02-03 00:00:00")), [a]);
    assert_eq!(ids("2026-02-03 00:00:00", None), [b]);
}

#[test]
fn one_fact_is_one_row_per_project() {
    let test = TestBrain::new();
    let db = test.db();
    for (id, folder) in [("a", "one"), ("b", "one"), ("c", "two")] {
        session_in(&db, id, folder);
    }
    let store = |session: &str, content: &str| semantic::insert(&db, &StoreInput { session_id: Some(session.into()), ..new_fact("Idem", content) }).unwrap();
    let first = store("a", "Idempotent fact content");
    assert_eq!(store("b", "IDEMPOTENT fact  content"), first);
    assert_ne!(store("c", "Idempotent fact content"), first);
    assert_eq!(valid(&db, "Idem"), 2);
    // A closed fact is history and can come back as a new row.
    db.run("UPDATE brain_semantic SET valid_to = datetime('now', '-1 day') WHERE id = ?", [first]).unwrap();
    assert_ne!(store("a", "Idempotent fact content"), first);
    assert!(semantic::get(&db, first).unwrap().is_some());
}

/// MEM-52: two windows write at the same time.
#[test]
fn windows_do_not_write_a_fact_twice() {
    let test = TestBrain::new();
    for id in ["a", "b"] {
        session(&test.db(), id);
    }
    let windows = [crate::brain::Brain::new(test.brain.path()), crate::brain::Brain::new(test.brain.path())];
    let write = |category, title: &'static str, contents: &'static [&'static str]| {
        std::thread::scope(|scope| {
            let writers: Vec<_> = contents
                .iter()
                .enumerate()
                .map(|(n, content)| {
                    let window = &windows[n % 2];
                    scope.spawn(move || {
                        let session_id = Some(["a", "b"][n % 2].to_owned());
                        let new = StoreInput { category, session_id, src: Some(MemorySrc::User), ..new_fact(title, content) };
                        reconcile::store(&window.db().unwrap(), &new).unwrap()
                    })
                })
                .collect();
            writers.into_iter().map(|writer| writer.join().unwrap()).collect::<Vec<_>>()
        })
    };
    let stored = write(SemanticCategory::Fact, "Parallel", &["parallel fact written by many sessions"; 12]);
    assert!(stored.iter().all(|one| one.id == stored[0].id));
    assert_eq!(stored.iter().filter(|stored| !stored.is_duplicate()).count(), 1);
    assert_eq!(valid(&test.db(), "Parallel"), 1);
    write(
        SemanticCategory::Decision,
        "Indent",
        &["Use tabs for indentation", "Use spaces for indentation", "Use tabs for indentation", "Use spaces for indentation"],
    );
    assert_eq!(valid(&test.db(), "Indent"), 1);
}

// ── The index ─────────────────────────────────────────────────────────────

#[test]
fn words_with_hyphens_and_chinese_words_are_found() {
    let test = TestBrain::new();
    let db = test.db();
    session(&db, "a");
    session(&db, "b");
    let marker = fact(&db, "Project tied fact", "orphan-with-session-marker");
    let chinese = fact(&db, "数据库迁移必须可回滚", "每个迁移都要写 down 脚本，生产环境先演练");
    let found = |query| semantic::search(&db, query, None, 5).unwrap().iter().map(|fact| fact.id).collect::<Vec<_>>();
    for query in ["orphan", "orphan-with-session-marker", "session-marker"] {
        assert_eq!(found(query), [marker], "{query}");
    }
    for query in ["迁移", "生产环境", "演练"] {
        assert_eq!(found(query), [chinese], "{query}");
    }
    // What a query may hold is no syntax of the index.
    for query in ["\"", "a AND (", "NEAR(", "*", "title:", "-", ""] {
        found(query);
    }

    let turn = turn(&db, "a", "user", "This turn mentions the fusion-episodic-needle token.");
    let said = |session| episodic::search(&db, "fusion-episodic-needle", session, 5).unwrap().iter().map(|turn| turn.id).collect::<Vec<_>>();
    assert_eq!((said(None), said(Some("a")), said(Some("b"))), (vec![turn], vec![turn], vec![]));
}
