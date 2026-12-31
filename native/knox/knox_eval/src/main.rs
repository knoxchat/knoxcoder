// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Runs the tasks of [`knox_eval::live`] with a real model, by hand. It costs money, so no test and no workflow starts it:
//!
//! `KNOX_EVAL_PROVIDER=… KNOX_EVAL_MODEL=… KNOX_EVAL_API_KEY=… cargo run -p knox_eval -- live [task…]`
//!
//! - `live` compares all tools in every request with tools that are loaded when they are needed, and exits with 1 when the second does worse
//!   or the model does worse than last time.
//! - `recipes` runs the tasks that recipes repeat.
//! - `score <file>` lets Jev judge a saved chat or a result; it needs `KNOX_EVAL_JEV_API_KEY`.
//!
//! `KNOX_EVAL_API_BASE`, `KNOX_EVAL_RUNS` (3 per task) and `KNOX_EVAL_OUT` (the folder of the results, else `native/target/knox-eval`) are
//! optional.
#![forbid(unsafe_code)]

use anyhow::{Context, Result, bail};
use knox_eval::live::{self, LiveTask, RealModel, setting};
use knox_eval::report::{self, Entry, Variant};
use knox_eval::score::{Work, score_file};
use knox_llm::Jev;
use knox_llm::catalog::Catalogs;
use knox_llm::catalog::pricing::{Cost, Usage};
use knox_llm::oauth::session::SessionKeys;
use knox_types::JevConfig;
use knox_util::{clock, js};
use serde_json::json;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// One thread, because the folder of Knox for a run is that of its thread.
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<ExitCode> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let is_ok = match args[..] {
        ["live", ref names @ ..] => live(names).await?,
        ["recipes"] => recipes().await?,
        ["score", file] => score(Path::new(file)).await?,
        _ => bail!("usage: knox-eval live [task…] | recipes | score <file>"),
    };
    Ok(if is_ok { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}

fn runs_per_task() -> usize {
    setting("KNOX_EVAL_RUNS").and_then(|runs| runs.parse().ok()).filter(|runs| *runs > 0).unwrap_or(3)
}

/// The folder of the results.
fn results() -> Result<PathBuf> {
    let folder = setting("KNOX_EVAL_OUT").map_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/knox-eval"), PathBuf::from);
    fs::create_dir_all(&folder)?;
    Ok(folder)
}

/// The name of a model in the name of a file.
fn in_file_name(model: &str) -> String {
    model.chars().map(|char| if char.is_ascii_alphanumeric() || "_.-".contains(char) { char } else { '_' }).collect()
}

fn jev() -> Option<Jev> {
    let config = JevConfig { enabled: Some(true), api_key: Some(setting("KNOX_EVAL_JEV_API_KEY")?), ..JevConfig::default() };
    let jev = Jev::new(SessionKeys::default());
    jev.configure(Some(&config), &[]);
    Some(jev)
}

async fn live(names: &[&str]) -> Result<bool> {
    let model = RealModel::from_env()?;
    let tasks = live::tasks();
    if let Some(unknown) = names.iter().find(|name| !tasks.iter().any(|task| task.id == **name)) {
        bail!("there is no task {unknown}; there are {}", tasks.iter().map(|task| task.id).collect::<Vec<_>>().join(", "));
    }
    let chosen: Vec<&LiveTask> = tasks.iter().filter(|task| names.is_empty() || names.contains(&task.id)).collect();
    let (mut runs, mut spent, mut last) = (Vec::new(), Usage::default(), None);
    for task in chosen {
        for _ in 0..runs_per_task() {
            for variant in Variant::ALL {
                let (run, usage, outcome) = model.run(task, variant).await;
                println!("{} {}: {}", run.task_id, variant.name(), run.reason.as_deref().unwrap_or("pass"));
                runs.push(run);
                if variant == Variant::Defer {
                    spent.prompt_tokens += usage.prompt_tokens;
                    spent.generated_tokens += usage.generated_tokens;
                    spent.cache_read_tokens += usage.cache_read_tokens;
                    spent.cache_write_tokens += usage.cache_write_tokens;
                    last = Some(Work::of(&outcome, &task.prompt));
                }
            }
        }
    }
    let verdict = report::compare(&runs, 1);
    let folder = results()?;
    let file = folder.join(format!("live-{}.json", in_file_name(&model.model)));
    let result = json!({ "model": model.model, "runsPerTask": runs_per_task(), "results": runs, "verdict": verdict });
    fs::write(file, serde_json::to_string_pretty(&result)?)?;
    println!("\n{}", report::render(&runs, &verdict));

    // An opinion about the last run, which decides nothing.
    if let (Some(work), Some(jev)) = (last, jev()) {
        match work.score(&jev).await {
            Ok(Some(score)) => println!("jev: {}", score.reason),
            Ok(None) => println!("jev: no answer"),
            Err(error) => println!("jev: {error:#}"),
        }
    }
    // Some tasks are no measure for the whole model.
    if !names.is_empty() {
        return Ok(verdict.ok);
    }
    let cost = Catalogs::default().cost(&model.model, spent).map(Cost::total);
    let entry = Entry::new(&runs, Variant::Defer, clock::now_iso(), model.model, cost);
    let history = folder.join("history.jsonl");
    let trend = report::trend(&report::parse_history(&fs::read_to_string(&history).unwrap_or_default()), &entry);
    let line = report::history_line(&entry)?;
    fs::OpenOptions::new().create(true).append(true).open(&history)?.write_all(line.as_bytes())?;
    println!("trend: {} {}", if trend.ok { "OK" } else { "REGRESSED" }, js::stringify(&trend)?);
    Ok(verdict.ok && trend.ok)
}

async fn recipes() -> Result<bool> {
    let model = RealModel::from_env()?;
    let mut runs = Vec::new();
    for task in live::recipe_tasks() {
        let (run, ..) = model.run(&task, Variant::Defer).await;
        println!("{}: {}", run.task_id, run.reason.as_deref().unwrap_or("pass"));
        runs.push(run);
    }
    let file = results()?.join(format!("recipe-live-{}.json", in_file_name(&model.model)));
    fs::write(file, serde_json::to_string_pretty(&json!({ "model": model.model, "results": runs }))?)?;
    Ok(runs.iter().all(|run| run.pass))
}

async fn score(file: &Path) -> Result<bool> {
    let jev = jev().context("KNOX_EVAL_JEV_API_KEY is not set")?;
    let score = score_file(file, &jev).await?;
    match &score {
        Some(score) => println!("{}", serde_json::to_string_pretty(score)?),
        None => println!("{} has no run of an agent, or Jev did not answer", file.display()),
    }
    Ok(score.is_some())
}
