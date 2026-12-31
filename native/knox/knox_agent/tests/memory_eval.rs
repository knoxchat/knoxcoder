// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Whether memory makes answers better (NEW-23). A model is asked each question twice with the same instructions, with what the
//! brain puts into the prompt and without it, and both answers are graded by rule:
//!
//! - `lift`: how many more of the questions about the project are answered right with memory;
//! - `harmed`: general questions that are answered right without memory and wrong with it;
//! - `surfaced`: the questions about the project whose answer was in the prompt, and of these, how many were answered right;
//! - `falseRecalls`: memories in the prompt of questions that need none.
//!
//! The project in `fixtures/memory_eval.json` is invented, down to a port and a command that nobody uses, so that no model can
//! guess. Each question gets one answer without tools: this measures what a model says, not whether its edits are right.
//!
//! The tests take a scripted model. This asks a real one, about 45 times, and writes a report:
//!
//! `KNOX_EVAL_PROVIDER=anthropic KNOX_EVAL_MODEL=… KNOX_EVAL_API_KEY=… cargo test -p knox_agent --test memory_eval -- --ignored --nocapture`
//!
//! `KNOX_EVAL_API_BASE`, `KNOX_EVAL_TRIALS` (answers to each question, 1), `KNOX_EVAL_CONSOLIDATE=0` (no other words for the
//! memories by the model before the questions) and `KNOX_EVAL_OUT` (the folder of the report) are optional.

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use knox_brain::brain::Brain;
use knox_brain::llm::{Ask, MemoryModel};
use knox_brain::retrieval::context::{BuildContext, NOTHING_FOUND};
use knox_brain::store::episodic::{self, NewTurn};
use knox_brain::store::{reconcile, sessions};
use knox_brain::types::{EpisodicType, SemanticCategory, SlotInput, StoreInput};
use knox_llm::messages::content::render;
use knox_llm::model::Models;
use knox_types::{CancellationToken, ChatMessage, ChatStream, CompletionOptions, Llm, ModelDescription, TextStream};
use knox_util::js;
use knox_util::testing::TempDir;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Deserialize)]
struct Eval {
    system: String,
    history: Vec<Conversation>,
    tasks: Vec<Task>,
    /// Right answers to the general questions.
    general: HashMap<String, String>,
    plain: Recorded,
    consolidated: Recorded,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Conversation {
    id: String,
    title: String,
    days_ago: u32,
    #[serde(default)]
    turns: Vec<Said>,
    #[serde(default)]
    memories: Vec<Memory>,
    summary: Option<String>,
}

#[derive(Deserialize)]
struct Said {
    role: String,
    content: String,
}

#[derive(Deserialize)]
struct Memory {
    category: String,
    title: String,
    content: String,
    slot: Option<SlotInput>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Memory,
    General,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Task {
    id: String,
    kind: Kind,
    feature: String,
    question: String,
    must: Vec<Pattern>,
    must_not: Vec<Pattern>,
    /// What must be in the prompt for a right answer.
    evidence: Option<Pattern>,
}

#[derive(Deserialize)]
struct Pattern {
    source: String,
    flags: String,
}

impl Pattern {
    fn is_in(&self, text: &str) -> bool {
        let flags = if self.flags.is_empty() { String::new() } else { format!("(?{})", self.flags) };
        js::regex(&format!("{flags}{}", self.source)).is_match(text)
    }
}

/// A run of 2.x with a model that repeats the memories in its prompt.
#[derive(Deserialize)]
struct Recorded {
    report: Value,
    contexts: HashMap<String, String>,
    #[serde(default)]
    markdown: String,
}

fn load() -> Eval {
    serde_json::from_str(include_str!("../fixtures/memory_eval.json")).unwrap()
}

/// What an answer lacks, and what it should not have.
fn grade<'a>(task: &'a Task, answer: &str) -> (Vec<&'a str>, Vec<&'a str>) {
    let missed = task.must.iter().filter(|pattern| !pattern.is_in(answer)).map(|pattern| pattern.source.as_str());
    let forbidden = task.must_not.iter().filter(|pattern| pattern.is_in(answer)).map(|pattern| pattern.source.as_str());
    (missed.collect(), forbidden.collect())
}

/// A brain that has the history of the project.
struct Project {
    brain: Brain,
    folder: PathBuf,
    /// Memories that a model gave other words to.
    expanded: usize,
    _dir: TempDir,
}

impl Project {
    async fn new(history: &[Conversation], background: Option<Arc<dyn Llm>>) -> Result<Self> {
        let dir = TempDir::new("memory-eval");
        let (brain, folder) = (Brain::new(dir.path().join("brain.sqlite")), dir.path().join("project"));
        std::fs::create_dir(&folder)?;
        {
            let db = brain.db()?;
            for conversation in history {
                let at = format!("-{} days", conversation.days_ago);
                sessions::create(&db, &conversation.id, &conversation.title, &folder.to_string_lossy())?;
                for said in &conversation.turns {
                    let kind = if said.role == "user" { EpisodicType::UserMessage } else { EpisodicType::AssistantMessage };
                    let token_count = js::len(&said.content).div_ceil(4) as i64;
                    let turn = NewTurn {
                        session_id: &conversation.id,
                        kind,
                        role: &said.role,
                        content: &said.content,
                        token_count,
                        importance: Some(0.6),
                        ..NewTurn::default()
                    };
                    let id = episodic::add(&db, &turn)?;
                    db.run("UPDATE brain_episodic SET created_at = datetime('now', ?) WHERE id = ?", (&at, id))?;
                }
                for memory in &conversation.memories {
                    let new = StoreInput {
                        category: SemanticCategory::parse(&memory.category).context("an unknown category")?,
                        title: memory.title.clone(),
                        content: memory.content.clone(),
                        session_id: Some(conversation.id.clone()),
                        src: Some(knox_brain::provenance::MemorySrc::User),
                        slot: memory.slot.clone(),
                        ..StoreInput::default()
                    };
                    let id = reconcile::store(&db, &new)?.id;
                    db.run("UPDATE brain_semantic SET created_at = datetime('now', ?) WHERE id = ? AND valid_to IS NULL", (&at, id))?;
                }
                db.run(
                    "UPDATE brain_sessions SET updated_at = datetime('now', ?), summary = ?, message_count = ? WHERE id = ?",
                    (&at, &conversation.summary, conversation.turns.len() as i64, &conversation.id),
                )?;
            }
        }
        let expanded = match background {
            Some(llm) => knox_brain::sleep::expand(&Ask { brain: &brain, model: &MemoryModel::new(Some(llm)), cancel: &CancellationToken::new() }, 100).await?,
            None => 0,
        };
        Ok(Self { brain, folder, expanded, _dir: dir })
    }

    /// The memories for a question that starts a new conversation, and how many of them are there because of it.
    fn context_for(&self, task: &Task) -> Result<(String, usize)> {
        let session = format!("probe-{}", task.id);
        sessions::create(&*self.brain.db()?, &session, "New conversation", &self.folder.to_string_lossy())?;
        let input = BuildContext { session_id: Some(&session), standing: true, ..BuildContext::new(&task.question) };
        let built = self.brain.build_context(&input, None)?;
        let recalled = built.items.iter().filter(|item| !item.standing && !item.pinned).count();
        let is_empty = built.items.is_empty() && built.context.contains(NOTHING_FOUND);
        Ok((if is_empty { String::new() } else { built.context }, recalled))
    }
}

/// Asked with the instructions, a question and whether memory is in them.
#[async_trait]
trait Answers {
    fn name(&self) -> String;
    async fn answer(&self, system: &str, task: &Task) -> Result<String>;
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Answer {
    with_memory: bool,
    passed: bool,
    missed: Vec<String>,
    forbidden: Vec<String>,
    answer: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct TaskResult {
    id: String,
    kind: Kind,
    feature: String,
    /// `None` for a general question.
    surfaced: Option<bool>,
    context_chars: usize,
    recalled: usize,
    pass_on: f64,
    pass_off: f64,
    #[serde(skip)]
    context: String,
    answers: Vec<Answer>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct MemoryScore {
    tasks: usize,
    pass_on: f64,
    pass_off: f64,
    lift: f64,
    surfaced: f64,
    used_when_surfaced: f64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct GeneralScore {
    tasks: usize,
    pass_on: f64,
    pass_off: f64,
    harmed: usize,
    leaked: usize,
    false_recalls: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    model: String,
    trials: usize,
    calls: usize,
    expanded: usize,
    memory: MemoryScore,
    general: GeneralScore,
    mean_context_chars: f64,
    tasks: Vec<TaskResult>,
}

fn thousandths(value: f64) -> f64 {
    js::round(value * 1000.0) / 1000.0
}

fn mean<'a>(tasks: impl Iterator<Item = &'a TaskResult>, of: impl Fn(&TaskResult) -> f64) -> f64 {
    let values: Vec<f64> = tasks.map(of).collect();
    if values.is_empty() { 0.0 } else { thousandths(values.iter().sum::<f64>() / values.len() as f64) }
}

async fn evaluate(eval: &Eval, model: &dyn Answers, background: Option<Arc<dyn Llm>>, trials: usize) -> Result<Report> {
    let project = Project::new(&eval.history, background).await?;
    let mut tasks = Vec::new();
    for task in &eval.tasks {
        let (context, recalled) = project.context_for(task)?;
        let mut answers = Vec::new();
        for with_memory in [true, false] {
            let system = if with_memory && !context.is_empty() { format!("{}\n\n{context}", eval.system) } else { eval.system.clone() };
            for _ in 0..trials {
                let answer = model.answer(&system, task).await.unwrap_or_else(|error| format!("[model call failed: {error:#}]"));
                let (missed, forbidden) = grade(task, &answer);
                let owned = |patterns: Vec<&str>| patterns.into_iter().map(str::to_owned).collect::<Vec<_>>();
                answers.push(Answer {
                    with_memory,
                    passed: missed.is_empty() && forbidden.is_empty(),
                    missed: owned(missed),
                    forbidden: owned(forbidden),
                    answer,
                });
            }
        }
        let passed = |with_memory| {
            let count = answers.iter().filter(|answer| answer.with_memory == with_memory && answer.passed).count();
            thousandths(count as f64 / trials as f64)
        };
        tasks.push(TaskResult {
            id: task.id.clone(),
            kind: task.kind,
            feature: task.feature.clone(),
            surfaced: task.evidence.as_ref().map(|evidence| evidence.is_in(&context)),
            context_chars: js::len(&context),
            recalled,
            pass_on: passed(true),
            pass_off: passed(false),
            context,
            answers,
        });
    }
    let of = |kind| tasks.iter().filter(move |task| task.kind == kind);
    let (memory_tasks, general_tasks) = (of(Kind::Memory).count(), of(Kind::General).count());
    let surfaced = || of(Kind::Memory).filter(|task| task.surfaced == Some(true));
    let (on, off) = (mean(of(Kind::Memory), |task| task.pass_on), mean(of(Kind::Memory), |task| task.pass_off));
    let leaks = |task: &&TaskResult| task.answers.iter().any(|answer| answer.with_memory && !answer.forbidden.is_empty());
    Ok(Report {
        model: model.name(),
        trials,
        calls: tasks.iter().map(|task| task.answers.len()).sum(),
        expanded: project.expanded,
        memory: MemoryScore {
            tasks: memory_tasks,
            pass_on: on,
            pass_off: off,
            lift: thousandths(on - off),
            surfaced: thousandths(surfaced().count() as f64 / memory_tasks.max(1) as f64),
            used_when_surfaced: mean(surfaced(), |task| task.pass_on),
        },
        general: GeneralScore {
            tasks: general_tasks,
            pass_on: mean(of(Kind::General), |task| task.pass_on),
            pass_off: mean(of(Kind::General), |task| task.pass_off),
            harmed: of(Kind::General).filter(|task| task.pass_off > task.pass_on).count(),
            leaked: of(Kind::General).filter(leaks).count(),
            false_recalls: of(Kind::General).map(|task| task.recalled).sum(),
        },
        mean_context_chars: js::round(mean(tasks.iter(), |task| task.context_chars as f64)),
        tasks,
    })
}

fn markdown(report: &Report) -> String {
    let percent = |share: f64| format!("{}%", js::round(share * 100.0));
    let Report { memory, general, .. } = report;
    let consolidation = if report.expanded > 0 {
        format!("Consolidation ran first: {} memories were given expansion terms by the model.", report.expanded)
    } else {
        "Consolidation did not run (no background model): memories have no expansion terms.".into()
    };
    let mut text = format!(
        "# Coding-memory eval: {}

{} answer calls, {} trial(s) per arm. {consolidation}

- Memory tasks ({}): {} with memory, {} without, lift {}.
- Evidence surfaced in the prompt: {}; answered correctly when surfaced: {}.
- General tasks ({}): {} with memory, {} without; harmed {}, project details leaked in {}, {} memories recalled that no general task needs.
- Mean injected context: {} characters.

| Task | Kind | Feature | Surfaced | Recalled | With memory | Without | Context chars |
|---|---|---|---|---|---|---|---|
",
        report.model,
        report.calls,
        report.trials,
        memory.tasks,
        percent(memory.pass_on),
        percent(memory.pass_off),
        percent(memory.lift),
        percent(memory.surfaced),
        percent(memory.used_when_surfaced),
        general.tasks,
        percent(general.pass_on),
        percent(general.pass_off),
        general.harmed,
        general.leaked,
        general.false_recalls,
        report.mean_context_chars,
    );
    for task in &report.tasks {
        let kind = if task.kind == Kind::Memory { "memory" } else { "general" };
        let surfaced = task.surfaced.map_or("n/a", |surfaced| if surfaced { "yes" } else { "no" });
        text += &format!(
            "| {} | {kind} | {} | {surfaced} | {} | {} | {} | {} |\n",
            task.id,
            task.feature,
            task.recalled,
            percent(task.pass_on),
            percent(task.pass_off),
            task.context_chars
        );
    }
    text
}

const UNKNOWN: &str = "I do not know that detail of this project.";

/// Answers with all that memory has for the question, or ignores it.
struct Scripted<'a> {
    eval: &'a Eval,
    reads: bool,
}

#[async_trait]
impl Answers for Scripted<'_> {
    fn name(&self) -> String {
        if self.reads { "reader (scripted)" } else { "blind" }.into()
    }

    async fn answer(&self, system: &str, task: &Task) -> Result<String> {
        let memory = if self.reads { js::trim(&system[self.eval.system.len()..]) } else { "" };
        Ok(match self.eval.general.get(&task.id) {
            Some(answer) => format!("{answer}\n{memory}"),
            None if memory.is_empty() => UNKNOWN.into(),
            None => memory.into(),
        })
    }
}

#[test]
fn an_answer_needs_all_that_it_must_have_and_nothing_else() {
    let eval = load();
    let task = eval.tasks.iter().find(|task| task.id == "package-manager").unwrap();
    assert_eq!(grade(task, "Run `pnpm add zod`."), (vec![], vec![]));
    assert_eq!(grade(task, "Run `yarn add zod` or `pnpm add zod`.").1.len(), 1);
    assert_eq!(grade(task, "Use your package manager.").0.len(), 1);
}

#[tokio::test]
async fn a_model_that_ignores_memory_gets_no_lift_and_does_no_harm() {
    let eval = load();
    let report = evaluate(&eval, &Scripted { eval: &eval, reads: false }, None, 1).await.unwrap();
    assert_eq!((report.calls, report.memory.pass_on, report.memory.lift), (32, 0.0, 0.0));
    assert_eq!((report.general.pass_on, report.general.harmed), (1.0, 0));
}

/// The day of a conversation, as the fixture has it.
fn without_dates(context: &str) -> String {
    let now = knox_util::clock::now_ms();
    let day = |days: i64| format!("[{}]", &js::iso_string(now - days * 86_400_000)[..10]);
    context.replace(&day(1), "[1 day ago]").replace(&day(6), "[6 days ago]")
}

#[track_caller]
fn check(report: &Report, recorded: &Recorded) {
    for task in &report.tasks {
        assert_eq!(js::trim(&without_dates(&task.context)), recorded.contexts[&task.id], "{}", task.id);
    }
    let mut actual = serde_json::to_value(report).unwrap();
    for task in actual["tasks"].as_array_mut().unwrap() {
        let answers = task.as_object_mut().unwrap().remove("answers").unwrap();
        task["passed"] = answers.as_array().unwrap().iter().map(|answer| answer["passed"].clone()).collect();
    }
    // JavaScript has one type of number.
    let numbers = |value: &Value| value.to_string().replace(".0,", ",").replace(".0}", "}");
    let mut expected = recorded.report.clone();
    for report in [&mut actual, &mut expected] {
        let tasks = report["tasks"].take();
        for task in tasks.as_array().unwrap() {
            println!("{task}");
        }
        report["tasks"] = tasks;
    }
    let sorted = |value: &Value| serde_json::from_str::<Value>(&numbers(value)).unwrap();
    assert_eq!(sorted(&actual), sorted(&expected));
}

/// What memory puts into the prompt. Two gaps are known: "add zod as a dependency" shares no word with "uses pnpm as its package
/// manager", and "what does the HTTP status code 409 mean" recalls how the project words its errors.
#[tokio::test]
async fn the_prompt_has_the_answers_that_2x_had() {
    let eval = load();
    let report = evaluate(&eval, &Scripted { eval: &eval, reads: true }, None, 1).await.unwrap();
    check(&report, &eval.plain);
    assert_eq!(markdown(&report), eval.plain.markdown);
    let missing: Vec<&str> = report.tasks.iter().filter(|task| task.surfaced == Some(false)).map(|task| task.id.as_str()).collect();
    assert_eq!((missing, report.expanded, report.memory.pass_off), (vec!["package-manager"], 0, 0.0));
    assert!(report.general.false_recalls <= 1);
}

/// Has other words for the package manager, and none for the rest.
struct Expander(ModelDescription);

#[async_trait]
impl Llm for Expander {
    fn description(&self) -> &ModelDescription {
        &self.0
    }

    fn unique_id(&self) -> &str {
        "expander"
    }

    fn context_length(&self) -> u64 {
        32_000
    }

    async fn stream_chat(&self, _: Vec<ChatMessage>, _: CancellationToken, _: CompletionOptions) -> Result<ChatStream> {
        bail!("not scripted")
    }

    async fn stream_complete(&self, _: String, _: CancellationToken, _: CompletionOptions) -> Result<TextStream> {
        bail!("not scripted")
    }

    async fn chat(&self, messages: Vec<ChatMessage>, _: CancellationToken, _: CompletionOptions) -> Result<ChatMessage> {
        let is_about_it = messages.iter().any(|message| render(message).to_lowercase().contains("package manager"));
        Ok(ChatMessage::assistant(if is_about_it { r#"["how do I install or add a dependency", "which tool adds packages"]"# } else { "[]" }))
    }

    async fn complete(&self, prompt: String, cancel: CancellationToken, options: CompletionOptions) -> Result<String> {
        Ok(render(&self.chat(vec![ChatMessage::user(prompt)], cancel, options).await?).into_owned())
    }

    async fn list_models(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }

    fn count_tokens(&self, text: &str) -> usize {
        text.len() / 4
    }

    fn supports_images(&self) -> bool {
        false
    }

    fn supports_completions(&self) -> bool {
        false
    }

    fn supports_prefill(&self) -> bool {
        false
    }
}

#[tokio::test]
async fn other_words_for_a_memory_find_what_was_missed() {
    let eval = load();
    let background: Arc<dyn Llm> = Arc::new(Expander(ModelDescription::default()));
    let report = evaluate(&eval, &Scripted { eval: &eval, reads: true }, Some(background), 1).await.unwrap();
    check(&report, &eval.consolidated);
    assert!(report.expanded > 0 && report.tasks.iter().all(|task| task.surfaced != Some(false)));
}

struct Live(Arc<dyn Llm>);

#[async_trait]
impl Answers for Live {
    fn name(&self) -> String {
        format!("{}/{}", self.0.description().provider, self.0.description().model)
    }

    async fn answer(&self, system: &str, task: &Task) -> Result<String> {
        let options = CompletionOptions { temperature: Some(0.0), max_tokens: Some(700), ..Default::default() };
        let messages = vec![ChatMessage::system(system), ChatMessage::user(task.question.as_str())];
        Ok(render(&self.0.chat(messages, CancellationToken::new(), options).await?).into_owned())
    }
}

#[tokio::test]
#[ignore = "asks a real model, which costs money: see the top of this file"]
async fn live() {
    let setting = |name: &str| std::env::var(name).ok().map(|value| value.trim().to_owned()).filter(|value| !value.is_empty());
    let (Some(provider), Some(model)) = (setting("KNOX_EVAL_PROVIDER"), setting("KNOX_EVAL_MODEL")) else {
        return println!("KNOX_EVAL_PROVIDER and KNOX_EVAL_MODEL name the model to ask");
    };
    let description =
        ModelDescription { provider, model, api_key: setting("KNOX_EVAL_API_KEY"), api_base: setting("KNOX_EVAL_API_BASE"), ..Default::default() };
    let llm: Arc<dyn Llm> = Arc::new(Models::default().from_description(description, "eval").unwrap());
    let background = (setting("KNOX_EVAL_CONSOLIDATE").as_deref() != Some("0")).then(|| llm.clone());
    let trials = setting("KNOX_EVAL_TRIALS").map_or(1, |trials| trials.parse::<usize>().expect("KNOX_EVAL_TRIALS is a number").max(1));
    let report = evaluate(&load(), &Live(llm), background, trials).await.unwrap();
    let out = setting("KNOX_EVAL_OUT").map_or_else(|| std::env::temp_dir().join("knox-memory-eval"), PathBuf::from);
    write(&out, &report).unwrap();
    println!("{}\nThe report is in {}", markdown(&report), out.display());
}

fn write(folder: &Path, report: &Report) -> Result<()> {
    std::fs::create_dir_all(folder)?;
    std::fs::write(folder.join("report.md"), markdown(report))?;
    std::fs::write(folder.join("report.json"), js::stringify_pretty(&json!(report))?)?;
    Ok(())
}
