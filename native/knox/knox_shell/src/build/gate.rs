// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Rust quality gate (`builtin_build action=gate`, `rustGate.ts`): every check of cargo in one command.
//!
//! A project gets `scripts/pre-commit.sh` from the Rust skill, so that the agent, people and the Git hook run the same
//! gate. Without the script a chain of cargo commands does the same.

use super::cargo::{CARGO_JSON_MESSAGE_FORMAT, words};
use knox_util::js;
use knox_util::log::Logger;
use std::io::ErrorKind;
use std::path::Path;

pub const RUST_GATE_SCRIPT: &str = "scripts/pre-commit.sh";
pub const RUST_GATE_MARKER: &str = "Rust gate";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GateMode {
    /// No tests.
    Quick,
    #[default]
    Full,
    /// More lints, and the documentation.
    Strict,
}

impl GateMode {
    /// From the argument of the tool; anything unknown is `Full`.
    pub fn parse(mode: &str) -> Self {
        match js::trim(mode).to_lowercase().as_str() {
            "quick" => Self::Quick,
            "strict" => Self::Strict,
            _ => Self::Full,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Quick => "quick",
            Self::Full => "full",
            Self::Strict => "strict",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct GateOptions<'a> {
    pub mode: GateMode,
    pub fix: bool,
    pub offline: bool,
    /// Runs the later steps after a failure; only the script can.
    pub keep_going: bool,
    /// Flags for the script.
    pub extra_arguments: &'a str,
}

/// Why the arguments are refused: Git hooks are the user's decision.
pub fn gate_refused_reason(arguments: &str) -> Option<String> {
    let flag = pattern!(r"(?i)(?:^|\s)--(install-hook|uninstall-hook|from-hook)\b").captures(arguments)?;
    Some(format!(
        "builtin_build action=gate will not pass --{}. Installing or removing git hooks is the user's decision — tell them to run `{RUST_GATE_SCRIPT} --install-hook` themselves.",
        &flag[1]
    ))
}

/// `bash scripts/pre-commit.sh [--quick|--strict] [--fix] …`. Of the extra arguments only plain flags get through.
pub fn gate_script_command(options: &GateOptions) -> String {
    let mode = match options.mode {
        GateMode::Quick => "--quick",
        GateMode::Full => "",
        GateMode::Strict => "--strict",
    };
    let flag = |set: bool, flag: &'static str| if set { flag } else { "" };
    let plain = |token: &&str| pattern!(r"(?i)^--[a-z][a-z0-9-]*(?:=[\w./-]+)?$").is_match(token);
    let extra: Vec<&str> = options.extra_arguments.split(js::is_space).filter(plain).collect();
    let flags = [flag(options.fix, "--fix"), flag(options.offline, "--offline"), flag(options.keep_going, "--keep-going")];
    words(&["bash", RUST_GATE_SCRIPT, mode, flags[0], flags[1], flags[2], &extra.join(" ")])
}

/// The gate of a project without the script; `&&` stops at the first failure, as the script does.
pub fn fallback_gate_command(options: &GateOptions) -> String {
    let offline = if options.offline { " --offline" } else { "" };
    let strict = options.mode == GateMode::Strict;
    let lints = if strict { " -W clippy::undocumented_unsafe_blocks -W clippy::todo -W clippy::unimplemented" } else { "" };
    let mut steps = Vec::new();
    if options.fix {
        steps.push("cargo fmt --all".to_string());
    }
    steps.push("cargo fmt --all -- --check".into());
    steps.push(format!("cargo check --workspace --all-targets{offline} {CARGO_JSON_MESSAGE_FORMAT}"));
    steps.push(format!("cargo clippy --workspace --all-targets{offline} {CARGO_JSON_MESSAGE_FORMAT} -- -D warnings -D clippy::dbg_macro{lints}"));
    if options.mode != GateMode::Quick {
        steps.push(format!("cargo test --workspace{offline}"));
    }
    if strict {
        steps.push(format!("RUSTDOCFLAGS=\"-D warnings\" cargo doc --workspace --no-deps{offline}"));
    }
    steps.join(" && ")
}

/// Whether the `scripts/pre-commit.sh` that a project has is a gate for cargo, ours or its own.
pub fn is_cargo_gate_script(text: &str) -> bool {
    pattern!(r"\bcargo\b").is_match(text) && pattern!(r"(?i)--quick|--strict|Rust gate|pre-commit").is_match(text)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GateStatus {
    Pass,
    Fail,
    Skip,
    /// The log has no `knox-gate:` line.
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GateResult {
    pub status: GateStatus,
    /// The rest of the `knox-gate:` line: `mode=… failed=…`.
    pub detail: String,
    pub failed_steps: Vec<String>,
}

pub fn parse_gate_result(log: &str) -> GateResult {
    let Some(line) = pattern!(r"(?mR)^knox-gate:\s+(PASS|FAIL|SKIP)\b(.*)$").captures(log) else {
        return GateResult { status: GateStatus::Unknown, detail: String::new(), failed_steps: Vec::new() };
    };
    let status = match &line[1] {
        "PASS" => GateStatus::Pass,
        "FAIL" => GateStatus::Fail,
        _ => GateStatus::Skip,
    };
    let detail = js::trim(&line[2]).to_string();
    let failed = pattern!(r"\bfailed=(\S+)").captures(&detail);
    let failed_steps = failed.iter().flat_map(|failed| failed[1].split(',')).filter(|step| !step.is_empty()).map(str::to_string).collect();
    GateResult { status, detail, failed_steps }
}

pub fn is_gate_red(log: &str) -> bool {
    match parse_gate_result(log).status {
        GateStatus::Fail => true,
        GateStatus::Unknown => pattern!(r"\bExit:\s*[1-9]\d*\b").is_match(log),
        GateStatus::Pass | GateStatus::Skip => false,
    }
}

/// What the model reads after the log: a word for the title, and the text. A log that proves nothing never reads as a
/// pass.
pub fn gate_verdict(log: &str, used_script: bool, mode: GateMode) -> (&'static str, String) {
    const NOT_PROVEN: &str = "Compiler-green ≠ correct: name what the tests do not cover, and run `builtin_build action=miri` if you touched `unsafe`.";
    let result = parse_gate_result(log);
    let mode = mode.name();
    match result.status {
        GateStatus::Pass => ("pass", format!("{RUST_GATE_MARKER} PASSED ({mode}). {NOT_PROVEN}")),
        GateStatus::Skip => {
            let reason = if result.detail.is_empty() { "nothing to gate" } else { &result.detail };
            ("skipped", format!("{RUST_GATE_MARKER} skipped ({reason})."))
        }
        _ if is_gate_red(log) => {
            let steps = if result.failed_steps.is_empty() { String::new() } else { format!(": {}", result.failed_steps.join(", ")) };
            let text = format!(
                "{RUST_GATE_MARKER} FAILED ({mode}){steps}. \
                 Fix the first failing step (fmt → check → clippy → test), then re-run the gate. Do not claim done. \
                 Do not edit or delete tests to make them pass; do not add #[allow] without an inline reason; on E0xxx call builtin_build explain."
            );
            ("fail", text)
        }
        // The chain prints no result line, and ends with 0 only when every step was green.
        _ if !used_script && pattern!(r"\bExit:\s*0\b").is_match(log) => ("pass", format!("{RUST_GATE_MARKER} PASSED ({mode}, inline chain). {NOT_PROVEN}")),
        _ => ("unknown", format!("{RUST_GATE_MARKER}: no result line found. Read the output above; do not assume it passed.")),
    }
}

/// The script that the Rust skill has, for a project without one; None when `bundled_skills` lacks it.
pub fn bundled_gate_script(bundled_skills: &Path) -> Option<String> {
    let path = bundled_skills.join("rust").join(RUST_GATE_SCRIPT);
    match std::fs::read_to_string(&path) {
        Ok(script) => Some(script),
        Err(error) => {
            if error.kind() != ErrorKind::NotFound {
                Logger("shell").warn(format!("cannot read {}: {error}", path.display()));
            }
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(mode: GateMode) -> GateOptions<'static> {
        GateOptions { mode, ..GateOptions::default() }
    }

    #[test]
    fn the_mode_is_full_unless_it_is_known() {
        assert_eq!(["", "nonsense", " Quick ", "STRICT"].map(GateMode::parse), [GateMode::Full, GateMode::Full, GateMode::Quick, GateMode::Strict]);
    }

    #[test]
    fn git_hooks_are_refused() {
        assert!(gate_refused_reason("--install-hook").unwrap().contains("git hooks"));
        assert!(gate_refused_reason("--quick --uninstall-hook").unwrap().contains("user's decision"));
        assert!(gate_refused_reason("--from-hook").is_some());
        assert_eq!(gate_refused_reason("--quick --offline").or(gate_refused_reason("")), None);
    }

    #[test]
    fn the_script_gets_only_plain_flags() {
        assert_eq!(gate_script_command(&options(GateMode::Full)), "bash scripts/pre-commit.sh");
        let strict = GateOptions { fix: true, keep_going: true, offline: true, ..options(GateMode::Strict) };
        assert_eq!(gate_script_command(&strict), "bash scripts/pre-commit.sh --strict --fix --offline --keep-going");
        let injected = GateOptions { extra_arguments: "--offline --dir=crates/a ; rm -rf / $(whoami) --keep-going", ..options(GateMode::Quick) };
        assert_eq!(gate_script_command(&injected), "bash scripts/pre-commit.sh --quick --offline --dir=crates/a --keep-going");
    }

    #[test]
    fn the_chain_runs_the_steps_in_order() {
        let full = fallback_gate_command(&options(GateMode::Full));
        let steps: Vec<&str> = full.split(" && ").collect();
        assert_eq!(steps.len(), 4);
        for (step, start) in steps.iter().zip([
            "cargo fmt --all -- --check",
            "cargo check --workspace --all-targets",
            "cargo clippy --workspace --all-targets",
            "cargo test --workspace",
        ]) {
            assert!(step.starts_with(start), "{step}");
        }
        assert!(steps[2].ends_with("-- -D warnings -D clippy::dbg_macro"));
        let strict = fallback_gate_command(&options(GateMode::Strict));
        for part in ["cargo test --workspace", "RUSTDOCFLAGS=\"-D warnings\" cargo doc", "clippy::undocumented_unsafe_blocks"] {
            assert!(strict.contains(part), "{part}");
        }
        let quick = fallback_gate_command(&GateOptions { fix: true, offline: true, ..options(GateMode::Quick) });
        assert!(quick.starts_with("cargo fmt --all && cargo fmt --all -- --check && cargo check --workspace --all-targets --offline"));
        assert!(!quick.contains("cargo test"));
    }

    #[test]
    fn a_script_for_cargo_is_known() {
        assert!(is_cargo_gate_script("#!/bin/sh\ncargo fmt --check --quick\n"));
        assert!(!is_cargo_gate_script("#!/bin/sh\nnpm run lint\n") && !is_cargo_gate_script(""));
    }

    const PASS: &str = "noise\r\nknox-gate: PASS mode=full crates=1 steps=6\r\n";
    const FAIL: &str = "noise\nknox-gate: FAIL mode=quick crates=2 failed=fmt[a],clippy[b]\n";

    #[test]
    fn the_result_line_is_read() {
        let pass = parse_gate_result(PASS);
        assert_eq!((pass.status, pass.detail.as_str(), pass.failed_steps.len()), (GateStatus::Pass, "mode=full crates=1 steps=6", 0));
        let fail = parse_gate_result(FAIL);
        assert_eq!((fail.status, fail.failed_steps), (GateStatus::Fail, vec!["fmt[a]".to_string(), "clippy[b]".to_string()]));
        assert_eq!(parse_gate_result("knox-gate: SKIP reason=x").status, GateStatus::Skip);
        assert_eq!(parse_gate_result("nothing").status, GateStatus::Unknown);
        assert_eq!([PASS, FAIL, "Exit: 101", "all quiet"].map(is_gate_red), [false, true, true, false]);
    }

    #[test]
    fn a_failure_never_reads_as_done() {
        let (title, text) = gate_verdict(FAIL, true, GateMode::Quick);
        assert_eq!(title, "fail");
        for part in ["FAILED (quick): fmt[a], clippy[b]", "Do not claim done", "Do not edit or delete tests"] {
            assert!(text.contains(part), "{part}");
        }
        let (title, text) = gate_verdict(PASS, true, GateMode::Full);
        assert!(title == "pass" && text.contains("PASSED (full)"));
        let (title, text) = gate_verdict("no result", false, GateMode::Full);
        assert!(title == "unknown" && text.contains("do not assume it passed"));
        // Only the chain is trusted by its exit code.
        assert_eq!(gate_verdict("Exit: 0\nDuration: 5ms", false, GateMode::Full).0, "pass");
        assert_eq!(gate_verdict("Exit: 101", false, GateMode::Full).0, "fail");
        assert_eq!(gate_verdict("Exit: 0", true, GateMode::Full).0, "unknown");
        assert_eq!(gate_verdict("knox-gate: SKIP", true, GateMode::Full), ("skipped", "Rust gate skipped (nothing to gate).".into()));
    }

    #[test]
    fn the_rust_skill_has_the_script() {
        let skills = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../knoxcoder/extensions/knox/src/core/skills/bundled");
        let script = bundled_gate_script(&skills).unwrap();
        assert!(script.starts_with("#!/usr/bin/env bash"));
        for part in [
            "--quick",
            "--strict",
            "--fix",
            "--install-hook",
            "--keep-going",
            "--offline",
            "--from-hook",
            "fmt --all -- --check",
            "check --workspace",
            "clippy --workspace",
            "-D warnings",
            "test --workspace",
            "knox-gate: PASS",
            "knox-gate: FAIL",
        ] {
            assert!(script.contains(part), "{part}");
        }
        assert_eq!(bundled_gate_script(&skills.join("none")), None);
    }
}
