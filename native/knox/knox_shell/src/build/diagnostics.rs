// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Errors of compilers, linkers, build systems, test runners and boots, from the text they print
//! (`parseDiagnostics.ts`).
//!
//! The doom loop compares [`diagnostic_signature`]: the same `make` with a new gcc error is not stuck. The build check
//! (HL-07) shows the model [`format_build_diagnostics`] instead of 200 KB of `CC` lines. A kernel panic and a failed
//! kselftest are errors too, so that such a boot is not "clean".

use super::oops::{Oops, format_oops, parse_oops};
use super::remedies::remedy_reminder;
use super::{lines, number, strip_ansi, toolchain};
use knox_util::js;
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DiagnosticKind {
    Error,
    Warning,
    Note,
    Link,
    Make,
}

impl DiagnosticKind {
    fn name(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Note => "note",
            Self::Link => "link",
            Self::Make => "make",
        }
    }

    /// From the word in front of a message.
    fn from_level(level: &str) -> Self {
        let level = level.to_lowercase();
        if level.contains("fatal") || level == "error" {
            Self::Error
        } else if level == "warning" {
            Self::Warning
        } else {
            Self::Note
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildDiagnostic {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<u64>,
    pub kind: DiagnosticKind,
    /// `E0425` of rustc, `clippy::unwrap_used`, `-Wunused-variable` of gcc and so on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    pub message: String,
    pub raw: String,
    /// The replacement rustc or clippy suggests.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggested_replacement: Option<String>,
}

impl BuildDiagnostic {
    pub fn new(kind: DiagnosticKind, message: impl Into<String>, raw: impl Into<String>) -> Self {
        Self { file: None, line: None, column: None, kind, code: None, message: message.into(), raw: raw.into(), suggested_replacement: None }
    }

    /// An error with a code.
    pub(super) fn coded(code: &str, message: impl Into<String>, raw: impl Into<String>) -> Self {
        Self { code: Some(code.to_string()), ..Self::new(DiagnosticKind::Error, message, raw) }
    }
}

/// What a log says, in its order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BuildOutput {
    pub diagnostics: Vec<BuildDiagnostic>,
    /// The crash in it, which is the last of the diagnostics too.
    pub oops: Option<Oops>,
}

impl BuildOutput {
    /// Everything that is neither a warning nor a note: linker and make failures count.
    pub fn errors(&self) -> impl Iterator<Item = &BuildDiagnostic> {
        self.diagnostics.iter().filter(|item| !matches!(item.kind, DiagnosticKind::Warning | DiagnosticKind::Note))
    }

    pub fn warnings(&self) -> impl Iterator<Item = &BuildDiagnostic> {
        self.diagnostics.iter().filter(|item| item.kind == DiagnosticKind::Warning)
    }

    pub fn notes(&self) -> impl Iterator<Item = &BuildDiagnostic> {
        self.diagnostics.iter().filter(|item| item.kind == DiagnosticKind::Note)
    }

    /// Each message once. Cargo reports an error for the library and again for its tests, and a compact result has its errors both on top and
    /// in the log below.
    pub fn distinct(mut self) -> Self {
        let mut diagnostics: Vec<BuildDiagnostic> = Vec::with_capacity(self.diagnostics.len());
        let mut known = HashMap::new();
        for item in self.diagnostics {
            let same = (item.kind.name(), item.file.clone(), item.line, item.column, item.message.clone());
            let first = *known.entry(same).or_insert(diagnostics.len());
            match diagnostics.get_mut(first) {
                Some(first) => {
                    first.code = first.code.take().or(item.code);
                    first.suggested_replacement = first.suggested_replacement.take().or(item.suggested_replacement);
                }
                None => diagnostics.push(item),
            }
        }
        self.diagnostics = diagnostics;
        self
    }

    /// What the model reads: the crash, if there is one, and the [`summary`](Self::summary).
    pub fn text(&self) -> String {
        let oops = self.oops.as_ref().map(|oops| format!("{}\n", format_oops(oops)));
        oops.unwrap_or_default() + &self.summary()
    }

    /// How many errors and warnings there are, and the first forty with their places.
    pub fn summary(&self) -> String {
        let (errors, warnings) = (self.errors().count(), self.warnings().count());
        if errors == 0 && warnings == 0 {
            return "Build diagnostics: clean (no compiler/linker/runtime errors parsed).".into();
        }
        let mut parts = vec![format!("Build diagnostics: {errors} error(s), {warnings} warning(s).")];
        parts.extend(self.diagnostics.iter().filter(|item| item.kind != DiagnosticKind::Note).take(40).map(|item| {
            let place = match (&item.file, item.line.filter(|line| *line > 0), item.column.filter(|column| *column > 0)) {
                (Some(file), Some(line), Some(column)) => format!("{file}:{line}:{column}"),
                (Some(file), Some(line), None) => format!("{file}:{line}"),
                (Some(file), None, _) => file.clone(),
                (None, ..) => item.kind.name().to_string(),
            };
            let fix = item.suggested_replacement.as_ref().map(|fix| format!("\n  Suggested fix: apply with builtin_edit_file → `{fix}`"));
            format!("{place}: {}: {}{}", item.kind.name(), item.message, fix.unwrap_or_default())
        }));
        parts.push(remedy_reminder(&self.diagnostics));
        parts.retain(|part| !part.is_empty());
        parts.join("\n")
    }
}

fn parse_gcc_line(line: &str) -> Option<BuildDiagnostic> {
    let gcc = pattern!(r"(?i)^(.+?):(\d+)(?::(\d+))?:\s+(fatal error|error|warning|note|remark):\s+(.*)$").captures(line)?;
    let message = js::trim(&gcc[5]);
    Some(BuildDiagnostic {
        file: Some(js::trim(&gcc[1]).to_string()),
        line: Some(number(&gcc[2])),
        column: gcc.get(3).map(|column| number(column.as_str())),
        code: pattern!(r"\[((?:-W)[\w=-]+|[\w-]+)\]\s*$").captures(message).map(|code| code[1].to_string()),
        ..BuildDiagnostic::new(DiagnosticKind::from_level(&gcc[4]), message, line)
    })
}

fn parse_make_line(line: &str) -> Option<BuildDiagnostic> {
    let make = |message: String| BuildDiagnostic::new(DiagnosticKind::Make, message, line);
    if let Some(failed) = pattern!(r"(?i)^(make(?:\[\d+\])?):\s+\*\*\*\s+(?:\[([^\]]+)\]\s+)?Error\s+(\d+)").captures(line) {
        let target = failed.get(2).map(|target| js::trim(target.as_str())).filter(|target| !target.is_empty());
        let message = match target {
            Some(target) => format!("{} [{target}] Error {}", &failed[1], &failed[3]),
            None => format!("{} Error {}", &failed[1], &failed[3]),
        };
        let file = target.filter(|target| target.contains(['.', '/'])).map(str::to_string);
        return Some(BuildDiagnostic { file, ..make(message) });
    }
    if let Some(ninja) = pattern!(r"^FAILED:\s+(.+)$").captures(line) {
        let target = js::trim(&ninja[1]);
        return Some(BuildDiagnostic { file: Some(target.to_string()), ..make(format!("FAILED: {target}")) });
    }
    if let Some(ninja) = pattern!(r"(?i)^ninja:\s+error:\s+(.*)$").captures(line) {
        return Some(make(js::trim(&ninja[1]).to_string()));
    }
    if let Some(meson) = pattern!(r"(?i)^(meson\.build):(\d+):\d+:\s+ERROR:\s+(.*)$").captures(line) {
        return Some(BuildDiagnostic {
            file: Some(meson[1].to_string()),
            line: Some(number(&meson[2])),
            ..BuildDiagnostic::new(DiagnosticKind::Error, js::trim(&meson[3]), line)
        });
    }
    let collect2 = pattern!(r"(?i)^collect2:\s+error:\s+(.*)$").captures(line)?;
    Some(BuildDiagnostic::new(DiagnosticKind::Link, js::trim(&collect2[1]), line))
}

fn parse_ld_line(line: &str) -> Option<BuildDiagnostic> {
    let symbol = pattern!(r#"(?i)^(?:.*?:\s*)?(?:undefined reference to|undefined symbol:?)\s+[`'"]?([^`'"\s]+)[`'"]?"#).captures(line)?;
    let diagnostic = BuildDiagnostic::new(DiagnosticKind::Link, format!("undefined reference to {}", &symbol[1]), line);
    if let Some(place) = pattern!(r"(?i)^(.+?):(\d+):\s+undefined reference").captures(line) {
        return Some(BuildDiagnostic { file: Some(js::trim(&place[1]).to_string()), line: Some(number(&place[2])), ..diagnostic });
    }
    let file = pattern!(r"^(.+?)(?:\((\.[^)]+)\))?:(?:\d+:)?\s").captures(line);
    Some(BuildDiagnostic { file: file.map(|file| js::trim(&file[1]).to_string()), ..diagnostic })
}

fn suggested_replacement(spans: &Value) -> Option<String> {
    let mut replacements = spans.as_array()?.iter().filter_map(|span| span["suggested_replacement"].as_str());
    replacements.find(|replacement| !replacement.is_empty()).map(str::to_string)
}

/// A line of `cargo --message-format=json`. None: the line is not one; it may also be one that says nothing.
fn parse_cargo_json_line(line: &str) -> Option<Option<BuildDiagnostic>> {
    let line = js::trim(line);
    if !line.starts_with('{') {
        return None;
    }
    let json: Value = serde_json::from_str(line).ok()?;
    match &json["reason"] {
        Value::String(reason) if reason == "compiler-message" => {}
        Value::Null | Value::Bool(false) => return None,
        Value::String(reason) if reason.is_empty() => return None,
        _ => return Some(None),
    }
    let message = &json["message"];
    if !message.is_object() {
        return Some(None);
    }
    let level = match message["level"].as_str().unwrap_or("error") {
        "failure-note" => "note",
        level => level,
    };
    let text = |key: &str| message[key].as_str().map(js::trim).filter(|text| !text.is_empty());
    let mut diagnostic =
        BuildDiagnostic::new(DiagnosticKind::from_level(level), text("message").unwrap_or("compiler message"), text("rendered").unwrap_or(line));
    diagnostic.code = message["code"]["code"].as_str().map(str::to_string);
    let spans: Vec<&Value> = message["spans"].as_array().into_iter().flatten().filter(|span| span.is_object()).collect();
    if let Some(span) = spans.iter().find(|span| span["is_primary"] == true).or(spans.first()) {
        diagnostic.file = span["file_name"].as_str().map(str::to_string);
        diagnostic.line = span["line_start"].as_u64();
        diagnostic.column = span["column_start"].as_u64();
    }
    diagnostic.suggested_replacement =
        suggested_replacement(&message["spans"]).or_else(|| message["children"].as_array()?.iter().find_map(|child| suggested_replacement(&child["spans"])));
    Some(Some(diagnostic))
}

/// The count that a summary line gives is not zero.
fn counts(pattern: &regex::Regex, line: &str) -> bool {
    pattern.captures(line).is_some_and(|found| number(&found[1]) > 0)
}

fn jest_failures() -> &'static regex::Regex {
    pattern!(r"(?i)\bTests:\s+(?:.*\b)?(\d+)\s+failed")
}
fn vitest_failures() -> &'static regex::Regex {
    pattern!(r"\bTest Files\s+(\d+)\s+failed")
}
fn pytest_failures() -> &'static regex::Regex {
    pattern!(r"=\s+(\d+)\s+failed\b")
}

fn parse_test_failure(raw: &str) -> Option<BuildDiagnostic> {
    let line = js::trim(raw);
    let error = |code: &str, message: String| Some(BuildDiagnostic::coded(code, message, raw));
    if let Some(test) = pattern!(r"^test\s+(\S+)\s+\.\.\.\s+FAILED\b").captures(line) {
        return error("test", format!("test {} ... FAILED", &test[1]));
    }
    if let Some(test) = pattern!(r"^\s*FAIL\s+\[[^\]]+\]\s+(\S+)\s+(\S+)").captures(line) {
        return error("nextest", format!("FAIL {} {}", &test[1], &test[2]));
    }
    // TAP and kselftest; ninja's `FAILED:` is a make line.
    if pattern!(r"(?i)^not ok\s+\d+\b").is_match(line) || pattern!(r"\s\[FAIL\]\s*$").is_match(line) {
        return error("kselftest", line.into());
    }
    if pattern!(r"(?i)^#\s+\S+:\s+FAIL:").is_match(line) {
        return error("kunit", line.into());
    }
    if let Some(package) = pattern!(r"^FAIL\t(\S+)").captures(line) {
        return error("go-test", format!("FAIL {}", &package[1]));
    }
    if let Some(file) = pattern!(r"^\s*FAIL\s+(\S+)").captures(line) {
        return error("test", format!("FAIL {}", &file[1]));
    }
    if counts(jest_failures(), line) || counts(vitest_failures(), line) {
        return error("test", line.into());
    }
    if let Some(test) = pattern!(r"^FAILED\s+(\S+)").captures(line) {
        return error("pytest", format!("FAILED {}", &test[1]));
    }
    if counts(pytest_failures(), line) {
        return error("pytest", line.into());
    }
    // `--- FAIL:` of Go is a toolchain line.
    None
}

fn parse_test_pass(raw: &str) -> Option<BuildDiagnostic> {
    let line = js::trim(raw);
    let passed = |pass: &regex::Regex, fail: &regex::Regex| pass.is_match(line) && !fail.is_match(line);
    let code = if pattern!(r"(?i)^test result:\s+ok\.").is_match(line)
        || passed(pattern!(r"\bTest Files\s+\d+\s+passed\b"), vitest_failures())
        || passed(pattern!(r"\bTests:\s+\d+\s+passed\b"), jest_failures())
        || passed(pattern!(r"=\s+\d+\s+passed\b"), pytest_failures())
    {
        "test"
    } else if pattern!(r"^ok\t(\S+)").is_match(line) {
        "go-test"
    } else {
        return None;
    };
    Some(BuildDiagnostic { code: Some(code.into()), ..BuildDiagnostic::new(DiagnosticKind::Note, line, raw) })
}

/// The walk over the lines of a log: rustc spreads one diagnostic over several of them.
#[derive(Default)]
struct Walk {
    diagnostics: Vec<BuildDiagnostic>,
    /// The headline of a rustc message whose `-->` line has not come yet.
    headline: Option<BuildDiagnostic>,
    /// The last message of rustc, which a `clippy::` note names later.
    last_rust: Option<usize>,
}

impl Walk {
    fn push_rust(&mut self, diagnostic: BuildDiagnostic) {
        self.last_rust = Some(self.diagnostics.len());
        self.diagnostics.push(diagnostic);
    }

    /// The headline had no place.
    fn flush(&mut self) {
        if let Some(headline) = self.headline.take() {
            self.push_rust(headline);
        }
    }

    /// False when no message waits for a lint name.
    fn name_lint(&mut self, lint: &str) -> bool {
        let last = self.last_rust.and_then(|index| self.diagnostics.get_mut(index));
        let Some(unnamed) = self.headline.iter_mut().chain(last).find(|item| item.code.is_none()) else { return false };
        unnamed.code = Some(format!("clippy::{lint}"));
        true
    }

    fn line(&mut self, line: &str) {
        if let Some(message) = parse_cargo_json_line(line) {
            self.flush();
            match message {
                Some(diagnostic) if diagnostic.code.is_some() || diagnostic.file.is_some() => self.push_rust(diagnostic),
                Some(diagnostic) => self.diagnostics.push(diagnostic),
                None => {}
            }
            return;
        }
        if let Some(rustc) = pattern!(r"(?i)^(error|warning|note)(?:\[((?:E\d+|clippy::[\w]+))\])?:\s+(.*)$").captures(line)
            && !line.contains(": error:")
            && !line.contains(": warning:")
        {
            self.flush();
            self.headline = Some(BuildDiagnostic {
                code: rustc.get(2).map(|code| code.as_str().to_string()),
                ..BuildDiagnostic::new(DiagnosticKind::from_level(&rustc[1]), js::trim(&rustc[3]), line)
            });
            if pattern!(r"(?i)^error:\s+could not compile\b").is_match(line) {
                self.flush();
            }
            return;
        }
        if let Some(arrow) = pattern!(r"^\s*-->\s+(.+):(\d+):(\d+)\s*$").captures(line)
            && let Some(headline) = self.headline.take()
        {
            let raw = format!("{}\n{line}", headline.raw);
            let file = Some(js::trim(&arrow[1]).to_string());
            return self.push_rust(BuildDiagnostic { file, line: Some(number(&arrow[2])), column: Some(number(&arrow[3])), raw, ..headline });
        }
        if let Some(lint) = pattern!(r"\bclippy::([\w]+)\b").captures(line)
            && self.name_lint(&lint[1])
        {
            return;
        }
        if let Some(help) = pattern!(r"(?i)^(?:help|\s*=\s*help):\s+(.*)$").captures(line) {
            // The place of the headline may still come.
            return self.diagnostics.push(BuildDiagnostic::new(DiagnosticKind::Note, js::trim(&help[1]), line));
        }
        let text = js::trim(line);
        let found = parse_gcc_line(text)
            .or_else(|| parse_ld_line(text))
            .or_else(|| toolchain::parse_line(line))
            .or_else(|| parse_make_line(text))
            .or_else(|| parse_test_failure(line))
            .or_else(|| parse_test_pass(line));
        if let Some(diagnostic) = found {
            self.flush();
            self.diagnostics.push(diagnostic);
        }
    }
}

/// Everything a log reports, with an oops or a panic as the last item.
pub fn parse_build_output(text: &str) -> BuildOutput {
    let mut walk = Walk::default();
    let clean = strip_ansi(text);
    for line in lines(&clean).map(|line| line.trim_end_matches(js::is_space)).filter(|line| !line.is_empty()) {
        walk.line(line);
    }
    walk.flush();
    let oops = parse_oops(text);
    if let Some(oops) = &oops {
        let message = match &oops.rip {
            Some(rip) => format!("{}; RIP {rip}", oops.title),
            None => oops.title.clone(),
        };
        let frame = oops.frames.iter().find(|frame| frame.file.is_some()).or(oops.frames.first());
        walk.diagnostics.push(BuildDiagnostic {
            file: frame.and_then(|frame| frame.file.clone()),
            line: frame.and_then(|frame| frame.line),
            ..BuildDiagnostic::coded(oops.kind.name(), message, oops.raw_excerpt.as_str())
        });
    }
    BuildOutput { diagnostics: walk.diagnostics, oops }
}

/// The errors of a log as one string that stays the same from run to run; `ok` without errors.
pub fn diagnostic_signature(text: &str) -> String {
    let output = parse_build_output(text);
    let parts: Vec<String> = output
        .errors()
        .map(|item| {
            let message = pattern!(r"\s+").replace_all(&item.message, " ");
            let line = item.line.map(|line| line.to_string()).unwrap_or_default();
            format!(
                "{}:{line}:{}:{}:{}",
                item.file.as_deref().unwrap_or_default(),
                item.kind.name(),
                item.code.as_deref().unwrap_or_default(),
                js::trim(&message)
            )
        })
        .collect();
    if parts.is_empty() { "ok".into() } else { parts.join("|") }
}

/// [`BuildOutput::text`] of a log.
pub fn format_build_diagnostics(text: &str) -> String {
    parse_build_output(text).text()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PANIC: &str = "Kernel panic - not syncing: Fatal exception\nRIP: 0010:copy_to_user+0x10/0x20\nCall Trace:\n do_fault+0x1c/0x40 mm/filemap.c:42";

    fn errors(log: &str) -> Vec<BuildDiagnostic> {
        parse_build_output(log).errors().cloned().collect()
    }

    fn code(item: &BuildDiagnostic) -> &str {
        item.code.as_deref().unwrap_or_default()
    }

    #[test]
    fn gcc_errors_have_a_file() {
        let errors = errors("src/foo.c:2:3: error: implicit declaration of function 'bar'\n");
        assert_eq!(errors[0].file.as_deref(), Some("src/foo.c"));
        assert_ne!(diagnostic_signature(&errors[0].raw), "ok");
    }

    #[test]
    fn a_repeated_error_counts_once() {
        let error = "error[E0425]: cannot find value `foo` in this scope\n --> src/lib.rs:3:5\n";
        let other = "error[E0425]: cannot find value `foo` in this scope\n --> src/lib.rs:9:5\n";
        let compact = format!("{}\n--- last 80 lines ---\n{error}{error}{other}", format_build_diagnostics(&[error, other].concat()));
        let output = parse_build_output(&compact);
        assert_eq!((output.errors().count(), output.clone().distinct().errors().count()), (5, 2));
        // The list on top does not have the code.
        assert!(output.clone().distinct().errors().all(|error| error.code.as_deref() == Some("E0425")));
        assert!(output.distinct().text().starts_with("Build diagnostics: 2 error(s), 0 warning(s).\nsrc/lib.rs:3:5: error: cannot find value"));
    }

    #[test]
    fn a_failed_kselftest_is_not_clean() {
        let log = "selftests: mm: map_populate [FAIL]";
        assert_eq!(code(&errors(log)[0]), "kselftest");
        assert_ne!(diagnostic_signature(log), "ok");
        assert!(!format_build_diagnostics(log).contains("clean"));
        assert!(errors("not ok 1 selftests: mm: madv_populate # exit=1")[0].message.contains("madv_populate"));
    }

    #[test]
    fn a_kernel_panic_is_an_error_with_its_rip() {
        assert!(errors(PANIC).iter().any(|item| code(item) == "panic"));
        let signature = diagnostic_signature(PANIC);
        assert!(signature != "ok" && signature.contains("copy_to_user"));
        let shown = format_build_diagnostics(PANIC);
        assert!(shown.contains("Oops: panic") && shown.contains("RIP: copy_to_user"), "{shown}");
        assert_ne!(signature, diagnostic_signature(&PANIC.replace("copy_to_user", "copy_from_user")));
    }

    #[test]
    fn a_successful_make_is_clean() {
        let log = "  CC src/foo.o\n  LD vmlinux\n";
        assert_eq!((errors(log).len(), diagnostic_signature(log).as_str()), (0, "ok"));
        assert!(format_build_diagnostics(log).contains("clean"));
        assert_eq!(diagnostic_signature(""), "ok");
    }

    #[test]
    fn rustc_errors_have_a_code_a_place_and_help() {
        let e0425 = "error[E0425]: cannot find value `foo` in this scope\n --> src/lib.rs:3:5\nhelp: a local variable with a similar name exists: `bar`";
        let e0502 = "error[E0502]: cannot borrow `x` as mutable because it is also borrowed as immutable\n --> src/borrow.rs:12:9";
        let output = parse_build_output(e0425);
        let error = output.errors().next().unwrap();
        assert_eq!((code(error), error.file.as_deref(), error.line), ("E0425", Some("src/lib.rs"), Some(3)));
        assert!(output.notes().next().unwrap().message.contains("similar name"));
        let (first, second) = (diagnostic_signature(e0425), diagnostic_signature(e0502));
        assert!(first.contains("E0425") && second.contains("E0502") && first != second);
    }

    #[test]
    fn clippy_lints_become_codes() {
        let warning = "warning: used `unwrap()` on a `Result` value\n --> src/lib.rs:5:13\n  = note: `#[warn(clippy::unwrap_used)]` on by default";
        let output = parse_build_output(warning);
        let found = output.warnings().next().unwrap();
        assert_eq!((code(found), found.file.as_deref()), ("clippy::unwrap_used", Some("src/lib.rs")));

        for (message, lint) in [("used `unwrap()` on a `Result` value", "unwrap_used"), ("this MutexGuard is held across an await point", "await_holding_lock")]
        {
            let log = format!("error: {message}\n --> src/lib.rs:5:13\n  = note: `#[deny(clippy::{lint})]`");
            assert_eq!(code(&errors(&log)[0]), format!("clippy::{lint}"));
            assert!(!format_build_diagnostics(&log).contains("clean") && diagnostic_signature(&log) != "ok");
        }
    }

    #[test]
    fn test_runners_report_failures_and_passes() {
        assert!(errors("FAIL src/foo.test.ts\nTests: 1 failed, 2 passed, 3 total\n").iter().any(|item| item.message.contains("FAIL src/foo")));
        assert_eq!(code(&errors("FAILED tests/test_foo.py::test_bar\n===== 1 failed, 2 passed in 0.12s =====\n")[0]), "pytest");
        let go = errors("--- FAIL: TestFoo (0.00s)\nFAIL\texample.com/foo\t0.123s\n");
        assert_eq!(go.iter().map(code).collect::<Vec<_>>(), ["gotest", "go-test"]);
        let green = parse_build_output("Tests: 3 passed, 3 total\n");
        assert_eq!((green.errors().count(), green.notes().count()), (0, 1));
        assert!(errors("test foo::bar ... FAILED")[0].message.contains("foo::bar"));
        let nextest = errors("        FAIL [   0.010s] mini_rust tests::add");
        assert!(code(&nextest[0]) == "nextest" && nextest[0].message.contains("tests::add"));
        let cargo = "error: could not compile `mini_rust` (lib) due to previous error";
        assert!(errors(cargo)[0].message.contains("could not compile") && diagnostic_signature(cargo) != "ok");
    }

    #[test]
    fn cargo_json_has_a_suggested_fix() {
        let span = json!({"file_name": "src/lib.rs", "line_start": 3, "column_start": 5, "is_primary": true});
        let mut help = span.clone();
        help["suggested_replacement"] = json!("bar");
        let log = json!({
            "reason": "compiler-message",
            "message": {
                "rendered": "error[E0425]: cannot find value `foo` in this scope\n --> src/lib.rs:3:5\n",
                "code": {"code": "E0425", "explanation": null},
                "level": "error",
                "message": "cannot find value `foo` in this scope",
                "spans": [span],
                "children": [{"level": "help", "message": "a local variable with a similar name exists", "spans": [help]}],
            },
        })
        .to_string();
        let error = &errors(&log)[0];
        assert_eq!((code(error), error.file.as_deref(), error.suggested_replacement.as_deref()), ("E0425", Some("src/lib.rs"), Some("bar")));
        assert!(format_build_diagnostics(&log).contains("Suggested fix: apply with builtin_edit_file → `bar`"));
    }
}
