// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Counts and failed tests from the output of a test run (`testRunner.ts`), so that the model reads
//! "2 failed: foo > adds" and not a whole log.

use super::{lines, number, strip_ansi};
use indexmap::{IndexMap, IndexSet};
use knox_util::js;
use regex::{Captures, Regex};
use serde::Serialize;

pub const TEST_TAMPER_REMINDER: &str =
    "Fix the code under test. Do not delete, skip (.skip / #[ignore] / t.Skip), or weaken a failing test unless the user asked to change tests.";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct TestFailure {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TestRun {
    pub framework: &'static str,
    /// Not every runner says it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub passed: Option<u64>,
    pub failed: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped: Option<u64>,
    pub failures: Vec<TestFailure>,
    /// Why no test could run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run_error: Option<&'static str>,
}

/// None when no value is there.
fn sum(values: impl IntoIterator<Item = Option<u64>>) -> Option<u64> {
    values.into_iter().flatten().reduce(|a, b| a.saturating_add(b))
}

/// The number in front of a word: `3` for `failed` in "3 failed, 1 passed".
fn count(line: &str, is_word: impl Fn(&str) -> bool) -> Option<u64> {
    pattern!(r"(\d+) ([A-Za-z]\w*)").captures_iter(line).find(|found| is_word(&found[2])).map(|found| number(&found[1]))
}

fn find<'t>(lines: &[&'t str], pattern: &Regex) -> Option<&'t str> {
    lines.iter().copied().find(|line| pattern.is_match(line))
}

/// The first match of a pattern in the lines of a range that may be too long.
fn capture_in<'t>(lines: &[&'t str], from: usize, length: usize, pattern: &Regex) -> Option<Captures<'t>> {
    lines.iter().skip(from).take(length).find_map(|line| pattern.captures(line))
}

fn cut(text: &str, units: usize) -> String {
    js::truncate(text, units).to_string()
}

/// The next `limit` lines with text, up to an empty one.
fn first_lines(lines: &[&str], from: usize, limit: usize) -> String {
    let mut out: Vec<&str> = Vec::new();
    for line in lines.iter().skip(from).map(|line| js::trim(line)) {
        if line.is_empty() && out.is_empty() {
            continue;
        }
        let ends = line.is_empty() || pattern!(r"^(?:---- |failures:|thread '|note: )").is_match(line);
        if out.len() == limit || (ends && !out.is_empty()) {
            break;
        }
        out.push(line);
    }
    cut(&out.join(" ⏎ "), 400)
}

fn parse_cargo(lines: &[&str]) -> Option<TestRun> {
    let results: Vec<[u64; 3]> = lines
        .iter()
        .filter_map(|line| pattern!(r"^test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored").captures(line))
        .map(|counts| [1, 2, 3].map(|group| number(&counts[group])))
        .collect();
    let not_compiled = lines.iter().any(|line| pattern!(r"^error(?:\[E\d{4}\])?: could not compile").is_match(line));
    if results.is_empty() && !not_compiled {
        return None;
    }
    let names: IndexSet<&str> =
        lines.iter().filter_map(|line| pattern!(r"^test\s+(\S+)\s+\.\.\.\s+FAILED\b").captures(line)).filter_map(|test| Some(test.get(1)?.as_str())).collect();
    let failure = |name: &str| {
        let mut failure = TestFailure { name: name.to_string(), ..TestFailure::default() };
        let header = format!("---- {name} stdout ----");
        if let Some(start) = lines.iter().position(|line| js::trim(line) == header) {
            let panicked = pattern!(r"panicked at ([^:\s]+(?::[^:\s]+)*?):(\d+):(\d+)");
            let found = lines.iter().enumerate().skip(start + 1).take(11).find_map(|(at, line)| Some((at, panicked.captures(line)?)));
            if let Some((at, place)) = found {
                failure.file = Some(place[1].to_string());
                failure.line = Some(number(&place[2]));
                failure.message = Some(first_lines(lines, at + 1, 3));
            }
        }
        failure
    };
    let failures: Vec<TestFailure> = names.into_iter().map(failure).collect();
    let total = |index: usize| sum(results.iter().map(|counts| Some(counts[index])));
    Some(TestRun {
        framework: "cargo test",
        passed: total(0),
        failed: total(1).unwrap_or(failures.len() as u64),
        skipped: total(2),
        failures,
        run_error: results.is_empty().then_some("cargo could not compile the crate for testing"),
    })
}

fn parse_vitest_or_jest(lines: &[&str]) -> Option<TestRun> {
    let vitest = find(lines, pattern!(r"^\s*Tests\s{2,}.*\(\d+\)"));
    let summary = vitest.or_else(|| find(lines, pattern!(r"^\s*Tests:\s+.*\btotal\b")))?;
    let mut failures: IndexMap<String, TestFailure> = IndexMap::new();
    for (at, line) in lines.iter().enumerate() {
        let (name, file) = if vitest.is_some() {
            let Some(test) = pattern!(r"^\s*FAIL\s+(\S+?)\s+>\s+(.+?)\s*$").captures(line) else { continue };
            (test[2].to_string(), Some(test[1].to_string()))
        } else {
            let Some(test) = pattern!(r"^\s*●\s+(\S.*?)\s*$").captures(line) else { continue };
            // What a test printed, not a failure.
            if pattern!(r"^Console\b").is_match(&test[1]) {
                continue;
            }
            (test[1].to_string(), None)
        };
        if failures.contains_key(&name) {
            continue;
        }
        let mut failure = TestFailure { name: name.clone(), file, ..TestFailure::default() };
        for line in lines.iter().skip(at + 1).take(29) {
            if failure.message.is_none() && pattern!(r"(?:Error|expect\(|Expected|Received)").is_match(line) {
                failure.message = Some(cut(js::trim(line), 300));
            }
            let place = pattern!(r"^\s*[❯>]\s+(\S+?):(\d+):(\d+)")
                .captures(line)
                .or_else(|| pattern!(r"\bat .*?\(?([^\s()]+\.[cm]?[jt]sx?):(\d+):(\d+)\)?").captures(line));
            if let Some(place) = place.filter(|place| !place[1].contains("node_modules")) {
                failure.file.get_or_insert_with(|| place[1].to_string());
                failure.line = Some(number(&place[2]));
                break;
            }
        }
        failures.insert(name, failure);
    }
    let failures: Vec<TestFailure> = failures.into_values().collect();
    let count = |word: &str| count(summary, |found| found.starts_with(word));
    Some(TestRun {
        framework: if vitest.is_some() { "vitest" } else { "jest" },
        passed: count("passed"),
        failed: count("failed").unwrap_or(failures.len() as u64),
        skipped: sum([count("skipped"), count("todo")]),
        failures,
        run_error: None,
    })
}

fn parse_node_test(lines: &[&str]) -> Option<TestRun> {
    let counts: Vec<Captures> = lines.iter().filter_map(|line| pattern!(r"^(?:ℹ|#)\s+(\w+)\s+(\d+)\s*$").captures(line)).collect();
    let count = |label: &str| counts.iter().find(|count| &count[1] == label).map(|count| number(&count[2]));
    count("tests")?;
    let mut names: IndexSet<String> = IndexSet::new();
    // Up to version 22 Node writes TAP when nobody watches, with the place below each test that failed.
    let mut tap_places: Vec<Option<(String, u64)>> = Vec::new();
    for line in lines {
        if let Some(test) = pattern!(r"^\s*✖\s+(.+?)(?:\s+\([\d.]+m?s\))?\s*$").captures(line)
            && !pattern!(r"(?i)^failing tests:?$").is_match(&test[1])
        {
            names.insert(test[1].to_string());
        }
        if let Some(test) = pattern!(r"^\s*not ok \d+ - (.+?)\s*$").captures(line)
            && names.insert(test[1].to_string())
        {
            tap_places.resize(names.len(), None);
        }
        if let Some(place) = pattern!(r"^\s+location: '(.+):(\d+):\d+'\s*$").captures(line)
            && let Some(last @ None) = tap_places.last_mut()
        {
            *last = Some((place[1].to_string(), number(&place[2])));
        }
    }
    let places: Vec<Captures> = lines.iter().flat_map(|line| pattern!(r"test at (\S+?):(\d+):\d+").captures_iter(line)).collect();
    // They belong together only when there is one for each name.
    let matched = places.len() == names.len();
    let failure = |(at, name): (usize, String)| match places.get(at).filter(|_| matched) {
        Some(place) => {
            let file = place[1].strip_prefix("file://").unwrap_or(&place[1]).to_string();
            TestFailure { name, file: Some(file), line: Some(number(&place[2])), message: None }
        }
        None => {
            let (file, line) = tap_places.get(at).cloned().flatten().unzip();
            TestFailure { name, file, line, message: None }
        }
    };
    let failures: Vec<TestFailure> = names.into_iter().enumerate().map(failure).collect();
    Some(TestRun {
        framework: "node:test",
        passed: count("pass"),
        failed: count("fail").unwrap_or(failures.len() as u64),
        skipped: sum([count("skipped"), count("todo")]),
        failures,
        run_error: None,
    })
}

fn parse_mocha(lines: &[&str]) -> Option<TestRun> {
    let passing = find(lines, pattern!(r"^\s*\d+ passing\b"));
    let failing = lines.iter().position(|line| pattern!(r"^\s*\d+ failing\b").is_match(line));
    if passing.is_none() && failing.is_none() {
        return None;
    }
    let mut failures = Vec::new();
    for at in failing.map_or(lines.len(), |at| at + 1)..lines.len() {
        if let Some(suite) = pattern!(r"^\s+\d+\)\s+(.+)$").captures(lines[at]) {
            let test = lines.get(at + 1).map_or("", |line| js::trim(line));
            let name = [&suite[1], test.strip_suffix(':').unwrap_or(test)].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ");
            failures.push(TestFailure { name, message: Some(first_lines(lines, at + 2, 2)), ..TestFailure::default() });
        }
    }
    let count = |line: Option<&str>, word: &str| line.and_then(|line| count(line, |found| found.starts_with(word)));
    Some(TestRun {
        framework: "mocha",
        passed: count(passing, "passing"),
        failed: count(failing.map(|at| lines[at]), "failing").unwrap_or(0),
        skipped: count(find(lines, pattern!(r"\d+ pending")), "pending"),
        failures,
        run_error: None,
    })
}

fn parse_pytest(lines: &[&str]) -> Option<TestRun> {
    let is_summary = |line: &&str| {
        let line = line.trim_start_matches(|c| c == '=' || js::is_space(c));
        pattern!(r"^(?:\d+ (?:failed|passed|skipped|error|errors|xfailed|xpassed|deselected)(?:,\s*)?)+.* in [\d.]+s").is_match(line)
    };
    let summary = lines.iter().copied().rfind(is_summary);
    let no_tests = lines.iter().any(|line| line.contains("no tests ran"));
    if summary.is_none() && !no_tests {
        return None;
    }
    let mut places: IndexMap<String, u64> = IndexMap::new();
    for place in lines.iter().filter_map(|line| pattern!(r"^(\S+\.py):(\d+): ").captures(line)) {
        places.entry(place[1].to_string()).or_insert_with(|| number(&place[2]));
    }
    let failure = |test: Captures| {
        let file = test[2].split("::").next().unwrap_or_default().to_string();
        TestFailure { name: test[2].to_string(), line: places.get(&file).copied(), file: Some(file), message: test.get(3).map(|text| cut(text.as_str(), 300)) }
    };
    let failures: Vec<TestFailure> =
        lines.iter().filter_map(|line| pattern!(r"^(FAILED|ERROR)\s+(\S+?)(?:\s+-\s+(.*))?$").captures(line)).map(failure).collect();
    let summary = summary.unwrap_or_default();
    let count = |words: &[&str]| count(summary, |found| words.contains(&found));
    Some(TestRun {
        framework: "pytest",
        passed: count(&["passed"]).or(no_tests.then_some(0)),
        failed: sum([count(&["failed"]), count(&["error", "errors"])]).unwrap_or(failures.len() as u64),
        skipped: count(&["skipped"]),
        failures,
        run_error: find(lines, pattern!(r"^ERROR collecting|Interrupted: \d+ error")).map(|_| "pytest could not collect tests (import / syntax error)"),
    })
}

fn parse_unittest(lines: &[&str]) -> Option<TestRun> {
    let ran = pattern!(r"^Ran (\d+) tests? in ");
    let total = capture_in(lines, 0, lines.len(), ran).map(|ran| number(&ran[1]))?;
    let result = find(lines, pattern!(r"^(?:OK|FAILED)\b")).unwrap_or_default();
    let count = |pattern: &Regex| pattern.captures(result).map_or(0, |found| number(&found[1]));
    let failed = count(pattern!(r"failures=(\d+)")) + count(pattern!(r"errors=(\d+)"));
    let skipped = count(pattern!(r"skipped=(\d+)"));
    let mut failures = Vec::new();
    for (at, line) in lines.iter().enumerate() {
        let Some(test) = pattern!(r"^(FAIL|ERROR): (\S+) \(([^)]+)\)").captures(line) else { continue };
        // The last frame of the traceback is in the test.
        let place = lines.iter().skip(at).take(12).filter_map(|line| pattern!(r#"File "([^"]+)", line (\d+)"#).captures(line)).last();
        let message = lines.iter().skip(at + 1).take(13).find(|line| pattern!(r"^\w*(?:Error|Exception)\b|AssertionError").is_match(line));
        // Python up to 3.10 says `test_x (mod.Class)`, later `test_x (mod.Class.test_x)`.
        let (name, group) = (&test[2], &test[3]);
        let named = group.strip_suffix(name).is_some_and(|rest| rest.ends_with('.'));
        failures.push(TestFailure {
            name: if named { group.to_string() } else { format!("{group}.{name}") },
            file: place.as_ref().map(|place| place[1].to_string()),
            line: place.as_ref().map(|place| number(&place[2])),
            message: message.map(|line| cut(line, 300)),
        });
    }
    Some(TestRun {
        framework: "unittest",
        passed: Some(total.saturating_sub(failed).saturating_sub(skipped)),
        failed,
        skipped: Some(skipped),
        failures,
        run_error: None,
    })
}

fn parse_go(lines: &[&str]) -> Option<TestRun> {
    let any = |pattern: &Regex| find(lines, pattern).is_some();
    let failed_packages = lines.iter().filter(|line| pattern!(r"^FAIL\s+\S+").is_match(line)).count();
    let mut failures = Vec::new();
    for (at, line) in lines.iter().enumerate() {
        let Some(test) = pattern!(r"^\s*--- FAIL: (\S+)").captures(line) else { continue };
        let place = capture_in(lines, at + 1, 7, pattern!(r"^\s+(\S+_test\.go):(\d+):\s*(.*)$"));
        failures.push(TestFailure {
            name: test[1].to_string(),
            file: place.as_ref().map(|place| place[1].to_string()),
            line: place.as_ref().map(|place| number(&place[2])),
            message: place.as_ref().map(|place| cut(&place[3], 300)),
        });
    }
    if failures.is_empty() && failed_packages == 0 && !any(pattern!(r"^ok\s+\S+|^\?\s+\S+\s+\[no test files\]")) {
        return None;
    }
    Some(TestRun {
        framework: "go test",
        // Without `-v` it only names the tests that failed.
        passed: None,
        failed: if failures.is_empty() { failed_packages } else { failures.len() } as u64,
        skipped: None,
        failures,
        run_error: any(pattern!(r"^FAIL\s+\S+\s+\[(?:build|setup) failed\]")).then_some("go could not build the package for testing"),
    })
}

/// None when no runner that is known wrote it.
pub fn parse_test_output(text: &str) -> Option<TestRun> {
    let text = strip_ansi(text);
    let lines: Vec<&str> = lines(&text).collect();
    [parse_cargo, parse_vitest_or_jest, parse_node_test, parse_mocha, parse_pytest, parse_unittest, parse_go].into_iter().find_map(|parse| parse(&lines))
}

/// The `Exit:` line of a terminal result.
pub fn test_exit_code(text: &str) -> Option<u64> {
    pattern!(r"\bExit:\s*(\d+)").captures(text).map(|exit| number(&exit[1]))
}

/// Tests failed, did not run, or the command failed.
pub fn is_tests_red(text: &str) -> bool {
    test_exit_code(text).is_some_and(|exit| exit != 0)
        || parse_test_output(text).is_some_and(|run| run.failed > 0 || run.run_error.is_some() || run.passed == Some(0))
}

/// What the model reads of a test run; `runner` is the label of the runner that was started.
pub fn format_test_results(text: &str, runner: Option<&str>) -> String {
    let exit = test_exit_code(text);
    let Some(run) = parse_test_output(text) else {
        let runner = runner.unwrap_or("unknown runner");
        return match exit {
            Some(0) => format!("Test results ({runner}): command exited 0 but no test summary was recognized. Confirm from the log that tests actually ran."),
            _ => {
                let exit = exit.map(|exit| format!(" (exit {exit})")).unwrap_or_default();
                format!("Test results ({runner}): no test summary recognized{exit}. Read the log above; this may be a config, install or compile error.")
            }
        };
    };
    let mut counts = Vec::new();
    counts.extend(run.passed.map(|passed| format!("{passed} passed")));
    counts.push(format!("{} failed", run.failed));
    counts.extend(run.skipped.filter(|skipped| *skipped > 0).map(|skipped| format!("{skipped} skipped")));
    let mut out = vec![format!("Test results ({}): {}.", run.framework, counts.join(", "))];
    match run.run_error {
        Some(error) => out.push(format!("Tests did not run: {error}. Fix that first.")),
        None if run.passed == Some(0) && run.failed == 0 => {
            out.push("0 tests ran — this is not a pass. Check the target / filter and test discovery.".into());
        }
        None => {}
    }
    if run.failures.is_empty() {
        if let Some(exit) = exit.filter(|exit| *exit != 0 && run.run_error.is_none()) {
            out.push(format!("The command exited {exit} but no failing test was parsed; read the log above."));
        }
        return out.join("\n");
    }
    out.push("Failing tests:".into());
    for failure in run.failures.iter().take(30) {
        let line = failure.line.filter(|line| *line > 0).map(|line| format!(":{line}")).unwrap_or_default();
        let place = failure.file.as_ref().map(|file| format!(" ({}{line})", file.replace('\\', "/"))).unwrap_or_default();
        let message = failure.message.as_ref().filter(|message| !message.is_empty()).map(|message| format!("\n    {message}")).unwrap_or_default();
        out.push(format!("- {}{place}{message}", failure.name));
    }
    if run.failures.len() > 30 {
        out.push(format!("- … {} more", run.failures.len() - 30));
    }
    out.push(TEST_TAMPER_REMINDER.into());
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    const CARGO: &str = "   Compiling c1 v0.1.0 (/tmp/c1)
     Running unittests src/lib.rs (target/debug/deps/c1-1e122870b61785c5)

running 3 tests
test tests::slow ... ignored
test tests::ok_one ... ok
test tests::adds ... FAILED

failures:

---- tests::adds stdout ----

thread 'tests::adds' (4182275) panicked at src/lib.rs:5:25:
assertion `left == right` failed
  left: -1
 right: 5
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace


failures:
    tests::adds

test result: FAILED. 1 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s

error: test failed, to rerun pass `--lib`
";
    const VITEST: &str = "
 RUN  v5.0.2 /tmp/v1

 ❯ a.test.ts (3 tests | 1 failed | 1 skipped) 3ms
     × adds 2ms

⎯⎯⎯⎯⎯⎯⎯ Failed Tests 1 ⎯⎯⎯⎯⎯⎯⎯

 FAIL  a.test.ts > math > adds
AssertionError: expected 2 to be 3 // Object.is equality

- Expected
+ Received

 ❯ a.test.ts:3:36

 Test Files  1 failed (1)
      Tests  1 failed | 1 passed | 1 skipped (3)
";
    const JEST: &str = "FAIL src/sum.test.js
  ● Console

  ● sum › adds

    expect(received).toBe(expected) // Object.is equality

      at Object.<anonymous> (src/sum.test.js:4:21)

Tests:       1 failed, 2 passed, 3 total
Test Suites: 1 failed, 1 total
";
    const NODE: &str = "✖ adds (0.661583ms)
✔ ok (0.068333ms)
ℹ tests 2
ℹ pass 1
ℹ fail 1
ℹ skipped 0
ℹ todo 0

✖ failing tests:

test at a.test.js:2:1
✖ adds (0.661583ms)
";
    const NODE_TAP: &str = "TAP version 13
# Subtest: adds
not ok 1 - adds
  ---
  duration_ms: 1.719639
  type: 'test'
  location: '/tmp/p1/a.test.js:3:1'
  failureType: 'testCodeFailure'
  ...
# Subtest: ok
ok 2 - ok
  ---
  duration_ms: 0.200476
  ...
1..2
# tests 2
# pass 1
# fail 1
# skipped 0
# todo 0
";
    const UNITTEST: &str = "test_ok (test_a.T.test_ok) ... ok

======================================================================
FAIL: test_add (test_a.T.test_add)
----------------------------------------------------------------------
Traceback (most recent call last):
  File \"/tmp/p1/test_a.py\", line 4, in test_add
    self.assertEqual(1+1, 3)
AssertionError: 2 != 3

----------------------------------------------------------------------
Ran 2 tests in 0.000s

FAILED (failures=1)
";
    const PYTEST: &str = "tests/test_math.py:7: AssertionError
=========================== short test summary info ============================
FAILED tests/test_math.py::test_add - assert 3 == 4
FAILED tests/test_math.py::test_mul - AssertionError: bad
========================= 2 failed, 5 passed, 1 skipped in 0.12s ==============
";

    /// The framework, passed, failed, skipped, and the name, file and line of the first failure.
    fn check(log: &str, framework: &str, counts: (Option<u64>, u64, Option<u64>), failure: Option<(&str, Option<&str>, Option<u64>)>) -> TestRun {
        let run = parse_test_output(log).unwrap();
        assert_eq!((run.framework, (run.passed, run.failed, run.skipped)), (framework, counts));
        assert_eq!(run.failures.first().map(|failure| (failure.name.as_str(), failure.file.as_deref(), failure.line)), failure);
        run
    }

    fn message(run: &TestRun) -> &str {
        run.failures[0].message.as_deref().unwrap()
    }

    #[test]
    fn cargo_test_has_counts_failures_and_places() {
        let run = check(CARGO, "cargo test", (Some(1), 1, Some(1)), Some(("tests::adds", Some("src/lib.rs"), Some(5))));
        assert_eq!(message(&run), "assertion `left == right` failed ⏎ left: -1 ⏎ right: 5");
        let two = "test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\ntest result: ok. 2 passed; 0 failed; 1 ignored; 0 measured\n";
        check(two, "cargo test", (Some(5), 0, Some(1)), None);
        let broken = "error[E0425]: cannot find value `x`\nerror: could not compile `c1` (lib test)\n";
        assert!(check(broken, "cargo test", (None, 0, None), None).run_error.unwrap().contains("could not compile"));
        assert!(is_tests_red(broken));
    }

    #[test]
    fn node_runners_have_counts_failures_and_places() {
        let vitest = check(VITEST, "vitest", (Some(1), 1, Some(1)), Some(("math > adds", Some("a.test.ts"), Some(3))));
        assert!(message(&vitest).contains("expected 2 to be 3"));
        let jest = check(JEST, "jest", (Some(2), 1, None), Some(("sum › adds", Some("src/sum.test.js"), Some(4))));
        assert_eq!(jest.failures.len(), 1);
        let node = check(NODE, "node:test", (Some(1), 1, Some(0)), Some(("adds", Some("a.test.js"), Some(2))));
        assert_eq!(node.failures.len(), 1);
        let tap = check(NODE_TAP, "node:test", (Some(1), 1, Some(0)), Some(("adds", Some("/tmp/p1/a.test.js"), Some(3))));
        assert_eq!(tap.failures.len(), 1);
        let mocha = "  2 passing (5ms)\n  1 failing\n\n  1) math\n       adds:\n     AssertionError: expected 2 to equal 3\n";
        check(mocha, "mocha", (Some(2), 1, None), Some(("math adds", None, None)));
    }

    #[test]
    fn python_runners_have_counts_failures_and_places() {
        let pytest = check(PYTEST, "pytest", (Some(5), 2, Some(1)), Some(("tests/test_math.py::test_add", Some("tests/test_math.py"), Some(7))));
        assert_eq!((message(&pytest), pytest.failures[1].name.as_str()), ("assert 3 == 4", "tests/test_math.py::test_mul"));
        check("12 passed in 0.31s", "pytest", (Some(12), 0, None), None);
        check("\u{1b}[32m 12 passed\u{1b}[0m in 0.31s", "pytest", (Some(12), 0, None), None);
        let none = "============ no tests ran in 0.01s ============";
        check(none, "pytest", (Some(0), 0, None), None);
        assert!(is_tests_red(none));

        let place = Some(("test_a.T.test_add", Some("/tmp/p1/test_a.py"), Some(4)));
        check(UNITTEST, "unittest", (Some(1), 1, Some(0)), place);
        check(&UNITTEST.replace("(test_a.T.test_add)", "(test_a.T)"), "unittest", (Some(1), 1, Some(0)), place);
    }

    #[test]
    fn go_test_has_failures_and_places() {
        let log = "--- FAIL: TestAdd (0.00s)\n    a_test.go:3: want 5 got -1\nFAIL\nFAIL\tex\t0.429s\nFAIL\n";
        let run = check(log, "go test", (None, 1, None), Some(("TestAdd", Some("a_test.go"), Some(3))));
        assert_eq!(message(&run), "want 5 got -1");
        let build = check("FAIL\tex [build failed]\n", "go test", (None, 1, None), None);
        assert!(build.run_error.unwrap().contains("could not build"));
    }

    #[test]
    fn other_output_is_not_a_test_run() {
        assert_eq!(parse_test_output("hello world"), None);
        assert_eq!(parse_test_output(""), None);
    }

    #[test]
    fn failures_are_listed_and_must_not_be_weakened() {
        let log = format!("Exit: 1\n{CARGO}");
        let text = format_test_results(&log, None);
        assert!(
            text.starts_with("Test results (cargo test): 1 passed, 1 failed, 1 skipped.\nFailing tests:\n- tests::adds (src/lib.rs:5)\n    assertion"),
            "{text}"
        );
        assert!(text.ends_with(TEST_TAMPER_REMINDER) && is_tests_red(&log));
    }

    #[test]
    fn only_tests_that_ran_can_pass() {
        let log = |passed: u32| format!("Exit: 0\ntest result: ok. {passed} passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n");
        assert!(format_test_results(&log(0), None).contains("0 tests ran — this is not a pass") && is_tests_red(&log(0)));
        assert!(format_test_results(&log(4), None).contains("4 passed, 0 failed") && !is_tests_red(&log(4)));
    }

    #[test]
    fn a_log_without_a_summary_is_doubted() {
        let missing = "Exit: 127\nsh: foo: not found";
        assert!(format_test_results(missing, None).contains("no test summary recognized (exit 127)") && is_tests_red(missing));
        assert!(format_test_results("Exit: 0\nok", Some("vitest (npm)")).starts_with("Test results (vitest (npm)): command exited 0 but"));
    }
}
