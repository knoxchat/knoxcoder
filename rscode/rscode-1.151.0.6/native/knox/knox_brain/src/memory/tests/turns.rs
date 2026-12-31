// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Whole turns of a chat go as in 2.x (`tests/fixtures/turn/turns.json`): what the prompt gets, what is stored, what is credited and what
//! the audit log says, after every step.

use super::*;
use crate::post_turn::Turn;
use crate::testing::fixture;
use regex::Regex;
use rusqlite::types::ValueRef;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::LazyLock;

#[derive(Deserialize)]
struct Recorded {
    queries: IndexMap<String, String>,
    steps: Vec<(Value, Value)>,
}

fn masked(text: &str) -> String {
    static RULES: LazyLock<[(Regex, &str); 4]> = LazyLock::new(|| {
        let rules = [
            (r"\d{4}-\d\d-\d\d[T ]\d\d:\d\d:\d\d(?:\.\d+Z?)?Z?", "<time>"),
            (r"\d{4}-\d\d-\d\d", "<day>"),
            // 2.x put a turn into the summary tree beside the write, which counted what it found undone.
            (r"compressed \d+", "compressed <n>"),
            (r"M₃/M₄ tree linked \d+ \(no new extract\)", "no new knowledge to persist"),
        ];
        rules.map(|(rule, name)| (Regex::new(rule).unwrap(), name))
    });
    RULES.iter().fold(text.to_owned(), |text, (rule, name)| rule.replace_all(&text, *name).into_owned())
}

fn masked_json(value: &Value) -> Value {
    serde_json::from_str(&masked(&value.to_string())).unwrap()
}

/// The rows of a query, as SQLite gives them to JavaScript.
fn rows(db: &Db, sql: &str) -> Value {
    let mut statement = db.connection().prepare(sql).unwrap();
    let names: Vec<String> = statement.column_names().into_iter().map(str::to_owned).collect();
    let cell = |value: ValueRef<'_>| match value {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(number) => number.into(),
        ValueRef::Real(number) => number.into(),
        ValueRef::Text(text) => std::str::from_utf8(text).unwrap().into(),
        ValueRef::Blob(_) => "blob".into(),
    };
    let row = |row: &rusqlite::Row<'_>| (0..names.len()).map(|at| Ok((names[at].clone(), cell(row.get_ref(at)?)))).collect::<rusqlite::Result<Map<_, _>>>();
    statement.query_map([], row).unwrap().map(|row| masked_json(&Value::Object(row.unwrap()))).collect()
}

/// Times, and ids that are drawn. 2.x wrote two of them only when they were true, and visited a leaf twice that two writes at a time had
/// put into the tree.
const OF_THE_RUN: [&str; 7] = ["duration_ms", "latency_ms", "turn_id", "task_id", "timed_out", "truncated", "visited"];

/// Where two values differ. Stabilities and scores depend on the seconds between two uses.
fn differences(is: &Value, was: &Value, at: &str, out: &mut Vec<String>) {
    match (is, was) {
        (Value::Object(is), Value::Object(was)) => {
            for name in is.keys().chain(was.keys().filter(|name| !is.contains_key(*name))).filter(|name| !OF_THE_RUN.contains(&name.as_str())) {
                differences(is.get(name).unwrap_or(&Value::Null), was.get(name).unwrap_or(&Value::Null), &format!("{at}.{name}"), out);
            }
        }
        (Value::Array(is), Value::Array(was)) if is.len() == was.len() => {
            is.iter().zip(was).enumerate().for_each(|(index, (is, was))| differences(is, was, &format!("{at}[{index}]"), out));
        }
        (Value::Number(a), Value::Number(b)) if (a.as_f64().unwrap() - b.as_f64().unwrap()).abs() <= 2e-3 * b.as_f64().unwrap().abs().max(1.0) => {}
        _ if is == was => {}
        _ => out.push(format!("{at}\n     is {is}\n    was {was}")),
    }
}

#[tokio::test]
async fn turns_go_as_in_2x() {
    let app = App::new();
    let recorded: Recorded = fixture("turn/turns.json");
    let mut wrong = Vec::new();
    let mut tables: BTreeMap<String, Value> = BTreeMap::new();
    let mut last_entry = 0;
    for (number, (step, was)) in recorded.steps.iter().enumerate() {
        let text = |name: &str| step[name].as_str().unwrap_or_default();
        // The ids that an answer cites, as the recorder found them.
        let id_of = |like: &str| app.db().value::<i64>("SELECT MIN(id) FROM brain_semantic WHERE content LIKE ?", [like]).unwrap().unwrap_or_default();
        let named = [("$pnpm", "%pnpm%"), ("$timeout", "%time out above%"), ("$mail", "%mailer queue%templates%")];
        let fill = |text: &str| {
            named.iter().fold(text.to_owned(), |text, (name, like)| if text.contains(name) { text.replace(name, &id_of(like).to_string()) } else { text })
        };
        let mut is = Map::new();
        let session = text("session");
        match text("do") {
            "store" => {
                is.insert("id".into(), app.store(&serde_json::from_value(step["input"].clone()).unwrap()).unwrap().id.into());
            }
            "switch" => app.brain().set_enabled(step["on"] == true),
            "ask" => {
                is.insert("answer".into(), app.forget(fill(text("id")).parse().unwrap()).unwrap().into());
            }
            "close" => {
                is.insert("answer".into(), app.close_session(session).await.unwrap().into());
            }
            _ => {
                let (user, answer) = (text("user"), fill(text("answer")));
                app.start_turn(&Start { session_id: session, title: text("title"), folder: text("dir"), user_message: user }).unwrap();
                let window = step["window"].as_u64().map(|window| MemoryWindow::new("", Some(window), None));
                let request = ContextRequest { message: user.into(), session_id: Some(session.into()), standing: true, window, ..ContextRequest::default() };
                let built = app.build_context(&request).unwrap();
                is.insert("context".into(), masked(&built.context).into());
                let item = |item: &crate::retrieval::item::InjectedMemoryItem| json!({ "kind": item.kind, "id": item.id, "reason": item.reason, "pinned": item.pinned, "standing": item.standing });
                is.insert("items".into(), built.items.iter().map(item).collect());
                if app.is_enabled() {
                    is.insert("w".into(), built.w.into());
                    is.insert("w_mem".into(), built.w_mem.into());
                }
                if let Some(tool) = step["tool"].as_array() {
                    is.insert("tool".into(), masked(&app.ask(tool[0].as_str().unwrap(), tool[1].clone())).into());
                }
                let turn = Turn {
                    session_id: session,
                    user_message: user,
                    assistant_message: &answer,
                    tool_summary: text("tools"),
                    title: text("title"),
                    workspace_dir: text("dir"),
                    succeeded: step["succeeded"].as_bool(),
                    user_corrected: step["corrected"].as_bool(),
                    ..Turn::default()
                };
                let written = app.finish_turn(&FinishedTurn { turn, is_cancelled: false }).await.unwrap();
                is.insert("written".into(), json!([written.stored, written.skipped, written.heuristic_used]));
            }
        }
        let at = format!("step {number} {} {:?}", text("do"), text("user"));
        for name in is.keys() {
            let was = if name == "written" { json!([was[name]["stored"], was[name]["skipped"], was[name]["heuristic_used"]]) } else { was[name].clone() };
            differences(&is[name], &was, &format!("{at}: {name}"), &mut wrong);
        }
        for (name, sql) in &recorded.queries {
            if let Some(rows) = was["tables"].get(name) {
                tables.insert(name.clone(), rows.clone());
            }
            differences(&rows(&app.db(), sql), tables.get(name).unwrap_or(&json!([])), &format!("{at}: table {name}"), &mut wrong);
        }
        let entries: Vec<(i64, String, String, String)> =
            app.db().rows("SELECT id, action, target_type, details FROM brain_audit_log WHERE id > ? ORDER BY id", [last_entry]).unwrap();
        last_entry = entries.last().map_or(last_entry, |entry| entry.0);
        let entries: Value = entries
            .into_iter()
            .map(|(_, action, target, details)| json!([action, target, serde_json::from_str::<Value>(&masked(&details)).unwrap()]))
            .collect();
        let names = |entries: &Value| entries.as_array().unwrap().iter().map(|entry| entry[0].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        if names(&entries) != names(&was["audit"]) {
            wrong.push(format!("{at}: audit\n     is {:?}\n    was {:?}", names(&entries), names(&was["audit"])));
        } else {
            differences(&entries, &masked_json(&was["audit"]), &format!("{at}: audit"), &mut wrong);
        }
    }
    assert!(wrong.is_empty(), "{} differ:\n{}", wrong.len(), wrong.join("\n"));
}
