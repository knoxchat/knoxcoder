// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Commands, projects, crates and terminal results against the output of the TypeScript functions on the same input
//! (made on Linux).
#![cfg(target_os = "linux")]

use knox_shell::build::gate::{GateMode, GateOptions, fallback_gate_command, gate_refused_reason, gate_script_command};
use knox_shell::build::shell_log::{grep_lines, is_verbose_build_command};
use knox_shell::build::terminal_error::{TerminalErrorCategory, should_offer_package_install};
use knox_shell::build::test_runner::{ProjectFiles, TestSelection, detect_test_runners, pick_test_runner, test_command};
use knox_shell::build::verify::{build_command, destructive_build_reason};
use knox_shell::build::{cargo, oracle, rustdoc};
use knox_shell::job_board::shell_job;
use knox_shell::jobs::{JobSnapshot, parse_block_until_ms, resolve_terminal_wait_ms};
use knox_shell::maintainers::{format_maintainer_hits, format_maintainer_record, lookup_maintainers, parse_maintainers, search_maintainers};
use knox_shell::process::shell_quote;
use knox_shell::session::{TerminalResult, parse_shell_meta};
use knox_types::protocol::jobs::JobStatus;
use serde_json::{Map, Value, json};

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

/// The result of `call` for each key of `expected`.
fn each(expected: &Value, call: impl Fn(&str) -> Value) -> Value {
    expected.as_object().unwrap().keys().map(|key| (key.clone(), call(key))).collect::<Map<_, _>>().into()
}

fn command(command: &str) -> Value {
    json!({
        "verbose": is_verbose_build_command(command),
        "cargo": cargo::is_cargo_command(command),
        "check": cargo::is_cargo_check_command(command),
        "json": cargo::ensure_cargo_json(command),
        "destructive": destructive_build_reason(command),
        "refused": gate_refused_reason(command),
        "package": cargo::cargo_package_arguments(command),
        "quoted": shell_quote(command),
        "wait": resolve_terminal_wait_ms(command, false, false, 5_000),
        "install": should_offer_package_install(TerminalErrorCategory::Dependency, command, "Cannot find module 'foo'"),
    })
}

fn path(path: &str) -> Value {
    let checks = ["npx tsc --noEmit", "go build ./...", "ruff check .", "cargo check", "python -m compileall -q ."];
    json!({
        "rust": cargo::is_rust_related_path(path),
        "package": cargo::cargo_package_of(path),
        "lib": cargo::is_rust_library(cargo::CrateHints { file: Some(path), ..Default::default() }),
        "scoped": checks.map(|check| oracle::scope(check, Some(path))),
    })
}

fn gate(input: &Value) -> Value {
    let flag = |name: &str| input[name] == true;
    let options = GateOptions {
        mode: GateMode::parse(text(&input["mode"])),
        fix: flag("fix"),
        offline: flag("offline"),
        keep_going: flag("keepGoing"),
        extra_arguments: text(&input["extraArgs"]),
    };
    json!({ "script": gate_script_command(&options), "fallback": fallback_gate_command(&options) })
}

fn project(files: &Value, selections: &Value) -> Value {
    let entries: Vec<String> = files.as_object().unwrap().keys().cloned().collect();
    // TypeScript reads an empty file as one that is missing.
    let file = |name: &str| files[name].as_str().filter(|text| !text.is_empty());
    let (package_json, pyproject) = (file("package.json"), file("pyproject.toml"));
    let runners = detect_test_runners(ProjectFiles { entries: &entries, package_json, pyproject, requirements: file("requirements.txt") });
    let test = |selection: &Value| {
        let target = text(&selection["target"]);
        let selection = TestSelection {
            target,
            filter: text(&selection["filter"]),
            extra_arguments: text(&selection["extraArgs"]),
            jobs: selection["jobs"].as_f64(),
            doc_tests: selection["docTests"] == true,
        };
        let runner = pick_test_runner(&runners, target)?;
        let (command, note) = test_command(runner, selection);
        Some(json!({ "label": runner.label, "command": command, "note": note }))
    };
    let choice = oracle::detect(oracle::Probe { entries: &entries, package_json, pyproject });
    json!({
        "runners": runners.iter().map(|runner| (&runner.label, runner.binary)).collect::<Vec<_>>(),
        "tests": selections.as_array().unwrap().iter().map(test).collect::<Vec<_>>(),
        "oracle": choice.map(|choice| (format!("{:?}", choice.ecosystem).to_lowercase(), choice.command, choice.reason)),
    })
}

fn maintainers(file: &str, expected: &Value) -> Value {
    let records = parse_maintainers(file);
    json!({
        "records": records.iter().map(format_maintainer_record).collect::<Vec<_>>(),
        "lookups": each(&expected["lookups"], |path| format_maintainer_hits(&lookup_maintainers(&records, path, 2), 2, "none").into()),
        "searches": each(&expected["searches"], |query| format_maintainer_hits(&search_maintainers(&records, query, 2), 2, "none").into()),
    })
}

fn stderr(stderr: &str) -> Value {
    let meta = parse_shell_meta(stderr);
    let job = JobSnapshot {
        id: "sh_1".into(),
        command: "echo".into(),
        cwd: "/".into(),
        started_at: 1,
        ended_at: Some(13),
        stdout: if stderr.is_empty() { "" } else { "out\nlast\n" }.into(),
        stderr: stderr.into(),
        exit_code: Some(9),
        status: JobStatus::Exited,
        truncated: false,
        log_path: None,
        output_bytes: 4,
        stdin: false,
        pty_native: false,
    };
    let row = shell_job(&job);
    let result = TerminalResult { next_byte: Some(4), ..TerminalResult::new(job) }.format();
    json!({ "exitCode": meta.exit_code, "cwd": meta.cwd, "stderr": meta.stderr, "row": row, "result": result })
}

#[test]
fn every_call_returns_what_typescript_did() {
    let rows: Vec<Value> = include_str!("fixtures/commands.jsonl").lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    let selections = &rows.iter().find(|row| row["kind"] == "selections").unwrap()["input"];
    let mut wrong = Vec::new();
    for row in &rows {
        let (input, expected) = (&row["input"], &row["expected"]);
        let actual = match text(&row["kind"]) {
            "command" => command(text(input)),
            "path" => path(text(input)),
            "arguments" => json!({
                "actions": each(&expected["actions"], |action| cargo::cargo_action_command(action, input).into()),
                "builds": each(&expected["builds"], |detected| build_command(input, detected).into()),
            }),
            "gate" => gate(input),
            "project" => project(input, selections),
            "selections" => Value::Null,
            "rustdoc" => rustdoc::lookup_rustdoc_symbol(&input["document"].to_string(), text(&input["query"])).unwrap().into(),
            "fallback" => rustdoc::doc_lookup_fallback(text(&input["symbol"]), text(&input["cargoToml"]), text(&input["cargoLock"])).into(),
            "maintainers" => maintainers(text(input), expected),
            "stderr" => stderr(text(input)),
            "grep" => grep_lines(text(&input["text"]), text(&input["pattern"])).into(),
            "block" => parse_block_until_ms(Some(input).filter(|input| !input.is_null())).into(),
            kind => panic!("unknown kind {kind}"),
        };
        if actual != *expected {
            wrong.push(format!("{} {input}\n  expected {expected}\n  actual   {actual}", row["kind"]));
        }
    }
    assert!(wrong.is_empty(), "{} of {} differ\n{}", wrong.len(), rows.len(), wrong.join("\n"));
}
