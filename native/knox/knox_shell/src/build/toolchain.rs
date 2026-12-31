// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Lines of tsc, Go, pytest and ruff (K-034, `parseToolchain.ts`), in the same shape as those of gcc and rustc.

use super::diagnostics::{BuildDiagnostic, DiagnosticKind};
use super::number;
use knox_util::js;
use regex::Captures;

/// A diagnostic whose first three groups are the file, the line and the column.
fn at(place: &Captures, kind: DiagnosticKind, message: &str, raw: &str) -> BuildDiagnostic {
    BuildDiagnostic {
        file: Some(js::trim(&place[1]).to_string()),
        line: Some(number(&place[2])),
        column: Some(number(&place[3])),
        ..BuildDiagnostic::new(kind, js::trim(message), raw)
    }
}

pub(super) fn parse_line(line: &str) -> Option<BuildDiagnostic> {
    use DiagnosticKind::{Error, Warning};
    let text = js::trim(line);

    // src/a.ts(3,5): error TS2322: Type ...
    let tsc = pattern!(r"^(.+?)\((\d+),(\d+)\):\s+(error|warning)\s+(TS\d+):\s+(.*)$")
        .captures(text)
        // src/a.ts:3:5 - error TS2322: Type ...  (tsc --pretty)
        .or_else(|| pattern!(r"^(.+?):(\d+):(\d+)\s+-\s+(error|warning)\s+(TS\d+):\s+(.*)$").captures(text));
    if let Some(tsc) = tsc {
        let kind = if &tsc[4] == "warning" { Warning } else { Error };
        return Some(BuildDiagnostic { code: Some(tsc[5].to_string()), ..at(&tsc, kind, &tsc[6], line) });
    }
    // path.py:3:1: E501 Line too long  (ruff concise / flake8)
    if let Some(ruff) = pattern!(r"^(\S+\.py):(\d+):(\d+):\s+([A-Z]{1,4}\d{2,4})\s+(.*)$").captures(text) {
        return Some(BuildDiagnostic { code: Some(ruff[4].to_string()), ..at(&ruff, Error, &ruff[5], line) });
    }
    // ./main.go:12:3: undefined: x
    if let Some(go) = pattern!(r"^(?:\.\/)?([\w./\\-]+\.go):(\d+):(\d+):\s+(.*)$").captures(text) {
        return Some(at(&go, Error, &go[4], line));
    }
    // --- FAIL: TestFoo (0.00s)
    if let Some(test) = pattern!(r"^--- FAIL:\s+(\S+)").captures(text) {
        return Some(BuildDiagnostic::coded("gotest", format!("--- FAIL: {}", &test[1]), line));
    }
    // FAILED tests/test_a.py::test_x - AssertionError: ...
    if let Some(test) = pattern!(r"^(FAILED|ERROR)\s+(\S+?\.py)(?:::(\S+))?(?:\s+-\s+(.*))?$").captures(text) {
        let parts: Vec<&str> = [test.get(3), test.get(4)].into_iter().flatten().map(|part| part.as_str()).filter(|part| !part.is_empty()).collect();
        let message = if parts.is_empty() { test[1].to_string() } else { parts.join(" - ") };
        return Some(BuildDiagnostic { file: Some(test[2].to_string()), ..BuildDiagnostic::coded("pytest", message, line) });
    }
    // tests/test_a.py:12: AssertionError
    if let Some(trace) = pattern!(r"^(\S+\.py):(\d+):\s+((?:\w+\.)*\w*(?:Error|Exception|Failed)\b.*)$").captures(text) {
        return Some(BuildDiagnostic {
            file: Some(trace[1].to_string()),
            line: Some(number(&trace[2])),
            ..BuildDiagnostic::coded("python", js::trim(&trace[3]), line)
        });
    }
    // *** Error compiling 'x.py'...
    let compileall = pattern!(r"^\*\*\*\s+Error compiling '([^']+)'").captures(text)?;
    Some(BuildDiagnostic { file: Some(compileall[1].to_string()), ..BuildDiagnostic::coded("python", "failed to compile", line) })
}
