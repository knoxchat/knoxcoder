// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The answers of 2.x to the same questions over the same databases (`tests/fixtures/retrieval`).

use crate::project::{ProjectScope, scope_of};
use crate::retrieval::class;
use crate::retrieval::context::{self, BuildContext, BuiltContext};
use crate::retrieval::fusion::{self, Found, FusionHit, Search};
use crate::retrieval::query::{self, RetrievalQuery};
use crate::retrieval::ripgrep::{Needle, Workspace};
use crate::store::Db;
use crate::store::filters::AsOf;
use crate::summary_tree;
use crate::testing::{TestBrain, packed_fixture};
use crate::text::words::Intent;
use crate::thompson::{Rng, Seeded};
use crate::types::{MemoryMode, MemoryRef, SemanticCategory};
use crate::window::MemoryWindow;
use knox_util::{clock, js};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

const TOLERANCE: f64 = 1e-9;
/// 2026-12-30 12:00 UTC.
const TOWN_NOW: i64 = 1_798_632_000_000;

/// A brain with the settings of a group, on the clock of its answers.
pub(super) struct Group {
    pub(super) brain: TestBrain,
    pub(super) answers: Value,
}

impl Drop for Group {
    fn drop(&mut self) {
        clock::set_for_test(None);
    }
}

impl Group {
    fn open(name: &str) -> Self {
        let answers: Value = packed_fixture(&format!("retrieval/{name}.json.gz"));
        let brain = match answers["db"].as_str().unwrap() {
            "town" => TestBrain::of_fixture("retrieval/town.sqlite.gz"),
            "scale" => super::scale::brain(name.trim_start_matches("scale-").parse().unwrap()),
            db => TestBrain::of_fixture(&format!("{db}.sqlite")),
        };
        {
            let db = brain.db();
            for (key, value) in answers["config"].as_object().unwrap() {
                db.save_config(key, value.as_str().unwrap()).unwrap();
            }
            // Takes out what depends on the clock of SQLite, which cannot be set.
            if let Some(sql) = answers["sql"].as_str() {
                db.run(sql, []).unwrap();
            }
        }
        clock::set_for_test(answers["now"].as_i64());
        Self { brain, answers }
    }

    pub(super) fn parts() -> Self {
        let answers = packed_fixture("retrieval/parts.json.gz");
        clock::set_for_test(Some(TOWN_NOW));
        Self { brain: TestBrain::of_fixture("retrieval/town.sqlite.gz"), answers }
    }

    /// The recorded output of `rg` in the files of the project.
    fn search_files(&self) -> impl Fn(&str, &Needle) -> String {
        let recorded = self.answers["workspace"].as_object().unwrap().clone();
        move |folder, needle| {
            let key = js::stringify(&json!([folder, needle.pattern, needle.is_literal(), needle.whole_word])).unwrap();
            recorded.get(&key).unwrap_or_else(|| panic!("2.x did not search the files for {key}")).as_str().unwrap().to_owned()
        }
    }
}

fn key(memory: MemoryRef) -> String {
    format!("{}:{}", memory.kind, memory.id)
}

/// The numbers that are not 0.
fn numbers(numbers: &[(&str, f64)]) -> Map<String, Value> {
    numbers.iter().filter(|(_, value)| *value != 0.0).map(|(name, value)| ((*name).to_owned(), json!(value))).collect()
}

/// A hit in the form of the fixture.
fn shown(db: &Db, hit: &FusionHit) -> Value {
    let strengths = &hit.strengths;
    let importance = match &hit.memory {
        fusion::Memory::Semantic(memory) => memory.importance_score,
        fusion::Memory::Episodic(memory) => memory.importance_score,
    };
    let recency = hit.recency(&db.config(), clock::now_ms());
    let scores = [
        ("fts5", strengths.words),
        ("trigram", strengths.trigrams),
        ("ripgrep", strengths.ripgrep),
        ("graph", strengths.graph),
        ("tree", strengths.tree),
        ("recency", recency),
        ("importance", importance),
    ];
    let ranks = &hit.ranks;
    let mut out = json!({
        "key": key(hit.key()), "score": hit.score, "rel": hit.rel, "utility": hit.utility, "retrievability": hit.retrievability, "factor": hit.prior_factor,
        "channel": hit.channel, "scores": numbers(&scores),
        "ranks": numbers(&[("lexical", ranks.lexical), ("ripgrep", ranks.ripgrep), ("graph", ranks.graph), ("tree", ranks.tree)].map(|(name, rank)| (name, rank.unwrap_or(0.0)))),
    });
    let mut put = |name: &str, value: Option<Value>| {
        if let Some(value) = value {
            out[name] = value;
        }
    };
    put("greedy", (hit.greedy_utility != hit.utility).then(|| json!(hit.greedy_utility)));
    put("explored", hit.explored.then(|| json!(true)));
    put("propensity", (hit.propensity != 1.0).then(|| json!(hit.propensity)));
    put("calibrated_p", hit.chance.map(|chance| json!(chance)));
    put("coverage", hit.coverage.map(|coverage| json!(coverage)));
    put("coverageOk", hit.coverage.map(|_| json!(hit.covered)));
    put("fullCoverage", hit.full_coverage.then(|| json!(true)));
    put("reserved", hit.reserved.then(|| json!(true)));
    put("priming", (hit.priming != 1.0).then(|| json!(hit.priming)));
    out
}

fn shown_report(found: &Found) -> Value {
    let report = &found.report;
    let visited: Map<String, Value> = report.channels.iter().map(|cost| (cost.channel.to_string(), json!(cost.visited))).collect();
    json!({
        "as_of": report.as_of, "reserved_tree_kept": report.reserved_tree_kept, "query_class": report.query_class, "visited": visited,
        "below_floor": report.below_floor.iter().map(|below| key(below.memory)).collect::<Vec<_>>(),
    })
}

/// Collects where two values differ.
pub(super) fn differences(actual: &Value, expected: &Value, at: &str, found: &mut Vec<String>) {
    match (actual, expected) {
        (Value::Number(a), Value::Number(b)) => {
            let (a, b) = (a.as_f64().unwrap(), b.as_f64().unwrap());
            if (a - b).abs() > TOLERANCE * b.abs().max(1.0) {
                found.push(format!("{at}: {a} is not {b}"));
            }
        }
        (Value::Object(a), Value::Object(b)) => {
            let names: BTreeMap<&String, ()> = a.keys().chain(b.keys()).map(|name| (name, ())).collect();
            for name in names.keys() {
                differences(a.get(*name).unwrap_or(&Value::Null), b.get(*name).unwrap_or(&Value::Null), &format!("{at}.{name}"), found);
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            if a.len() != b.len() {
                found.push(format!("{at}: {} items, not {}", a.len(), b.len()));
            }
            for (index, (a, b)) in a.iter().zip(b).enumerate() {
                differences(a, b, &format!("{at}[{index}]"), found);
            }
        }
        // A flag that is off is not written.
        (Value::Null, Value::Bool(false)) => {}
        _ if actual == expected => {}
        (Value::String(a), Value::String(b)) => {
            let line = a.lines().zip(b.lines()).position(|(a, b)| a != b).unwrap_or_else(|| a.lines().count().min(b.lines().count()));
            let shown = |text: &str| js::truncate(text.lines().nth(line).unwrap_or("nothing"), 400).to_owned();
            found.push(format!("{at}: line {line} is not the same\n      {}\n      {}", shown(a), shown(b)));
        }
        _ => found.push(format!("{at}: {actual} is not {expected}")),
    }
}

/// Fails with the first differences of each question.
#[track_caller]
pub(super) fn assert_equal(name: &str, all: &[(String, Vec<String>)]) {
    let wrong: Vec<_> = all.iter().filter(|(_, found)| !found.is_empty()).collect();
    let shown: Vec<String> = wrong.iter().take(12).map(|(question, found)| format!("{question}\n    {}", found[..found.len().min(6)].join("\n    "))).collect();
    assert!(wrong.is_empty(), "{name}: {} of {} answers differ\n{}", wrong.len(), all.len(), shown.join("\n"));
}

fn check_searches(name: &str) {
    let group = Group::open(name);
    let files = group.search_files();
    let db = group.brain.db();
    let settings = db.config();
    let mut all = Vec::new();
    for asked in group.answers["searches"].as_array().unwrap() {
        let options = &asked["options"];
        let text = |name: &str| options[name].as_str();
        // k₀ and the exploration of a search are settings now.
        let number = |name: &str| options[name].as_f64();
        db.save_config("rrf_k0", &number("rrfK0").unwrap_or(settings.rrf_k0).to_string()).unwrap();
        db.save_config("explore_rate", &number("exploreRate").unwrap_or(0.0).to_string()).unwrap();
        let session_id = text("sessionId");
        let scope = match options.get("projectSessionIds") {
            Some(sessions) => ProjectScope { sessions: Some(serde_json::from_value(sessions.clone()).unwrap()), project_id: None },
            None if options["project"] == true => scope_of(&db, session_id, None).unwrap(),
            None => ProjectScope::default(),
        };
        let or_terms: Vec<String> = options.get("extraOrTerms").map(|terms| serde_json::from_value(terms.clone()).unwrap()).unwrap_or_default();
        let search = Search {
            question: text("originalQuery").unwrap_or_default(),
            continuation: text("intent") == Some("continuation"),
            category: text("category").map(SemanticCategory::parse_or_default),
            session_id,
            scope,
            facts_only: options["includeEpisodic"] == false,
            limit: number("limit").map(|limit| limit as usize),
            min_score: number("minScore"),
            as_of: match text("asOf") {
                None => AsOf::Now,
                Some("history") => AsOf::History,
                Some(at) => AsOf::At(at.into()),
            },
            task_id: text("currentTaskId"),
            or_terms: &or_terms,
            workspace: Some(Workspace { folder: text("workspaceDir").unwrap_or_default(), search: &files }),
            ..Search::new(text("query").unwrap())
        };
        let mut rng = options["exploreSeed"].as_u64().map(|seed| Seeded::new(seed as u32));
        let found = fusion::search(&db, &search, rng.as_mut().map(|rng| rng as &mut dyn Rng)).unwrap();
        if options["recordInject"] != false {
            fusion::count_inject(&db, &found.hits).unwrap();
        }
        let mut wrong = Vec::new();
        differences(&json!(found.hits.iter().map(|hit| shown(&db, hit)).collect::<Vec<_>>()), &asked["hits"], "hits", &mut wrong);
        differences(&shown_report(&found), &asked["report"], "report", &mut wrong);
        all.push((options.to_string(), wrong));
    }
    assert_equal(name, &all);
    let counts: Vec<(i64, i64)> = db.rows("SELECT id, inject_count FROM brain_semantic WHERE inject_count > 0 ORDER BY id", []).unwrap();
    assert_eq!(json!(counts), group.answers["inject_counts"]);
}

fn shown_query(query: &RetrievalQuery, message: &str) -> Value {
    let as_of = query::detect_as_of(message, clock::now_ms()).map(|found| {
        let at = match found.as_of {
            AsOf::At(at) => at,
            other => format!("{other:?}").to_lowercase(),
        };
        json!({ "asOf": at, "phrase": found.phrase, "kind": format!("{:?}", found.kind).to_lowercase() })
    });
    json!({
        "intent": if query.intent == Intent::Continuation { "continuation" } else { "new_task" }, "text": query.text, "fts": query.fts,
        "words": query.words, "class": class::classify(message), "as_of": as_of,
    })
}

/// A context in the form of the fixture.
fn shown_context(built: &BuiltContext) -> Value {
    let fit = built.budget_error.is_none();
    json!({
        "context": built.context, "items": built.items, "memory_tokens_saved": fit.then_some(built.tokens_saved),
        "w": built.w, "w_out": built.w_out, "inject_budget": built.w_mem, "w_mem": built.w_mem, "w_mem_min": built.w_mem_min,
        "c_use": if built.budget.met { built.budget.c_use } else { 0 }, "budget_invariant_met": built.budget.met, "budget_error": built.budget_error,
        "rerouted_model": built.rerouted_model, "system_tokens": built.system_tokens, "goal_tokens": built.goal_tokens,
        "recent_tokens": built.recent_tokens, "recent_tokens_raw": built.recent_tokens_raw, "recent_overflow": built.recent_overflow,
        "summary_node_id": built.summary_node_id, "dropped_turn_ids": fit.then_some(&built.dropped_turn_ids),
        "cand": fit.then(|| built.considered.iter().map(|considered| &considered.key).collect::<Vec<_>>()),
    })
}

pub(super) fn check_questions(name: &str) {
    let group = Group::open(name);
    group.check_questions(name);
}

impl Group {
    fn check_questions(&self, name: &str) {
        let files = self.search_files();
        let db = self.brain.db();
        let build = &self.answers["build"];
        let number = |name: &str| build[name].as_u64();
        let window = MemoryWindow { w: number("w").unwrap(), w_out: number("w_out").unwrap(), ..MemoryWindow::new("", None, None) };
        // The recent turns overflow, for which the tree is brought up to date before the search.
        if name == "overflow" {
            summary_tree::ingest_session(&db, build["session_id"].as_str().unwrap()).unwrap();
        }
        let mut rng = self.answers["seed"].as_u64().map(|seed| Seeded::new(seed as u32));
        let mut all = Vec::new();
        for asked in self.answers["questions"].as_array().unwrap() {
            let message = asked["message"].as_str().unwrap();
            let input = BuildContext {
                session_id: build["session_id"].as_str(),
                mode: build["memory_mode"].as_str().and_then(MemoryMode::parse),
                window: window.clone(),
                system_tokens: number("system_tokens").unwrap_or_default(),
                recent_tokens: number("recent_tokens").unwrap_or_default(),
                max_tokens: number("max_tokens"),
                goal: build["goal"].as_str().unwrap_or_default(),
                standing: build["standing"] == true,
                workspace: Some(Workspace { folder: "", search: &files }),
                ..BuildContext::new(message)
            };
            let query = query::resolve(&db, message, input.session_id, &[]).unwrap();
            let mut wrong = Vec::new();
            differences(&shown_query(&query, message), &asked["query"], "query", &mut wrong);
            let searched = !asked["hits"].is_null();
            // The pipeline searches before it builds the context, with the words of a second hop.
            let hop: Option<Vec<String>> = serde_json::from_value(self.answers["turn"].clone()).unwrap();
            let rng = rng.as_mut().map(|rng| rng as &mut dyn Rng);
            let scope = scope_of(&db, input.session_id, None).unwrap();
            let found = searched.then(|| match &hop {
                Some(or_terms) => context::search_turn(&db, &input, &query, or_terms, rng).unwrap(),
                None => context::search(&db, &input, &query, &scope, rng).unwrap(),
            });
            let input = BuildContext { query: hop.is_some().then_some(query.text.as_str()), ..input };
            if let Some(found) = &found {
                differences(&json!(found.hits.iter().map(|hit| shown(&db, hit)).collect::<Vec<_>>()), &asked["hits"], "hits", &mut wrong);
                differences(&shown_report(found), &asked["report"], "report", &mut wrong);
            }
            let built = context::build(&db, &BuildContext { found: found.as_ref(), ..input }, None).unwrap();
            let (mut built, mut expected) = (shown_context(&built), asked["result"].clone());
            // 2.x lost the channel of a turn that it found by an exact string or in the tree; `hits` compares the channels.
            for item in [&mut built, &mut expected].into_iter().flat_map(|result| result["items"].as_array_mut().unwrap()) {
                if item["kind"] == "episodic" {
                    item["channel"].take();
                }
            }
            differences(&built, &expected, "result", &mut wrong);
            all.push((message.to_owned(), wrong));
        }
        assert_equal(name, &all);
        let counts: Vec<(i64, i64)> = db.rows("SELECT id, inject_count FROM brain_semantic WHERE inject_count > 0 ORDER BY id", []).unwrap();
        assert_eq!(json!(counts), self.answers["inject_counts"]);
    }
}

#[test]
fn contexts_of_a_project_are_the_same() {
    check_questions("project");
}

#[test]
fn contexts_of_all_projects_are_the_same() {
    check_questions("global");
}

#[test]
fn contexts_with_other_windows_are_the_same() {
    for name in ["overflow", "tight", "too-small", "no-folder", "unknown-session"] {
        check_questions(name);
    }
}

#[test]
fn contexts_with_other_settings_are_the_same() {
    for name in ["calibrated", "summarized", "explore", "loose", "loose-global"] {
        check_questions(name);
    }
}

#[test]
fn turns_are_the_same() {
    check_questions("turns");
    check_questions("turns-global");
}

#[test]
fn contexts_of_older_databases_are_the_same() {
    for name in ["2026-09-27", "2026-10-02", "2026-10-13", "2026-10-28", "2026-10-31", "2026-11-08", "2026-12-29", "replay"] {
        check_questions(&format!("db-{name}"));
    }
}

#[test]
fn searches_find_the_same() {
    check_searches("searches");
    check_searches("searches-weighted");
    check_searches("searches-recorded");
}
