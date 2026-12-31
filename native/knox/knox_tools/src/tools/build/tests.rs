// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! With the real cargo, Node.js and Python of this machine; a test whose program is missing says so. `tools::recorded` compares the texts
//! with those of 2.x.

use super::*;
use crate::testing::{MemoryIde, Workshop, context, run};
use knox_shell::jobs::ShellJobs;

const CARGO_TOML: &str = "[package]\nname = \"gate_probe\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n";
const LIB: &str = "pub fn add(a: i32, b: i32) -> i32 {
    a + b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds() {
        assert_eq!(add(2, 3), 5);
    }

    #[test]
    fn zero() {
        assert_eq!(add(0, 0), 0);
    }
}
";

async fn call(workshop: &Workshop, args: Value) -> Vec<ContextItem> {
    run(&Build, args, &workshop.context()).await.unwrap()
}

fn named<'a>(items: &'a [ContextItem], name: &str) -> &'a ContextItem {
    items.iter().find(|item| item.name == name).unwrap_or_else(|| panic!("no {name} in {items:#?}"))
}

fn is_missing(program: &str) -> bool {
    let is_missing = find_program(program).is_none();
    if is_missing {
        eprintln!("skipped: {program} is not on this machine");
    }
    is_missing
}

#[test]
fn hints_for_optional_plugins() {
    for (action, program, hint) in [
        ("expand", "cargo-expand", "cargo-expand"),
        ("deny", "cargo-deny", "cargo-deny"),
        ("audit", "cargo-audit", "cargo-audit"),
        ("miri", "cargo-miri", "miri"),
    ] {
        let (found, install) = plugin(action).unwrap();
        assert!(found == program && install.contains(hint), "{action}");
    }
    assert_eq!(plugin("clippy"), None);
}

#[test]
fn what_the_files_of_a_project_say() {
    assert_eq!(package_name("[workspace]\nname = 'no'\n[ package ]\nversion = \"1\"\nname = \"mini-rust\"\n[lib]\n").as_deref(), Some("mini-rust"));
    assert_eq!(package_name("[package]\n[lib]\nname = \"no\"\n"), None);
    assert_eq!(arch_of_config("CONFIG_X86=y\nCONFIG_X86_64=y\n"), Some("x86_64"));
    assert_eq!(arch_of_config("CONFIG_ARM=y\n"), Some("arm"));
    assert_eq!(arch_of_config("# CONFIG_ARM=y\nCONFIG_ARM=m\n"), None);
}

/// The shell of a remote workspace answers, here with nothing.
#[tokio::test]
async fn missing_programs_are_reported() {
    let answer = |files, args: Value| async move { run(&Build, args, &context(MemoryIde::with::<1>(files))).await.unwrap().remove(0) };
    let cargo = [("file:///ws/Cargo.toml", "[package]\nname = \"x\"\n")];
    for args in [json!({}), json!({"action": "clippy"}), json!({"action": "gate"})] {
        assert_eq!(answer(cargo, args).await.description, "missing cargo");
    }
    let item = answer([("file:///ws/go.mod", "module ex\n")], json!({"action": "test"})).await;
    assert_eq!(item.description, "missing go");
    assert_eq!(item.content, "go is not on PATH, so go test did not run. Install it or pass a different `command`. Do not claim tests passed.");
    let item = answer([("file:///ws/.config", "CONFIG_RISCV=y\n")], json!({"command": "make"})).await;
    assert_eq!(item.description, "missing cross compiler");
    assert!(item.content.contains("riscv64-linux-gnu-gcc"));
}

/// 2.x gave them to the shell as they were.
#[tokio::test]
async fn arguments_are_not_commands() {
    let workshop = Workshop::new().await;
    workshop.write("Makefile", "all:\n");
    workshop.write("package.json", r#"{"scripts": {"test": "node --test"}}"#);
    // `;` and `$(id)` are nothing special for `cmd`.
    let (next, inner) = if cfg!(windows) { ("all & echo x", "> log") } else { ("all; echo x", "$(id)") };
    for args in [
        json!({"target": next}),
        json!({"extraArgs": "| tee log"}),
        json!({"action": "clippy", "extraArgs": inner, "command": "true"}),
        json!({"action": "test", "extraArgs": "&& echo x"}),
    ] {
        let error = run(&Build, args.clone(), &workshop.context()).await.unwrap_err().to_string();
        assert!(error.contains("takes arguments only"), "{args}: {error}");
    }
    assert!(ShellJobs::global().list().is_empty());
}

#[tokio::test]
async fn the_gate_script_stays_in_the_workspace() {
    let workshop = Workshop::new().await;
    let error = run(&Build, json!({"action": "gate_init", "cwd": "../other"}), &workshop.context()).await.unwrap_err();
    assert!(error.to_string().starts_with("Terminal cwd must stay inside the workspace"), "{error}");
    assert!(!workshop.dir().join("../other").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn the_gate_script_is_a_program() {
    use std::os::unix::fs::PermissionsExt;
    let workshop = Workshop::new().await;
    let script = workshop.dir().join(RUST_GATE_SCRIPT);
    assert_eq!(call(&workshop, json!({"action": "gate_init"})).await[0].description, "installed");
    assert_eq!(workshop.read(RUST_GATE_SCRIPT), gate::bundled_gate_script(&skills::bundled().unwrap()));
    assert_eq!(std::fs::metadata(&script).unwrap().permissions().mode() & 0o111, 0o111);

    let edited = workshop.read(RUST_GATE_SCRIPT).unwrap() + "# local edit\n";
    workshop.write(RUST_GATE_SCRIPT, &edited);
    assert_eq!(call(&workshop, json!({"action": "gate_init"})).await[0].description, "already installed");
    assert_eq!(workshop.read(RUST_GATE_SCRIPT), Some(edited));
    assert_eq!(call(&workshop, json!({"action": "gate_init", "force": true})).await[0].description, "replaced");
    assert!(!workshop.read(RUST_GATE_SCRIPT).unwrap().contains("# local edit"));
}

#[tokio::test]
async fn cargo_checks_tests_and_explains() {
    let workshop = Workshop::new().await;
    workshop.write("Cargo.toml", CARGO_TOML);
    workshop.write("src/lib.rs", &LIB.replace("a + b", "a - b"));

    let failing = call(&workshop, json!({"action": "test"})).await;
    let result = named(&failing, "Test results");
    assert_eq!(result.description, "failing");
    assert!(result.content.contains("- tests::adds (src/lib.rs:11)"), "{}", result.content);
    // Cargo's own output is always read for errors.
    named(&failing, "Build diagnostics");
    let zero = call(&workshop, json!({"action": "test", "filter": "zero"})).await;
    let result = named(&zero, "Test results");
    assert!(result.description == "passing" && result.content.contains("1 passed, 0 failed"), "{}", result.content);

    // Without a command, the root Cargo.toml decides.
    workshop.write("src/lib.rs", "pub fn f() -> i32 {\n    \"x\"\n}\n");
    let red = call(&workshop, json!({})).await;
    assert!(red[0].content.starts_with("Command: cargo check --workspace --all-targets --message-format"), "{}", red[0].content);
    // The path as cargo prints it.
    let error = format!("src{}lib.rs:2:5: error", std::path::MAIN_SEPARATOR);
    assert!(named(&red, "Build diagnostics").content.contains(&error), "{red:#?}");

    let explained = call(&workshop, json!({"explain": "e0308"})).await;
    assert_eq!((explained.len(), explained[0].name.as_str()), (1, "Build"));
    assert!(explained[0].content.starts_with("Command: rustc --explain E0308\n") && explained[0].content.contains("Expected type"));
}

/// Needs bash and git too, as the script does.
#[tokio::test]
async fn the_gate_with_cargo() {
    if is_missing("bash") || is_missing("git") {
        return;
    }
    let workshop = Workshop::new().await;
    let git = knox_util::git::command(&workshop.dir()).args(["init", "-q"]).status().await.unwrap();
    assert!(git.success());
    workshop.write(".gitignore", "/target/\n");
    workshop.write("Cargo.toml", CARGO_TOML);
    workshop.write("src/lib.rs", &LIB.replace("a + b", "a - b"));
    let gate = async |args: Value| {
        let items = call(&workshop, args).await;
        let item = named(&items, RUST_GATE_MARKER);
        (item.description.clone(), item.content.clone(), items[0].content.clone())
    };

    // Without the script: the chain ends at the failing test, and has no result line of its own.
    let (verdict, text, _) = gate(json!({"action": "gate"})).await;
    assert!(verdict == "fail" && text.contains("inline cargo chain") && text.contains("gate_init") && !text.contains("PASSED"), "{text}");

    call(&workshop, json!({"action": "gate_init"})).await;
    let (verdict, text, log) = gate(json!({"action": "gate", "mode": "full"})).await;
    assert!(verdict == "fail" && text.contains("FAILED (full): test") && text.contains("Do not claim done"), "{text}\n{log}");
    let (verdict, _, log) = gate(json!({"action": "gate", "mode": "quick"})).await;
    assert_eq!(verdict, "pass", "{log}");
    workshop.write("src/lib.rs", LIB);
    let (verdict, text, log) = gate(json!({"action": "gate"})).await;
    assert!(verdict == "pass" && text.contains("PASSED (full)"), "{text}\n{log}");

    // Format and lints come before the tests.
    workshop.write("src/lib.rs", "pub fn   one( ) ->i32{1}\n");
    let (verdict, text, _) = gate(json!({"action": "gate", "mode": "quick"})).await;
    assert!(verdict == "fail" && text.contains("fmt"), "{text}");
    let (verdict, _, log) = gate(json!({"action": "gate", "mode": "quick", "extraArgs": "--fix"})).await;
    assert_eq!(verdict, "pass", "{log}");
    workshop.write("src/lib.rs", "pub fn f(v: &Vec<i32>) -> usize {\n    v.len()\n}\n");
    let (verdict, text, _) = gate(json!({"action": "gate", "mode": "quick"})).await;
    assert!(verdict == "fail" && text.contains("clippy"), "{text}");

    assert_eq!(call(&workshop, json!({"action": "gate", "extraArgs": "--install-hook"})).await[0].description, "refused");
    assert!(!workshop.dir().join(".git/hooks/pre-commit").exists());
}

#[tokio::test]
async fn node_tests() {
    if is_missing("node") || is_missing("npm") {
        return;
    }
    let workshop = Workshop::new().await;
    workshop.write("package.json", r#"{"scripts": {"test": "node --test"}}"#);
    let empty = call(&workshop, json!({"action": "test", "filter": "nothing-matches"})).await;
    let result = named(&empty, "Test results");
    assert!(result.description == "failing" && result.content.contains("0 tests ran — this is not a pass"), "{}", result.content);

    workshop.write("sum.js", "exports.sum = (a, b) => a - b;\n");
    workshop.write(
        "sum.test.js",
        "const test = require('node:test'); const assert = require('node:assert');\nconst { sum } = require('./sum');\n\
         test('adds', () => { assert.strictEqual(sum(2, 3), 5); });\ntest('zero', () => { assert.strictEqual(sum(0, 0), 0); });\n",
    );
    let red = call(&workshop, json!({"action": "test"})).await;
    let result = named(&red, "Test results");
    assert_eq!(result.description, "failing");
    for part in ["Test results (node:test): 1 passed, 1 failed", "- adds (", "sum.test.js:3)", "Do not delete, skip"] {
        assert!(result.content.contains(part), "{part}: {}", result.content);
    }
    let some = call(&workshop, json!({"action": "test", "filter": "zero"})).await;
    let result = named(&some, "Test results");
    assert!(result.description == "passing" && result.content.contains("1 passed, 0 failed"), "{}", result.content);
    workshop.write("sum.js", "exports.sum = (a, b) => a + b;\n");
    let green = call(&workshop, json!({"action": "test"})).await;
    assert!(named(&green, "Test results").content.contains("2 passed, 0 failed"));
}

/// What vitest 5.1 prints. Without `CI` it would wait for changes.
#[cfg(unix)]
const VITEST: &str = r#"#!/bin/sh
[ -n "$CI" ] || exit 7
echo "arguments: $*"
cat <<'END'

 RUN  v5.1.2 /tmp/knox-fixture/vt

 ❯ a.test.ts (2 tests | 1 failed) 9ms
   × adds 7ms

⎯⎯⎯⎯⎯⎯⎯ Failed Tests 1 ⎯⎯⎯⎯⎯⎯⎯

 FAIL  a.test.ts > adds
AssertionError: expected 2 to be 3 // Object.is equality

- Expected
+ Received

- 3
+ 2

 ❯ a.test.ts:2:34
      1| import { it, expect } from "vitest";
      2| it("adds", () => { expect(1 + 1).toBe(3); });
       |                                  ^
      3| it("ok", () => { expect(1).toBe(1); });
      4|

⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯⎯[1/1]⎯


 Test Files  1 failed (1)
      Tests  1 failed | 1 passed (2)
END
exit 1
"#;

/// The script of the project runs, here with a program that prints what vitest does.
#[cfg(unix)]
#[tokio::test]
async fn vitest_runs_once() {
    if is_missing("npm") {
        return;
    }
    let workshop = Workshop::new().await;
    workshop.write("package.json", r#"{"type": "module", "scripts": {"test": "vitest"}, "devDependencies": {"vitest": "*"}}"#);
    workshop.write("a.test.ts", "it(\"adds\", () => {});\n");
    workshop.write("node_modules/.bin/vitest", VITEST);
    let items = call(&workshop, json!({"action": "test", "target": "a.test.ts"})).await;
    let result = named(&items, "Test results");
    assert_eq!(result.description, "failing");
    for part in ["Test results (vitest): 1 passed, 1 failed", "adds (a.test.ts:2)"] {
        assert!(result.content.contains(part), "{part}: {}", result.content);
    }
    assert!(items.iter().any(|item| item.content.contains("arguments: a.test.ts")), "{items:#?}");
}

#[tokio::test]
async fn go_tests() {
    if is_missing("go") {
        return;
    }
    let workshop = Workshop::new().await;
    workshop.write("go.mod", "module ex\n\ngo 1.22\n");
    workshop.write("a.go", "package ex\n\nfunc Add(a, b int) int { return a - b }\n");
    workshop.write(
        "a_test.go",
        "package ex\n\nimport \"testing\"\n\nfunc TestAdd(t *testing.T) { if Add(2, 3) != 5 { t.Errorf(\"want 5\") } }\nfunc TestOk(t *testing.T) {}\n",
    );
    let red = call(&workshop, json!({"action": "test"})).await;
    let result = named(&red, "Test results");
    assert!(result.description == "failing" && result.content.contains("- TestAdd (a_test.go:5)"), "{}", result.content);
    let some = call(&workshop, json!({"action": "test", "filter": "TestOk"})).await;
    assert_eq!(named(&some, "Test results").description, "passing");
}

#[tokio::test]
async fn python_tests() {
    if is_missing("python3") {
        return;
    }
    let workshop = Workshop::new().await;
    workshop.write("setup.py", "");
    workshop.write("tests/__init__.py", "");
    workshop.write(
        "tests/test_a.py",
        "import unittest\nclass T(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(1 + 1, 3)\n    def test_ok(self):\n        self.assertTrue(True)\n",
    );
    let items = call(&workshop, json!({"action": "test"})).await;
    let result = named(&items, "Test results");
    assert_eq!(result.description, "failing");
    assert!(result.content.contains("Test results (unittest): 1 passed, 1 failed") && result.content.contains("test_add"), "{}", result.content);
}

/// `knox_config` tells by the files whether Edits asks (`permissions/builds.rs`), and this crate which command runs. They have to agree.
#[tokio::test]
async fn edits_asks_about_every_script_of_the_project() {
    use knox_config::permissions::{Permission, PermissionGate, ToolRequest};
    let (script, watching) = (r#"{"scripts":{"test":"node --test","lint":"eslint"}}"#, r#"{"scripts":{"test":"vitest"},"devDependencies":{"vitest":"3"}}"#);
    let mut scripts = std::collections::BTreeSet::new();
    for files in [
        &[("Cargo.toml", "")][..],
        &[("Cargo.toml", ""), ("Makefile", "")],
        &[("Cargo.toml", ""), ("Makefile", ""), ("Kconfig", "")],
        &[("Makefile", "")],
        &[("GNUmakefile", "")],
        &[("build.ninja", ""), ("package.json", script)],
        &[("compile_commands.json", "")],
        &[("go.mod", "")],
        &[("pom.xml", "")],
        &[("build.gradle", "")],
        &[("build.gradle.kts", ""), ("gradlew", "")],
        &[("package.json", script)],
        &[("package.json", script), ("tsconfig.json", ""), ("pnpm-lock.yaml", "")],
        &[("package.json", watching), ("yarn.lock", "")],
        &[("package.json", r#"{"scripts":{"typecheck":"tsc"}}"#), ("bun.lock", "")],
        &[("pyproject.toml", "[tool.pytest.ini_options]")],
        &[("setup.py", "")],
        &[("README.md", "")],
    ] {
        let workshop = Workshop::new().await;
        files.iter().for_each(|(name, text)| workshop.write(name, text));
        let cx = workshop.context();
        let dirs = cx.ide.workspace_dirs().await.unwrap();
        let gate = PermissionGate { mode: knox_types::PermissionMode::AcceptEdits, workspace_dirs: dirs.clone(), ..PermissionGate::default() };
        let is_cargo = |entries: &[String]| WorkspaceKind::detect(entries) == Some(WorkspaceKind::Cargo);
        let build = detect_build_command(&*cx.ide, is_cargo).await.unwrap().unwrap_or_else(|| "make".into());
        let runners = runners_in(&dirs[0], &*cx.ide).await;
        let test = pick_test_runner(&runners, "").map(|runner| test_command(runner, TestSelection::default()).0);
        for (args, command) in [(json!({}), Some(build)), (json!({"action": "test"}), test)] {
            let Some(command) = command else { continue };
            let command = command.trim_start_matches("CI=1 ");
            let is_script = re!(r"^(make|ninja|\./.*|(npm|pnpm|yarn|bun) (run |test).*)$").is_match(command);
            let decision = gate.decide(&ToolRequest { tool_name: tool_names::BUILD, args: Some(&args), recent_writes: &[] });
            assert_eq!(decision, if is_script { Permission::Ask } else { Permission::Allow }, "{files:?} {command}");
            if is_script {
                scripts.insert(command.to_string());
            }
        }
    }
    let expected = ["./gradlew -q classes", "make", "ninja", "npm run lint", "npm run typecheck", "npm test", "pnpm run test", "yarn test"];
    assert_eq!(scripts.iter().map(String::as_str).collect::<Vec<_>>(), expected);
}
