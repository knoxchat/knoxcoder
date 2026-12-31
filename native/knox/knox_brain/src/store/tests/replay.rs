// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The same work as the TypeScript store did (`replay.ops.json`), step by step: every result and every row must be the same.

use crate::fsrs;
use crate::store::archive;
use crate::store::attribution::{self, NewAttribution};
use crate::store::episodic::{self, NewTurn};
use crate::store::erasure::{Erase, FORGET, erase};
use crate::store::outcomes::{self, Origin};
use crate::store::topics::{self, NewTopic};
use crate::store::{Db, graph, io, learning, maintenance, organization, rate_limit, reconcile, scope_tags, semantic, sessions, tiers, tree, turn_voids};
use crate::testing::{TestBrain, assert_same, dump, fixture};
use crate::types::{AttributionRow, BacklogSearchInput, MemoryKind, MemoryRef, StoreInput};
use anyhow::Result;
use knox_util::js;
use regex::Regex;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;

struct Op(Value);

impl Op {
    fn all<T: DeserializeOwned>(&self) -> T {
        serde_json::from_value(self.0.clone()).unwrap()
    }

    fn opt<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        self.0.get(key).map(|value| serde_json::from_value(value.clone()).unwrap())
    }

    #[track_caller]
    fn get<T: DeserializeOwned>(&self, key: &str) -> T {
        self.opt(key).unwrap_or_else(|| panic!("{key}: {}", self.0))
    }

    fn text(&self, key: &str) -> &str {
        self.0[key].as_str().unwrap_or_default()
    }

    fn id(&self) -> i64 {
        self.get("id")
    }

    fn kind(&self) -> MemoryKind {
        self.get("type")
    }

    fn session(&self) -> &str {
        self.text("session")
    }
}

fn to<T: Serialize>(value: T) -> Result<Value> {
    Ok(serde_json::to_value(value)?)
}

fn run(db: &Db, name: &str, op: &Op) -> Result<Value> {
    let none = Default::default();
    let done = Ok(Value::Null);
    match name {
        "session" => to(sessions::create(db, op.text("id"), op.text("title"), op.text("folder"))?),
        "topic" => to(topics::add_topic(
            db,
            &NewTopic {
                session_id: op.session(),
                topic: op.text("topic"),
                keywords: op.text("keywords"),
                start: op.get("start"),
                end: op.get("end"),
                confidence: op.get("confidence"),
            },
        )?),
        "task" => {
            topics::open_task(db, op.session(), op.text("title"), op.opt("topic"))?;
            done
        }
        "closeTask" => to(topics::close_task(db, &topics::current_task(db, op.session())?.unwrap().id)?),
        "turn" => to(episodic::add(
            db,
            &NewTurn {
                session_id: op.session(),
                kind: op.get("type"),
                role: op.text("role"),
                content: op.text("content"),
                token_count: op.opt("tokens").unwrap_or_default(),
                importance: op.opt("importance"),
                metadata: op.opt("metadata").unwrap_or_default(),
                ..NewTurn::default()
            },
        )?),
        "insert" => {
            let new: StoreInput = op.all();
            let id = semantic::insert(db, &new)?;
            scope_tags::add(db, MemoryKind::Semantic, id, &new.scopes)?;
            to(id)
        }
        "store" => {
            let stored = reconcile::store(db, &op.all())?;
            to((stored.id, stored.is_duplicate(), stored.verdict.action))
        }
        "update" => to(semantic::update(db, &op.all())?),
        "associate" => to(learning::associate(db, &op.all())?),
        "entity" => to(graph::add_entity(db, &op.all())?),
        "canonical" => to(graph::set_canonical(db, op.id(), op.opt("canonical"))?),
        "touch" => to(graph::touch(db, op.id(), op.get("mention"))?),
        "edge" => to(graph::add_edge(db, &op.all())?),
        "evidence" => to(graph::add_evidence(db, op.get("edge"), op.kind(), op.id())?),
        "edgeWeight" => to(graph::set_edge_weight(db, op.id(), op.get("weight"))?),
        "pattern" => to(learning::add_pattern(db, &op.all())?),
        "patternUse" => to(learning::count_pattern(db, op.id(), op.get("success"), op.get("tokens"))?),
        "procedure" => to(learning::add_procedure(db, &op.all())?),
        "execution" => to(learning::count_execution(db, op.id(), op.get("success"))?),
        "tag" => to(organization::add_tag(db, op.get("type"), op.id(), op.text("tag"))?),
        "untag" => to(organization::remove_tag(db, op.get("type"), op.id(), op.text("tag"))?),
        "collection" => to(organization::create_collection(db, op.text("name"), op.text("description"))?),
        "collect" => to(organization::add_to_collection(db, op.get("collection"), op.get("type"), op.id())?),
        "inject" => to(semantic::count_inject(db, &op.get::<Vec<i64>>("ids"))?),
        "attribute" => Ok(attribution::upsert(
            db,
            &NewAttribution {
                turn_id: op.text("turn_id"),
                session_id: Some(op.text("session_id")),
                mem_type: op.get("mem_type"),
                mem_id: op.text("mem_id"),
                injected: op.get("injected"),
                cited: op.get("cited"),
                helpful: op.opt("helpful"),
                channel: Some(op.text("channel")),
                score: op.opt("score"),
                scope_key: op.0["scope_key"].as_str(),
                ..NewAttribution::default()
            },
        )?
        .map_or(Value::Null, attributed)),
        "use" => {
            attribution::count_use(db, op.kind(), op.id(), op.opt("helpful").unwrap_or_default(), op.opt("unhelpful").unwrap_or_default())?;
            done
        }
        "strengthen" => {
            let outcome = if op.text("outcome") == "helpful" { fsrs::Outcome::Helpful } else { fsrs::Outcome::Harmful };
            tiers::strengthen(db, op.kind(), op.id(), outcome)?;
            done
        }
        "mismatch" => to(semantic::mark_mismatch(db, op.id(), op.opt("topic"), 7.0)?),
        "outcome" => {
            let origin = Origin { turn_id: op.text("turn"), session_id: Some(op.session()), channel: None, score: None };
            to(outcomes::record(db, &op.get::<Vec<i64>>("ids"), op.text("outcome") == "verified", origin)?)
        }
        "summary" => {
            let sources = op.get::<Vec<MemoryRef>>("sources").into_iter().map(|source| (source, String::new())).collect();
            tree::add_summary(db, op.text("text"), sources)?;
            done
        }
        "sessionUpdate" => {
            let update = sessions::SessionUpdate { summary: op.0["summary"].as_str(), is_active: op.opt("is_active"), ..Default::default() };
            to(sessions::update(db, op.text("id"), &update)?)
        }
        "void" => to(turn_voids::void_latest(db, op.session(), op.get("reason"))?),
        "llm" => to(rate_limit::record_call(db, op.get("tokens"))?),
        "config" => to(db.save_config(op.text("key"), op.text("value"))?),
        "archive" => to(archive::archive(db, op.kind(), &[op.id()], "archive")?),
        "restore" => to(archive::restore(db, op.kind(), op.id(), None)?),
        "recompute" => {
            tiers::recompute(db, &none)?;
            done
        }
        "forget" => to(with_summaries_kept(db, || erase(db, op.kind(), &[op.id()], &Erase::new(FORGET, "forget")))?),
        "get" => to(semantic::get(db, op.id())?),
        "session?" => to(sessions::get(db, op.text("id"))?),
        "sessions?" => {
            // Those of one second have no order.
            let mut sessions = sessions::list(db, 50, None)?;
            sessions.sort_by(|a, b| a.id.cmp(&b.id));
            to(sessions)
        }
        "searchSemantic" => to(ids(semantic::search(db, op.text("query"), op.opt("category"), op.opt("limit").unwrap_or(10))?, |fact| fact.id)),
        "searchEpisodic" => to(ids(episodic::search(db, op.text("query"), op.0["session"].as_str(), 20)?, |turn| turn.id)),
        "history" => to(episodic::of_session(db, op.session(), 100)?),
        "learned" => to(semantic::of_session(db, op.session(), 200)?),
        "userMessages" => to(episodic::last_user_messages(db, op.session(), 8)?),
        "tierTokens" => to(sessions::tier_tokens(db)?),
        "sessionTokens" => to(sessions::token_estimate(db, op.session())?),
        "entities?" => to(ids(graph::search(db, op.text("query"), None, 20)?, |entity| entity.id)),
        "entityPage" => {
            let (entities, total) = graph::page(db, &graph::EntityPage { query: op.text("query"), limit: op.opt("limit"), ..Default::default() })?;
            to(json!({ "entities": entities, "total": total }))
        }
        "edges?" => to(graph::edges_of(db, op.id())?),
        "edgesAmong" => to(graph::edges_among(db, &op.get::<Vec<i64>>("ids"))?),
        "graphStats" => {
            let stats = graph::stats(db)?;
            to(json!({ "entities": stats.entities, "edges": stats.edges, "entityTypes": stats.entity_types }))
        }
        "patterns?" => to(learning::patterns(db, Some(op.text("goal")), 20)?),
        "procedures?" => to(learning::search_procedures(db, op.text("query"), 10)?),
        "tagged" => to(organization::tagged(db, op.text("tag"), None, 50)?),
        "collections?" => to(organization::collections(db, 50)?),
        "collectionItems" => to(organization::collection_items(db, op.id())?),
        "topics?" => to(topics::topics(db, op.session())?),
        "tasks?" => to(topics::tasks(db, op.session())?),
        "turnAttribution" => Ok(attribution::of_turn(db, op.text("turn"))?.into_iter().map(attributed).collect()),
        "citeRate" => to(attribution::recent_cite_rate(db, 50)?),
        "backlog" => {
            let input: BacklogSearchInput = op.all();
            to(io::search_backlog(db, &input, input.session_ids.as_deref())?)
        }
        "duplicates" => {
            let found = reconcile::duplicates(db, op.text("title"), op.text("keywords"), op.opt("category"), None)?;
            to(found.iter().map(|duplicate| (duplicate.id, duplicate.similarity)).collect::<Vec<_>>())
        }
        "stats" => to(maintenance::stats(db)?),
        other => panic!("{other}"),
    }
}

/// 2.x kept the summaries of a conversation when one of its turns was forgotten; here they go with the turn (`forgetting.rs`).
fn with_summaries_kept<T>(db: &Db, forget: impl FnOnce() -> Result<T>) -> Result<T> {
    db.batch(
        "CREATE TEMP TABLE kept_facts AS SELECT id, summary_of FROM brain_semantic WHERE category = 'summary';
         CREATE TEMP TABLE kept_sessions AS SELECT id, summary FROM brain_sessions;
         UPDATE brain_semantic SET summary_of = NULL WHERE category = 'summary';",
    )?;
    let done = forget()?;
    db.batch(
        "UPDATE brain_semantic SET summary_of = k.summary_of FROM kept_facts k WHERE k.id = brain_semantic.id;
         UPDATE brain_sessions SET summary = k.summary FROM kept_sessions k WHERE k.id = brain_sessions.id AND brain_sessions.summary IS NOT k.summary;
         DROP TABLE temp.kept_facts;
         DROP TABLE temp.kept_sessions;",
    )?;
    Ok(done)
}

fn attributed(row: AttributionRow) -> Value {
    json!({
        "id": row.id, "turn_id": row.turn_id, "session_id": row.session_id, "mem_type": row.mem_type, "mem_id": row.mem_id,
        "injected": i32::from(row.injected), "cited": i32::from(row.cited), "helpful": row.helpful.map(i32::from), "channel": row.channel,
        "score": row.score, "source": row.source, "propensity": row.propensity, "scope_key": row.scope_key, "features": null, "created_at": row.created_at,
    })
}

fn ids<T>(rows: Vec<T>, id: impl Fn(&T) -> i64) -> Vec<i64> {
    rows.iter().map(id).collect()
}

/// Without what the time of the run decides: times, generated ids, the exact strength of a memory, the size of the file.
fn masked(value: Value) -> Value {
    static TIME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b\d{4}-\d\d-\d\d[ T]\d\d:\d\d:\d\d(\.\d+Z)?|\bnow\b").unwrap());
    static UUID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}").unwrap());
    match value {
        Value::String(text) => UUID.replace_all(&TIME.replace_all(&text, "now"), "uuid").into(),
        // JavaScript has one kind of number.
        Value::Number(number) => number.as_f64().filter(|number| number.fract() == 0.0).map_or(Value::Number(number), |whole| (whole as i64).into()),
        Value::Array(items) => items.into_iter().map(masked).collect(),
        Value::Object(map) => map
            .into_iter()
            .map(|(key, value)| match (key.as_str(), value.as_f64()) {
                ("stability", Some(days)) => (key, js::round(days * 100.0).into()),
                ("hour_start" | "db_size_bytes", _) => (key, Value::Null),
                _ => (key, masked(value)),
            })
            .collect::<Map<_, _>>()
            .into(),
        other => other,
    }
}

fn without_signature(mut value: Value) -> Value {
    match &mut value {
        Value::Object(map) => {
            map.shift_remove("minhash");
            map.values_mut().for_each(|value| *value = without_signature(value.take()));
        }
        Value::Array(items) => items.iter_mut().for_each(|value| *value = without_signature(value.take())),
        _ => {}
    }
    value
}

#[test]
fn the_same_work_gives_the_same_results_and_rows() {
    let ops: Vec<(String, Value)> = fixture("db/replay.ops.json");
    let mut expected: Value = masked(fixture("db/replay.json"));
    let test = TestBrain::new();
    let db = test.db();
    for ((name, input), expected) in ops.into_iter().zip(expected["results"].as_array().unwrap()) {
        let op = Op(input);
        let result = run(&db, &name, &op).unwrap_or_else(|error| panic!("{name} {}: {error:#}", op.0));
        // Only the rows have the signature: nothing outside the store reads it.
        let mut expected = without_signature(expected.clone());
        if name == "sessions?" {
            expected.as_array_mut().unwrap().sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        }
        assert_same(&masked(result), &expected, &format!("{name} {}", op.0));
    }

    // 2.x never takes a word out of the frozen index again; fact 9 was archived and restored.
    expected["tables"]["brain_semantic_fts_frozen"].as_array_mut().unwrap().retain(|word| word[1] != 9);
    // It also gives a node without a parent the line of a session's root, with no session.
    let regenerated = &mut expected["tables"]["brain_summary_tree"][0];
    assert_eq!(regenerated["text"], "tree-root:\n");
    regenerated["text"] = "".into();
    regenerated["token_count"] = 1.into();
    let actual = masked(dump(&db));
    for (table, rows) in expected["tables"].as_object().unwrap() {
        assert_same(&actual["tables"][table], rows, table);
    }
}
