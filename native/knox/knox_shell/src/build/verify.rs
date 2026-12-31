// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The build that checks an edit (HL-07, RL-03, `verifyCommand.ts`): which command it is, what it must never do, and
//! when to stop repeating it.

use super::cargo::{
    CARGO_CHECK_COMMAND, cargo_package_arguments, cargo_package_of, ensure_cargo_json, error_count, extra_arguments, is_cargo_check_command, is_cargo_command,
    is_cargo_red, is_rust_related_path, jobs_flag, miri_reminder, stages_after_check, text_argument, words,
};
use super::diagnostics::{diagnostic_signature, parse_build_output};
use anyhow::Result;
use knox_types::{ContextItem, Ide, VerifyMode};
use knox_util::{js, oracle, uri};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};

pub const DEFAULT_VERIFY_MAX_ITERATIONS: u32 = 8;

/// Tools whose edits are checked.
pub const POST_EDIT_VERIFY_TOOL_NAMES: [&str; 7] = [
    "builtin_create_new_file",
    "builtin_edit_file",
    "builtin_write_file",
    "builtin_delete_file",
    "builtin_apply_patch",
    "composite_smart_edit",
    "builtin_generate_tests",
];

pub fn should_verify_tool(name: &str) -> bool {
    POST_EDIT_VERIFY_TOOL_NAMES.contains(&name)
}

/// A command that is set is the check, also when the setting says `diagnostics`.
pub fn resolve_verify_mode(mode: Option<VerifyMode>, command: &str) -> VerifyMode {
    let has_command = !js::trim(command).is_empty();
    match mode {
        Some(VerifyMode::Off) => VerifyMode::Off,
        Some(VerifyMode::Command) => VerifyMode::Command,
        _ if has_command => VerifyMode::Command,
        _ => VerifyMode::Diagnostics,
    }
}

/// 0 is not set.
pub fn resolve_verify_max_iterations(iterations: u32) -> u32 {
    if iterations == 0 { DEFAULT_VERIFY_MAX_ITERATIONS } else { iterations.min(20) }
}

/// Why `builtin_build` refuses a command: it cleans, publishes or loops.
pub fn destructive_build_reason(command: &str) -> Option<String> {
    if let Some(cargo) = pattern!(r"(?i)(?:^|[\s;|&])cargo(?:\s+\+\S+)?\s+(clean|publish|login|yank)\b").captures(command) {
        return Some(format!(
            "builtin_build will not run cargo {}. Use the terminal tool only if the user explicitly asked. Never cargo publish / login / yank from this tool.",
            &cargo[1]
        ));
    }
    if pattern!(r"(?i)\b(mrproper|distclean|clean)\b").is_match(command) {
        return Some("builtin_build will not run make clean / mrproper / distclean. Use the terminal tool only if the user explicitly asked to clean.".into());
    }
    let loops = pattern!(r"(?i)\bcargo(?:\s+\+\S+)?\s+fix\b").is_match(command) && pattern!(r"(?i)--broken-code\b").is_match(command);
    loops.then(|| {
        "builtin_build will not run cargo fix --broken-code (infinite rustfix loops). Apply rustc Suggested fix: stanzas with builtin_edit_file instead.".into()
    })
}

/// The command of a `builtin_build` call: its own `command`, or `detected` with its jobs, target and environment.
pub fn build_command(arguments: &Value, detected: &str) -> String {
    let command = text_argument(arguments, "command");
    if !command.is_empty() {
        return ensure_cargo_json(command);
    }
    let (jobs, target, extra) = (jobs_flag(arguments), text_argument(arguments, "target"), extra_arguments(arguments));
    if is_cargo_command(detected) {
        let is_path = target.contains('/') || target.to_lowercase().ends_with(".rs");
        let package = is_path.then(|| cargo_package_of(target)).flatten();
        let package = cargo_package_arguments(package.as_deref().unwrap_or(target));
        return ensure_cargo_json(&words(&[detected, &jobs, &package, extra]));
    }
    let variables = ["ARCH", "CROSS_COMPILE"].map(|name| match text_argument(&arguments["env"], name) {
        "" => String::new(),
        value => format!("{name}={value}"),
    });
    words(&[&variables[0], &variables[1], detected, &jobs, target, extra])
}

/// `detectBuildCommand`: the build of the first workspace folder that has one. `is_cargo_workspace` decides from the
/// names in a folder (`detect_workspace_kind` of `knox_config`): a kernel tree with a Cargo.toml is built with make.
pub async fn detect_build_command(ide: &dyn Ide, is_cargo_workspace: fn(&[String]) -> bool) -> Result<Option<String>> {
    for root in ide.workspace_dirs().await? {
        if let Some(command) = detect_in(ide, &root, is_cargo_workspace).await {
            return Ok(Some(command));
        }
    }
    Ok(None)
}

async fn detect_in(ide: &dyn Ide, root: &str, is_cargo_workspace: fn(&[String]) -> bool) -> Option<String> {
    const MANIFESTS: [(&str, &str); 6] = [
        ("Makefile", "make"),
        ("GNUmakefile", "make"),
        ("makefile", "make"),
        ("build.ninja", "ninja"),
        ("compile_commands.json", "make"),
        ("Cargo.toml", CARGO_CHECK_COMMAND),
    ];
    // A folder that cannot be listed may still have a file that is found.
    let entries: Option<Vec<String>> = ide.list_dir(root).await.ok().map(|entries| entries.into_iter().map(|(name, _)| name).collect());
    if entries.as_deref().is_some_and(is_cargo_workspace) {
        return Some(CARGO_CHECK_COMMAND.into());
    }
    for (file, command) in MANIFESTS {
        if let Ok(uri) = uri::join(root, &[file])
            && ide.file_exists(&uri).await.unwrap_or(false)
        {
            return Some(command.into());
        }
    }
    let entries = entries?;
    let mut texts = [None, None];
    for (text, file) in texts.iter_mut().zip(["package.json", "pyproject.toml"]) {
        if entries.iter().any(|entry| entry == file)
            && let Ok(uri) = uri::join(root, &[file])
        {
            *text = ide.read_file(&uri).await.ok();
        }
    }
    let probe = oracle::Probe { entries: &entries, package_json: texts[0].as_deref(), pyproject: texts[1].as_deref() };
    oracle::detect(probe).map(|choice| choice.command.into())
}

fn log_of(items: &[ContextItem]) -> String {
    items.iter().map(|item| item.content.as_str()).collect::<Vec<_>>().join("\n")
}

/// The exit code in the lines that the terminal tool writes above the output.
fn exit_code(log: &str) -> Option<i32> {
    pattern!(r"(?m)^Exit: (\d+)$").captures(log)?[1].parse().ok()
}

/// Whether the command checked nothing: the shell does not find it or may not run it (9009 is cmd's), or pytest found no test.
fn did_not_run(command: &str, exit: i32) -> bool {
    matches!(exit, 126 | 127 | 9009) || (exit == 5 && command.contains("pytest"))
}

/// The items of a build, with one more that has its errors.
pub fn attach_build_diagnostics(mut items: Vec<ContextItem>) -> Vec<ContextItem> {
    let output = parse_build_output(&log_of(&items)).distinct();
    let description = match output.errors().count() {
        0 => "clean".to_string(),
        errors => format!("{errors} error(s)"),
    };
    items.push(ContextItem::new("Build diagnostics", description, output.text()));
    items
}

/// Counts how often a build failed in the same way.
#[derive(Clone, Debug)]
pub struct BuildErrorCircuit {
    last: String,
    count: u32,
    max: u32,
}

impl BuildErrorCircuit {
    pub fn new(max: u32) -> Self {
        Self { last: String::new(), count: 0, max }
    }

    /// How often the last failure was seen.
    pub fn repeats(&self) -> u32 {
        self.count
    }

    pub fn is_open(&self) -> bool {
        self.count >= self.max
    }

    /// Takes a [`diagnostic_signature`]; true when it was one time too many.
    pub fn observe(&mut self, signature: &str) -> bool {
        if signature == "ok" {
            self.count = 0;
        } else if signature == self.last {
            self.count += 1;
        } else {
            self.count = 1;
        }
        signature.clone_into(&mut self.last);
        self.is_open()
    }
}

/// One edit to check.
#[derive(Clone, Copy, Debug, Default)]
pub struct PostEditCheck<'a> {
    pub tool_name: &'a str,
    pub command: &'a str,
    /// Equal failures before the check pauses; 0 is the default.
    pub max_iterations: u32,
    /// Failures are counted for this key, the session and the command; empty: for the command.
    pub circuit_key: &'a str,
    /// The edited file.
    pub file: Option<&'a str>,
    /// The edit added or changed `unsafe`.
    pub unsafe_touched: bool,
    /// A library (RL-47): clippy also denies `unwrap` ([`is_rust_library`](super::cargo::is_rust_library)).
    pub is_library: bool,
    /// Only the command itself, without fmt and clippy after a green cargo check.
    pub only_command: bool,
}

/// Checks edits with a build. It never asks a model to fix anything: the agent sees the errors with the result of its
/// tool.
#[derive(Default)]
pub struct BuildVerifier {
    circuits: Mutex<HashMap<String, BuildErrorCircuit>>,
}

impl BuildVerifier {
    /// The one of this process.
    pub fn global() -> &'static Self {
        static VERIFIER: LazyLock<BuildVerifier> = LazyLock::new(BuildVerifier::default);
        &VERIFIER
    }

    /// Forgets all failures.
    pub fn reset(&self) {
        self.circuits.lock().unwrap_or_else(PoisonError::into_inner).clear();
    }

    fn with_circuit<T>(&self, key: &str, max: u32, work: impl FnOnce(&mut BuildErrorCircuit) -> T) -> T {
        let mut circuits = self.circuits.lock().unwrap_or_else(PoisonError::into_inner);
        work(circuits.entry(key.to_string()).or_insert_with(|| BuildErrorCircuit::new(max)))
    }

    /// `runPostEditBuildVerify`: runs the check through `run` and returns its items; none when it says nothing about the
    /// edit.
    pub async fn check_edit<F>(&self, check: PostEditCheck<'_>, run: impl Fn(String) -> F) -> Result<Vec<ContextItem>>
    where
        F: Future<Output = Result<Vec<ContextItem>>>,
    {
        let command = ensure_cargo_json(js::trim(check.command));
        if !should_verify_tool(check.tool_name) || command.is_empty() {
            return Ok(Vec::new());
        }
        if let Some(reason) = destructive_build_reason(&command) {
            return Ok(vec![ContextItem::new("Build verification", "refused", reason)]);
        }
        // Cargo has nothing to say about HTML, scripts or documents.
        if is_cargo_command(&command) && check.file.is_some_and(|file| !is_rust_related_path(file)) {
            return Ok(Vec::new());
        }
        let paused = |repeats: u32| {
            let text = format!(
                "Skipped auto-build ({command}): identical compiler error signature {repeats} time(s). Stop retrying the same patch; inspect the last diagnostics."
            );
            ContextItem::new("Build verification", "circuit breaker", text)
        };
        let key = if check.circuit_key.is_empty() { &command } else { check.circuit_key };
        let max = resolve_verify_max_iterations(check.max_iterations);
        if let Some(repeats) = self.with_circuit(key, max, |circuit| circuit.is_open().then(|| circuit.repeats())) {
            return Ok(vec![paused(repeats)]);
        }

        let scoped = oracle::scope(&command, check.file);
        let output = run(scoped.clone()).await?;
        let log = log_of(&output);
        let mut signature = diagnostic_signature(&log);
        let mut items = attach_build_diagnostics(output);
        // It took longer than the terminal tool waits. 2.x called this a pass, too, and started the next stage beside it.
        if signature == "ok" && pattern!(r"(?m)^Status: running$").is_match(&log) {
            items.push(ContextItem::new("Oracle", "not finished", format!("oracle: {scoped} -> not finished")));
            return Ok(items);
        }
        // A failure that names no error is one, too. 2.x called it a pass.
        let failed = exit_code(&log).filter(|exit| *exit != 0 && signature == "ok");
        if let Some(exit) = failed {
            signature = format!("exit {exit}");
        }
        items.push(match failed {
            Some(exit) if did_not_run(&scoped, exit) => ContextItem::new("Oracle", "not run", format!("oracle: {scoped} -> not run (exit {exit})")),
            Some(exit) => ContextItem::new("Oracle", "fail", oracle::result_line(&scoped, Some(exit))),
            None => ContextItem::new("Oracle", if signature == "ok" { "pass" } else { "fail" }, oracle::summary_line(&scoped, error_count(&log))),
        });
        if let Some(repeats) = self.with_circuit(key, max, |circuit| circuit.observe(&signature).then(|| circuit.repeats())) {
            items.push(paused(repeats));
        }
        if !check.only_command && signature == "ok" && is_cargo_check_command(&command) && !is_cargo_red(&log) {
            for stage in stages_after_check(check.file, check.is_library) {
                let output = run(stage).await?;
                let log = log_of(&output);
                items.extend(attach_build_diagnostics(output));
                if is_cargo_red(&log) || diagnostic_signature(&log) != "ok" {
                    break;
                }
            }
        }
        if check.unsafe_touched {
            items.push(miri_reminder(check.file));
        }
        Ok(items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::cargo::CARGO_JSON_MESSAGE_FORMAT;
    use knox_util::fs_ide::FileSystemIde;
    use knox_util::testing::TempDir;
    use serde_json::json;

    #[test]
    fn a_build_call_becomes_a_command() {
        let kernel = json!({"jobs": 8, "target": "net/ipv4/", "env": {"ARCH": "x86_64", "CROSS_COMPILE": "x86_64-linux-gnu-"}});
        for (arguments, detected, command) in [
            (kernel, "make", "ARCH=x86_64 CROSS_COMPILE=x86_64-linux-gnu- make -j8 net/ipv4/".to_string()),
            (json!({"command": "ninja -C build"}), "make", "ninja -C build".into()),
            (json!({"command": "cargo check"}), "make", format!("cargo check {CARGO_JSON_MESSAGE_FORMAT}")),
            (
                json!({"jobs": 8, "target": "mini-rust", "extraArgs": "--features foo"}),
                CARGO_CHECK_COMMAND,
                format!("{CARGO_CHECK_COMMAND} -j8 -p mini-rust --features foo {CARGO_JSON_MESSAGE_FORMAT}"),
            ),
            (json!({"target": "crates/foo/src/lib.rs"}), CARGO_CHECK_COMMAND, format!("{CARGO_CHECK_COMMAND} -p foo {CARGO_JSON_MESSAGE_FORMAT}")),
            (json!({"jobs": 1000}), "make", "make -j256".into()),
            (json!(null), "make", "make".into()),
        ] {
            assert_eq!(build_command(&arguments, detected), command);
        }
    }

    #[test]
    fn destructive_commands_are_refused() {
        for (command, word) in [
            ("make clean", "clean"),
            ("make mrproper", "mrproper"),
            ("cargo clean", "cargo clean"),
            ("cargo publish --allow-dirty", "publish"),
            ("cargo +nightly login", "login"),
            ("cargo yank -p foo --version 1.0.0", "yank"),
            ("cargo fix --allow-dirty --broken-code", "broken-code"),
        ] {
            assert!(destructive_build_reason(command).is_some_and(|reason| reason.contains(word)), "{command}");
        }
        for command in ["make -j8 net/ipv4/", "cargo check --workspace", "cargo fix --allow-dirty"] {
            assert_eq!(destructive_build_reason(command), None);
        }
    }

    #[test]
    fn a_command_that_is_set_is_the_check() {
        use VerifyMode::*;
        for (mode, command, resolved) in [
            (None, "make -j8", Command),
            (Some(Diagnostics), "make", Command),
            (Some(Diagnostics), " ", Diagnostics),
            (Some(Off), "make", Off),
            (None, "", Diagnostics),
        ] {
            assert_eq!(resolve_verify_mode(mode, command), resolved);
        }
        assert_eq!([0, 5, 99].map(resolve_verify_max_iterations), [8, 5, 20]);
    }

    /// As `knox_config` decides it, for the trees of this test.
    fn is_cargo_workspace(names: &[String]) -> bool {
        let has = |name: &str| names.iter().any(|entry| entry == name);
        has("Cargo.toml") && !has("Kconfig")
    }

    #[tokio::test]
    async fn the_build_of_a_workspace_is_detected() {
        for (files, command) in [
            (&["Makefile", "build.ninja"][..], Some("make")),
            (&["build.ninja"], Some("ninja")),
            (&["Cargo.toml"], Some(CARGO_CHECK_COMMAND)),
            (&["Cargo.toml", "Makefile"], Some(CARGO_CHECK_COMMAND)),
            (&["Kconfig", "Makefile", "arch", "Cargo.toml"], Some("make")),
            (&["package.json", "tsconfig.json"], Some("npx tsc --noEmit")),
            (&["go.mod"], Some("go vet ./...")),
            (&["README.md"], None),
        ] {
            let dir = TempDir::new("detect-build");
            for file in files {
                std::fs::write(dir.path().join(file), "{}").unwrap();
            }
            let ide = FileSystemIde::new(uri::from_path(dir.path()));
            assert_eq!(detect_build_command(&ide, is_cargo_workspace).await.unwrap().as_deref(), command, "{files:?}");
        }
    }

    #[test]
    fn equal_failures_open_the_circuit() {
        let mut circuit = BuildErrorCircuit::new(2);
        assert!(!circuit.observe("err:a"));
        assert!(circuit.observe("err:a") && circuit.is_open());
        assert!(!circuit.observe("err:b"));
        assert!(!circuit.observe("ok") && !circuit.is_open());
    }

    /// The commands a check runs, each with the same output, and its items.
    async fn check(verifier: &BuildVerifier, check: PostEditCheck<'_>, output: &str) -> (Vec<String>, Vec<ContextItem>) {
        let ran = Mutex::new(Vec::new());
        let items = verifier.check_edit(check, |command| {
            ran.lock().unwrap().push(command);
            async { Ok(vec![ContextItem::new("Build", "", output)]) }
        });
        let items = items.await.unwrap();
        (ran.into_inner().unwrap(), items)
    }

    fn edit<'a>(command: &'a str, file: Option<&'a str>) -> PostEditCheck<'a> {
        PostEditCheck { tool_name: "builtin_edit_file", command, file, ..PostEditCheck::default() }
    }

    #[tokio::test]
    async fn the_errors_follow_the_edit() {
        let output = "Command: make\nExit: 1\nsrc/foo.c:2:3: error: implicit declaration of function 'bar'\n";
        let (ran, items) = check(&BuildVerifier::default(), edit("make", None), output).await;
        assert_eq!(ran, ["make"]);
        let named: Vec<(&str, &str)> = items.iter().map(|item| (item.name.as_str(), item.description.as_str())).collect();
        assert_eq!(named, [("Build", ""), ("Build diagnostics", "1 error(s)"), ("Oracle", "fail")]);
        assert!(items[1].content.contains("src/foo.c:2:3"));
        assert_eq!(items[2].content, "oracle: make -> fail (1 error)");
        assert_eq!(attach_build_diagnostics(vec![ContextItem::new("Build", "ok", "Exit: 0\n  CC foo.o\n")])[1].description, "clean");
    }

    #[tokio::test]
    async fn only_a_build_that_ran_to_its_end_passes() {
        for (command, output, description, line) in [
            ("make", "Status: exited\nExit: 0\n", "pass", "oracle: make -> pass"),
            ("make", "Status: exited\nExit: 2\nmake: *** No rule to make target", "fail", "oracle: make -> fail (exit 2)"),
            ("make", "Status: exited\nExit: 127\n/bin/sh: make: not found", "not run", "oracle: make -> not run (exit 127)"),
            ("python -m pytest -x -q", "Exit: 5\nno tests ran in 0.01s", "not run", "oracle: python -m pytest -x -q -> not run (exit 5)"),
            ("make", "Status: running\nJob: sh_1\n--- last 80 lines ---\n  CC a.o", "not finished", "oracle: make -> not finished"),
        ] {
            let (_, items) = check(&BuildVerifier::default(), edit(command, None), output).await;
            let oracle = items.last().unwrap();
            assert_eq!((oracle.name.as_str(), oracle.description.as_str(), oracle.content.as_str()), ("Oracle", description, line));
        }
        // Nothing starts beside a cargo that still runs or was not found, and what is never found is not started for ever.
        for output in ["Status: running\n", "Exit: 127\n"] {
            assert_eq!(check(&BuildVerifier::default(), edit(CARGO_CHECK_COMMAND, None), output).await.0.len(), 1);
        }
        let verifier = BuildVerifier::default();
        let options = PostEditCheck { max_iterations: 2, ..edit("make", None) };
        let mut runs = Vec::new();
        for _ in 0..3 {
            runs.push(check(&verifier, options, "Exit: 127\n").await.0.len());
        }
        assert_eq!(runs, [1, 1, 0]);
    }

    #[tokio::test]
    async fn equal_failures_pause_the_check() {
        let verifier = BuildVerifier::default();
        let options = PostEditCheck { max_iterations: 2, circuit_key: "session", ..edit("make", None) };
        let mut last = Vec::new();
        for runs in [1, 1, 0] {
            let (ran, items) = check(&verifier, options, "src/foo.c:1:1: error: boom\n").await;
            assert_eq!(ran.len(), runs);
            last = items;
        }
        assert_eq!((last.len(), last[0].description.as_str()), (1, "circuit breaker"));
        verifier.reset();
        assert_eq!(check(&verifier, options, "").await.0.len(), 1);
    }

    #[tokio::test]
    async fn a_green_cargo_check_is_followed_by_fmt_and_clippy() {
        let json_check = format!("{CARGO_CHECK_COMMAND} {CARGO_JSON_MESSAGE_FORMAT}");
        for file in ["src/main.rs", "crates/foo/src/lib.rs", "Cargo.toml", "cli/Cargo.toml", "build.rs"] {
            let (ran, _) = check(&BuildVerifier::default(), edit(CARGO_CHECK_COMMAND, Some(file)), "Exit: 0\n").await;
            assert_eq!((ran.len(), &ran[0], ran[1].as_str()), (3, &json_check, "cargo fmt --check"), "{file}");
            assert_eq!(ran[2].contains("-p foo"), file.contains("foo"));
        }
        // Not when it is red, and clippy not when fmt is.
        let red = "Command: cargo check\nExit: 1\nerror[E0425]: cannot find value `foo`\n --> src/lib.rs:2:5\n";
        assert_eq!(check(&BuildVerifier::default(), edit(CARGO_CHECK_COMMAND, None), red).await.0, [json_check]);

        let verifier = BuildVerifier::default();
        let options = PostEditCheck { is_library: true, ..edit(CARGO_CHECK_COMMAND, Some("crates/foo/src/lib.rs")) };
        let clippy_error = "Exit: 1\nerror: used `unwrap()` on a `Result` value\n --> crates/foo/src/lib.rs:3:5\n  = note: `#[deny(clippy::unwrap_used)]`";
        let run = |command: String| async move { Ok(vec![ContextItem::new("Build", "", if command.contains("clippy") { clippy_error } else { "Exit: 0\n" })]) };
        let items = verifier.check_edit(options, run).await.unwrap();
        assert!(items.last().unwrap().content.contains("clippy::unwrap_used") || items.last().unwrap().content.contains("unwrap()"));
    }

    #[tokio::test]
    async fn an_edit_that_the_build_does_not_see_is_not_checked() {
        let verifier = BuildVerifier::default();
        for file in ["index.html", "styles.css", "script.js", "README.md", "web/app.tsx"] {
            assert_eq!(check(&verifier, edit(CARGO_CHECK_COMMAND, Some(file)), "").await, (vec![], vec![]), "{file}");
        }
        let read = PostEditCheck { tool_name: "builtin_read_file", ..edit("make", None) };
        assert_eq!(check(&verifier, read, "").await, (vec![], vec![]));
        assert_eq!(check(&verifier, edit("make clean", None), "").await.1[0].description, "refused");
    }

    #[tokio::test]
    async fn an_edit_of_unsafe_asks_for_miri() {
        let options = PostEditCheck { unsafe_touched: true, only_command: true, ..edit(CARGO_CHECK_COMMAND, Some("src/lib.rs")) };
        let (ran, items) = check(&BuildVerifier::default(), options, "Exit: 0\n").await;
        assert_eq!(ran.len(), 1);
        assert!(items.last().unwrap().content.starts_with("This edit touched `unsafe` (src/lib.rs)."));
    }
}
