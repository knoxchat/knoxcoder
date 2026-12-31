// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_build` (`implementations/build.ts`).

use crate::context::ToolContext;
use crate::folders::{Folders, resolve};
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Effect, Spec, flag, number, text};
use crate::tools::terminal::{Label, Outcome, Run, check_policy, is_local, only_arguments};
use crate::write::{self, Change, Writer, Written};
use anyhow::{Result, bail};
use async_trait::async_trait;
use knox_config::agent_profile::WorkspaceKind;
use knox_config::{skills, tool_names};
use knox_shell::build::cargo::{cargo_action_command, is_cargo_command};
use knox_shell::build::cross_compile::{CrossCompiler, binary_on_path, cross_compiler};
use knox_shell::build::diagnostics::parse_build_output;
use knox_shell::build::gate::{self, GateMode, GateOptions, RUST_GATE_MARKER, RUST_GATE_SCRIPT};
use knox_shell::build::rustdoc::{doc_lookup_fallback, lookup_rustdoc_symbol};
use knox_shell::build::test_output::{format_test_results, is_tests_red};
use knox_shell::build::test_runner::{ProjectFiles, TestRunner, TestRunnerKind, TestSelection, detect_test_runners, pick_test_runner, test_command};
use knox_shell::build::verify::{attach_build_diagnostics, build_command, destructive_build_reason, detect_build_command};
use knox_shell::jobs::{DEFAULT_AWAIT_TIMEOUT_MS, SHELL_WAIT_HARD_CAP_MS};
use knox_shell::process::{find_program, shell_quote};
use knox_types::{ContextItem, Ide};
use knox_util::log::Logger;
use knox_util::{js, uri};
use serde_json::{Value, json};
use std::time::Duration;

const LOG: Logger = Logger("Build");

pub struct Build;

#[async_trait]
impl BuiltinTool for Build {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::BUILD,
            titles: ["build", "wouldLikeToBuild", "isBuilding", "hasBuilt"],
            readonly: false,
            group: BUILT_IN_GROUP,
            description: r#"Run an incremental project build (cargo check / make / ninja / verifyCommand) and return parsed compiler errors — not a raw CC or first-compile log.

Prefer this over shell `cargo` / `make` when checking whether edits compile.

Unit tests: set `action: "test"`. The runner is auto-detected (cargo test; package.json test script or vitest / jest / mocha / node --test; pytest / unittest; go test), always runs once (never watch mode), and returns "Test results" with pass / fail counts and each failing test with file:line. Use `target` (file, directory, package or test id) and `filter` (test-name pattern) to run a subset; `cwd` for a sub-project; `command` to override (e.g. `make test`). Never edit, skip or delete a failing test to make it pass unless the user asked; "0 tests ran" is not a pass.

Never uses `cargo clean`, `cargo publish`, `make clean`, `mrproper`, or `distclean`. Default command: root Cargo.toml → cargo check --workspace --all-targets (pure crates; kernel/QEMU still use make/ninja), else Makefile → make, else build.ninja → ninja, else the configured verifyCommand."#.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "target": {
                        "type": "string",
                        "description": "Make/ninja target (e.g. net/ipv4/ or src/foo.o), or cargo package name (-p). With action=test: a test file / directory / package / test id. Omit for the default all/first target.",
                    },
                    "jobs": {"type": "number", "description": "Parallel jobs for -jN (make/ninja/cargo). Omit to use the tool default."},
                    "cwd": {"type": "string", "description": "Build directory (workspace-relative or absolute)."},
                    "extraArgs": {
                        "type": "string",
                        "description": "Extra make/ninja/cargo arguments (e.g. --features foo). Do not pass clean/mrproper/publish. Do not default --all-features on huge workspaces.",
                    },
                    "env": {
                        "type": "object",
                        "description": "Optional ARCH / CROSS_COMPILE for kbuild.",
                        "properties": {"ARCH": {"type": "string"}, "CROSS_COMPILE": {"type": "string"}},
                    },
                    "command": {
                        "type": "string",
                        "description": "Override the full command (e.g. cargo check -p foo, make -j8 net/ipv4/). Ignored if it contains clean/mrproper/publish.",
                    },
                    "explain": {
                        "type": "string",
                        "description": "Rustc error code to explain (e.g. E0502). Runs `rustc --explain` instead of a compile. Call on the first occurrence of a code in the turn.",
                    },
                    "action": {
                        "type": "string",
                        "enum": ["doc", "clippy", "fmt", "test", "fix", "expand", "miri", "deny", "audit", "tree", "gate", "gate_init"],
                        "description": "Cargo helper. `doc` = rustdoc JSON / registry source (no docs.rs). `clippy` / `fmt` are outer Rust gates. `test` runs the project's unit tests for any supported language (see above); for Rust, check stays the inner loop. `fix` is cargo fix --allow-dirty (never --broken-code). `expand` / `miri` / `deny` / `audit` require optional binaries; missing → install hint. `tree` is cargo tree. `gate` runs the whole Rust quality gate once (fmt → check → clippy -D warnings → test, every crate) via the project's scripts/pre-commit.sh, or an inline cargo chain if absent — run it before claiming a Rust task done; pick `mode`. `gate_init` installs the reusable scripts/pre-commit.sh into the project (never installs a git hook).",
                    },
                    "mode": {
                        "type": "string",
                        "enum": ["quick", "full", "strict"],
                        "description": "With action=gate. quick = fmt+check+clippy (no tests); full (default) = + tests incl. doc tests; strict = + extra clippy lints, todo!/unimplemented! fail, cargo doc -D warnings, audit/deny when installed.",
                    },
                    "force": {
                        "type": "boolean",
                        "description": "With action=gate_init: overwrite an existing scripts/pre-commit.sh. Only when the user asked.",
                    },
                    "filter": {
                        "type": "string",
                        "description": "With action=test: only run tests whose name matches this pattern (vitest/jest -t, pytest -k, go -run, cargo test <filter>, ...).",
                    },
                    "doc": {
                        "type": "string",
                        "description": "Symbol to look up when action=doc (e.g. tokio::sync::Mutex). Prefer rust-analyzer hover when it is live.",
                    },
                },
            }),
        }
    }

    fn effect(&self) -> Effect {
        Effect::RunsPrograms
    }

    fn timeout(&self, _args: &Args) -> Option<Duration> {
        // `test` and `gate` wait as long as `builtin_await_shell`: the first build of a crate takes minutes.
        Some(Duration::from_secs(600))
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let action = text(&args, "action").unwrap_or_default().to_lowercase();
        match &*action {
            "gate" => return gate(&args, cx).await,
            "gate_init" => return install_gate(&args, cx).await,
            "test" => return test(&args, cx).await,
            _ => {}
        }
        if let Some(code) = text(&args, "explain").and_then(|code| re!(r"(?i)E\d{4}").find(code)) {
            let explained = start(&format!("rustc --explain {}", code.as_str().to_uppercase()), None, 15_000, cx).await?;
            return Ok(explained.items);
        }
        let symbol = first(&args, &["doc", "symbol"]);
        if action == "doc" || (action.is_empty() && symbol.is_some()) {
            return Ok(vec![look_up(symbol.unwrap_or_default(), &*cx.ide).await?]);
        }
        build(&action, args, cx).await
    }
}

const LABEL: Label = Label { tool: tool_names::BUILD, item: "Build" };

/// `test` and `gate` have to end with a verdict, so they are waited for like with `builtin_await_shell`: the first build takes minutes.
const VERDICT_WAIT_MS: u64 = SHELL_WAIT_HARD_CAP_MS + DEFAULT_AWAIT_TIMEOUT_MS;

fn item(description: &str, text: impl Into<String>) -> ContextItem {
    ContextItem::new("Build", description, text)
}

/// The first of these arguments with a text in it.
fn first<'a>(args: &'a Args, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| text(args, key))
}

fn folder(args: &Args) -> Option<&str> {
    first(args, &["cwd", "working_directory"])
}

/// Runs a command line made of arguments, in the terminal of the workspace.
async fn start(command: &str, folder: Option<&str>, wait_ms: u64, cx: &ToolContext) -> Result<Outcome> {
    check_policy(command, folder, cx).await?;
    Run { command, folder, wait_ms, is_background: false, label: LABEL }.start(cx).await
}

/// A program on the PATH, or at a path of the workspace.
async fn has_program(name: &str, cx: &ToolContext) -> Result<bool> {
    if !is_local(cx).await? {
        return Ok(binary_on_path(&*cx.ide, name).await);
    }
    let is_path = name.contains(['/', '\\']);
    let folders = if is_path { Folders::of(&*cx.ide).await.ok() } else { None };
    let name = folders.map_or_else(|| name.into(), |folders| resolve(folders.root(), name).to_string_lossy().into_owned());
    Ok(find_program(&name).is_some())
}

fn missing_cargo() -> ContextItem {
    item(
        "missing cargo",
        "cargo not found on PATH.\nInstall rustup from https://rustup.rs/ (provides cargo and rustc).\nbuiltin_build did not start cargo (avoiding a missing-toolchain log).",
    )
}

/// `optionalCargoPluginHint`: the program that an action needs, and how to get it.
fn plugin(action: &str) -> Option<(&'static str, &'static str)> {
    Some(match action {
        "expand" => ("cargo-expand", "install cargo-expand (cargo install cargo-expand). Do not invent macro expansions."),
        "miri" => ("cargo-miri", "rustup +nightly component add miri. Do not claim unsafe code is sound."),
        "deny" => ("cargo-deny", "install cargo-deny if you need a supply-chain check (optional)."),
        "audit" => ("cargo-audit", "install cargo-audit if you need a RustSec audit (optional, network)."),
        _ => return None,
    })
}

/// `None`: there is no such file, or it cannot be read.
async fn read(ide: &dyn Ide, folder: &str, path: &[&str]) -> Option<String> {
    let result = async {
        let file = uri::join(folder, path)?;
        anyhow::Ok(if ide.file_exists(&file).await? { Some(ide.read_file(&file).await?) } else { None })
    };
    result.await.unwrap_or_else(|error| {
        LOG.warn(format_args!("cannot read {} in {folder}: {error}", path.join("/")));
        None
    })
}

/// The folder that an action is about, as a URI; `None`: no workspace is open.
async fn place(args: &Args, cx: &ToolContext) -> Result<Option<String>> {
    let Some(root) = cx.ide.workspace_dirs().await?.into_iter().next() else { return Ok(None) };
    Ok(Some(match folder(args) {
        Some(folder) => uri::from_path(Folders::of(&*cx.ide).await?.resolve(folder).as_ref()),
        None => root,
    }))
}

/// `action=doc` (RL-28): from the JSON of rustdoc, else a hint where the sources are.
async fn look_up(symbol: &str, ide: &dyn Ide) -> Result<ContextItem> {
    let (mut manifest, mut lock, mut found) = (String::new(), String::new(), None);
    if let Some(root) = ide.workspace_dirs().await?.first() {
        manifest = read(ide, root, &["Cargo.toml"]).await.unwrap_or_default();
        lock = read(ide, root, &["Cargo.lock"]).await.unwrap_or_default();
        if let Some(name) = package_name(&manifest)
            && let Some(json) = read(ide, root, &["target", "doc", &format!("{}.json", name.replace('-', "_"))]).await
        {
            found = lookup_rustdoc_symbol(&json, symbol).unwrap_or_else(|error| {
                LOG.warn(format_args!("cannot read the JSON of rustdoc: {error}"));
                None
            });
        }
    }
    Ok(match found {
        Some(found) => item("rustdoc", found),
        None => item("rustdoc fallback", doc_lookup_fallback(symbol, &manifest, &lock)),
    })
}

/// The name in `[package]`.
fn package_name(manifest: &str) -> Option<String> {
    let mut lines = manifest.lines().map(js::trim).skip_while(|line| !re!(r"^\[\s*package\s*\]").is_match(line)).skip(1);
    let name = lines.by_ref().take_while(|line| !line.starts_with('[')).find_map(|line| re!(r#"^name\s*=\s*["']([^"']+)["']"#).captures(line))?;
    Some(name[1].into())
}

/// `inferArchFromConfig`: the `ARCH` of a configured kernel.
fn arch_of_config(config: &str) -> Option<&'static str> {
    const ARCHES: [(&str, &str); 11] = [
        ("CONFIG_X86_64=y", "x86_64"),
        ("CONFIG_ARM64=y", "arm64"),
        ("CONFIG_RISCV=y", "riscv"),
        ("CONFIG_LOONGARCH=y", "loongarch"),
        ("CONFIG_PPC64=y", "powerpc"),
        ("CONFIG_SPARC64=y", "sparc"),
        ("CONFIG_S390=y", "s390"),
        ("CONFIG_MIPS=y", "mips"),
        ("CONFIG_ARC=y", "arc"),
        ("CONFIG_X86=y", "x86"),
        ("CONFIG_ARM=y", "arm"),
    ];
    // They are near the top, and the file is long.
    let head = js::truncate(config, 32_000);
    ARCHES.into_iter().find(|(option, _)| head.lines().any(|line| line.starts_with(option))).map(|(_, arch)| arch)
}

/// The build itself, or an action of cargo. It goes on in the background after about two minutes.
async fn build(action: &str, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
    let variable = |name: &str| args.get("env").and_then(|env| env[name].as_str()).map(str::to_string);
    let (mut arch, cross_compile) = (variable("ARCH"), variable("CROSS_COMPILE"));
    let [target, extra] = [&["target"][..], &["extraArgs", "extra_args"]].map(|keys| first(&args, keys).unwrap_or_default().to_string());

    let mut quoted = Value::Object(args.clone());
    for (name, value) in [("ARCH", &arch), ("CROSS_COMPILE", &cross_compile)] {
        if let Some(value) = value.as_deref().map(js::trim).filter(|value| !value.is_empty()) {
            quoted["env"][name] = shell_quote(value).into();
        }
    }
    let command = match cargo_action_command(action, &quoted) {
        Some(command) => command,
        None => {
            let detected = detect_build_command(&*cx.ide, |entries| WorkspaceKind::detect(entries) == Some(WorkspaceKind::Cargo)).await?;
            build_command(&quoted, detected.as_deref().unwrap_or("make"))
        }
    };
    if let Some(reason) = destructive_build_reason(&[&*command, &target, &extra].join(" ")) {
        return Ok(vec![item("refused", reason)]);
    }
    if text(&args, "command").is_none() || action_has_command(action) {
        only_arguments("target", &target)?;
        only_arguments("extraArgs", &extra)?;
    }

    if arch.as_deref().is_none_or(str::is_empty)
        && let Some(root) = cx.ide.workspace_dirs().await?.first()
    {
        arch = read(&*cx.ide, root, &[".config"]).await.and_then(|config| arch_of_config(&config)).map(str::to_string);
    }
    if is_cargo_command(&command) {
        if !has_program("cargo", cx).await? {
            return Ok(vec![missing_cargo()]);
        }
        if let Some((program, hint)) = plugin(action)
            && !has_program(program, cx).await?
        {
            return Ok(vec![item(&format!("missing {program}"), format!("{program} is not installed. {hint}"))]);
        }
    }
    let missing = match cross_compiler(arch.as_deref(), cross_compile.as_deref()) {
        CrossCompiler::NotNeeded => None,
        CrossCompiler::Unknown(message) => Some(message),
        CrossCompiler::Needed { gcc, missing } => (!has_program(&gcc, cx).await?).then_some(missing),
    };
    if let Some(missing) = missing {
        return Ok(vec![item("missing cross compiler", missing)]);
    }
    let built = start(&command, folder(&args), SHELL_WAIT_HARD_CAP_MS, cx).await?;
    Ok(attach_build_diagnostics(built.items))
}

/// An action of cargo takes the arguments also when there is a `command`, which it does not look at.
fn action_has_command(action: &str) -> bool {
    cargo_action_command(action, &Value::Null).is_some()
}

/// `action=test`: finds the runner of the project, runs it once, and reads the failures.
async fn test(args: &Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
    let command = text(args, "command");
    let [target, filter, extra] =
        [&["target"][..], &["filter", "test_name", "testName"], &["extraArgs", "extra_args"]].map(|keys| first(args, keys).unwrap_or_default());
    let given: Vec<&str> = [command.unwrap_or_default(), target, filter, extra].into_iter().filter(|part| !part.is_empty()).collect();
    if let Some(reason) = destructive_build_reason(&given.join(" ")) {
        return Ok(vec![item("refused", reason)]);
    }

    let runners = match (command, place(args, cx).await?) {
        (None, Some(folder)) => runners_in(&folder, &*cx.ide).await,
        _ => Vec::new(),
    };
    let runner = pick_test_runner(&runners, target);
    let (command, note) = match (command, runner) {
        (Some(command), _) => (command.to_string(), None),
        (None, Some(runner)) => {
            only_arguments("target", target)?;
            only_arguments("extraArgs", extra)?;
            let doc_tests = flag(args, "docTests") == Some(true);
            test_command(runner, TestSelection { target, filter, extra_arguments: extra, jobs: number(args, "jobs"), doc_tests })
        }
        (None, None) => {
            let text = "No test runner detected (looked for Cargo.toml, package.json with a test script or vitest/jest/mocha, pytest/unittest, go.mod). \
                        Pass `command` (e.g. `make test`) or `cwd` for a sub-project. Do not claim tests passed.";
            return Ok(vec![item("no test runner", text)]);
        }
    };
    if let Some(TestRunner { binary, label, .. }) = runner
        && !has_program(binary, cx).await?
    {
        let text = format!("{binary} is not on PATH, so {label} did not run. Install it or pass a different `command`. Do not claim tests passed.");
        return Ok(vec![item(&format!("missing {binary}"), text)]);
    }

    let ran = start(&command, folder(args), VERDICT_WAIT_MS, cx).await?;
    let (log, is_running) = (ran.log(), ran.is_running);
    let is_compiled = runner.is_some_and(|runner| runner.kind == TestRunnerKind::Cargo) || parse_build_output(&log).errors().next().is_some();
    let mut items = if is_compiled { attach_build_diagnostics(ran.items) } else { ran.items };
    if is_running {
        let text = "Tests are still running in the background. Use the await-shell tool to wait; do not report results yet.";
        items.push(ContextItem::new("Test results", "still running", text));
        return Ok(items);
    }
    let mut lines = vec![format_test_results(&log, runner.map(|runner| &*runner.label))];
    lines.extend(note);
    let others: Vec<&str> = runners.iter().filter(|other| runner.is_some_and(|runner| *other != runner)).map(|other| &*other.label).collect();
    if !others.is_empty() {
        lines.push(format!("Other test runners detected: {}. Use `target`, `cwd` or `command` to run those.", others.join(", ")));
    }
    items.push(ContextItem::new("Test results", if is_tests_red(&log) { "failing" } else { "passing" }, lines.join("\n")));
    Ok(items)
}

async fn runners_in(folder: &str, ide: &dyn Ide) -> Vec<TestRunner> {
    let entries: Vec<String> = match ide.list_dir(folder).await {
        Ok(entries) => entries.into_iter().map(|(name, _)| name).collect(),
        Err(error) => {
            LOG.warn(format_args!("cannot list {folder}: {error}"));
            return Vec::new();
        }
    };
    let [package_json, pyproject, requirements] = {
        let mut texts = [None, None, None];
        for (text, name) in texts.iter_mut().zip(["package.json", "pyproject.toml", "requirements.txt"]) {
            if entries.iter().any(|entry| entry == name) {
                *text = read(ide, folder, &[name]).await;
            }
        }
        texts
    };
    let (package_json, pyproject, requirements) = (package_json.as_deref(), pyproject.as_deref(), requirements.as_deref());
    detect_test_runners(ProjectFiles { entries: &entries, package_json, pyproject, requirements })
}

/// `action=gate`: every check of cargo once, with the script of the project or without.
async fn gate(args: &Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
    let extra = first(args, &["extraArgs", "extra_args"]).unwrap_or_default();
    if let Some(reason) = gate::gate_refused_reason(extra).or_else(|| destructive_build_reason(extra)) {
        return Ok(vec![item("refused", reason)]);
    }
    let place = place(args, cx).await?;
    if !has_program("cargo", cx).await? {
        return Ok(vec![missing_cargo()]);
    }
    let script = match &place {
        Some(folder) => read(&*cx.ide, folder, &["scripts", "pre-commit.sh"]).await.unwrap_or_default(),
        None => String::new(),
    };
    let uses_script = gate::is_cargo_gate_script(&script) && (!cfg!(windows) || has_program("bash", cx).await?);
    let options = GateOptions { mode: GateMode::parse(text(args, "mode").unwrap_or_default()), extra_arguments: extra, ..GateOptions::default() };
    let command = if uses_script {
        gate::gate_script_command(&options)
    } else {
        let (fix, offline) = (re!(r"(?:^|\s)--fix\b").is_match(extra), re!(r"(?:^|\s)--offline\b").is_match(extra));
        gate::fallback_gate_command(&GateOptions { fix, offline, ..options.clone() })
    };

    let ran = start(&command, folder(args), VERDICT_WAIT_MS, cx).await?;
    let (log, mut items) = (ran.log(), ran.items);
    if ran.is_running {
        let text = "The gate is still running in the background. Use the await-shell tool to wait; do not report results yet.";
        items.push(ContextItem::new(RUST_GATE_MARKER, "still running", text));
        return Ok(items);
    }
    let (description, mut verdict) = gate::gate_verdict(&log, uses_script, options.mode);
    if !uses_script {
        verdict += &format!(
            " No {RUST_GATE_SCRIPT} in this project, so an inline cargo chain ran. `builtin_build action=gate_init` installs the reusable gate script."
        );
    }
    let mut items = attach_build_diagnostics(items);
    items.push(ContextItem::new(RUST_GATE_MARKER, description, verdict));
    Ok(items)
}

/// `action=gate_init`: puts the script of the Rust skill into the project.
async fn install_gate(args: &Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
    let answer = |description: &str, text: String| Ok(vec![ContextItem::new(RUST_GATE_MARKER, description, text)]);
    let Some(folder) = place(args, cx).await? else {
        return answer("no workspace", "No workspace folder is open; cannot install the gate script.".into());
    };
    let path = uri::to_path(&folder);
    if !Folders::of(&*cx.ide).await?.holds(&path.to_string_lossy()) {
        bail!("Terminal cwd must stay inside the workspace (got \"{}\").", path.display());
    }
    let script_uri = uri::join(&folder, &["scripts", "pre-commit.sh"])?;
    let before = if cx.ide.file_exists(&script_uri).await? { Some(cx.ide.read_file(&script_uri).await?) } else { None };
    if before.is_some() && flag(args, "force") != Some(true) {
        return answer(
            "already installed",
            format!(
                "{RUST_GATE_SCRIPT} already exists; left unchanged. Run it with `builtin_build action=gate`. Pass force: true only if the user asked to replace it."
            ),
        );
    }
    let Some(script) = gate::bundled_gate_script(&skills::bundled()?) else {
        let text = "The bundled gate script is missing from this Knox build. Use `builtin_build action=gate` (inline fallback) instead.";
        return answer("bundle missing", text.into());
    };
    let (description, done) = if before.is_some() { ("replaced", "Replaced") } else { ("installed", "Installed") };
    let change = Change { path: RUST_GATE_SCRIPT.into(), uri: script_uri.clone(), before, after: Some(script), move_to: None };
    let mut items = match write::commit(cx, Writer { tool: tool_names::BUILD, action: "Build" }, vec![change]).await {
        Ok(Written::Done(warnings)) => warnings,
        Ok(Written::Blocked(block)) => return Ok(vec![block]),
        Err(failure) => return Err(failure.explained(str::to_string)),
    };
    make_executable(&uri::to_path(&script_uri));
    let text = format!(
        "{done} {RUST_GATE_SCRIPT} (auto-discovers Cargo crates: fmt, check, clippy, test). \
         Run it with `builtin_build action=gate` (mode: quick | full | strict). \
         To enforce it on commit the USER runs `{RUST_GATE_SCRIPT} --install-hook` — never do that yourself."
    );
    items.insert(0, ContextItem::new(RUST_GATE_MARKER, description, text));
    Ok(items)
}

#[cfg(unix)]
fn make_executable(file: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let result = std::fs::metadata(file).and_then(|metadata| {
        let mut permissions = metadata.permissions();
        permissions.set_mode(permissions.mode() | 0o111);
        std::fs::set_permissions(file, permissions)
    });
    if let Err(error) = result {
        // It is not on disk while it is staged for review, and `bash` runs it without the permission.
        LOG.info(format_args!("{} is not executable: {error}", file.display()));
    }
}

#[cfg(not(unix))]
fn make_executable(_file: &std::path::Path) {}

#[cfg(test)]
mod tests;
