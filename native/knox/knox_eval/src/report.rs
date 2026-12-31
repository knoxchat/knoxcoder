// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The results of runs with a real model (`eval/liveReport.ts`): a table that compares two ways to offer the tools, and a history per
//! model that shows when it gets worse.

use anyhow::Result;
use indexmap::{IndexMap, IndexSet};
use knox_util::js;
use serde::{Deserialize, Serialize};

/// How the model gets its tools. 2.x compared its two agent loops here, of which there is one now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Variant {
    /// All tools in every request.
    Full,
    /// The core tools and a search for the others, as in the product.
    Defer,
}

impl Variant {
    pub const ALL: [Self; 2] = [Self::Full, Self::Defer];

    pub fn name(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Defer => "defer",
        }
    }
}

/// One run of a task.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Run {
    pub task_id: String,
    pub variant: Variant,
    pub pass: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub stopped_reason: String,
    pub steps: u32,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub runs: usize,
    pub passes: usize,
    pub pass_rate: f64,
    pub avg_steps: f64,
    pub avg_tokens: f64,
}

fn share(part: f64, whole: usize) -> f64 {
    part / whole.max(1) as f64
}

pub fn summarize<'a>(runs: impl IntoIterator<Item = &'a Run>) -> Summary {
    let runs: Vec<_> = runs.into_iter().collect();
    let passes = runs.iter().filter(|run| run.pass).count();
    Summary {
        runs: runs.len(),
        passes,
        pass_rate: share(passes as f64, runs.len()),
        avg_steps: share(runs.iter().map(|run| f64::from(run.steps)).sum(), runs.len()),
        avg_tokens: share(runs.iter().map(|run| (run.prompt_tokens + run.completion_tokens) as f64).sum(), runs.len()),
    }
}

fn of(runs: &[Run], variant: Variant) -> impl Iterator<Item = &Run> {
    runs.iter().filter(move |run| run.variant == variant)
}

/// In the order of the runs.
fn tasks(runs: &[Run]) -> IndexSet<&str> {
    runs.iter().map(|run| run.task_id.as_str()).collect()
}

fn count<'a>(runs: impl Iterator<Item = &'a Run>, task: &str) -> (usize, usize) {
    runs.filter(|run| run.task_id == task).fold((0, 0), |(passes, all), run| (passes + usize::from(run.pass), all + 1))
}

/// A task that passed less often.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Drop {
    pub task_id: String,
    pub full: usize,
    pub defer: usize,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Verdict {
    pub ok: bool,
    pub full: Summary,
    pub defer: Summary,
    pub regressions: Vec<Drop>,
    /// How many runs fewer may pass with [`Variant::Defer`].
    pub allowed_drop: usize,
}

pub fn compare(runs: &[Run], allowed_drop: usize) -> Verdict {
    let [full, defer] = Variant::ALL.map(|variant| summarize(of(runs, variant)));
    let drops = tasks(runs).into_iter().filter_map(|task| {
        let [full, defer] = Variant::ALL.map(|variant| count(of(runs, variant), task).0);
        (defer < full).then(|| Drop { task_id: task.into(), full, defer })
    });
    Verdict { ok: full.passes <= defer.passes + allowed_drop, regressions: drops.collect(), full, defer, allowed_drop }
}

pub fn render(runs: &[Run], verdict: &Verdict) -> String {
    let mut lines = vec!["task | full | defer".to_string()];
    for task in tasks(runs) {
        let [full, defer] = Variant::ALL.map(|variant| {
            let (passes, all) = count(of(runs, variant), task);
            format!("{passes}/{all}")
        });
        lines.push(format!("{task} | {full} | {defer}"));
    }
    let line = |name: &str, summary: &Summary| {
        let Summary { runs, passes, avg_steps, avg_tokens, .. } = summary;
        format!("{name:<6} {passes}/{runs} pass, {} steps, {} tok/run", js::to_fixed(*avg_steps, 1), avg_tokens.round())
    };
    lines.extend([String::new(), line("full:", &verdict.full), line("defer:", &verdict.defer)]);
    lines.push(format!("gate (drop <= {}): {}", verdict.allowed_drop, if verdict.ok { "PASS" } else { "FAIL" }));
    lines.join("\n")
}

/// A line of `history.jsonl` (K-053): how a model did on one day.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub date: String,
    pub model: String,
    pub variant: Variant,
    pub pass_rate: f64,
    pub avg_steps: f64,
    pub avg_tokens: f64,
    /// Of the whole run in dollars; `None` when nobody knows the price of the model.
    pub cost_usd: Option<f64>,
    /// The part of its runs that passed, by task.
    pub per_task: IndexMap<String, f64>,
}

impl Entry {
    pub fn new(runs: &[Run], variant: Variant, date: String, model: String, cost_usd: Option<f64>) -> Self {
        let Summary { pass_rate, avg_steps, avg_tokens, .. } = summarize(of(runs, variant));
        let rate = |task: &str| {
            let (passes, all) = count(of(runs, variant), task);
            share(passes as f64, all)
        };
        let per_task = tasks(runs).into_iter().map(|task| (task.into(), rate(task))).collect();
        Self { date, model, variant, pass_rate, avg_steps, avg_tokens, cost_usd, per_task }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Regression {
    pub task_id: String,
    pub from: f64,
    pub to: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Trend {
    pub ok: bool,
    pub regressed: Vec<Regression>,
    pub token_growth: Option<f64>,
}

/// How much less often a task may pass, and by how much a run may grow, before the trend is bad.
const TOLERANCE: f64 = 0.34;
const MAX_TOKEN_GROWTH: f64 = 0.5;

/// Compares with the last entry of the same model and variant.
pub fn trend(history: &[Entry], latest: &Entry) -> Trend {
    let Some(before) = history.iter().rev().find(|entry| entry.model == latest.model && entry.variant == latest.variant) else {
        return Trend { ok: true, regressed: Vec::new(), token_growth: None };
    };
    let regressed: Vec<_> = latest
        .per_task
        .iter()
        .filter_map(|(task, to)| {
            let from = *before.per_task.get(task)?;
            (from - to > TOLERANCE).then(|| Regression { task_id: task.clone(), from, to: *to })
        })
        .collect();
    let token_growth = (before.avg_tokens > 0.0).then(|| latest.avg_tokens / before.avg_tokens - 1.0);
    Trend { ok: regressed.is_empty() && token_growth.unwrap_or(0.0) <= MAX_TOKEN_GROWTH, regressed, token_growth }
}

/// The entries of `history.jsonl`, without the lines that are damaged.
pub fn parse_history(text: &str) -> Vec<Entry> {
    text.lines().filter_map(|line| serde_json::from_str(line).ok()).collect()
}

pub fn history_line(entry: &Entry) -> Result<String> {
    Ok(serde_json::to_string(entry)? + "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(task: &str, variant: Variant, pass: bool) -> Run {
        Run {
            task_id: task.into(),
            variant,
            pass,
            reason: None,
            stopped_reason: "completed".into(),
            steps: 2,
            prompt_tokens: 100,
            completion_tokens: 10,
            ms: 1,
        }
    }

    #[test]
    fn a_small_drop_passes_and_a_larger_one_does_not() {
        use Variant::{Defer, Full};
        assert!(compare(&[run("a", Full, true), run("a", Defer, true)], 1).ok);
        let worse = [run("a", Full, true), run("b", Full, true), run("a", Defer, false), run("b", Defer, false)];
        let verdict = compare(&worse, 1);
        assert!(!verdict.ok && compare(&worse, 2).ok);
        assert_eq!(verdict.regressions.iter().map(|drop| drop.task_id.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        let table = "task | full | defer\na | 1/1 | 0/1\nb | 1/1 | 0/1\n\nfull:  2/2 pass, 2.0 steps, 110 tok/run\ndefer: 0/2 pass, 2.0 steps, 110 tok/run\ngate (drop <= 1): FAIL";
        assert_eq!(render(&worse, &verdict), table);
    }

    #[test]
    fn the_history_shows_what_got_worse() {
        use Variant::Defer;
        let entry = |runs: &[Run], date: &str| Entry::new(runs, Defer, date.into(), "m".into(), None);
        let good = entry(&[run("a", Defer, true), run("b", Defer, true)], "d1");
        assert!(trend(&[], &good).ok);
        let bad = entry(&[run("a", Defer, false), run("b", Defer, true)], "d2");
        let verdict = trend(std::slice::from_ref(&good), &bad);
        assert!(!verdict.ok);
        assert_eq!(verdict.regressed, [Regression { task_id: "a".into(), from: 1.0, to: 0.0 }]);
        let fat = Entry { avg_tokens: good.avg_tokens * 2.0, ..good.clone() };
        assert!(!trend(std::slice::from_ref(&good), &fat).ok);
        assert!(trend(std::slice::from_ref(&good), &Entry { model: "x".into(), ..bad.clone() }).ok);
        let text = history_line(&good).unwrap() + &history_line(&bad).unwrap() + "not json\n";
        assert_eq!(parse_history(&text), [good, bad]);
    }

    /// Lines that 2.x wrote.
    #[test]
    fn an_old_history_is_read() {
        let line = r#"{"date":"2026-10-03T10:00:00.000Z","model":"m","variant":"defer","passRate":1,"avgSteps":2.5,"avgTokens":1200,"costUsd":null,"perTask":{"a":1}}"#;
        let [entry] = &parse_history(line)[..] else { panic!("one entry") };
        assert_eq!((entry.variant, entry.pass_rate, entry.per_task["a"]), (Variant::Defer, 1.0, 1.0));
    }
}
