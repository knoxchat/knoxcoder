// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a check said, read from the result of a tool (MC-13, HL-18). A recipe is made only from work that has a passing
//! verdict, so an outcome that is not known gives none, never a pass.

use super::EventKind;
use crate::recipes::OracleKind;
use knox_types::ContextItem;
use knox_util::js;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

const SUMMARY_MAX: usize = 800;
const ERRORS_MAX: usize = 8;

/// `SoulOracle` in TypeScript.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Verdict {
    pub kind: OracleKind,
    pub passed: bool,
    /// Of a build or a test.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Of the failure, when it is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

/// In the result of a check by the language server that found nothing.
pub const LSP_CLEAN_MARKER: &str = "Auto-verification: no diagnostics.";

/// Whether a command builds or tests.
pub fn kind_of_command(command: &str) -> OracleKind {
    static TEST: LazyLock<Regex> = LazyLock::new(|| js::regex(r"(?i)\b(test|tests|pytest|vitest|jest|mocha|nextest|go\s+test|ctest|rspec|phpunit)\b"));
    if TEST.is_match(command) { OracleKind::Test } else { OracleKind::Build }
}

fn verdict_of(item: &ContextItem) -> Option<Verdict> {
    // As `knox_util::oracle::summary_line` and `result_line` write it.
    static LINE: LazyLock<Regex> = LazyLock::new(|| js::regex(r"(?im)^oracle:\s+(.+?)\s+->\s+(pass|fail)\b"));
    match item.name.as_str() {
        "Oracle" => {
            let line = LINE.captures(&item.content)?;
            let command = js::trim(&line[1]).to_owned();
            Some(Verdict { kind: kind_of_command(&command), passed: line[2].eq_ignore_ascii_case("pass"), command: Some(command), signature: None })
        }
        "Auto-Verification Result" => {
            let passed = item.content.contains(LSP_CLEAN_MARKER) || item.content.contains("File is now clean.");
            Some(Verdict { kind: OracleKind::Lsp, passed, command: None, signature: None })
        }
        _ => None,
    }
}

/// The verdict on an edit (`deriveEditOracle`): the first failure, else the first pass. A check that was skipped, refused or
/// broke says nothing.
pub fn of_edit(items: &[ContextItem]) -> Option<Verdict> {
    let mut verdicts: Vec<_> = items.iter().filter_map(verdict_of).collect();
    if verdicts.is_empty() {
        return None;
    }
    let at = verdicts.iter().position(|verdict| !verdict.passed).unwrap_or(0);
    Some(verdicts.swap_remove(at))
}

/// The verdict that a build event stands for (`oracleFromBuildEvent`).
pub fn of_build(event: &BuildEvent) -> Option<Verdict> {
    let verdict = |passed, signature| Some(Verdict { kind: OracleKind::Build, passed, command: None, signature });
    match event.kind {
        EventKind::BuildPass => verdict(true, None),
        EventKind::BuildFail => verdict(false, Some(event.signature.clone())),
        _ => None,
    }
}

/// What the parsers of `knox_shell::build` found in the output of a tool.
#[derive(Clone, Debug, Default)]
pub struct BuildLog {
    pub errors: Vec<BuildError>,
    /// `diagnostic_signature` of the output.
    pub signature: String,
    pub panic: Option<Panic>,
}

#[derive(Clone, Debug, Default)]
pub struct BuildError {
    pub file: Option<String>,
    pub line: Option<u64>,
    /// As in TypeScript, `gcc` or `rustc`.
    pub kind: String,
    pub message: String,
}

/// A kernel that stopped.
#[derive(Clone, Debug, Default)]
pub struct Panic {
    /// Where, else what the kernel said.
    pub signature: String,
    pub text: String,
}

/// A build, a boot or a step of a bisection (`OracleEvent`). It is what a restore and memory remember of a failure: the
/// signature of the error, not that a command ran.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildEvent {
    pub kind: EventKind,
    pub signature: String,
    pub summary: String,
}

/// The event in the output of a tool (`classifyOracleEvent`). `None` for a tool that builds nothing.
pub fn classify(tool: &str, output: &str, parse: impl FnOnce(&str) -> BuildLog) -> Option<BuildEvent> {
    let event = |kind: EventKind, signature: String, rest: &str| {
        let summary = js::truncate(&format!("{kind}\n{rest}"), SUMMARY_MAX).to_owned();
        Some(BuildEvent { kind, signature, summary })
    };
    if tool == "builtin_git_bisect" {
        // Newer versions of git put the word in quotes.
        static FIRST_BAD: LazyLock<Regex> = LazyLock::new(|| js::regex(r"(?i)([0-9a-f]{7,40})\s+is the first '?bad'? commit"));
        static LEFT: LazyLock<Regex> = LazyLock::new(|| js::regex(r"(?i)(\d+)\s+revisions?\s+left"));
        let found = FIRST_BAD.captures(output).or_else(|| LEFT.captures(output));
        return event(EventKind::BisectStep, found.map_or_else(|| "bisect".into(), |found| found[1].into()), output);
    }
    let log = parse(output);
    if let Some(panic) = log.panic {
        return event(EventKind::QemuPanic, panic.signature, &panic.text);
    }
    let is_build = tool == "builtin_build";
    if !log.errors.is_empty() && (is_build || matches!(tool, "builtin_run_terminal_command" | "builtin_await_shell" | "builtin_pty_read" | "builtin_qemu")) {
        let mut lines = vec![format!("signature={}", log.signature)];
        for BuildError { file, line, kind, message } in log.errors.iter().take(ERRORS_MAX) {
            lines.push(match (file, line) {
                (Some(file), Some(line)) => format!("{file}:{line}: {message}"),
                (Some(file), None) => format!("{file}: {message}"),
                (None, _) => format!("{kind}: {message}"),
            });
        }
        return event(EventKind::BuildFail, log.signature, &lines.join("\n"));
    }
    is_build.then(|| BuildEvent { kind: EventKind::BuildPass, signature: "ok".into(), summary: "build:pass signature=ok".into() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::soul::{Event, text};

    fn item(name: &str, content: &str) -> ContextItem {
        ContextItem { name: name.into(), content: content.into(), ..ContextItem::default() }
    }

    fn verdict(kind: OracleKind, passed: bool, command: Option<&str>) -> Option<Verdict> {
        Some(Verdict { kind, passed, command: command.map(Into::into), signature: None })
    }

    #[test]
    fn a_check_that_did_not_run_says_nothing() {
        assert_eq!(of_edit(&[]), None);
        assert_eq!(of_edit(&[item("edit", "updated")]), None);
        let skipped = [
            item("Auto-Verification Skipped", "Skipped LSP auto-verification"),
            item("Auto-Verification Error", "Auto-verification failed"),
            item("Build verification", "refused: make clean"),
            item("Oracle", "the build did not run"),
        ];
        assert_eq!(of_edit(&skipped), None);
    }

    #[test]
    fn the_line_of_a_check_is_read() {
        for (line, expected) in [
            ("oracle: cargo check -> pass", verdict(OracleKind::Build, true, Some("cargo check"))),
            ("oracle: npx vitest run -> pass (exit 0)", verdict(OracleKind::Test, true, Some("npx vitest run"))),
            ("oracle: make -> fail (3 errors)", verdict(OracleKind::Build, false, Some("make"))),
        ] {
            assert_eq!(of_edit(&[item("Oracle", line)]), expected, "{line}");
        }
        assert_eq!((kind_of_command("make -j8"), kind_of_command("go test ./...")), (OracleKind::Build, OracleKind::Test));
        let clean = "Auto-verification: fixed 2 diagnostic issue(s) in 1 iteration(s). File is now clean.";
        let left = "Auto-verification: 1 diagnostic issue(s) detected but could not be auto-fixed: Line 3: x";
        for (content, passed) in [(LSP_CLEAN_MARKER, true), (clean, true), (left, false)] {
            assert_eq!(of_edit(&[item("Auto-Verification Result", content)]), verdict(OracleKind::Lsp, passed, None), "{content}");
        }
    }

    /// The lines that `knox_util` writes are the ones read here.
    #[test]
    fn both_ends_know_the_same_line() {
        use knox_util::oracle::{result_line, summary_line};
        for (line, passed) in [
            (summary_line("cargo check", 0), true),
            (summary_line("cargo check", 2), false),
            (result_line("cargo check", Some(0)), true),
            (result_line("cargo check", Some(1)), false),
        ] {
            assert_eq!(of_edit(&[item("Oracle", &line)]), verdict(OracleKind::Build, passed, Some("cargo check")), "{line}");
        }
    }

    #[test]
    fn a_failure_wins_over_a_pass() {
        let items = [item("Auto-Verification Result", LSP_CLEAN_MARKER), item("Oracle", "oracle: make -> fail (1 error)")];
        assert_eq!(of_edit(&items), verdict(OracleKind::Build, false, Some("make")));
    }

    #[test]
    fn a_build_event_is_a_verdict() {
        let of = |kind| of_build(&BuildEvent { kind, signature: "sig".into(), summary: String::new() });
        assert_eq!(of(EventKind::BuildPass), verdict(OracleKind::Build, true, None));
        assert_eq!(of(EventKind::BuildFail).unwrap().signature.as_deref(), Some("sig"));
        assert_eq!((of(EventKind::QemuPanic), of(EventKind::BisectStep)), (None, None));
    }

    fn gcc() -> BuildLog {
        let message = "implicit declaration of function 'copy_to_user'";
        let error = BuildError { file: Some("mm/filemap.c".into()), line: Some(42), kind: "gcc".into(), message: message.into() };
        BuildLog { signature: format!("mm/filemap.c:42:gcc::{message}"), errors: vec![error], panic: None }
    }

    #[test]
    fn a_failed_build_keeps_the_signature_of_its_error() {
        let event = classify("builtin_build", "…", |_| gcc()).unwrap();
        let signature = "mm/filemap.c:42:gcc::implicit declaration of function 'copy_to_user'";
        assert_eq!((event.kind, event.signature.as_str()), (EventKind::BuildFail, signature));
        let summary = format!("build:fail\nsignature={signature}\nmm/filemap.c:42: implicit declaration of function 'copy_to_user'");
        assert_eq!(event.summary, summary);
        assert_eq!(classify("builtin_run_terminal_command", "…", |_| gcc()).unwrap().kind, EventKind::BuildFail);
        assert_eq!(classify("builtin_read_file", "…", |_| gcc()), None);

        let event =
            Event { kind: event.kind, tool_name: Some("builtin_build".into()), files: vec!["mm/filemap.c".into()], summary: event.summary, ..Event::default() };
        assert_eq!(text::event(&event), format!("[soul build:fail] tool=builtin_build ok=false files=mm/filemap.c\n{summary}"));
    }

    #[test]
    fn only_a_build_passes() {
        let pass = classify("builtin_build", "  CC      mm/filemap.o\n  LD      vmlinux", |_| BuildLog::default()).unwrap();
        assert_eq!((pass.kind, pass.signature.as_str(), pass.summary.as_str()), (EventKind::BuildPass, "ok", "build:pass signature=ok"));
        assert_eq!(classify("builtin_run_terminal_command", "hello from echo", |_| BuildLog::default()), None);
    }

    #[test]
    fn a_kernel_panic_and_a_bisection() {
        let text = "Kernel panic - not syncing: Fatal exception\nRIP: copy_to_user+0x10/0x20";
        let log = BuildLog { panic: Some(Panic { signature: "copy_to_user+0x10/0x20".into(), text: text.into() }), ..gcc() };
        let panic = classify("builtin_await_shell", "…", |_| log).unwrap();
        assert_eq!((panic.kind, panic.signature.as_str()), (EventKind::QemuPanic, "copy_to_user+0x10/0x20"));
        assert_eq!(panic.summary, format!("qemu:panic\n{text}"));

        let bisect = |output: &str| classify("builtin_git_bisect", output, |_| unreachable!("no build log")).unwrap();
        let step = bisect("Bisecting: 3 revisions left to test after this (roughly 2 steps)");
        assert_eq!((step.kind, step.signature.as_str()), (EventKind::BisectStep, "3"));
        assert_eq!(step.summary, "bisect:step\nBisecting: 3 revisions left to test after this (roughly 2 steps)");
        for word in ["bad", "'bad'"] {
            assert_eq!(bisect(&format!("0123456789abcdef is the first {word} commit")).signature, "0123456789abcdef");
        }
        assert_eq!(bisect("").signature, "bisect");
        assert_eq!(js::len(&bisect(&"x".repeat(2000)).summary), 800);
    }
}
