// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use crate::testing::{PM, T, TestStore, WORKSPACE, epic, memo, open, ticket};
use crate::types::{Epic, Memo, Ticket, TicketState};
use knox_util::testing::GlobalDir;
use serde_json::json;
use std::fs;

const ENGINEER: By = By { actor: "engineer-1", reason: Some("start work") };
const CEO: By = By { actor: "ceo", reason: None };

/// Changes the file behind the back of the store.
fn raw<T>(work: impl FnOnce(&Connection) -> T) -> T {
    work(&Connection::open(store_path(WORKSPACE).unwrap()).unwrap())
}

#[track_caller]
fn code<T>(result: Result<T>) -> ErrorCode {
    OrgStoreError::code_of(&result.err().expect("an error")).expect("a code")
}

fn ids(tickets: &[Ticket]) -> Vec<&str> {
    tickets.iter().map(|ticket| ticket.id.as_str()).collect()
}

fn in_progress(n: i64) -> Ticket {
    Ticket { state: TicketState::InProgress, assignee: Some("engineer-1".into()), ..ticket(n) }
}

fn body_of(row: &impl Row) -> String {
    canonical_json(serde_json::to_value(row).unwrap())
}

/// Contract I-9.
#[test]
fn a_store_is_below_the_global_folder_and_named_by_the_hash_of_the_workspace() {
    let global = GlobalDir::new();
    let path = store_path(WORKSPACE).unwrap();
    assert_eq!(path, global.path().join("org").join(project_id(WORKSPACE)).join("org.sqlite"));
    assert_eq!(project_id("/work/knoxcoder"), "413ac1bc1fa0d840e1e0b63f2acb9ba8");
    assert!(store_path("  ").is_err());
}

#[test]
fn a_new_store_has_the_current_schema() {
    let store = TestStore::new();
    assert_eq!((store.info.from_version, store.info.schema_version, &store.info.backup), (0, MIGRATIONS.len(), &None));
    store.close();
    raw(|conn| {
        assert_eq!(conn.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0)).unwrap(), 1);
        assert_eq!(conn.pragma_query_value(None, "journal_mode", |row| row.get::<_, String>(0)).unwrap(), "wal");
    });
}

#[test]
fn ids_count_per_kind_and_across_windows() {
    let a = TestStore::new();
    let b = open(&a.clock);
    assert_eq!(a.next_id(RowKind::Ticket).unwrap(), "KX-1");
    assert_eq!(b.next_id(RowKind::Ticket).unwrap(), "KX-2");
    assert_eq!(b.next_id(RowKind::Epic).unwrap(), "EP-1");
    let a = a.shared();
    let memos: HashSet<String> = std::thread::scope(|scope| {
        let threads: Vec<_> = [&a, &b].map(|store| scope.spawn(|| (0..10).map(|_| store.next_id(RowKind::Memo).unwrap()).collect::<Vec<_>>())).into();
        threads.into_iter().flat_map(|thread| thread.join().unwrap()).collect()
    });
    assert_eq!(memos.len(), 20);
    assert!(memos.contains("MM-20"));
}

#[test]
fn rows_come_back_also_after_reopening() {
    let mut store = TestStore::new();
    assert_eq!(store.put(&ticket(1), PM).unwrap(), ticket(1));
    assert_eq!(store.get::<Ticket>("KX-1").unwrap(), Some(ticket(1)));
    assert_eq!(store.get::<Ticket>("KX-2").unwrap(), None);
    assert_eq!(store.get::<Epic>("KX-1").unwrap(), None);
    store.reopen();
    assert_eq!(store.info.from_version, MIGRATIONS.len());
    assert_eq!(store.get::<Ticket>("KX-1").unwrap(), Some(ticket(1)));
}

#[test]
fn an_invalid_row_writes_nothing() {
    let store = TestStore::new();
    let mut bad = serde_json::to_value(ticket(1)).unwrap();
    bad["state"] = "merged".into();
    assert_eq!(code(store.put_raw(RowKind::Ticket, &bad, PM)), ErrorCode::InvalidRow);
    assert_eq!(store.get::<Ticket>("KX-1").unwrap(), None);
    assert_eq!(store.next_id(RowKind::Ticket).unwrap(), "KX-1");
}

#[test]
fn the_counter_stays_ahead_of_rows_that_came_with_a_number() {
    let store = TestStore::new();
    store.put(&ticket(50), PM).unwrap();
    assert_eq!(store.next_id(RowKind::Ticket).unwrap(), "KX-51");
    store.put(&ticket(3), PM).unwrap();
    assert_eq!(store.next_id(RowKind::Ticket).unwrap(), "KX-52");
}

#[test]
fn lists_are_newest_first_with_states_and_pages() {
    let store = TestStore::new();
    for n in 1..=5 {
        store.put(&if n % 2 == 1 { ticket(n) } else { in_progress(n) }, PM).unwrap();
    }
    assert_eq!(ids(&store.all().unwrap()), ["KX-5", "KX-4", "KX-3", "KX-2", "KX-1"]);
    assert_eq!(ids(&store.in_states(&["ready"]).unwrap()), ["KX-5", "KX-3", "KX-1"]);
    let page: Listed<Ticket> = store.list(Listing { limit: Some(2), offset: 1, ..Listing::default() }).unwrap();
    assert_eq!(ids(&page.rows), ["KX-4", "KX-3"]);
    assert!(store.in_states::<Ticket>(&[]).unwrap().is_empty() && store.all::<Epic>().unwrap().is_empty());
    // An update stays one row.
    store.put(&in_progress(1), PM).unwrap();
    assert_eq!(ids(&store.in_states(&["ready"]).unwrap()), ["KX-5", "KX-3"]);
    assert_eq!(store.all::<Ticket>().unwrap().len(), 5);
}

#[test]
fn rows_that_are_not_valid_any_more_are_reported() {
    let mut store = TestStore::new();
    store.put(&ticket(1), PM).unwrap();
    store.put(&ticket(2), PM).unwrap();
    store.close();
    raw(|conn| {
        conn.execute("UPDATE org_rows SET body = '{\"broken\":' WHERE id = 'KX-1'", []).unwrap();
        conn.execute("UPDATE org_rows SET body = ? WHERE id = 'KX-2'", [body_of(&ticket(9))]).unwrap();
    });
    store.reopen();
    for id in ["KX-1", "KX-2"] {
        assert_eq!(code(store.get::<Ticket>(id)), ErrorCode::UnreadableRow);
    }
    let mut listed: Listed<Ticket> = store.list(Listing::default()).unwrap();
    listed.unreadable.sort();
    assert!(listed.rows.is_empty());
    assert_eq!(listed.unreadable, ["KX-1", "KX-2"]);
}

#[test]
fn search_is_lexical() {
    let store = TestStore::new();
    let titled = |n, title: &str, description: &str| Ticket { title: title.into(), description: description.into(), ..ticket(n) };
    store.put(&titled(1, "Bounce red CRs from the mergeQueue", ""), PM).unwrap();
    store.put(&titled(2, "每个迁移都要写测试", "数据库迁移"), PM).unwrap();
    store.put(&titled(3, "Docs for status --json, NEAR and OR", ""), PM).unwrap();
    store.put(&memo(1, "engineer-1", "Queue ordering", "Land in priority order."), PM).unwrap();
    let found = |query: &str, kinds: Option<&[RowKind]>| -> Vec<String> {
        let mut ids: Vec<String> = store.search(query, kinds, None).unwrap().into_iter().map(|hit| hit.id).collect();
        ids.sort();
        ids
    };
    for (query, ids) in [
        ("queue", &["KX-1", "MM-1"][..]),
        ("迁移", &["KX-2"]),
        ("json", &["KX-3"]),
        // A prefix.
        ("stat", &["KX-3"]),
        ("near", &["KX-3"]),
        ("nothing-matches-this", &[]),
        ("   ", &[]),
    ] {
        assert_eq!(found(query, None), ids, "{query}");
    }
    assert_eq!(found("queue", Some(&[RowKind::Ticket])), ["KX-1"]);
    assert!(found("queue", Some(&[])).is_empty());
    let ranked = store.search("queue ordering", None, None).unwrap();
    assert!(ranked[0].kind == "memo" && ranked[0].score > ranked[1].score);
    // The syntax of FTS5 is plain text.
    for query in ["\"", "title:x", "a AND", "NEAR(", "*", "-x", "^", "(((", "OR"] {
        assert!(store.search(query, None, None).is_ok(), "{query}");
    }
}

#[test]
fn the_index_follows_the_rows() {
    let store = TestStore::new();
    for title in ["alpha", "beta"] {
        store.put(&Ticket { title: title.into(), ..ticket(1) }, PM).unwrap();
    }
    assert!(store.search("alpha", None, None).unwrap().is_empty());
    assert_eq!(store.search("beta", None, None).unwrap()[0].id, "KX-1");
    assert!(store.remove(RowKind::Ticket, "KX-1", PM).unwrap());
    assert!(!store.remove(RowKind::Ticket, "KX-1", PM).unwrap());
    assert_eq!(store.get::<Ticket>("KX-1").unwrap(), None);
    assert!(store.search("beta", None, None).unwrap().is_empty());
    raw(|conn| assert_eq!(conn.query_row("SELECT count(*) FROM org_fts", [], |row| row.get::<_, i64>(0)).unwrap(), 0));
}

#[test]
fn a_closed_store_refuses_calls() {
    let store = TestStore::new();
    store.close();
    assert_eq!(code(store.get::<Ticket>("KX-1")), ErrorCode::Closed);
    assert_eq!(code(store.next_id(RowKind::Ticket)), ErrorCode::Closed);
    assert_eq!(code(store.put(&ticket(1), PM)), ErrorCode::Closed);
    store.close();
}

#[test]
fn observers_hear_of_committed_changes_until_they_are_dropped() {
    let store = TestStore::new();
    let heard = Arc::new(Mutex::new(Vec::new()));
    let observing = store.observe({
        let heard = Arc::clone(&heard);
        move |event| heard.lock().push((event.row["id"].clone(), event.before.map(|row| row["state"].clone()), event.actor.to_string()))
    });
    store.put(&ticket(1), PM).unwrap();
    store.put(&ticket(1), PM).unwrap();
    store.put(&in_progress(1), ENGINEER).unwrap();
    drop(observing);
    store.put(&ticket(2), PM).unwrap();
    let expected = [(json!("KX-1"), None, "product-manager-1".into()), (json!("KX-1"), Some(json!("ready")), "engineer-1".into())];
    assert_eq!(*heard.lock(), expected);
}

// Opening

fn extra_table(conn: &Connection) -> Result<()> {
    let tables: i64 = conn.query_row("SELECT count(*) FROM sqlite_master WHERE name LIKE 'extra_%'", [], |row| row.get(0))?;
    Ok(conn.execute_batch(&format!("CREATE TABLE extra_{tables} (x)"))?)
}

fn open_with(migrations: &[Migration]) -> Result<OrgStore> {
    OrgStore::open_with(WORKSPACE, Box::new(|| T), migrations)
}

#[test]
fn a_migration_backs_up_first_and_the_newest_backups_stay() {
    let store = TestStore::new();
    store.put(&ticket(1), PM).unwrap();
    store.close();
    let mut migrations = MIGRATIONS.to_vec();
    for step in 1..=KEEP_BACKUPS + 2 {
        migrations.push(extra_table);
        let store = open_with(&migrations).unwrap();
        assert_eq!((store.info.from_version, store.info.schema_version), (step, step + 1));
        assert!(store.info.backup.as_ref().is_some_and(|backup| backup.exists()));
        assert_eq!(store.get::<Ticket>("KX-1").unwrap(), Some(ticket(1)));
    }
    assert_eq!(fs::read_dir(backups_dir(&store.info.path)).unwrap().count(), KEEP_BACKUPS);
}

#[test]
fn a_failing_migration_changes_nothing() {
    let store = TestStore::new();
    store.put(&ticket(1), PM).unwrap();
    store.close();
    let mut migrations = MIGRATIONS.to_vec();
    migrations.push(|conn| {
        conn.execute_batch("CREATE TABLE half_done (x)")?;
        bail!("boom")
    });
    assert!(open_with(&migrations).err().unwrap().to_string().contains("boom"));
    let store = open_with(MIGRATIONS).unwrap();
    assert_eq!(store.info.from_version, MIGRATIONS.len());
    assert_eq!(raw(|conn| conn.query_row("SELECT count(*) FROM sqlite_master WHERE name = 'half_done'", [], |row| row.get::<_, i64>(0)).unwrap()), 0);
    assert_eq!(store.get::<Ticket>("KX-1").unwrap(), Some(ticket(1)));
}

#[test]
fn a_newer_schema_is_refused_and_not_touched() {
    let store = TestStore::new();
    store.put(&ticket(1), PM).unwrap();
    store.close();
    raw(|conn| conn.execute_batch("PRAGMA user_version = 99; PRAGMA wal_checkpoint(TRUNCATE);").unwrap());
    let path = &store.info.path;
    let before = fs::read(path).unwrap();
    let error = open_with(MIGRATIONS).err().unwrap();
    assert_eq!(OrgStoreError::code_of(&error), Some(ErrorCode::NewerSchema));
    assert_eq!(error.to_string(), "org.sqlite is schema v99; this Knox understands v1. Update Knox.");
    assert!(fs::read(path).unwrap() == before);
    assert!(!backups_dir(path).exists());
}

#[test]
fn a_file_that_is_no_database_is_moved_aside() {
    let _global = GlobalDir::new();
    let path = store_path(WORKSPACE).unwrap();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let junk = "this is not a sqlite database ".repeat(200);
    fs::write(&path, &junk).unwrap();
    let store = open_with(MIGRATIONS).unwrap();
    assert_eq!(fs::read_to_string(store.info.corrupt.as_ref().unwrap()).unwrap(), junk);
    assert_eq!(store.info.from_version, 0);
    store.put(&ticket(1), PM).unwrap();
}

#[test]
fn a_log_without_its_database_is_dropped() {
    let _global = GlobalDir::new();
    let path = store_path(WORKSPACE).unwrap();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path.with_file_name("org.sqlite-wal"), "stale").unwrap();
    let store = open_with(MIGRATIONS).unwrap();
    store.put(&ticket(1), PM).unwrap();
    assert_eq!(store.get::<Ticket>("KX-1").unwrap(), Some(ticket(1)));
}

// Events (contract I-10)

#[test]
fn each_change_appends_one_event_with_its_actor_and_hashes() {
    let store = TestStore::new();
    let (v1, v2) = (ticket(1), in_progress(1));
    store.put(&v1, PM).unwrap();
    store.put(&v1, PM).unwrap();
    store.put(&v2, ENGINEER).unwrap();
    store.remove(RowKind::Ticket, "KX-1", By::because("ceo", "  duplicate ")).unwrap();
    let history = store.history(RowKind::Ticket, "KX-1").unwrap();
    let hash = |row: &Ticket| Some(crypto::sha256_hex(body_of(row)));
    let seen: Vec<_> = history.iter().map(|e| (e.seq, e.op, e.actor.as_str(), e.reason.as_deref(), e.before_hash.clone(), e.after_hash.clone())).collect();
    assert_eq!(
        seen,
        [
            (1, EventOp::Put, "product-manager-1", None, None, hash(&v1)),
            (2, EventOp::Put, "engineer-1", Some("start work"), hash(&v1), hash(&v2)),
            (3, EventOp::Remove, "ceo", Some("duplicate"), hash(&v2), None),
        ]
    );
    assert_eq!((history[0].at, history[0].row.as_ref(), history[2].row.as_ref()), (T + 1, Some(&serde_json::to_value(&v1).unwrap()), None));
    assert_eq!(history[0].chain, chain_hash("", history[0].chain_fields()));
    assert_eq!(history[1].chain, chain_hash(&history[0].chain, history[1].chain_fields()));
    assert!(!store.remove(RowKind::Ticket, "KX-1", PM).unwrap());
    assert_eq!(store.latest_seq().unwrap(), 3);
}

#[test]
fn canonical_json_does_not_depend_on_the_order_of_keys() {
    assert_eq!(canonical_json(json!({"b": 1, "a": {"d": [1, {"z": 1, "y": 2}], "c": 2}})), r#"{"a":{"c":2,"d":[1,{"y":2,"z":1}]},"b":1}"#);
    // JavaScript puts whole numbers first, by value.
    assert_eq!(canonical_json(json!({"b": 1, "10": 1, "9": 1, "09": 1})), r#"{"9":1,"10":1,"09":1,"b":1}"#);
}

#[test]
fn a_change_needs_a_valid_actor() {
    let store = TestStore::new();
    for actor in ["", "Engineer 1", "../x"] {
        assert_eq!(code(store.put(&ticket(1), By::new(actor))), ErrorCode::InvalidActor);
        assert_eq!(code(store.remove(RowKind::Ticket, "KX-1", By::new(actor))), ErrorCode::InvalidActor);
        assert_eq!(code(store.erase(RowKind::Ticket, "KX-1", By::new(actor))), ErrorCode::InvalidActor);
    }
    assert!(store.events(EventQuery::default()).unwrap().is_empty());
}

#[test]
fn events_can_be_filtered() {
    let store = TestStore::new();
    store.put(&ticket(1), PM).unwrap();
    store.put(&ticket(2), PM).unwrap();
    store.put(&epic(1), PM).unwrap();
    let seqs = |query: EventQuery| -> Vec<i64> { store.events(query).unwrap().iter().map(|event| event.seq).collect() };
    let all = EventQuery::default();
    assert_eq!(seqs(all), [1, 2, 3]);
    assert_eq!(seqs(EventQuery { after_seq: 1, ..all }), [2, 3]);
    assert_eq!(seqs(EventQuery { kind: Some(RowKind::Epic), ..all }), [3]);
    assert_eq!(seqs(EventQuery { id: Some("KX-2"), ..all }), [2]);
    assert_eq!(seqs(EventQuery { limit: Some(1), ..all }), [1]);
}

#[test]
fn the_log_is_append_only_in_sql() {
    let store = TestStore::new();
    store.put(&ticket(1), PM).unwrap();
    raw(|conn| {
        for sql in [
            "DELETE FROM org_events",
            "UPDATE org_events SET actor = 'ceo'",
            "UPDATE org_events SET body = '{}'",
            "UPDATE org_events SET body = NULL, reason = 'x'",
        ] {
            assert!(conn.execute(sql, []).unwrap_err().to_string().contains("append-only"), "{sql}");
        }
        // Erasure may blank a body.
        conn.execute("UPDATE org_events SET body = NULL", []).unwrap();
    });
}

#[test]
fn a_clean_log_verifies_also_with_two_windows() {
    let a = TestStore::new();
    let b = open(&a.clock);
    let a = a.shared();
    std::thread::scope(|scope| {
        for (store, first) in [(&a, 1), (&b, 2)] {
            scope.spawn(move || (0..6).for_each(|i| drop(store.put(&ticket(first + 2 * i), PM).unwrap())));
        }
    });
    a.put(&in_progress(1), ENGINEER).unwrap();
    b.remove(RowKind::Ticket, "KX-2", PM).unwrap();
    assert_eq!(a.verify().unwrap(), Verified { events: 14, problems: Vec::new() });
    assert!(a.events(EventQuery::default()).unwrap().iter().map(|event| event.seq).eq(1..=14));
}

#[test]
fn verification_finds_every_kind_of_tampering() {
    let body = body_of(&Ticket { title: "forged".into(), ..ticket(1) });
    let tampered: [(&[&str], &[&str]); 4] = [
        (&["DROP TRIGGER org_events_scrub_only", "UPDATE org_events SET actor = 'ceo' WHERE seq = 1"], &["#1: chain mismatch"]),
        (&["DROP TRIGGER org_events_no_delete", "DELETE FROM org_events WHERE seq = 2", "DELETE FROM org_rows WHERE id = 'KX-2'"], &["#3: chain mismatch"]),
        (&["DROP TRIGGER org_events_scrub_only", "UPDATE org_events SET body = $body WHERE seq = 1"], &["#1: body does not match after_hash"]),
        (
            &[
                "UPDATE org_rows SET body = $body WHERE id = 'KX-1'",
                "INSERT INTO org_rows (kind, id, schema_version, state, body, updated_at) VALUES ('ticket', 'KX-9', 1, 'ready', $body, 0)",
                "DELETE FROM org_rows WHERE id = 'KX-3'",
            ],
            &["ticket KX-1: row differs from its last event", "ticket KX-9: row without a put event", "ticket KX-3: put event without a row"],
        ),
    ];
    for (changes, problems) in tampered {
        let store = TestStore::new();
        (1..=3).for_each(|n| drop(store.put(&ticket(n), PM).unwrap()));
        assert!(store.verify().unwrap().is_ok());
        raw(|conn| {
            for sql in changes {
                conn.execute(&sql.replace("$body", &format!("'{body}'")), []).unwrap();
            }
        });
        assert_eq!(store.verify().unwrap().problems, problems);
    }
}

#[test]
fn the_rows_can_be_made_again_from_the_log() {
    let store = TestStore::new();
    store.put(&Ticket { title: "zebra crossing".into(), ..ticket(1) }, PM).unwrap();
    store.put(&ticket(2), PM).unwrap();
    store.remove(RowKind::Ticket, "KX-2", PM).unwrap();
    raw(|conn| conn.execute_batch("DELETE FROM org_fts; DELETE FROM org_rows;").unwrap());
    assert!(!store.verify().unwrap().is_ok());
    assert_eq!(store.rebuild_projection().unwrap(), Rebuilt { rows: 1, unreadable: Vec::new() });
    assert_eq!(store.search("zebra", None, None).unwrap()[0].id, "KX-1");
    assert_eq!(store.get::<Ticket>("KX-2").unwrap(), None);
    assert_eq!(store.verify().unwrap(), Verified { events: 3, problems: Vec::new() });
    assert_eq!(store.next_id(RowKind::Ticket).unwrap(), "KX-3");
}

#[test]
fn a_revert_appends() {
    let store = TestStore::new();
    store.put(&ticket(1), PM).unwrap();
    store.put(&in_progress(1), ENGINEER).unwrap();
    assert_eq!(store.revert_to::<Ticket>("KX-1", 1, CEO).unwrap(), ticket(1));
    let history = store.history(RowKind::Ticket, "KX-1").unwrap();
    assert_eq!((history[2].actor.as_str(), history[2].reason.as_deref()), ("ceo", Some("revert to #1")));
    assert_eq!(history[2].after_hash, history[0].after_hash);
    assert_eq!(code(store.revert_to::<Ticket>("KX-1", 99, PM)), ErrorCode::NotFound);
    assert_eq!(code(store.revert_to::<Epic>("KX-1", 1, PM)), ErrorCode::NotFound);
    assert!(store.verify().unwrap().is_ok());
}

#[test]
fn erasure_reaches_every_copy_and_keeps_the_trail() {
    let store = TestStore::new();
    let secret = "zqxerasedcodeword";
    store.put(&Ticket { description: format!("contains {secret}"), ..ticket(1) }, PM).unwrap();
    store.put(&Ticket { description: format!("still {secret}"), ..in_progress(1) }, ENGINEER).unwrap();
    store.put(&ticket(2), PM).unwrap();
    let erased = store.erase(RowKind::Ticket, "KX-1", By::because("ceo", "privacy request")).unwrap();
    assert_eq!(erased, Erased { existed: true, scrubbed: 2 });
    assert_eq!(store.get::<Ticket>("KX-1").unwrap(), None);
    assert!(store.search(secret, None, None).unwrap().is_empty());
    let history = store.history(RowKind::Ticket, "KX-1").unwrap();
    assert!(history.iter().all(|event| event.row.is_none()));
    assert_eq!((history[2].op, &history[2].before_hash, &history[2].after_hash), (EventOp::Erase, &history[1].after_hash, &None));
    assert_eq!(store.verify().unwrap(), Verified { events: 4, problems: Vec::new() });
    assert_eq!(code(store.revert_to::<Ticket>("KX-1", 1, PM)), ErrorCode::NotFound);
    assert_eq!(store.rebuild_projection().unwrap(), Rebuilt { rows: 1, unreadable: Vec::new() });
    store.close();
    raw(|conn| conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap());
    for file in fs::read_dir(store.dir()).unwrap().flatten() {
        let bytes = fs::read(file.path()).unwrap_or_default();
        assert!(!bytes.windows(secret.len()).any(|window| window == secret.as_bytes()), "{:?}", file.path());
    }
}

#[test]
fn the_erasure_of_a_row_that_is_gone_is_an_event() {
    let store = TestStore::new();
    store.put(&ticket(1), PM).unwrap();
    store.remove(RowKind::Ticket, "KX-1", PM).unwrap();
    assert_eq!(store.erase(RowKind::Ticket, "KX-1", CEO).unwrap(), Erased { existed: false, scrubbed: 1 });
    assert!(store.verify().unwrap().is_ok());
}

/// A window of a newer Knox may have added fields; 2.x lost them with the next change of the row.
#[test]
fn fields_of_a_newer_version_survive_a_change() {
    let store = TestStore::new();
    let mut stored = serde_json::to_value(ticket(1)).unwrap();
    stored["mood"] = "calm".into();
    stored["acceptance"][0]["weight"] = 3.into();
    let body = canonical_json(stored.clone());
    store.put(&ticket(1), PM).unwrap();
    raw(|conn| conn.execute("UPDATE org_rows SET body = ?", [&body]).unwrap());
    let mut changed: Ticket = store.get("KX-1").unwrap().unwrap();
    changed.title = "Renamed".into();
    changed.acceptance.insert(0, crate::types::AcceptanceCriterion { id: "ac-2".into(), text: "new".into(), met: false, evidence: None });
    store.put(&changed, PM).unwrap();
    let row = store.history(RowKind::Ticket, "KX-1").unwrap().pop().unwrap().row.unwrap();
    assert_eq!((&row["mood"], &row["title"]), (&json!("calm"), &json!("Renamed")));
    assert_eq!((&row["acceptance"][0]["weight"], &row["acceptance"][1]["weight"]), (&Value::Null, &json!(3)));
    // But nobody can bring one in.
    let mut widened = serde_json::to_value(&changed).unwrap();
    widened["title"] = "Again".into();
    widened["admin"] = true.into();
    store.put_raw(RowKind::Ticket, &widened, PM).unwrap();
    let row = store.history(RowKind::Ticket, "KX-1").unwrap().pop().unwrap().row.unwrap();
    assert_eq!((&row["title"], &row["admin"], &row["mood"]), (&json!("Again"), &Value::Null, &json!("calm")));
}

#[test]
fn compacting_gives_free_pages_back() {
    let store = TestStore::new();
    (1..=40).for_each(|n| drop(store.put(&Memo { body: "x".repeat(8_000), ..memo(n, "engineer-1", "s", "") }, PM).unwrap()));
    for n in 1..=40 {
        store.erase(RowKind::Memo, &format!("MM-{n}"), CEO).unwrap();
    }
    assert_eq!(store.compact().unwrap().1, 0);
    assert!(store.verify().unwrap().is_ok());
}
