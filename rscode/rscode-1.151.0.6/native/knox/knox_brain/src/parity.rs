// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The same work as 2.x did with a scripted model (`tests/fixtures/consolidation`): every result, every prompt and every row
//! must be the same, numbers to 1e-9.

use crate::brain::Brain;
use crate::llm::tests::Script;
use crate::llm::{self, Ask, Exchange, MemoryModel};
use crate::sleep::{self, Slept, Trigger};
use crate::store::erasure::{Erase, FORGET, erase};
use crate::store::topics::{self, NewTopic};
use crate::store::{Db, conflicts, organization, semantic, sessions, tree};
use crate::testing::{TestBrain, dump, packed_fixture};
use crate::types::{MemoryRef, StoreInput};
use crate::{graph, summary_tree};
use anyhow::Result;
use knox_types::CancellationToken;
use knox_util::js;
use regex::Regex;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use std::sync::{Arc, LazyLock};

#[derive(Deserialize)]
struct Scenario {
    base: Option<String>,
    ops: Vec<(String, Value)>,
    results: Vec<Step>,
    tables: Value,
}

#[derive(Deserialize)]
struct Step {
    value: Value,
    #[serde(default)]
    prompts: Vec<Value>,
    /// After a sleep.
    tables: Option<Value>,
}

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

    fn session(&self) -> &str {
        self.text("session")
    }
}

/// Moves every time in the database, so that a brain of a fixed day is some days old today.
fn shift(db: &Db, base: &str) -> Result<()> {
    let seconds: i64 = db.value("SELECT strftime('%s','now') - strftime('%s', ?)", [base])?.unwrap();
    let tables: Vec<String> =
        db.values(r"SELECT name FROM sqlite_master WHERE type = 'table' AND name LIKE 'brain_%' AND name NOT LIKE '%\_fts%' ESCAPE '\'", [])?;
    for table in tables {
        for column in db.values::<String>("SELECT name FROM pragma_table_info(?) WHERE pk = 0", [&table])? {
            db.run(&format!("UPDATE {table} SET {column} = datetime({column}, ?) WHERE {column} LIKE '____-__-__ __:__:__'"), [format!("{seconds} seconds")])?;
        }
    }
    Ok(())
}

/// How many levels of nodes the tree of a session has, and the most children of a node.
fn shape(db: &Db, session_id: &str) -> Result<(usize, usize)> {
    fn below(db: &Db, node: i64) -> Result<(usize, usize)> {
        let children = tree::children(db, node)?;
        let mut shape = (0, children.len());
        for child in children.iter().filter(|child| child.leaf.is_none()) {
            let (depth, widest) = below(db, child.id)?;
            shape = (shape.0.max(depth), shape.1.max(widest));
        }
        Ok((shape.0 + 1, shape.1))
    }
    summary_tree::root_of(db, session_id)?.map_or(Ok((0, 0)), |(root, _)| below(db, root))
}

/// Writes a row of the attribution log as the generator describes it: with its time, or how many hours before a fixed day.
pub fn insert_attribution(db: &Db, row: &Map<String, Value>) -> Result<()> {
    let text = |key: &str| row.get(key).and_then(Value::as_str);
    let (number, flag) = (|key: &str| row.get(key).and_then(Value::as_f64), |key: &str| row.get(key).and_then(Value::as_i64));
    let features =
        row.get("features").filter(|features| !features.is_null()).map(|features| features.as_str().map_or_else(|| features.to_string(), str::to_owned));
    let before = number("hours").map(|hours| format!("-{hours} hours"));
    db.run(
        "INSERT INTO brain_attribution (session_id, turn_id, mem_type, mem_id, injected, cited, helpful, channel, score, source, propensity, scope_key,
           features, created_at) VALUES ('s1', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, COALESCE(?, datetime('2026-12-01 00:00:00', ?)))",
        rusqlite::params![
            text("turn_id"),
            text("mem_type"),
            text("mem_id"),
            flag("injected"),
            flag("cited"),
            flag("helpful"),
            text("channel"),
            number("score"),
            text("source"),
            number("propensity"),
            text("scope_key"),
            features,
            text("created_at"),
            before,
        ],
    )?;
    Ok(())
}

/// The same model as in the TypeScript run.
fn script(op: &Op) -> Arc<Script> {
    let rules: Vec<Map<String, Value>> = op.get("rules");
    let text = |rule: &'_ Map<String, Value>, key: &str| rule.get(key).and_then(Value::as_str).map(str::to_owned);
    let rules: Vec<(String, Result<String, String>)> =
        rules.iter().map(|rule| (text(rule, "has").unwrap(), text(rule, "reply").ok_or_else(|| text(rule, "error").unwrap()))).collect();
    Script::new(rules.iter().map(|(has, reply)| (has.as_str(), reply.as_deref().map_err(String::as_str))))
}

async fn ask(ask: &Ask<'_>, name: &str, op: &Op) -> Result<Option<Value>> {
    let session = op.0["session"].as_str();
    Ok(Some(match name {
        "llmEntities" => {
            let done = llm::extract_entities(ask, op.text("text"), None).await?;
            let ids: Vec<i64> = done.found.entities.iter().map(|entity| entity.id).collect();
            json!([done.found.added, done.found.updated, ids, done.llm_used])
        }
        "summarize" => {
            let done = llm::summarize(ask, op.session(), op.opt("detail")).await?;
            json!([done.summary, done.llm_used])
        }
        "importance" => {
            let done = llm::evaluate_importance(ask, op.text("content"), op.0["role"].as_str(), op.0["context"].as_str()).await;
            json!([done.score, done.reason, done.llm_used])
        }
        "postAction" => {
            let (derived_from, trust_sources) = (op.opt::<Vec<_>>("derivedFrom").unwrap_or_default(), op.opt::<Vec<_>>("trustSources").unwrap_or_default());
            let exchange = Exchange {
                action: op.text("action"),
                result: op.text("result"),
                session_id: session,
                derived_from: &derived_from,
                trust_sources: &trust_sources,
            };
            let done = llm::remember(ask, &exchange).await;
            json!([done.memories, done.entities, done.patterns, done.llm_used])
        }
        "extractIdle" => json!(sleep::extract_idle(ask, op.get("minutes")).await?),
        "expand" => json!(sleep::expand(ask, op.get("limit")).await?),
        "sleep" => {
            let trigger = if session.is_some() { Trigger::Idle } else { Trigger::Timer };
            let Slept::Done(cycle) = sleep::run(ask, &(), trigger, session).await? else { panic!("busy") };
            let mut value = json!(cycle);
            if let Some(scopes) = value["calibration"]["scopes"].as_object() {
                value["calibration"]["scopes"] = scopes.iter().map(|(scope_key, n)| json!({ "scope_key": scope_key, "n": n })).collect();
            }
            value
        }
        _ => return Ok(None),
    }))
}

fn run(brain: &Brain, name: &str, op: &Op) -> Result<Value> {
    let db = brain.db()?;
    let done = Ok(Value::Null);
    match name {
        "session" => {
            sessions::create(&db, op.text("id"), op.text("title"), op.text("folder"))?;
            done
        }
        "topic" => Ok(json!(topics::add_topic(
            &db,
            &NewTopic {
                session_id: op.session(),
                topic: op.text("topic"),
                keywords: op.text("keywords"),
                start: op.get("start"),
                end: op.get("end"),
                confidence: op.get("confidence"),
            },
        )?)),
        "turn" => Ok(json!(crate::testing::weighted_turn(&db, op.session(), op.text("role"), op.text("content"), op.opt("importance").unwrap_or(0.5)))),
        "insert" => Ok(json!(semantic::insert(&db, &op.all::<StoreInput>())?)),
        "tag" => {
            organization::add_tag(&db, op.get("type"), op.get("id"), op.text("tag"))?;
            done
        }
        "config" => {
            db.save_config(op.text("key"), op.text("value"))?;
            done
        }
        "forget" => Ok(json!(erase(&db, op.get("type"), &[op.get("id")], &Erase::new(FORGET, "forget"))?)),
        "sql" => {
            db.batch(op.text("sql"))?;
            done
        }
        "shift" => {
            shift(&db, op.text("base"))?;
            done
        }
        "addEntity" => Ok(json!(graph::add(&db, &op.all())?)),
        "addEdge" => Ok(json!(graph::connect(&db, &op.all())?)),
        "extract" => {
            let evidence: Option<MemoryRef> = op.opt("evidence");
            let found = graph::extract_and_store(&db, op.text("text"), evidence)?;
            Ok(json!([found.added, found.updated, found.entities.iter().map(|entity| entity.id).collect::<Vec<_>>()]))
        }
        "ingest" => Ok(json!(summary_tree::ingest_session(&db, op.session())?)),
        "shape" => Ok(json!(shape(&db, op.session())?)),
        "attributions" => {
            for row in op.get::<Vec<Map<String, Value>>>("rows") {
                insert_attribution(&db, &row)?;
            }
            done
        }
        "pending" => {
            let pairs = conflicts::pending(&db, 50)?;
            Ok(pairs.iter().map(|pair| json!([pair.id, pair.older.id, pair.newer.id])).collect())
        }
        "refreshTree" => Ok(json!(summary_tree::refresh_texts(&db, Some(op.session()))?)),
        other => panic!("{other}"),
    }
}

/// Without what the time of the run decides: times and generated ids.
fn masked(value: Value) -> Value {
    static TIME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b\d{4}-\d\d-\d\d[ T]\d\d:\d\d:\d\d(\.\d+Z)?").unwrap());
    static UUID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}").unwrap());
    match value {
        Value::String(text) => UUID.replace_all(&TIME.replace_all(&text, "now"), "uuid").into(),
        Value::Array(items) => items.into_iter().map(masked).collect(),
        Value::Object(mut map) => {
            if map.get("key").is_some_and(|key| key == "sleep_last_full_cycle_at") {
                map["value"] = "now".into();
            }
            let cell = |(key, value): (String, Value)| if key == "hour_start" || key == "at" { (key, Value::Null) } else { (key, masked(value)) };
            map.into_iter().map(cell).collect::<Map<_, _>>().into()
        }
        other => other,
    }
}

/// Where two values differ. Text that holds JSON or a number is compared by its value.
fn differences(actual: &Value, expected: &Value, at: &str, out: &mut Vec<String>) {
    match (actual, expected) {
        (Value::Object(a), Value::Object(b)) => {
            for key in a.keys().chain(b.keys().filter(|key| !a.contains_key(*key))) {
                differences(a.get(key).unwrap_or(&Value::Null), b.get(key).unwrap_or(&Value::Null), &format!("{at}.{key}"), out);
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            a.iter().zip(b).enumerate().for_each(|(index, (a, b))| differences(a, b, &format!("{at}[{index}]"), out));
            if a.len() != b.len() {
                out.push(format!("{at}: {} items, not {}", a.len(), b.len()));
            }
        }
        (Value::Number(a), Value::Number(b)) => {
            let (a, b) = (a.as_f64().unwrap(), b.as_f64().unwrap());
            if (a - b).abs() > 1e-9 * b.abs().max(1.0) {
                out.push(format!("{at}: {a}, not {b}"));
            }
        }
        (Value::String(a), Value::String(b)) if a != b => match (serde_json::from_str::<Value>(a), serde_json::from_str::<Value>(b)) {
            (Ok(a), Ok(b)) => differences(&a, &b, at, out),
            _ => out.push(format!("{at}: {a:?}, not {b:?}")),
        },
        _ if actual != expected => out.push(format!("{at}: {actual}, not {expected}")),
        _ => {}
    }
}

#[track_caller]
pub fn assert_equal(actual: Value, expected: Value, at: &str) {
    let mut found = Vec::new();
    differences(&masked(actual), &masked(expected), at, &mut found);
    let shown: Vec<String> = found.iter().take(12).map(|difference| js::truncate(difference, 600).to_owned()).collect();
    assert!(found.is_empty(), "{} differences\n{}", found.len(), shown.join("\n"));
}

/// What a step returned, or the tables after it.
struct Outcome<'a> {
    op: &'a str,
    input: &'a Value,
    actual: &'a Value,
}

/// Runs a scenario; `adjust` takes the known differences out of the results and tables of 2.x.
async fn replay(name: &str, adjust: impl Fn(&Outcome<'_>, &mut Value)) {
    let check_tables = |brain: &TestBrain, mut expected: Value, at: &str| {
        let actual = dump(&brain.db())["tables"].take();
        adjust(&Outcome { op: "tables", input: &Value::Null, actual: &actual }, &mut expected);
        assert_equal(actual, expected, at);
    };
    let scenario: Scenario = packed_fixture(&format!("consolidation/{name}.json.gz"));
    let test = scenario.base.map_or_else(TestBrain::new, |base| TestBrain::of_fixture(&format!("db/{base}")));
    let (model, cancel) = (MemoryModel::default(), CancellationToken::new());
    let asking = Ask { brain: &test.brain, model: &model, cancel: &cancel };
    let mut scripted = Script::new([]);
    for (index, ((op, input), mut expected)) in scenario.ops.into_iter().zip(scenario.results).enumerate() {
        let input = Op(input);
        let at = format!("{name} {index} {op} {}", js::truncate(&input.0.to_string(), 160));
        let value = if op == "model" {
            scripted = script(&input);
            model.set(Some(scripted.clone()));
            Value::Null
        } else {
            let answered = ask(&asking, &op, &input).await.unwrap_or_else(|error| panic!("{at}: {error:#}"));
            answered.unwrap_or_else(|| run(&test.brain, &op, &input).unwrap_or_else(|error| panic!("{at}: {error:#}")))
        };
        adjust(&Outcome { op: &op, input: &input.0, actual: &value }, &mut expected.value);
        assert_equal(value, expected.value, &at);
        assert_equal(json!(std::mem::take(&mut *scripted.prompts.lock())), expected.prompts.into(), &format!("{at}: prompts"));
        if let Some(tables) = expected.tables {
            check_tables(&test, tables, &at);
        }
    }
    check_tables(&test, scenario.tables, name);
}

#[tokio::test]
async fn graph() {
    replay("graph", |step, expected| {
        // 2.x gave the id of a thing for the edge it cannot have to itself.
        if step.op == "addEdge" && ["alias", "self"].contains(&step.input["relationship"].as_str().unwrap()) {
            *expected = Value::Null;
        }
    })
    .await;
}

#[tokio::test]
async fn tree_of_a_session() {
    replay("tree", |_, _| {}).await;
}

#[tokio::test]
async fn sleep_steps() {
    for name in ["sleep", "sleep-without-model", "sleep-limited", "sleep-model-down"] {
        replay(name, known_in_sleep).await;
    }
}

/// Brains of 2.x that go to sleep in 3.x.
#[tokio::test]
async fn sleep_of_old_brains() {
    for name in ["old-2026-09-27", "old-2026-10-13", "old-2026-11-08", "old-2026-12-29", "old-replay"] {
        replay(name, known_in_sleep).await;
    }
}

fn known_in_sleep(step: &Outcome<'_>, expected: &mut Value) {
    let rows = |tables: &Value, table: &str| tables[table].as_array().unwrap().clone();
    match step.op {
        "sleep" => expected["tree_refreshed"] = fewer_trees(&step.actual["tree_refreshed"], &expected["tree_refreshed"]),
        "tables" => {
            // A full cycle of 2.x wrote `tree-root:` and a digest over the text of every node without a parent, also over
            // summaries and insights.
            for (node, now) in expected["brain_summary_tree"].as_array_mut().unwrap().iter_mut().zip(rows(step.actual, "brain_summary_tree")) {
                let overwritten = |node: &Value| node["text"].as_str().unwrap().starts_with("tree-root:\n");
                if overwritten(node) && !overwritten(&now) {
                    (node["text"], node["token_count"]) = (now["text"].clone(), now["token_count"].clone());
                }
            }
            for (entry, now) in expected["brain_audit_log"].as_array_mut().unwrap().iter_mut().zip(rows(step.actual, "brain_audit_log")) {
                if entry["action"] == "sleep:tree" {
                    let refreshed = |entry: &Value| serde_json::from_str::<Value>(entry["details"].as_str().unwrap()).unwrap()["tree_refreshed"].take();
                    entry["details"] = json!({ "tree_refreshed": fewer_trees(&refreshed(&now), &refreshed(entry)) }).to_string().into();
                }
            }
            // It never took the words of a thawed memory out of the frozen segment either.
            for table in ["brain_semantic", "brain_episodic"] {
                let memories = rows(expected, table);
                let frozen = |id: &Value| memories.iter().any(|memory| memory["id"] == *id && memory["tier"] == "frozen");
                if let Some(words) = expected[format!("{table}_fts_frozen")].as_array_mut() {
                    words.retain(|word| frozen(&word[1]));
                }
            }
        }
        _ => {}
    }
}

fn fewer_trees(actual: &Value, expected: &Value) -> Value {
    assert!(actual.as_i64() <= expected.as_i64(), "{actual} trees, not {expected}");
    actual.clone()
}

#[tokio::test]
async fn entities_from_the_model() {
    replay("model-graph", |_, _| {}).await;
}

#[tokio::test]
async fn what_the_model_is_asked() {
    replay("model-calls", |_, _| {}).await;
}
