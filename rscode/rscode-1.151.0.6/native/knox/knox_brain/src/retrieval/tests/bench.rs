// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! How well the right memories are found: small projects with questions of known answers (K-035, FIX-43), the same facts
//! among more and more others (MEM-40), and as they get older (MEM-41).
//!
//! `retrieval/bench.json` has the memories, the questions and what 2.x made of them. Its lower bounds must hold, and the
//! memories in each context are compared.
//!
//! The precision that 2.x published (0.867, and 0.6 for the messy questions) was measured without the exact channel: its
//! tests did not find `rg`. With `rg` 2.x has 0.813 and 0.545, as here. "API" and "CI" in a question count as identifiers,
//! so each memory with that word has evidence enough for the coverage floor.

use super::scale::Words;
use crate::project::ProjectScope;
use crate::retrieval::context::BuildContext;
use crate::retrieval::tree::{self, BeamMiss, BeamSearch};
use crate::store::reconcile;
use crate::summary_tree;
use crate::testing::{TestBrain, assert_close, fixture, session_in};
use crate::text::words::{content_words, is_generic};
use crate::thompson::Rng as _;
use crate::types::{MemoryRef, SemanticCategory, StoreInput};
use knox_util::{clock, js};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::time::Instant;

#[derive(Clone, Deserialize)]
pub(super) struct BenchMemory {
    pub(super) key: String,
    pub(super) category: String,
    pub(super) title: String,
    pub(super) content: String,
    pub(super) keywords: String,
    pub(super) importance: f64,
}

#[derive(Clone, Deserialize)]
struct Question {
    id: String,
    message: String,
    /// None for a question that no memory answers.
    expected: Vec<String>,
    /// What an annotator wants in the context (G_W), and what of it is in the scope.
    gold: Vec<String>,
    in_scope: Vec<String>,
}

fn load() -> Value {
    fixture("retrieval/bench.json")
}

fn memories(bench: &Value, set: &str) -> Vec<BenchMemory> {
    serde_json::from_value(bench[set]["memories"].clone()).unwrap()
}

fn questions(bench: &Value, set: &str) -> Vec<Question> {
    serde_json::from_value(bench[set]["queries"].clone()).unwrap()
}

/// What a context had for a question.
struct Answer {
    question: Question,
    injected: Vec<String>,
    candidates: Vec<String>,
    tokens: u64,
    c_use: i64,
    ms: f64,
}

impl Answer {
    fn found(&self) -> usize {
        self.question.expected.iter().filter(|key| self.injected.contains(key)).count()
    }

    /// Rec_W: the share of the gold memories that are there.
    fn gold_recall(&self) -> f64 {
        let gold = &self.question.gold;
        if gold.is_empty() { 1.0 } else { gold.iter().filter(|key| self.injected.contains(key)).count() as f64 / gold.len() as f64 }
    }

    /// ε_S: how many of the gold candidates there were, and how many the selection left out.
    fn unselected(&self, gold: &[String]) -> (usize, usize) {
        let candidates: HashSet<&String> = self.candidates.iter().filter(|key| gold.contains(key)).collect();
        (candidates.len(), candidates.iter().filter(|key| !self.injected.contains(key)).count())
    }
}

/// A project whose facts are known.
struct Project {
    brain: TestBrain,
    session: &'static str,
    keys: HashMap<i64, String>,
}

impl Project {
    fn new(session: &'static str) -> Self {
        let brain = TestBrain::new();
        {
            let db = brain.db();
            db.save_config("memory_scope", "project").unwrap();
            session_in(&db, session, "project");
        }
        Self { brain, session, keys: HashMap::new() }
    }

    fn store(&mut self, memory: &BenchMemory, session: &str) {
        let new = StoreInput {
            category: SemanticCategory::parse_or_default(&memory.category),
            title: memory.title.clone(),
            content: memory.content.clone(),
            keywords: Some(memory.keywords.clone()),
            session_id: Some(session.to_owned()),
            importance: Some(memory.importance),
            ..StoreInput::default()
        };
        let id = reconcile::store(&self.brain.db(), &new).unwrap().id;
        self.keys.insert(id, memory.key.clone());
    }

    fn of(session: &'static str, memories: &[BenchMemory]) -> Self {
        let mut project = Self::new(session);
        for memory in memories {
            project.store(memory, session);
        }
        project
    }

    fn key(&self, id: Option<i64>) -> Option<String> {
        self.keys.get(&id?).cloned()
    }

    fn ask(&self, question: &Question) -> Answer {
        let started = Instant::now();
        let input = BuildContext { session_id: Some(self.session), goal: &question.message, ..BuildContext::new(&question.message) };
        let built = self.brain.brain.build_context(&input, None).unwrap();
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        let facts = |kind: &str, id: Option<i64>| if kind == "semantic" { self.key(id) } else { None };
        Answer {
            injected: built.items.iter().filter_map(|item| facts(item.kind.as_str(), item.id)).collect(),
            candidates: built.considered.iter().filter_map(|considered| facts(considered.kind, considered.id)).collect(),
            tokens: js::len(&built.context).div_ceil(4) as u64,
            c_use: built.budget.c_use,
            question: question.clone(),
            ms,
        }
    }

    fn ask_all(&self, questions: &[Question]) -> Vec<Answer> {
        questions.iter().map(|question| self.ask(question)).collect()
    }

    /// ε_B: how often the beam dropped the way to an expected memory.
    fn beam_miss(&self, question: &Question) -> BeamMiss {
        let relevant: Vec<MemoryRef> = self.keys.iter().filter(|(_, key)| question.expected.contains(key)).map(|(id, _)| MemoryRef::semantic(*id)).collect();
        let scope = ProjectScope::default();
        let search = BeamSearch { facts_only: true, relevant: &relevant, ..BeamSearch::new(&question.message, &scope, Some(self.session)) };
        tree::search(&self.brain.db(), &search).unwrap().miss.unwrap_or_default()
    }
}

fn share(part: usize, of: usize, without: f64) -> f64 {
    if of == 0 { without } else { part as f64 / of as f64 }
}

fn mean(numbers: impl ExactSizeIterator<Item = f64>) -> f64 {
    let count = numbers.len().max(1) as f64;
    numbers.sum::<f64>() / count
}

/// `BenchReport`.
#[derive(Debug)]
struct Quality {
    recall: f64,
    precision: f64,
    false_injects: f64,
    tokens_mean: f64,
    tokens_max: u64,
}

impl Quality {
    fn of(answers: &[Answer]) -> Self {
        let (asked, unrelated): (Vec<&Answer>, Vec<&Answer>) = answers.iter().partition(|answer| !answer.question.expected.is_empty());
        let found = asked.iter().map(|answer| answer.found()).sum();
        let sum = |count: fn(&Answer) -> usize| asked.iter().map(|answer| count(answer)).sum();
        Self {
            recall: share(found, sum(|answer| answer.question.expected.len()), 1.0),
            precision: share(found, sum(|answer| answer.injected.len()), 1.0),
            false_injects: share(unrelated.iter().filter(|answer| !answer.injected.is_empty()).count(), unrelated.len(), 0.0),
            tokens_mean: mean(answers.iter().map(|answer| answer.tokens as f64)),
            tokens_max: answers.iter().map(|answer| answer.tokens).max().unwrap_or_default(),
        }
    }
}

/// Compares what is in each context with 2.x, and returns the quality of the whole.
#[track_caller]
fn check(answers: &[Answer], report: &Value) -> Quality {
    for (answer, expected) in answers.iter().zip(report["perQuery"].as_array().unwrap()) {
        assert_eq!(answer.question.id, expected["id"]);
        let strings = |keys: &Value| serde_json::from_value::<Vec<String>>(keys.clone()).unwrap();
        assert_eq!(answer.injected, strings(&expected["injected"]), "in the context of {}", answer.question.id);
        assert_eq!(answer.candidates, strings(&expected["candidates"]), "candidates of {}", answer.question.id);
        assert_eq!(answer.tokens, expected["tokens"], "tokens of {}", answer.question.id);
        assert!(answer.ms < 2_000.0, "{} took {} ms", answer.question.id, answer.ms);
    }
    let quality = Quality::of(answers);
    println!("{quality:.3?}");
    assert!(quality.tokens_max <= 4096 + 64);
    quality
}

#[test]
fn a_small_project_keeps_its_baseline() {
    let bench = load();
    let project = Project::of("bench-session", &memories(&bench, "fixtures"));
    let answers = project.ask_all(&questions(&bench, "fixtures"));
    let quality = check(&answers, &bench["fixtures"]["report"]);
    // FIX-24: two memories (q-multi: db-postgres, api-rest) share one word with a request of three parts, and are missed.
    assert!(quality.recall >= 0.867 - 0.01 && quality.precision >= 0.8, "{quality:?}");
    assert_eq!(quality.false_injects, 0.0);
    assert!(quality.tokens_mean <= 127.0 * 1.25 + 20.0, "{quality:?}");
    let asked: Vec<&Answer> = answers.iter().filter(|answer| !answer.question.expected.is_empty()).collect();
    assert_close(mean(asked.iter().map(|answer| answer.gold_recall())), 0.949, 0.001);
}

/// Identifiers, paths, errors and fixes. The two false injects are words with the same stem by chance ("sort" in "sorted
/// set", "time" in "3 times").
#[test]
fn questions_about_code_find_their_memories() {
    let bench = load();
    let project = Project::of("bench-session", &memories(&bench, "coding"));
    let quality = check(&project.ask_all(&questions(&bench, "coding")), &bench["coding"]["report"]);
    assert!(quality.recall >= 0.95 && quality.precision >= 0.75 && quality.false_injects <= 0.34, "{quality:?}");
}

#[test]
fn messy_questions_find_their_memories() {
    let bench = load();
    let project = Project::of("bench-session", &memories(&bench, "real_world"));
    let answers = project.ask_all(&questions(&bench, "real_world"));
    let quality = check(&answers, &bench["real_world"]["report"]);
    assert!(quality.recall >= 0.74 && quality.precision >= 0.54, "{quality:?}");
    assert_eq!(quality.false_injects, 0.0);
    // Missed since FIX-24, because they share at most one common word with their memory: rw-q-install, rw-q-ui, rw-q-date
    // and rw-q-money. The next test has the questions that a model writes for them (NEW-12).
    for (id, key) in [
        ("rw-q-boot", "rw-env-local"),
        ("rw-q-flaky", "rw-flaky-e2e"),
        ("rw-q-auth", "rw-auth-new"),
        ("rw-q-friday", "rw-deploy-friday"),
        ("rw-q-sql", "rw-orm"),
        ("rw-q-log", "rw-pii"),
        ("rw-q-license", "rw-license"),
        ("rw-q-zh-migrate", "rw-zh-db"),
        ("rw-q-button", "rw-a11y"),
    ] {
        assert!(answers.iter().any(|answer| answer.question.id == id && answer.injected.iter().any(|found| found == key)), "{id}");
    }
}

/// The words of `phrases` that a memory does not have itself, which is what the sleep writes for it.
fn expansion_terms(phrases: &[String], memory: &BenchMemory) -> String {
    let mut seen: HashSet<String> = content_words(&format!("{} {}", memory.title, memory.content)).into_iter().collect();
    let is_new = |word: &String| !is_generic(word) && js::len(word) >= 3 && !word.bytes().all(|c| c.is_ascii_digit()) && seen.insert(word.clone());
    phrases.iter().flat_map(|phrase| content_words(phrase)).filter(is_new).take(16).collect::<Vec<_>>().join(" ")
}

/// NEW-12: with expansion terms, from answers of a model for five of the memories. It measures the terms, not a model.
#[test]
fn expansion_terms_find_what_was_missed() {
    let bench = load();
    let memories = memories(&bench, "real_world");
    let project = Project::of("bench-session", &memories);
    let written: HashMap<String, Vec<String>> = serde_json::from_value(bench["expanded"]["answers"].clone()).unwrap();
    for (title, phrases) in &written {
        let memory = memories.iter().find(|memory| memory.title == *title).unwrap();
        project.brain.db().run("UPDATE brain_semantic SET expansion_terms = ? WHERE title = ?", (expansion_terms(phrases, memory), title)).unwrap();
    }
    let answers = project.ask_all(&questions(&bench, "real_world"));
    let quality = check(&answers, &bench["expanded"]["report"]);
    assert!(quality.recall >= 0.95 && quality.precision >= 0.6, "{quality:?}");
    assert_eq!(quality.false_injects, 0.0);
    for (id, key) in [("rw-q-money", "rw-money"), ("rw-q-button", "rw-a11y"), ("rw-q-ui", "rw-ui-lib")] {
        assert!(answers.iter().any(|answer| answer.question.id == id && answer.injected.iter().any(|found| found == key)), "{id}");
    }
}

// ── More and more facts, and older ones ──────────────────────────────────

/// Recall may drop by this much when the facts become more (`RECALL_SCALE_DROP_SLACK`), and never below the other.
const DROP_MAX: f64 = 0.1;
const RECALL_MIN: f64 = 0.85;
/// How much longer the median question may take with ten times the facts or more (`SEARCH_COST_VS_N_SLACK`), and the time
/// that only a scan of the table needs.
const COST_GROWTH_MAX: f64 = 8.0;
const SCAN_MS: f64 = 4_000.0;

/// The recall of a brain of `n` facts, `n_q` of them in the scope, and the shares of the gold memories that each step loses.
#[derive(Clone, Copy, Debug)]
struct Point {
    n: usize,
    n_q: usize,
    recall: f64,
    /// Not in the scope, not chosen, not on the beam (ε_Ω, ε_S, ε_B).
    lost: [f64; 3],
    median_ms: f64,
}

/// 1 − ε_Ω − ε_S − ε_B ⌈log_b N_q⌉ (`theoremRecallFloor`).
fn recall_floor(n_q: usize, [scope, selection, beam]: [f64; 3]) -> f64 {
    let levels = if n_q <= 1 { 0.0 } else { ((n_q as f64).ln() / 8_f64.ln()).ceil() };
    1.0 - scope - selection - beam * levels
}

/// What is wrong with a curve of growing brains (`gateRecallScale`, `gateSearchCost`).
fn failures(points: &[Point]) -> Vec<String> {
    let mut failures = Vec::new();
    for (at, point) in points.iter().enumerate() {
        let before = if at == 0 { point.recall } else { points[at - 1].recall };
        let least = RECALL_MIN.max(before - DROP_MAX).max(recall_floor(point.n_q, point.lost));
        if point.recall + 1e-3 < least {
            failures.push(format!("a recall of {} instead of {least} with {} facts", point.recall, point.n));
        }
    }
    if let [first, .., last] = points
        && last.n >= 10 * first.n
        && (last.median_ms >= SCAN_MS || last.median_ms >= first.median_ms * COST_GROWTH_MAX)
    {
        failures.push(format!("{} ms with {} facts, {} ms with {}", first.median_ms, first.n, last.median_ms, last.n));
    }
    failures
}

#[test]
fn a_curve_fails_for_lost_memories_and_for_scans() {
    let point = |n: usize, recall: f64, median_ms: f64| Point { n, n_q: n / 5, recall, lost: [0.2, 0.0, 0.0], median_ms };
    let wrong = |points: &[Point]| failures(points).len();
    assert_eq!(wrong(&[point(1_000, 1.0, 20.0), point(10_000, 1.0, 40.0), point(100_000, 0.9, 100.0)]), 0);
    assert_eq!(wrong(&[point(1_000, 1.0, 20.0), point(10_000, 0.89, 40.0)]), 1);
    assert_eq!(wrong(&[point(1_000, 0.8, 20.0), point(10_000, 0.8, 20.0)]), 2);
    assert_eq!(wrong(&[point(1_000, 1.0, 20.0), point(100_000, 1.0, 160.0)]), 1);
    assert_eq!(wrong(&[point(1_000, 1.0, 1_000.0), point(100_000, 1.0, SCAN_MS)]), 1);
    // The bound of the three steps: log_8 4096 = 4.
    assert_close(recall_floor(4096, [0.0, 0.05, 0.02]), 0.87, 1e-9);
    assert_close(recall_floor(4096, [0.07, 0.05, 0.02]), 0.80, 1e-9);
    assert_close(recall_floor(1, [0.0, 0.05, 0.02]), 0.95, 1e-9);
    assert_eq!(wrong(&[Point { lost: [0.0, 0.01, 0.0], ..point(1_000, 0.95, 20.0) }]), 1);
}

impl Project {
    /// Adds facts of random words until there are `n`, each to the conversation that has the fewest. They are numbered from
    /// `first`, else from the number of facts.
    fn fill(&self, n: usize, sessions: &[String], words: &mut Words, first: Option<usize>) {
        let db = self.brain.db();
        let counts = |session: &String| db.count("SELECT COUNT(*) FROM brain_semantic WHERE source_session_id = ?", [session]).unwrap();
        let mut counts: Vec<i64> = sessions.iter().map(counts).collect();
        let total = counts.iter().sum::<i64>() as usize;
        db.atomic(|| {
            for at in 0..n.saturating_sub(total) {
                let least = (0..counts.len()).min_by_key(|index| (counts[*index], *index)).unwrap();
                counts[least] += 1;
                let (title, content, keywords) = (format!("{} note {}", words.text(4), first.unwrap_or(total) + at), format!("{}.", words.text(24)), words.keywords());
                let (importance, salience) = (0.2 + words.rng.next() * 0.5, 0.2 + words.rng.next() * 0.5);
                db.run(
                    "INSERT INTO brain_semantic (category, title, content, source_session_id, keywords, importance_score, salience) VALUES (?, ?, ?, ?, ?, ?, ?)",
                    (["fact", "decision", "preference"][at % 3], title, content, &sessions[least], keywords, importance, salience),
                )?;
            }
            Ok(())
        })
        .unwrap();
    }

    /// Asks the questions that have an answer, and compares with `expected` of 2.x if there is one.
    #[track_caller]
    fn measure(&self, questions: &[Question], expected: Option<&Value>) -> Point {
        let questions: Vec<Question> = questions.iter().filter(|question| !question.expected.is_empty()).cloned().collect();
        self.ask(&questions[0]);
        let answers = self.ask_all(&questions);
        let mut lost = [(0, 0); 3];
        for (at, answer) in answers.iter().enumerate() {
            let beam = self.beam_miss(&answer.question);
            let gold = &answer.question.gold;
            let steps = [(gold.len(), gold.len() - answer.question.in_scope.len()), answer.unselected(gold), (beam.opportunities, beam.misses)];
            for (lost, step) in lost.iter_mut().zip(steps) {
                *lost = (lost.0 + step.0, lost.1 + step.1);
            }
            if let Some(expected) = expected {
                let expected = &expected["perQuery"][at];
                let found: Vec<&String> = answer.question.expected.iter().filter(|key| answer.injected.contains(key)).collect();
                assert_eq!((answer.question.id.as_str(), json!(found)), (expected["id"].as_str().unwrap(), expected["c_q"].clone()));
                assert_eq!(answer.c_use, expected["c_use"].as_i64().unwrap(), "tokens of {}", answer.question.id);
                if let Some(candidates) = expected.get("candidates") {
                    assert_eq!(&json!(answer.candidates), candidates, "candidates of {}", answer.question.id);
                }
            }
        }
        let db = self.brain.db();
        let mut times: Vec<f64> = answers.iter().map(|answer| answer.ms).collect();
        times.sort_by(f64::total_cmp);
        Point {
            n: db.count("SELECT COUNT(*) FROM brain_semantic", []).unwrap() as usize,
            n_q: db.count("SELECT COUNT(*) FROM brain_semantic WHERE source_session_id = ?", [self.session]).unwrap() as usize,
            recall: mean(answers.iter().map(Answer::gold_recall)),
            lost: lost.map(|(all, lost)| share(lost, all, 0.0)),
            median_ms: times[times.len() / 2],
        }
    }
}

/// The known facts of a project beside more and more others, four of five of them in other projects.
fn grow(sizes: &[usize], expected: Option<&Value>) -> Vec<Point> {
    let bench = load();
    let mut project = Project::new("recall-scale-query");
    let sessions: Vec<String> = std::iter::once(project.session.to_owned()).chain((1..5).map(|other| format!("recall-scale-d{other}"))).collect();
    for session in &sessions[1..] {
        session_in(&project.brain.db(), session, session);
    }
    for memory in memories(&bench, "fixtures") {
        project.store(&memory, &sessions[0]);
    }
    // One right answer is in another project, out of reach.
    let foreign: BenchMemory = serde_json::from_value(bench["foreign"].clone()).unwrap();
    project.store(&foreign, &sessions[1]);
    let mut questions = questions(&bench, "fixtures");
    questions.iter_mut().find(|question| question.id == "q-auth").unwrap().gold.push(foreign.key);
    let mut words = Words::new(1234);
    let measure = |(at, size): (usize, &usize)| {
        project.fill(*size, &sessions, &mut words, None);
        summary_tree::ingest_session(&project.brain.db(), project.session).unwrap();
        let point = project.measure(&questions, expected.map(|expected| &expected["points"][at]));
        println!("{point:.3?}");
        point
    };
    sizes.iter().enumerate().map(measure).collect()
}

#[test]
fn recall_holds_while_the_facts_grow() {
    let bench = load();
    let points = grow(&[80, 240], Some(&bench["scale"]));
    assert_eq!(failures(&points), Vec::<String>::new());
    for (point, expected) in points.iter().zip(bench["scale"]["points"].as_array().unwrap()) {
        assert_eq!((json!(point.n), json!(point.n_q)), (expected["n"].clone(), expected["n_q"].clone()));
        let numbers = [(point.recall, "rec_w"), (point.lost[0], "epsilon_omega"), (point.lost[1], "epsilon_s"), (point.lost[2], "epsilon_b")];
        for (actual, name) in numbers {
            assert_close(actual, expected[name].as_f64().unwrap(), 0.001);
        }
    }
}

/// For a release, with more facts than 2.x recorded.
pub(super) fn growth_failures(sizes: &[usize]) -> Vec<String> {
    failures(&grow(sizes, None))
}

/// How old the facts may get until fewer than ρ = 0.85 of them are found (`answerableHorizon`): the last age before the
/// first one that is worse.
fn horizon(points: &[(f64, f64)]) -> Option<f64> {
    points.iter().take_while(|(_, recall)| *recall + 1e-12 >= RECALL_MIN).last().map(|(age, _)| *age)
}

#[test]
fn a_horizon_ends_at_the_first_age_with_too_little() {
    assert_eq!(horizon(&[(0.0, 1.0), (14.0, 1.0), (60.0, 0.9), (180.0, 0.8)]), Some(60.0));
    assert_eq!(horizon(&[(0.0, 1.0), (14.0, 0.9), (365.0, 0.86)]), Some(365.0));
    assert_eq!(horizon(&[(0.0, 0.7), (14.0, 0.6)]), None);
    assert_eq!(horizon(&[(0.0, 1.0), (14.0, 0.8), (60.0, 0.95)]), Some(0.0));
}

/// The facts at the ages of 0, 14 and 60 days, compared with 2.x.
fn grow_old() -> Vec<(f64, f64)> {
    let bench = load();
    let expected = &bench["horizon"];
    let project = Project::of("horizon-query", &memories(&bench, "fixtures"));
    let known = project.keys.len();
    project.fill(known + 40, &[project.session.to_owned()], &mut Words::new(41), Some(0));
    summary_tree::ingest_session(&project.brain.db(), project.session).unwrap();
    let mut points = Vec::new();
    for (at, age) in [0.0, 14.0, 60.0].into_iter().enumerate() {
        let date = js::iso_string(clock::now_ms() - (age * crate::time::DAY_MS) as i64);
        project.brain.db().run("UPDATE brain_semantic SET last_accessed_at = ?1, created_at = ?1 WHERE id <= ?2", (date, known as i64)).unwrap();
        let point = project.measure(&questions(&bench, "fixtures"), Some(&expected["points"][at]));
        assert_close(point.recall, expected["points"][at]["rec"].as_f64().unwrap(), 0.001);
        points.push((age, point.recall));
    }
    points
}

/// The facts may not get too old sooner than with 2.x (`gateHorizonRegression`).
pub(super) fn age_failures() -> Vec<String> {
    let (reached, least) = (horizon(&grow_old()), load()["horizon"]["h_0_85"].as_f64());
    if reached < least { vec![format!("facts are found for {reached:?} days instead of {least:?}")] } else { Vec::new() }
}

#[test]
fn old_facts_are_found_among_new_ones() {
    assert_eq!(horizon(&grow_old()), load()["horizon"]["h_0_85"].as_f64());
}
