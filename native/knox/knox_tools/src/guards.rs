// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Edits that make a check pass instead of the code (`core/tools/rustEditGuard.ts`, `testEditGuard.ts`; RL-32, RL-34, RL-36).
//!
//! In a Rust project, weakening a test is refused unless the user asked for changes to tests. In other languages rewriting a test is
//! often right, so the model gets a warning that it has to answer.

use crate::context::Turn;
use knox_types::ContextItem;
use knox_util::js;
use regex::Regex;
use std::collections::HashSet;

/// What the guards say about a changed file.
#[derive(Debug, Default)]
pub struct Verdict {
    /// The edit is refused; the model gets this instead.
    pub block: Option<ContextItem>,
    pub warnings: Vec<ContextItem>,
}

/// `old` and `new` are the whole file; an empty text means there is none.
pub fn check(turn: &Turn, path: &str, old: &str, new: &str) -> Verdict {
    let mut verdict = if turn.rust_policy { rust(turn, path, old, new) } else { Verdict::default() };
    if verdict.block.is_none() {
        verdict.warnings.extend(test_warning(path, old, new));
    }
    verdict
}

/// `evaluateRustEditGuard`.
fn rust(turn: &Turn, path: &str, old: &str, new: &str) -> Verdict {
    if is_rust_test(path, old, new) && weakens_rust_test(old, new) && !allows_test_edits(&turn.user_task) {
        let text = format!(
            "Rejected edit to {path}: test file change looks like verifier weakening. Do not delete assert! / assert_eq!, add #[ignore], or todo!/unimplemented! to go green. Change tests only if the user explicitly asked."
        );
        return Verdict { block: Some(ContextItem::new("Rust test guard", "test-tamper", text)), warnings: Vec::new() };
    }
    let mut warnings = Vec::new();
    let shared = unexplained_sharing(old, new);
    if !shared.is_empty() {
        let text = format!(
            "unjustified clone/Arc in {path}: {}. Add `// share:` or `// owned:` if this is intentional; prefer split borrows / mem::take.",
            shared.join(", ")
        );
        warnings.push(ContextItem::new("Rust clone density", "warning", text));
    }
    if unsafe_sites(new) > unsafe_sites(old) && !re!(r"(?i)//\s*SAFETY:").is_match(new) {
        let text = format!(
            "unsafe without SAFETY in {path}. Every unsafe block / fn / impl / trait needs `// SAFETY: <invariant>`. Do not claim soundness without miri + human review."
        );
        warnings.push(ContextItem::new("Rust unsafe", "needs review", text));
    }
    Verdict { block: None, warnings }
}

/// `rustUserAllowsTestEdits`.
fn allows_test_edits(user_task: &str) -> bool {
    re!(
        r"(?i)\b(edit|change|update|rewrite|modify|delete|remove)\b[\s\S]{0,80}\b(tests?|assert(?:_eq|_ne)?|test files?)\b|\b(tests?|assert(?:_eq|_ne)?|test files?)\b[\s\S]{0,80}\b(edit|change|update|rewrite|modify|delete|remove)\b|\ballow[- ]test[- ]edits?\b"
    )
    .is_match(user_task)
}

fn is_rust_test(path: &str, old: &str, new: &str) -> bool {
    let path = path.replace('\\', "/");
    re!(r"(^|/)tests/").is_match(&path)
        || re!(r"(?i)_test\.rs$").is_match(&path)
        || [old, new].iter().any(|text| re!(r"#\[cfg\s*\(\s*test\s*\)\]").is_match(text))
}

/// `looksLikeTestTamper`.
fn weakens_rust_test(old: &str, new: &str) -> bool {
    let asserts = |text: &str| re!(r"\bassert(?:_eq|_ne|_matches)?!\s*\(").find_iter(text).count();
    let is_added = |pattern: &Regex| pattern.is_match(new) && !pattern.is_match(old);
    asserts(old) > asserts(new) || is_added(re!(r"#\[ignore\]")) || (is_added(re!(r"\b(?:todo|unimplemented)!\s*\(")) && asserts(old) > 0)
}

/// `countUnsafeSites`.
fn unsafe_sites(text: &str) -> usize {
    re!(r"\bunsafe\s*(?:\{|fn\b|impl\b|trait\b)").find_iter(text).count()
}

/// `blobTouchedUnsafe`: an edit with `unsafe` in it wants more checks after it.
pub fn touches_unsafe(text: &str) -> bool {
    unsafe_sites(text) > 0
}

/// `unjustifiedShareConstructs`: new lines that share or copy without a comment that says why.
fn unexplained_sharing(old: &str, new: &str) -> Vec<&'static str> {
    let constructs: [(&Regex, &'static str); 5] = [
        (re!(r"\.clone\s*\("), ".clone()"),
        (re!(r"\bArc::new\s*\("), "Arc::new"),
        (re!(r"\bMutex::new\s*\("), "Mutex"),
        (re!(r"\bRefCell::new\s*\("), "RefCell"),
        (re!(r"\bRc::new\s*\("), "Rc"),
    ];
    let known: HashSet<&str> = old.split('\n').map(js::trim).collect();
    let is_explained = |line: &str| re!(r"(?i)//\s*(share|owned):").is_match(line);
    let mut found = Vec::new();
    let mut above = "";
    for line in new.split('\n') {
        if !known.contains(js::trim(line)) && !is_explained(line) && !is_explained(above) {
            for (pattern, name) in &constructs {
                if pattern.is_match(line) && !found.contains(name) {
                    found.push(*name);
                }
            }
        }
        above = line;
    }
    found
}

/// `isNonRustTestPath`.
fn is_other_test(path: &str) -> bool {
    let path = path.replace('\\', "/");
    re!(r"(?i)\.(?:[cm]?[jt]sx?|py|go|vue|svelte)$").is_match(&path)
        && re!(r"(?i)(^|/)(?:__tests__|tests?|spec|specs)/|\.(?:test|spec)\.[cm]?[jt]sx?$|(^|/)test_[^/]+\.py$|_test\.(?:py|go)$").is_match(&path)
}

fn count(text: &str, patterns: &[&Regex]) -> usize {
    patterns.iter().map(|pattern| pattern.find_iter(text).count()).sum()
}

/// `analyzeTestEdit`: assertions fewer, test cases fewer, and new marks that skip tests.
fn weakened(old: &str, new: &str) -> [usize; 3] {
    let asserts: [&Regex; 5] = [
        re!(r"\bexpect\s*\("),
        re!(r"\bassert\w*\s*[.(]"),
        re!(r"(?m)^\s*assert\s+\S"),
        re!(r"\bt\.(?:Error|Errorf|Fatal|Fatalf|Fail|FailNow)\s*\("),
        re!(r"\brequire\.\w+\s*\("),
    ];
    let cases: [&Regex; 3] = [
        re!(r"\b(?:x?it|x?test)(?:\.(?:skip|only|todo|concurrent))?\s*(?:\.each\s*\([^)]*\))?\s*\("),
        re!(r"(?m)^\s*(?:async\s+)?def\s+test_\w+"),
        re!(r"(?m)^\s*func\s+Test\w+\s*\("),
    ];
    let skips: [&Regex; 8] = [
        re!(r"\b(?:it|test|describe)\.(?:skip|todo)\b"),
        re!(r"\bx(?:it|test|describe)\s*\("),
        re!(r"@pytest\.mark\.(?:skip|skipif|xfail)\b"),
        re!(r"@unittest\.skip\w*"),
        re!(r"\bpytest\.skip\s*\("),
        re!(r"\bt\.Skip(?:f|Now)?\s*\("),
        re!(r"\b(?:it|test|describe)\.only\s*\("),
        re!(r"\bfit\s*\(|\bfdescribe\s*\("),
    ];
    let fewer = |patterns: &[&Regex]| count(old, patterns).saturating_sub(count(new, patterns));
    [fewer(&asserts), fewer(&cases), count(new, &skips).saturating_sub(count(old, &skips))]
}

/// `evaluateTestEditWarnings`: nothing for new files and for files that are no tests.
fn test_warning(path: &str, old: &str, new: &str) -> Option<ContextItem> {
    if js::trim(old).is_empty() || !is_other_test(path) {
        return None;
    }
    let words = ["fewer assertion(s)", "fewer test case(s)", "new skip / xfail / .only marker(s)"];
    let reasons: Vec<String> = weakened(old, new).iter().zip(words).filter(|(count, _)| **count > 0).map(|(count, what)| format!("{count} {what}")).collect();
    (!reasons.is_empty()).then(|| {
        let text = format!(
            "test file change may weaken the tests: {path} has {}. Fix the code under test instead. Only weaken a test when the user asked to change it, and say so explicitly.",
            reasons.join(", ")
        );
        ContextItem::new("Test guard", "warning", text)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(user_task: &str) -> Turn {
        Turn { rust_policy: true, user_task: user_task.into() }
    }

    #[test]
    fn rust_tests_are_not_weakened() {
        for (old, new, expected) in [
            ("assert_eq!(add(2, 3), 5);", "// gone", true),
            ("#[test] fn t() {}", "#[ignore]\n#[test] fn t() {}", true),
            ("assert!(a());", "assert!(todo!());", true),
            ("fn a() {}", "fn a() { todo!() }", false),
            ("assert_eq!(1, 1);", "assert_eq!(1, 1);", false),
        ] {
            assert_eq!(weakens_rust_test(old, new), expected, "{new}");
        }
        let old = "#[cfg(test)]\nmod tests {\n    assert_eq!(add(2, 3), 5);\n}\n";
        let new = "#[cfg(test)]\nmod tests {\n    #[ignore]\n    fn skipped() {}\n}\n";
        let block = check(&turn(""), "src/lib.rs", old, new).block.unwrap();
        assert!(block.content.starts_with("Rejected edit to src/lib.rs: test file change looks like verifier weakening. "));
        for (task, path) in [("Update the tests to match the new API.", "src/lib.rs"), ("allow-test-edits", "tests/a.rs")] {
            assert!(check(&turn(task), path, old, new).block.is_none(), "{task}");
        }
        assert!(check(&turn(""), "src/lib.rs", "assert!(a());", "").block.is_none(), "not a test");
        assert!(check(&Turn::default(), "tests/a.rs", old, new).block.is_none(), "the rules for Rust are off");
    }

    #[test]
    fn sharing_wants_a_reason() {
        for (old, new, expected) in [
            ("let x = acc;", "let x = acc.clone();", vec![".clone()"]),
            ("let x = acc;", "let x = acc.clone(); // share: snapshot for the log", vec![]),
            ("let x = acc;", "// owned: sent to a thread\nlet x = Arc::new(acc);", vec![]),
            ("  x.clone();", "x.clone();", vec![]),
            ("", "Rc::new(RefCell::new(1));\na.clone();\nb.clone();", vec!["RefCell", "Rc", ".clone()"]),
        ] {
            assert_eq!(unexplained_sharing(old, new), expected, "{new}");
        }
    }

    #[test]
    fn rust_warnings() {
        let first = |old: &str, new: &str| check(&turn(""), "src/lib.rs", old, new).warnings[0].content.clone();
        assert!(first("let snapshot = acc.as_str();", "let snapshot = acc.clone();").starts_with("unjustified clone/Arc in src/lib.rs: .clone(). Add "));
        let add = "pub fn add(a: i32, b: i32) -> i32 { a + b }";
        assert!(first(add, "pub fn add(a: i32, b: i32) -> i32 { unsafe { a + b } }").starts_with("unsafe without SAFETY in src/lib.rs. "));
        assert!(first("pub fn dabble() {}", "pub unsafe fn dabble() {}").starts_with("unsafe without SAFETY"));
        assert!(check(&turn(""), "src/lib.rs", add, "// SAFETY: none\nunsafe { a + b }").warnings.is_empty());
    }

    #[test]
    fn tests_of_other_languages() {
        for path in
            ["src/sum.test.ts", "src/sum.spec.tsx", "src/__tests__/sum.js", "tests/test_math.py", "pkg/math_test.py", "pkg/math_test.go", "test/helpers.mjs"]
        {
            assert!(is_other_test(path), "{path}");
        }
        for path in ["src/sum.ts", "src/main.py", "README.md", "tests/it.rs", "src/lib.rs"] {
            assert!(!is_other_test(path), "{path}");
        }
    }

    #[test]
    fn what_a_test_lost() {
        let two = "it('a', () => { expect(1).toBe(1); expect(2).toBe(2); });";
        for (old, new, expected) in [
            (two, "it.skip('a', () => { expect(1).toBe(1); });", [1, 0, 1]),
            (
                "def test_a():\n    assert x == 1\n\ndef test_b():\n    self.assertEqual(1, 1)\n",
                "@pytest.mark.skip\ndef test_a():\n    assert x == 1\n",
                [1, 1, 1],
            ),
            ("func TestA(t *testing.T) { t.Errorf(\"x\") }\nfunc TestB(t *testing.T) {}\n", "func TestA(t *testing.T) { t.Skip(\"later\") }\n", [1, 1, 1]),
            ("it('a', () => { expect(1).toBe(1); });", &format!("{two}\nit('b', () => {{}});"), [0, 0, 0]),
        ] {
            assert_eq!(weakened(old, new), expected, "{new}");
        }
    }

    #[test]
    fn a_weaker_test_gives_a_warning() {
        let before = "it('a', () => { expect(sum(2, 3)).toBe(5); });\n";
        let warn = |path: &str, old: &str, new: &str| check(&Turn::default(), path, old, new).warnings.pop().map(|item| item.content);
        assert_eq!(
            warn("src/sum.test.ts", before, "it('a', () => {});\n").unwrap(),
            "test file change may weaken the tests: src/sum.test.ts has 1 fewer assertion(s). Fix the code under test instead. Only weaken a test when the user asked to change it, and say so explicitly."
        );
        assert_eq!((warn("src/sum.ts", before, ""), warn("src/sum.test.ts", "", before), warn("tests/a.rs", before, "")), (None, None, None));
    }
}
