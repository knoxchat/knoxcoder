// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! How the tests of a project are run (`builtin_build action=test`, `testRunner.ts`): which runner it has, and a command
//! that runs once and never watches.

use super::cargo::cargo_action_command;
use crate::process::shell_quote;
use knox_util::js;
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TestRunnerKind {
    Cargo,
    Vitest,
    Jest,
    Mocha,
    NodeTest,
    /// The `test` script of package.json, with a framework that is not known.
    NodeScript,
    Pytest,
    Unittest,
    Go,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestRunner {
    pub kind: TestRunnerKind,
    /// For people and the model: `vitest (pnpm)`.
    pub label: String,
    /// Has to be on the PATH.
    pub binary: &'static str,
    /// The command without a target and a filter.
    base: String,
    /// Selects tests by name.
    filter_flag: Option<&'static str>,
    /// npm wants `--` in front of what is for the script.
    separator: Option<&'static str>,
}

/// What is known of the folder of a project.
#[derive(Clone, Copy, Debug, Default)]
pub struct ProjectFiles<'a> {
    /// Names in it.
    pub entries: &'a [String],
    pub package_json: Option<&'a str>,
    pub pyproject: Option<&'a str>,
    /// The text of requirements.txt.
    pub requirements: Option<&'a str>,
}

impl ProjectFiles<'_> {
    fn has(&self, names: &[&str]) -> bool {
        self.entries.iter().any(|entry| names.contains(&entry.as_str()))
    }
}

/// Makes runners print a plain log and leave.
const CI: &str = if cfg!(windows) { "" } else { "CI=1 " };
const PYTHON: &str = if cfg!(windows) { "python" } else { "python3" };

fn package_manager(files: &ProjectFiles, package: &Value) -> &'static str {
    let field = package["packageManager"].as_str().unwrap_or_default();
    let named = ["npm", "pnpm", "yarn", "bun"].into_iter().find(|name| field.strip_prefix(name).is_some_and(|rest| rest.starts_with('@')));
    named.unwrap_or(if files.has(&["pnpm-lock.yaml"]) {
        "pnpm"
    } else if files.has(&["yarn.lock"]) {
        "yarn"
    } else if files.has(&["bun.lockb", "bun.lock"]) {
        "bun"
    } else {
        "npm"
    })
}

fn framework_of_script(script: &str) -> Option<TestRunnerKind> {
    use TestRunnerKind::*;
    [(pattern!(r"\bvitest\b"), Vitest), (pattern!(r"\bjest\b"), Jest), (pattern!(r"\bmocha\b"), Mocha), (pattern!(r"\bnode\b[^&|;]*--test\b"), NodeTest)]
        .into_iter()
        .find(|(pattern, _)| pattern.is_match(script))
        .map(|(_, kind)| kind)
}

fn detect_node(files: &ProjectFiles) -> Option<TestRunner> {
    use TestRunnerKind::*;
    let package: Value = serde_json::from_str(files.package_json?).ok()?;
    let script = js::trim(package["scripts"]["test"].as_str().unwrap_or_default());
    // What `npm init` writes is not a test.
    let has_script = !script.is_empty() && !pattern!(r"(?i)no test specified").is_match(script);
    let depends_on = |name: &str| {
        let version = package["devDependencies"].get(name).or_else(|| package["dependencies"].get(name));
        version.and_then(Value::as_str).is_some_and(|version| !version.is_empty())
    };
    let installed = [("vitest", Vitest), ("jest", Jest), ("mocha", Mocha)];
    let framework =
        has_script.then(|| framework_of_script(script)).flatten().or_else(|| installed.into_iter().find(|(name, _)| depends_on(name)).map(|(_, kind)| kind));
    if !has_script && framework.is_none() {
        return None;
    }
    let manager = package_manager(files, &package);
    let name_and_flag = |kind| match kind {
        Jest => ("jest", "-t"),
        Mocha => ("mocha", "--grep"),
        NodeTest => ("node-test", "--test-name-pattern"),
        _ => ("vitest", "-t"),
    };

    if has_script && !pattern!(r"(?:^|\s)(?:--watch\b|--watchAll\b|-w\b)|\bwatch\b").is_match(script) {
        let (base, separator) = match manager {
            "pnpm" => ("pnpm run test", None),
            "yarn" => ("yarn test", None),
            "bun" => ("bun run test", None),
            _ => ("npm test", Some("--")),
        };
        return Some(TestRunner {
            kind: framework.unwrap_or(NodeScript),
            label: format!("{} ({manager})", framework.map_or("npm test script", |kind| name_and_flag(kind).0)),
            binary: manager,
            base: format!("{CI}{base}"),
            filter_flag: framework.map(|kind| name_and_flag(kind).1),
            separator,
        });
    }

    // There is no script, or it watches: call the runner itself.
    let kind = framework.unwrap_or(Vitest);
    let (name, filter_flag) = name_and_flag(kind);
    let (binary, exec) = match manager {
        "pnpm" => ("pnpm", "pnpm exec"),
        "yarn" => ("yarn", "yarn"),
        "bun" => ("bunx", "bunx"),
        _ => ("npx", "npx --no-install"),
    };
    let base = match kind {
        NodeTest => format!("{CI}node --test"),
        Jest => format!("{CI}{exec} jest --ci"),
        Mocha => format!("{CI}{exec} mocha"),
        _ => format!("{CI}{exec} vitest run"),
    };
    let (binary, manager) = if kind == NodeTest { ("node", "node") } else { (binary, manager) };
    Some(TestRunner { kind, label: format!("{name} ({manager})"), binary, base, filter_flag: Some(filter_flag), separator: None })
}

fn detect_python(files: &ProjectFiles) -> Option<TestRunner> {
    let is_test = |name: &String| (name.starts_with("test_") && name.ends_with(".py")) || name.ends_with("_test.py");
    let has_tests = files.has(&["tests", "test"]) || files.entries.iter().any(is_test);
    let uses_pytest = files.has(&["pytest.ini", "conftest.py"])
        || files.pyproject.is_some_and(|text| text.contains("pytest"))
        || files.requirements.is_some_and(|text| pattern!(r"(?m)^\s*pytest\b").is_match(text))
        || (has_tests && files.has(&["tox.ini", "setup.cfg"]));
    let runner = |kind, label: &str, binary, base| Some(TestRunner { kind, label: label.into(), binary, base, filter_flag: Some("-k"), separator: None });
    if uses_pytest {
        let (binary, prefix) = if files.has(&["uv.lock"]) {
            ("uv", "uv run".to_string())
        } else if files.has(&["poetry.lock"]) {
            ("poetry", "poetry run".to_string())
        } else {
            (PYTHON, format!("{PYTHON} -m"))
        };
        return runner(TestRunnerKind::Pytest, "pytest", binary, format!("{prefix} pytest -q --color=no"));
    }
    if has_tests { runner(TestRunnerKind::Unittest, "unittest", PYTHON, format!("{PYTHON} -m unittest")) } else { None }
}

/// The runners of a project, the best first. Cargo wins over Node: a Rust project may have a package.json for its tools.
pub fn detect_test_runners(files: ProjectFiles) -> Vec<TestRunner> {
    let plain = |kind, binary: &'static str, filter_flag| {
        let command = format!("{binary} test");
        TestRunner { kind, label: command.clone(), binary, base: command, filter_flag, separator: None }
    };
    let cargo = files.has(&["Cargo.toml"]).then(|| plain(TestRunnerKind::Cargo, "cargo", None));
    let go = files.has(&["go.mod"]).then(|| plain(TestRunnerKind::Go, "go", Some("-run")));
    [cargo, detect_node(&files), detect_python(&files), go].into_iter().flatten().collect()
}

/// The runner for the file or package that the model asked about; else the first.
pub fn pick_test_runner<'a>(runners: &'a [TestRunner], target: &str) -> Option<&'a TestRunner> {
    use TestRunnerKind::*;
    let target = js::trim(target).to_lowercase();
    let file = target.split("::").next().unwrap_or_default();
    let kinds: &[TestRunnerKind] = if file.ends_with(".rs") {
        &[Cargo]
    } else if pattern!(r"\.(?:[cm]?[jt]sx?|vue|svelte)$").is_match(file) {
        &[Vitest, Jest, Mocha, NodeTest, NodeScript]
    } else if file.ends_with(".py") {
        &[Pytest, Unittest]
    } else if file.ends_with(".go") || pattern!(r"^\.\/[\w./-]*$").is_match(file) {
        &[Go]
    } else {
        &[]
    };
    runners.iter().find(|runner| kinds.contains(&runner.kind)).or(runners.first())
}

/// What to test; empty text is not set.
#[derive(Clone, Copy, Debug, Default)]
pub struct TestSelection<'a> {
    /// A file, a folder, a package or the id of a test, as the runner names them.
    pub target: &'a str,
    /// Part of the name of the tests.
    pub filter: &'a str,
    pub extra_arguments: &'a str,
    /// Only cargo uses these two.
    pub jobs: Option<f64>,
    pub doc_tests: bool,
}

/// The command, and a note for the model when a part of the selection cannot be used.
pub fn test_command(runner: &TestRunner, selection: TestSelection) -> (String, Option<String>) {
    let [target, filter, extra] = [selection.target, selection.filter, selection.extra_arguments].map(js::trim);
    if runner.kind == TestRunnerKind::Cargo {
        let arguments = json!({"target": target, "extraArgs": extra, "jobs": selection.jobs, "docTests": selection.doc_tests});
        let command = cargo_action_command("test", &arguments).unwrap_or_else(|| runner.base.clone());
        if filter.is_empty() {
            return (command, None);
        }
        // The filter goes to the test program, after a `--` that may be there already.
        let separator = if pattern!(r"\s--\s").is_match(&format!("{command} ")) { "" } else { " --" };
        return (format!("{command}{separator} {}", shell_quote(filter)), None);
    }

    let mut arguments = Vec::new();
    let mut note = None;
    match runner.kind {
        _ if !target.is_empty() => arguments.push(shell_quote(target)),
        TestRunnerKind::Go => arguments.push("./...".into()),
        TestRunnerKind::Unittest => arguments.push("discover -v".into()),
        _ => {}
    }
    if !filter.is_empty() {
        match runner.filter_flag {
            Some(flag) => arguments.push(format!("{flag} {}", shell_quote(filter))),
            None => note = Some(format!("filter ignored: {} has no known name-filter flag; use target or extraArgs.", runner.label)),
        }
    }
    if !extra.is_empty() {
        arguments.push(extra.into());
    }
    if !arguments.is_empty() {
        arguments.splice(0..0, runner.separator.map(str::to_string));
    }
    arguments.insert(0, runner.base.clone());
    (arguments.join(" "), note)
}

#[cfg(test)]
mod tests {
    use super::TestRunnerKind::*;
    use super::*;

    fn detect(files: &[(&str, &str)]) -> Vec<TestRunner> {
        let entries: Vec<String> = files.iter().map(|(name, _)| name.to_string()).collect();
        let text = |name: &str| files.iter().find(|(file, _)| *file == name).map(|(_, text)| *text);
        detect_test_runners(ProjectFiles {
            entries: &entries,
            package_json: text("package.json"),
            pyproject: text("pyproject.toml"),
            requirements: text("requirements.txt"),
        })
    }

    fn first(files: &[(&str, &str)]) -> TestRunner {
        detect(files).remove(0)
    }

    fn command(runner: &TestRunner, target: &str, filter: &str) -> String {
        test_command(runner, TestSelection { target, filter, ..TestSelection::default() }).0
    }

    const VITEST: &str = r#"{"scripts":{"test":"vitest run"}}"#;

    #[test]
    fn node_projects_run_their_script_or_the_runner() {
        let npm = first(&[("package.json", VITEST)]);
        assert_eq!((npm.kind, npm.label.as_str(), npm.base), (Vitest, "vitest (npm)", format!("{CI}npm test")));
        // A script that watches is not used.
        let watching = r#"{"scripts":{"test":"vitest --watch"},"devDependencies":{"vitest":"^3"}}"#;
        assert_eq!(first(&[("package.json", watching), ("pnpm-lock.yaml", "")]).base, format!("{CI}pnpm exec vitest run"));

        for (package, kind, base) in [
            (r#"{"devDependencies":{"jest":"1"}}"#, Jest, "npx --no-install jest --ci"),
            (r#"{"scripts":{"test":"mocha"}}"#, Mocha, "npm test"),
            (r#"{"scripts":{"test":"node --test"}}"#, NodeTest, "npm test"),
            (r#"{"scripts":{"test":"node --test --watch"}}"#, NodeTest, "node --test"),
            (r#"{"scripts":{"test":"ava"}}"#, NodeScript, "npm test"),
            (r#"{"scripts":{"test":"vitest run"},"packageManager":"pnpm@9.0.0"}"#, Vitest, "pnpm run test"),
        ] {
            let runner = first(&[("package.json", package)]);
            assert_eq!((runner.kind, runner.base), (kind, format!("{CI}{base}")), "{package}");
        }
        for (lock, base) in [("yarn.lock", "yarn test"), ("bun.lock", "bun run test")] {
            assert_eq!(first(&[("package.json", VITEST), (lock, "")]).base, format!("{CI}{base}"));
        }
        assert_eq!(detect(&[("package.json", r#"{"scripts":{"test":"echo \"Error: no test specified\" && exit 1"}}"#)]), []);
        assert_eq!(detect(&[("package.json", "{nope")]), []);
    }

    #[test]
    fn python_projects_use_pytest_or_unittest() {
        assert_eq!(first(&[("pyproject.toml", "[tool.pytest.ini_options]\n")]).kind, Pytest);
        assert_eq!(first(&[("requirements.txt", "flask\r\npytest==8\r\n")]).kind, Pytest);
        assert_eq!(first(&[("tests", ""), ("setup.py", "")]).kind, Unittest);
        assert_eq!(first(&[("test_a.py", "")]).kind, Unittest);
        assert_eq!(first(&[("tests", ""), ("setup.cfg", "")]).kind, Pytest);
        let uv = first(&[("pytest.ini", ""), ("uv.lock", "")]);
        assert_eq!((uv.binary, uv.base.as_str()), ("uv", "uv run pytest -q --color=no"));
        assert_eq!(detect(&[("setup.py", "")]), []);
    }

    #[test]
    fn cargo_comes_first() {
        let kinds = |files| detect(files).iter().map(|runner| runner.kind).collect::<Vec<_>>();
        assert_eq!(kinds(&[("Cargo.toml", "")]), [Cargo]);
        assert_eq!(kinds(&[("go.mod", ""), ("Cargo.toml", ""), ("package.json", VITEST)]), [Cargo, Vitest, Go]);
        assert_eq!(kinds(&[("README.md", "")]), []);
    }

    #[test]
    fn the_target_picks_the_runner() {
        let all = detect(&[("Cargo.toml", ""), ("go.mod", ""), ("pyproject.toml", "[tool.pytest]"), ("package.json", VITEST)]);
        for (target, kind) in
            [("src/lib.rs", Cargo), ("src/a.test.ts", Vitest), ("tests/test_a.py::test_x", Pytest), ("pkg/a_test.go", Go), ("./pkg/...", Go), ("", Cargo)]
        {
            assert_eq!(pick_test_runner(&all, target).unwrap().kind, kind, "{target}");
        }
        // Without Go, `./x` says nothing.
        assert_eq!(pick_test_runner(&all[..1], "./pkg/x").unwrap().kind, Cargo);
        assert_eq!(pick_test_runner(&[], "x.ts"), None);
    }

    #[test]
    fn each_runner_has_its_way_to_select_tests() {
        let cargo = first(&[("Cargo.toml", "")]);
        assert_eq!(command(&cargo, "", ""), "cargo test --workspace");
        assert_eq!(command(&cargo, "mylib", "adds"), "cargo test -p mylib -- adds");
        let nocapture = TestSelection { filter: "adds", extra_arguments: "-- --nocapture", ..TestSelection::default() };
        assert_eq!(test_command(&cargo, nocapture).0, "cargo test --workspace -- --nocapture adds");

        let npm = first(&[("package.json", VITEST)]);
        assert_eq!(command(&npm, "src/a.test.ts", "adds"), format!("{CI}npm test -- src/a.test.ts -t adds"));
        assert_eq!(command(&npm, "", ""), format!("{CI}npm test"));
        let jest = first(&[("package.json", r#"{"devDependencies":{"jest":"1"}}"#)]);
        assert_eq!(command(&jest, "", "sum adds"), format!("{CI}npx --no-install jest --ci -t {}", shell_quote("sum adds")));

        let pytest = first(&[("pytest.ini", "")]);
        assert_eq!(command(&pytest, "tests/test_a.py", "add"), format!("{PYTHON} -m pytest -q --color=no tests/test_a.py -k add"));
        let unittest = first(&[("tests", ""), ("setup.py", "")]);
        assert_eq!(command(&unittest, "", ""), format!("{PYTHON} -m unittest discover -v"));
        assert_eq!(command(&unittest, "tests.test_a", ""), format!("{PYTHON} -m unittest tests.test_a"));
        let go = first(&[("go.mod", "")]);
        assert_eq!(command(&go, "", ""), "go test ./...");
        assert_eq!(command(&go, "./pkg", "TestAdd"), "go test ./pkg -run TestAdd");
        // It cannot get out of its argument.
        assert_eq!(command(&go, "", "x; rm -rf /"), format!("go test ./... -run {}", shell_quote("x; rm -rf /")));
    }

    #[test]
    fn a_filter_that_cannot_be_used_is_noted() {
        let ava = first(&[("package.json", r#"{"scripts":{"test":"ava"}}"#)]);
        let (command, note) = test_command(&ava, TestSelection { filter: "x", ..TestSelection::default() });
        assert_eq!(command, format!("{CI}npm test"));
        assert!(note.unwrap().starts_with("filter ignored: npm test script (npm) has no"));
    }
}
