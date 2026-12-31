// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What Knox may cost: the time to open a window (K-038, `eval/startupBudget.test.ts`) and the memory of a long session (K-101,
//! `eval/hostSoak.test.ts`), and a search in a large repository (`tools/largeRepo.test.ts`). In a process of their own, so that other tests do not count.

use knox_config::sessions::MAX_FILE_BYTES;
use knox_config::tool_names::{EXACT_SEARCH, GLOB, READ_FILE, VIEW_REPO_MAP, WRITE_FILE};
use knox_core::features::Features;
use knox_core::testing::{says, user};
use knox_eval::harness::{Agent, Model, Task, files, step};
use knox_host::testing::FakeEditor;
use knox_host::{Shared, Window};
use knox_types::protocol::core::HistorySave;
use knox_types::protocol::events::ChatTurnEvent;
use knox_types::protocol::turn::RunChatTurn;
use knox_types::{ChatHistoryItem, ChatMessage, Session};
use knox_util::testing::TempDir;
use serde_json::json;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The tests measure, so they run one after the other.
static ALONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A debug build needs about 20 ms on a machine that does nothing else.
const OPEN_BUDGET: Duration = Duration::from_millis(500);
const CHILD: &str = "KNOX_EVAL_OPENS_A_WINDOW";

/// Opens a window like the app, in a process that has done nothing before.
#[test]
fn a_window_opens_quickly() {
    if std::env::var_os(CHILD).is_some() {
        return open_window();
    }
    let _alone = ALONE.blocking_lock();
    let mut times: Vec<u64> = (0..5)
        .map(|_| {
            let home = TempDir::new("startup-home");
            // This test again, as its own child.
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "a_window_opens_quickly", "--nocapture"])
                .env(CHILD, "1")
                .env("KNOX_GLOBAL_DIR", home.path())
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&output.stdout);
            let micros = text.split_once("opened in ").and_then(|(_, rest)| rest.split_once(' ')).and_then(|(micros, _)| micros.parse().ok());
            micros.unwrap_or_else(|| panic!("{text}\n{}", String::from_utf8_lossy(&output.stderr)))
        })
        .collect();
    times.sort_unstable();
    println!("a window opens in {} µs (all: {times:?})", times[2]);
    assert!(Duration::from_micros(times[2]) <= OPEN_BUDGET, "{times:?} µs");
}

/// Until the first config is there, without which the chat shows nothing.
fn open_window() {
    let (dir, storage) = (TempDir::new("startup"), TempDir::new("startup-storage"));
    let started = Instant::now();
    let editor = Arc::new(FakeEditor { folders: vec![dir.path().into()], ..Default::default() });
    let shared = Arc::new(Shared::new(storage.path().into(), editor.clone()));
    let window = Window::open(shared, editor, Arc::new(|_| {}), Features::default(), None);
    let opened = started.elapsed();
    knox_host::runtime().block_on(window.config.reload_profiles()).unwrap();
    println!("\nopened in {} µs, {} µs of them for the window alone", started.elapsed().as_micros(), opened.as_micros());
    window.close();
}

/// What the process holds in memory; `None` where the system does not tell in a file.
fn memory_mb() -> Option<f64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let anonymous = status.lines().find_map(|line| line.strip_prefix("RssAnon:"))?;
    Some(anonymous.trim().trim_end_matches(" kB").parse::<f64>().ok()? / 1024.0)
}

const GROWTH_BUDGET_MB: f64 = 30.0;

/// Many turns in one chat, each with a tool, a checkpoint, its events and a saved session. `KNOX_HOST_SOAK_TURNS=1000` takes minutes in a
/// debug build.
#[tokio::test]
async fn a_long_chat_does_not_grow_the_process() {
    let _alone = ALONE.lock().await;
    let turns: usize = std::env::var("KNOX_HOST_SOAK_TURNS").ok().and_then(|turns| turns.parse().ok()).unwrap_or(200);
    let answers = |before: usize, request: &serde_json::Value| {
        let turn = before / 2 + 1;
        if request["messages"].as_array().unwrap().last().unwrap()["role"] == "tool" {
            return says(&format!("Done with step {turn}."));
        }
        let file = format!("src/file{}.ts", turn % 40);
        match turn % 2 {
            0 => step([(WRITE_FILE, json!({ "filepath": file, "contents": format!("export const n = {turn};\n") }))]),
            _ => step([(READ_FILE, json!({ "filepath": file }))]),
        }
    };
    let task = Task { context_length: Some(32_000), ..Task::new("", files([("src/file0.ts", "export const n = 0;\n")]), Model::Answers(Box::new(answers))) };
    let agent = Agent::open(task).await;
    let mut history = Vec::new();
    let (mut tools, mut done, mut baseline, mut samples) = (0, 0, None, Vec::new());
    let session_file = agent.world.home.path().join("sessions/s1.json");
    for turn in 1..=turns {
        history.push(user(&format!("Turn {turn}: inspect or edit a module. {}", "context ".repeat(12))));
        let request = RunChatTurn { history: history.clone(), turn_id: Some(format!("t{turn}")), ..knox_core::testing::turn("") };
        let ended = agent.world.ask(request).await;
        assert_eq!(ended.stopped_reason, "completed", "turn {turn}: {}", ended.summary);
        let mut text = String::new();
        for event in agent.world.turn_events("s1") {
            match event {
                ChatTurnEvent::Chunk(chunk) => text += &knox_llm::messages::content::render(&chunk),
                ChatTurnEvent::ToolStart { .. } => tools += 1,
                ChatTurnEvent::Done { .. } => done += 1,
                _ => {}
            }
        }
        agent.world.events.lock().unwrap().clear();
        agent.world.server.forget();
        assert_eq!(text, format!("Done with step {turn}."));
        history.push(ChatHistoryItem::new(ChatMessage::assistant(text)));
        let session = Session { session_id: "s1".into(), title: "Soak".into(), history: history.clone(), ..Default::default() };
        agent.world.ask(HistorySave { session }).await;

        if turn == turns / 5 {
            baseline = memory_mb();
        }
        if turn % (turns / 10).max(1) == 0 {
            samples.push((turn, memory_mb(), std::fs::metadata(&session_file).unwrap().len()));
        }
    }
    println!("baseline {baseline:?} MB, samples (turn, MB, bytes of the session): {samples:?}");
    assert_eq!((tools, done), (turns, turns));
    assert!(agent.checkpoints.active().is_some_and(|folder| folder.engine.listable_count() > 0));
    assert!(samples.iter().all(|(.., bytes)| *bytes <= MAX_FILE_BYTES as u64));
    match (baseline, samples.last()) {
        (Some(baseline), Some((_, Some(last), _))) => assert!(last - baseline < GROWTH_BUDGET_MB, "{baseline} MB became {last} MB"),
        _ => println!("skipped: this system does not say how much memory the process holds"),
    }
}

const FILES_PER_PACKAGE: usize = 1000;

/// Packages of 1000 small files, and in each 100 that nobody wants to see.
fn write_packages(folder: &Path, files: usize) {
    std::fs::write(folder.join(".gitignore"), "build/\n*.log\n").unwrap();
    for package in 0..files.div_ceil(FILES_PER_PACKAGE) {
        let package_folder = folder.join(format!("packages/pkg-{package:04}"));
        for part in 0..10 {
            let dir = package_folder.join(if part % 2 == 0 { "src" } else { "test" }).join(format!("dir-{part}"));
            std::fs::create_dir_all(&dir).unwrap();
            for file in 0..100 {
                let number = package * FILES_PER_PACKAGE + part * 100 + file;
                let text = if number == files - 7 { "export const NEEDLE = 1;\n".into() } else { format!("export const v{number} = {number};\n") };
                std::fs::write(dir.join(format!("file-{file}.ts")), text).unwrap();
            }
        }
        for (dir, text) in [("build", "var NEEDLE = 2;\n"), ("node_modules/dep", "var NEEDLE = 3;\n")] {
            let dir = package_folder.join(dir);
            std::fs::create_dir_all(&dir).unwrap();
            for file in 0..50 {
                std::fs::write(dir.join(format!("out-{file}.js")), text).unwrap();
            }
        }
    }
}

/// `KNOX_LARGE_REPO_FILES=500000` writes for some minutes. The limits are for that size: they find work that grows faster than the repository.
#[tokio::test]
async fn a_large_repository_can_be_searched() {
    let _alone = ALONE.lock().await;
    let count: usize = std::env::var("KNOX_LARGE_REPO_FILES").ok().and_then(|files| files.parse().ok()).unwrap_or(2000);
    let package = "packages/pkg-0001";
    let calls = [
        (EXACT_SEARCH, json!({ "query": "NEEDLE" }), 60),
        (GLOB, json!({ "pattern": "**/file-5.ts", "target_directory": package, "max_results": 50 }), 5),
        (GLOB, json!({ "pattern": "**/*.ts", "max_results": 1_000_000 }), 60),
        (VIEW_REPO_MAP, json!({}), 120),
        (VIEW_REPO_MAP, json!({}), 120),
        (VIEW_REPO_MAP, json!({ "path": package }), 10),
    ];
    let asked = Arc::new(Mutex::new(Vec::new()));
    let (log, script) = (asked.clone(), calls.clone());
    let answers = move |before: usize, _: &serde_json::Value| {
        log.lock().unwrap().push(Instant::now());
        script.get(before).map_or_else(|| says("It is in the last package."), |(name, args, _)| step([(*name, args.clone())]))
    };
    let agent = Agent::open(Task { context_length: Some(200_000), ..Task::new("", files([]), Model::Answers(Box::new(answers))) }).await;
    write_packages(agent.folder(), count);

    let started = Instant::now();
    let ended = agent.world.ask(knox_core::testing::turn("Where is the needle?")).await;
    assert_eq!((&*ended.stopped_reason, ended.steps), ("completed", calls.len() as u32), "{}", ended.summary);
    let asked = asked.lock().unwrap().clone();
    println!("{count} files; until the first request {:?}", asked[0] - started);
    for (times, (name, args, limit)) in asked.windows(2).zip(&calls) {
        let took = times[1] - times[0];
        println!("{name} {args}: {took:?}");
        assert!(took < Duration::from_secs(*limit), "{name} {args}: {took:?}");
    }

    // From the request after each call: older results are shortened.
    let requests = agent.world.requests("fake");
    let results: Vec<&str> = requests[1..].iter().map(|body| body["messages"].as_array().unwrap().last().unwrap()["content"].as_str().unwrap()).collect();
    let [needle, narrow, whole, map, _, part] = results[..] else { panic!("{} results", results.len()) };
    assert!(needle.contains("NEEDLE = 1") && !needle.contains("= 2;") && !needle.contains("= 3;"), "{needle}");
    assert!(narrow.contains("Found 10 file") && narrow.contains(package) && !narrow.contains("walk cap"), "{narrow}");
    // The limit is for all entries that are visited.
    assert_eq!(whole.contains("walk cap"), count > 100_000, "{}", whole.lines().next().unwrap());
    assert!(map.contains("repository map") && map.contains("packages") && map.len() < 4 * 100_000, "{}", map.len());
    assert!(part.contains("file-") && !part.contains("pkg-0000"), "{}", &part[..part.len().min(500)]);
}
