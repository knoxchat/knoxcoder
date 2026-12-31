// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which command checks a workspace after an edit (K-034, `core/tools/build/oracleDetect.ts`). `knox_shell` detects C,
//! make and QEMU trees itself; this is the rest, which the settings use too.

use crate::js;
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

/// What is known of the root folder.
#[derive(Clone, Copy, Debug, Default)]
pub struct Probe<'a> {
    /// Names in it.
    pub entries: &'a [String],
    /// The text of package.json.
    pub package_json: Option<&'a str>,
    /// The text of pyproject.toml.
    pub pyproject: Option<&'a str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ecosystem {
    Node,
    Python,
    Go,
    Rust,
    Java,
    Dotnet,
    Zig,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choice {
    pub ecosystem: Ecosystem,
    pub command: &'static str,
    /// The file or setting that decided it.
    pub reason: &'static str,
}

/// `detectOracleCommand`.
pub fn detect(probe: Probe) -> Option<Choice> {
    use Ecosystem::*;
    let has = |name: &str| probe.entries.iter().any(|entry| entry == name);
    let choice = |ecosystem, command, reason| Some(Choice { ecosystem, command, reason });

    if has("Cargo.toml") {
        return choice(Rust, "cargo check --workspace", "Cargo.toml");
    }
    if has("go.mod") {
        return choice(Go, "go vet ./...", "go.mod");
    }
    if has("pom.xml") {
        return choice(Java, "mvn -q -DskipTests compile", "pom.xml");
    }
    if has("build.gradle") || has("build.gradle.kts") {
        let wrapper = has("gradlew") || has("gradlew.bat");
        return choice(Java, if wrapper { "./gradlew -q classes" } else { "gradle -q classes" }, "Gradle");
    }
    if has("build.zig") {
        return choice(Zig, "zig build", "build.zig");
    }
    if probe.entries.iter().any(|name| name.ends_with(".csproj") || name.ends_with(".sln")) {
        return choice(Dotnet, "dotnet build --nologo -v q", ".NET project");
    }
    if has("package.json") {
        let package: Value = serde_json::from_str(probe.package_json.unwrap_or("{}")).unwrap_or_default();
        let script = |name: &str| package["scripts"][name].as_str().is_some_and(|script| !script.is_empty());
        if script("typecheck") {
            return choice(Node, "npm run typecheck", "package.json typecheck script");
        }
        if has("tsconfig.json") {
            return choice(Node, "npx tsc --noEmit", "tsconfig.json");
        }
        return if script("lint") { choice(Node, "npm run lint", "package.json lint script") } else { None };
    }
    if ["pyproject.toml", "setup.py", "setup.cfg", "pytest.ini", "tox.ini"].into_iter().any(has) {
        static PYTEST: LazyLock<Regex> = LazyLock::new(|| js::regex(r"\[tool\.pytest\b"));
        static RUFF: LazyLock<Regex> = LazyLock::new(|| js::regex(r"\[tool\.ruff\b"));
        let pyproject = probe.pyproject.unwrap_or_default();
        if has("pytest.ini") || has("tests") || PYTEST.is_match(pyproject) {
            return choice(Python, "python -m pytest -x -q", "pytest config or tests/");
        }
        if has("ruff.toml") || RUFF.is_match(pyproject) {
            return choice(Python, "ruff check .", "ruff config");
        }
        return choice(Python, "python -m compileall -q .", "python project");
    }
    None
}

/// `scopeOracleCommand`: a command that [`detect`] chose, for the package of the edited file. Any other command is the
/// user's own and stays as it is.
pub fn scope(command: &str, file: Option<&str>) -> String {
    let file = file.unwrap_or_default().replace('\\', "/");
    let file = file.strip_prefix("./").unwrap_or(&file);
    let safe = |c: char| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c);
    if file.is_empty() || file.starts_with('/') || file.split('/').any(|part| part == "..") || !file.chars().all(safe) {
        return command.to_string();
    }
    let (dir, name) = file.rsplit_once('/').unwrap_or(("", file));
    let stem = name.strip_suffix(".py");
    match command {
        "go vet ./..." if name.ends_with(".go") && dir.is_empty() => "go vet .".into(),
        "go vet ./..." if name.ends_with(".go") => format!("go vet ./{dir}/"),
        "python -m pytest -x -q" if stem.is_some_and(|stem| stem.starts_with("test_") || stem.ends_with("_test")) => format!("{command} {file}"),
        "ruff check ." if stem.is_some() => format!("ruff check {file}"),
        _ => command.to_string(),
    }
}

/// The result line when the runner gives no exit code.
pub fn summary_line(command: &str, errors: usize) -> String {
    match errors {
        0 => format!("oracle: {command} -> pass"),
        1 => format!("oracle: {command} -> fail (1 error)"),
        _ => format!("oracle: {command} -> fail ({errors} errors)"),
    }
}

/// `oracle: <command> -> pass|fail (exit N)`, which the agent and the interface read.
pub fn result_line(command: &str, exit_code: Option<i32>) -> String {
    let status = if exit_code == Some(0) { "pass" } else { "fail" };
    let exit = exit_code.map(|code| format!(" (exit {code})")).unwrap_or_default();
    format!("oracle: {command} -> {status}{exit}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(entries: &[&str], package_json: Option<&str>, pyproject: Option<&str>) -> Option<&'static str> {
        let entries: Vec<String> = entries.iter().map(ToString::to_string).collect();
        detect(Probe { entries: &entries, package_json, pyproject }).map(|choice| choice.command)
    }

    #[test]
    fn each_ecosystem_has_its_command() {
        let typecheck = r#"{"scripts":{"typecheck":"tsc"}}"#;
        assert_eq!(command(&["package.json", "tsconfig.json"], Some(typecheck), None), Some("npm run typecheck"));
        assert_eq!(command(&["package.json", "tsconfig.json"], Some("{}"), None), Some("npx tsc --noEmit"));
        assert_eq!(command(&["package.json"], Some(r#"{"scripts":{"lint":"eslint ."}}"#), None), Some("npm run lint"));
        assert_eq!(command(&["package.json"], Some("not json"), None), None);

        assert_eq!(command(&["pyproject.toml", "tests"], None, None), Some("python -m pytest -x -q"));
        assert_eq!(command(&["pyproject.toml"], None, Some("[tool.ruff]\nline-length=100")), Some("ruff check ."));
        assert_eq!(command(&["setup.py"], None, None), Some("python -m compileall -q ."));

        for (entries, expected) in [
            (&["go.mod", "main.go"][..], Some("go vet ./...")),
            (&["Cargo.toml"], Some("cargo check --workspace")),
            (&["pom.xml"], Some("mvn -q -DskipTests compile")),
            (&["build.gradle", "gradlew"], Some("./gradlew -q classes")),
            (&["build.gradle.kts"], Some("gradle -q classes")),
            (&["build.zig"], Some("zig build")),
            (&["App.csproj"], Some("dotnet build --nologo -v q")),
            (&["README.md"], None),
        ] {
            assert_eq!(command(entries, None, None), expected, "{entries:?}");
        }
    }

    #[test]
    fn a_detected_command_is_narrowed_to_the_edited_file() {
        for (command, file, expected) in [
            ("go vet ./...", "pkg\\a\\x.go", "go vet ./pkg/a/"),
            ("go vet ./...", "./main.go", "go vet ."),
            ("python -m pytest -x -q", "tests/test_a.py", "python -m pytest -x -q tests/test_a.py"),
            ("python -m pytest -x -q", "src/a.py", "python -m pytest -x -q"),
            ("ruff check .", "src/a.py", "ruff check src/a.py"),
            ("ruff check .", "src/a b.py", "ruff check ."),
            ("ruff check .", "../a.py", "ruff check ."),
            ("ruff check .", "/abs/a.py", "ruff check ."),
            ("make lint", "src/a.py", "make lint"),
        ] {
            assert_eq!(scope(command, Some(file)), expected, "{file}");
        }
        assert_eq!(scope("ruff check .", None), "ruff check .");
    }

    #[test]
    fn a_result_is_one_line() {
        assert_eq!(result_line("go vet ./...", Some(0)), "oracle: go vet ./... -> pass (exit 0)");
        assert_eq!(result_line("pytest", Some(1)), "oracle: pytest -> fail (exit 1)");
        assert_eq!(result_line("x", None), "oracle: x -> fail");
        assert_eq!((summary_line("x", 0), summary_line("x", 1)), ("oracle: x -> pass".into(), "oracle: x -> fail (1 error)".into()));
        assert_eq!(summary_line("x", 2), "oracle: x -> fail (2 errors)");
    }
}
