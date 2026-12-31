// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! How much of the right answer is in the context (MEM-79): the questions of LongMemEval, LoCoMo and of own sessions, each
//! with its conversation as memories. Words decide, not a model.
//!
//! The datasets are not here. Name the files that you have, and run
//! `KNOX_LONGMEMEVAL_PATH=… KNOX_LOCOMO_PATH=… KNOX_HELDOUT_PATH=… cargo test --release -p knox_brain accuracy_of_the_datasets -- --ignored --nocapture`.
//! Own sessions stay on this machine, and lose addresses and home folders before anything is counted.

use crate::retrieval::context::BuildContext;
use crate::store::reconcile;
use crate::testing::{TestBrain, assert_close, fixture, session_in};
use crate::text::words::content_words;
use crate::types::{SemanticCategory, StoreInput};
use knox_util::js;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Suite {
    LongMemEval,
    LoCoMo,
    HeldOut,
    Synthetic,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
struct Memory {
    title: String,
    content: String,
    #[serde(default)]
    keywords: String,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
struct Case {
    id: String,
    suite: Suite,
    question: String,
    answer: String,
    memories: Vec<Memory>,
}

/// The first of these fields that has a value.
fn field<'a>(row: &'a Value, names: &[&str]) -> &'a Value {
    names.iter().map(|name| &row[*name]).find(|value| !value.is_null()).unwrap_or(&Value::Null)
}

fn text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Number(number) => js::number_to_string(number.as_f64().unwrap_or_default()),
        other => other.to_string(),
    }
}

fn items(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

/// The rows of a file, which is a list or has one in a field.
fn rows<'a>(raw: &'a Value, names: &[&str]) -> &'a [Value] {
    if raw.is_array() { items(raw) } else { items(field(raw, names)) }
}

/// A turn, which may also be a bare text.
fn turn(turn: &Value, content: &[&str], speaker: &[&str]) -> Option<Memory> {
    let is_bare = !turn.is_object();
    let content = text(if is_bare { turn } else { field(turn, content) });
    let title = if is_bare { &Value::Null } else { field(turn, speaker) };
    let title = if title.is_null() { "turn".into() } else { js::truncate(&text(title), 80).to_owned() };
    (!js::trim(&content).is_empty()).then_some(Memory { title, content, keywords: String::new() })
}

/// The question of a row. One without an answer does not count.
fn case(suite: Suite, row: &Value, ids: &[&str], unnamed: String, memories: Vec<Memory>) -> Option<Case> {
    let (question, answer) = (text(field(row, &["question", "query"])), text(field(row, &["answer", "gold"])));
    let id = field(row, ids);
    let id = if id.is_null() { unnamed } else { text(id) };
    (!question.is_empty() && !answer.is_empty()).then_some(Case { id, suite, question, answer, memories })
}

fn long_mem_eval(raw: &Value) -> Vec<Case> {
    let mut cases = Vec::new();
    for row in rows(raw, &["examples", "data"]) {
        let turns = items(field(row, &["haystack_sessions", "sessions"])).iter().flat_map(|session| rows(session, &["turns", "messages"]));
        let memories = turns.filter_map(|said| turn(said, &["content", "text", "value"], &["role", "speaker"])).collect();
        cases.extend(case(Suite::LongMemEval, row, &["question_id", "id"], format!("lme-{}", cases.len()), memories));
    }
    cases
}

fn locomo(raw: &Value) -> Vec<Case> {
    let mut cases = Vec::new();
    let documents = if raw.is_array() { items(raw) } else { std::slice::from_ref(raw) };
    for document in documents {
        let turns = rows(&document["conversation"], &["turns", "session"]);
        let memories: Vec<Memory> = turns.iter().filter_map(|said| turn(said, &["text", "content", "utterance"], &["speaker", "role"])).collect();
        for row in items(field(document, &["qa", "questions"])) {
            cases.extend(case(Suite::LoCoMo, row, &["question_id", "id"], format!("locomo-{}", cases.len()), memories.clone()));
        }
    }
    cases
}

fn anonymous(text: &str) -> String {
    let addresses = js::regex(r"(?i)\b[A-Z0-9._%+-]+@[A-Z0-9.-]+\.[A-Z]{2,}\b");
    let homes = js::regex(r"(?i)/(?:Users|home)/[^\s/]+");
    homes.replace_all(&addresses.replace_all(text, "[email]"), "[home]").into_owned()
}

fn held_out(raw: &Value) -> Vec<Case> {
    let mut cases = Vec::new();
    for row in rows(raw, &["cases", "sessions"]) {
        let memories = items(&row["memories"]).iter().enumerate().filter_map(|(at, memory)| {
            let title = Some(text(&memory["title"])).filter(|_| !memory["title"].is_null()).unwrap_or_else(|| format!("m{at}"));
            let content = anonymous(&turn(memory, &["content", "text", "value"], &[])?.content);
            Some(Memory { title: js::truncate(&anonymous(&title), 80).to_owned(), content, keywords: String::new() })
        });
        let case = case(Suite::HeldOut, row, &["id"], format!("heldout-{}", cases.len()), memories.collect());
        cases.extend(case.map(|case| Case { question: anonymous(&case.question), answer: anonymous(&case.answer), ..case }));
    }
    cases
}

/// The F1 of the words of `got` against those of `gold`, and at least 0.99 when all of `gold` is there (`lexicalGrade`).
fn grade(got: &str, gold: &str) -> f64 {
    let words = |text: &str| content_words(&text.to_lowercase()).into_iter().filter(|word| js::len(word) >= 2).collect::<HashSet<_>>();
    let (got, gold) = (words(got), words(gold));
    if gold.is_empty() {
        return 1.0;
    }
    let shared = gold.intersection(&got).count() as f64;
    if shared == 0.0 {
        return 0.0;
    }
    let (recall, precision) = (shared / gold.len() as f64, shared / got.len() as f64);
    let f1 = 2.0 * recall * precision / (recall + precision);
    if recall == 1.0 { f1.max(0.99) } else { f1 }
}

fn mean(scores: &[f64]) -> f64 {
    if scores.is_empty() { 0.0 } else { scores.iter().sum::<f64>() / scores.len() as f64 }
}

struct Answered {
    suite: Suite,
    score: f64,
    context: String,
}

/// Asks each question of a brain that has only the memories of its case.
fn answer(cases: &[Case]) -> Vec<Answered> {
    const SESSION: &str = "accuracy-bench";
    let test = TestBrain::new();
    session_in(&test.db(), SESSION, "project");
    let ask = |case: &Case| {
        let db = test.db();
        db.batch("DELETE FROM brain_semantic; DELETE FROM brain_summary_tree;").unwrap();
        for memory in &case.memories {
            let new = StoreInput {
                category: SemanticCategory::Fact,
                title: memory.title.clone(),
                content: memory.content.clone(),
                keywords: Some(memory.keywords.clone()),
                session_id: Some(SESSION.into()),
                importance: Some(0.8),
                ..StoreInput::default()
            };
            reconcile::store(&db, &new).unwrap();
        }
        drop(db);
        let input = BuildContext { session_id: Some(SESSION), goal: &case.question, ..BuildContext::new(&case.question) };
        let context = test.brain.build_context(&input, None).unwrap().context;
        Answered { suite: case.suite, score: grade(&context, &case.answer), context }
    };
    cases.iter().map(ask).collect()
}

/// The mean of each suite and of all (`runAccuracyBench`).
fn report(answered: &[Answered]) -> (BTreeMap<Suite, f64>, f64) {
    let mut suites: BTreeMap<Suite, Vec<f64>> = BTreeMap::new();
    for answered in answered {
        suites.entry(answered.suite).or_default().push(answered.score);
    }
    let all: Vec<f64> = answered.iter().map(|answered| answered.score).collect();
    (suites.into_iter().map(|(suite, scores)| (suite, mean(&scores))).collect(), mean(&all))
}

/// What is wrong with an accuracy (`gateAccuracy`): it may not be lower than that of the last release, which is 0.5.
pub(super) fn failures(overall: f64) -> Vec<String> {
    let least: f64 = fixture::<Value>("retrieval/accuracy.json")["baseline"].as_f64().unwrap();
    if overall + 1e-12 < least { vec![format!("an accuracy of {overall} instead of {least}")] } else { Vec::new() }
}

/// Two cases that are always here, so that there is always a number.
pub(super) fn synthetic() -> f64 {
    let cases: Vec<Case> = serde_json::from_value(fixture::<Value>("retrieval/accuracy.json")["synthetic"].take()).unwrap();
    report(&answer(&cases)).1
}

fn read(suite: Suite, raw: &Value) -> Vec<Case> {
    match suite {
        Suite::LongMemEval => long_mem_eval(raw),
        Suite::LoCoMo => locomo(raw),
        Suite::HeldOut => held_out(raw),
        Suite::Synthetic => unreachable!(),
    }
}

#[test]
fn reads_the_datasets() {
    let recorded = fixture::<Value>("retrieval/accuracy.json");
    for file in recorded["parsed"].as_array().unwrap() {
        let suite = serde_json::from_value(file["suite"].clone()).unwrap();
        let expected: Vec<Case> = serde_json::from_value(file["cases"].clone()).unwrap();
        assert_eq!(read(suite, &file["raw"]), expected, "{}", file["raw"]);
    }
    assert_eq!(anonymous("mail a@b.com at /Users/knox/secret"), "mail [email] at [home]/secret");
}

#[test]
fn grades_by_words() {
    for grade_ in fixture::<Value>("retrieval/accuracy.json")["grades"].as_array().unwrap() {
        assert_close(grade(grade_["got"].as_str().unwrap(), grade_["gold"].as_str().unwrap()), grade_["score"].as_f64().unwrap(), 1e-9);
    }
}

#[test]
fn answers_are_as_accurate_as_in_2x() {
    let mut recorded = fixture::<Value>("retrieval/accuracy.json");
    let parsed: Vec<Value> = serde_json::from_value(recorded["parsed"].take()).unwrap();
    let mut cases: Vec<Case> = serde_json::from_value(recorded["synthetic"].take()).unwrap();
    cases.extend(parsed.into_iter().flat_map(|mut file| serde_json::from_value::<Vec<Case>>(file["cases"].take()).unwrap()));
    let answered = answer(&cases);
    let run = &recorded["run"];
    let number = js::regex(r"\[mem:semantic:\d+\]");
    for (at, (case, answered)) in cases.iter().zip(&answered).enumerate() {
        assert_close(answered.score, run["scores"][at].as_f64().unwrap(), 1e-9);
        // The numbers of the memories are not part of it.
        let expected = number.replace_all(run["contexts"][at].as_str().unwrap(), "[mem]");
        assert_eq!(number.replace_all(&answered.context, "[mem]"), expected, "{}", case.id);
    }
    let (suites, overall) = report(&answered);
    assert_close(overall, run["overall"].as_f64().unwrap(), 1e-9);
    for (suite, name) in [(Suite::LongMemEval, "longmemeval"), (Suite::LoCoMo, "locomo"), (Suite::HeldOut, "heldout")] {
        assert_close(suites[&suite], run[name].as_f64().unwrap(), 1e-9);
    }
}

#[test]
fn an_accuracy_may_not_get_worse() {
    assert_eq!((failures(0.5), failures(0.9)), (Vec::new(), Vec::new()));
    assert_eq!(failures(0.49), ["an accuracy of 0.49 instead of 0.5"]);
    // It is 0.99 in 2.x too: both answers are complete.
    assert_close(synthetic(), 0.99, 1e-9);
}

#[test]
#[ignore = "needs the datasets"]
fn accuracy_of_the_datasets() {
    let mut cases: Vec<Case> = serde_json::from_value(fixture::<Value>("retrieval/accuracy.json")["synthetic"].take()).unwrap();
    for (suite, variable) in [(Suite::LongMemEval, "KNOX_LONGMEMEVAL_PATH"), (Suite::LoCoMo, "KNOX_LOCOMO_PATH"), (Suite::HeldOut, "KNOX_HELDOUT_PATH")] {
        let Some(path) = std::env::var_os(variable) else {
            println!("{suite:?} is left out: there is no {variable}");
            continue;
        };
        let raw = std::fs::read(Path::new(&path)).unwrap_or_else(|error| panic!("{variable}: {error}"));
        let read = read(suite, &serde_json::from_slice(&raw).unwrap());
        assert!(!read.is_empty(), "{variable} has no questions");
        cases.extend(read);
    }
    let (suites, overall) = report(&answer(&cases));
    println!("{}", json!({ "questions": cases.len(), "overall": overall, "suites": format!("{suites:.3?}") }));
    assert_eq!(failures(overall), Vec::<String>::new());
}
