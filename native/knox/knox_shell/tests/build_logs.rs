// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The parsers of build logs against the output of the TypeScript ones on the same logs. Most logs were made with the real
//! tools; those of tools that were missing (Go, pytest, jest, kernel oopses) are written by hand. "node-tap" also has the places of the
//! failed tests, which TypeScript did not read.

use knox_shell::build::cargo::is_cargo_red;
use knox_shell::build::diagnostics::{diagnostic_signature, format_build_diagnostics, parse_build_output};
use knox_shell::build::gate::{GateMode, gate_verdict};
use knox_shell::build::oops::{format_oops, parse_oops};
use knox_shell::build::qemu_monitor::{format_qemu_monitor, parse_qemu_monitor};
use knox_shell::build::shell_log::{JobOutputFilters, apply_job_output_filters};
use knox_shell::build::terminal_error::classify_terminal_output;
use knox_shell::build::test_output::{format_test_results, is_tests_red, parse_test_output};
use serde_json::{Value, json};

fn parsed(log: &str) -> Value {
    let mut terminal_errors = json!(classify_terminal_output(log));
    // The name of a pattern is its source, which is not the same in the two languages.
    terminal_errors.as_array_mut().unwrap().iter_mut().for_each(|error| drop(error.as_object_mut().unwrap().remove("pattern")));
    let oops = parse_oops(log);
    let qemu = parse_qemu_monitor(log);
    let (description, content) = gate_verdict(log, false, GateMode::Full);
    let filters = JobOutputFilters { grep: Some("error|FAIL".into()), tail_lines: Some(5), errors_only: true };
    json!({
        "diagnostics": parse_build_output(log).diagnostics,
        "formatted": format_build_diagnostics(log),
        "signature": diagnostic_signature(log),
        "oopsText": oops.as_ref().map(format_oops),
        "oops": oops,
        "qemuText": qemu.as_ref().map(format_qemu_monitor),
        "qemu": qemu,
        "terminalErrors": terminal_errors,
        "tests": parse_test_output(log),
        "testsText": format_test_results(log, None),
        "testsRed": is_tests_red(log),
        "cargoRed": is_cargo_red(log),
        "gate": { "description": description, "content": content },
        "filtered": apply_job_output_filters(log, &filters),
    })
}

#[test]
fn every_log_is_read_as_typescript_did() {
    let fixture = include_str!("fixtures/build-logs.jsonl");
    let mut wrong = Vec::new();
    for row in fixture.lines().map(|line| serde_json::from_str::<Value>(line).unwrap()) {
        let actual = parsed(row["log"].as_str().unwrap());
        for (key, expected) in row["expected"].as_object().unwrap() {
            if actual[key] != *expected {
                wrong.push(format!("{} of {}:\n  expected {expected}\n  actual   {}", key, row["name"], actual[key]));
            }
        }
    }
    assert!(wrong.is_empty(), "{} differences\n{}", wrong.len(), wrong.join("\n"));
}
