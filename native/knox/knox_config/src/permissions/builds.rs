// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What `builtin_build` and `builtin_git_bisect` run, so that Edits asks about them as about the terminal.
//!
//! A build with a tool that Knox picks itself, like `cargo check` or `go vet`, runs without a question. A command that the model names does
//! not, nor a script that the project defines: a Makefile, a script of package.json, `gradlew` or the Rust gate. What the tools of a
//! language run on their own (`build.rs`, tests) is not looked at: only the trust in the folder decides about that.

use crate::agent_profile::WorkspaceKind;
use crate::policy::{parse_tool_args, paths};
use crate::rules::verify::{NodePackageManager, scripts};
use crate::skills;
use crate::tool_names as tool;
use knox_util::js;
use knox_util::oracle::{self, Probe};
use serde_json::{Map, Value};
use std::fs;
use std::path::Path;

const GATE_SCRIPT: &str = "scripts/pre-commit.sh";

pub(super) enum Program {
    /// As good as this command in the terminal.
    Command { command: String, folder: Option<String> },
    /// It cannot be told from the arguments.
    Unclear,
}

/// `None`: the call runs no program, or one that Knox picked.
pub(super) fn program_of(tool_name: &str, args: Option<&Value>, workspace_dirs: &[String]) -> Option<Program> {
    let given = match tool_name {
        // Without arguments nobody calls it: this is about the list of tools.
        tool::BUILD | tool::GIT_BISECT => args?,
        _ => return None,
    };
    let Some(args) = parse_tool_args(Some(given)) else { return Some(Program::Unclear) };
    if tool_name == tool::BUILD { of_build(&args, workspace_dirs) } else { of_bisect(&args) }
}

/// The first of these arguments with a text in it.
fn first<'a>(args: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| args.get(*key).and_then(Value::as_str).map(js::trim).filter(|text| !text.is_empty()))
}

/// The pipeline makes a text of a list or a number after this.
fn is_no_text(args: &Map<String, Value>, keys: &[&str]) -> bool {
    keys.iter().any(|key| args.get(*key).is_some_and(|value| !value.is_null() && !value.is_string()))
}

fn of_bisect(args: &Map<String, Value>) -> Option<Program> {
    const ACTION: &[&str] = &["action", "op", "operation"];
    const COMMAND: &[&str] = &["command", "oracle", "verifyCommand"];
    if is_no_text(args, ACTION) || is_no_text(args, COMMAND) {
        return Some(Program::Unclear);
    }
    let command = first(args, COMMAND).filter(|_| first(args, ACTION).is_some_and(|action| action.eq_ignore_ascii_case("run")))?;
    Some(Program::Command { command: command.into(), folder: None })
}

fn of_build(args: &Map<String, Value>, workspace_dirs: &[String]) -> Option<Program> {
    const TEXTS: &[&str] = &["command", "action", "target", "extraArgs", "extra_args", "cwd", "working_directory", "explain", "doc", "symbol"];
    if is_no_text(args, TEXTS) {
        return Some(Program::Unclear);
    }
    let folder = first(args, &["cwd", "working_directory"]);
    let command = |command: &str| Some(Program::Command { command: command.into(), folder: folder.map(str::to_string) });
    if let Some(own) = first(args, &["command"]) {
        return command(own);
    }
    let arguments = [first(args, &["target"]), first(args, &["extraArgs", "extra_args"])].into_iter().flatten().collect::<Vec<_>>().join(" ");
    let action = first(args, &["action"]).unwrap_or_default().to_lowercase();
    let home = paths::home_dir();
    let place = || paths::resolve(folder.unwrap_or("."), workspace_dirs, &home).absolute;
    let script = match action.as_str() {
        "gate" => {
            let place = place();
            return match fs::read(Path::new(&place).join(GATE_SCRIPT)) {
                // The one that `gate_init` installs is Knox's own.
                Ok(script) if skills::bundled_text("rust/scripts/pre-commit.sh").is_some_and(|own| own.as_bytes() == script) => None,
                Ok(_) => command("bash scripts/pre-commit.sh"),
                // A chain of cargo commands runs instead.
                Err(_) if Path::new(&place).is_dir() => None,
                Err(_) => Some(Program::Unclear),
            };
        }
        // Writes a file, and runs nothing.
        "gate_init" | "doc" => return None,
        "test" => test_script(Path::new(&place())),
        "clippy" | "fmt" | "fix" | "expand" | "miri" | "deny" | "audit" | "tree" => Script::None,
        _ if first(args, &["explain"]).is_some_and(|code| re!(r"(?i)E\d{4}").is_match(code)) => return None,
        "" if first(args, &["symbol"]).or(first(args, &["doc"])).is_some() => return None,
        _ => build_script(workspace_dirs, &home),
    };
    match script {
        Script::Runs(script) => command(js::trim(&format!("{script} {arguments}"))),
        Script::None if only_selects(&arguments) => None,
        Script::None | Script::Unknown => Some(Program::Unclear),
    }
}

/// The arguments only say what is built. Others can name a program or a file that does, like `--config` of cargo or `-vettool` of go.
fn only_selects(arguments: &str) -> bool {
    let selects = re!(
        r"^(?:--(?:release|workspace|lib|bins?|tests?|examples?|benches|all|all-targets|all-features|no-default-features|features|package|exclude|locked|offline|frozen|no-run|no-fail-fast|no-deps|nocapture|show-output|ignored|include-ignored|exact|test-threads|target|profile|quiet|verbose)(?:=[\w.,:/-]+)?|-[pFqvx]|--|[\w@.][\w@.,:/-]*)$"
    );
    arguments.split_whitespace().all(|word| selects.is_match(word))
}

enum Script {
    Runs(String),
    None,
    Unknown,
}

fn names_in(folder: &Path) -> Option<Vec<String>> {
    let entries = fs::read_dir(folder).ok()?;
    Some(entries.filter_map(|entry| Some(entry.ok()?.file_name().to_string_lossy().into_owned())).collect())
}

/// Whether `action=test` runs the script of package.json (`detect_test_runners` of `knox_shell`).
fn test_script(folder: &Path) -> Script {
    let Some(entries) = names_in(folder) else { return Script::Unknown };
    let package = fs::read_to_string(folder.join("package.json")).ok();
    if scripts(package.as_deref()).contains_key("test") {
        return Script::Runs(NodePackageManager::of(&entries).test_command().replace(" --silent", ""));
    }
    Script::None
}

/// Whether the build that Knox finds (`detect_build_command` of `knox_shell`) is a script of the project.
fn build_script(workspace_dirs: &[String], home: &str) -> Script {
    for dir in workspace_dirs {
        let folder = paths::resolve(dir, &[], home).absolute;
        let folder = Path::new(&folder);
        let Some(entries) = names_in(folder) else { return Script::Unknown };
        if WorkspaceKind::detect(&entries) == Some(WorkspaceKind::Cargo) {
            return Script::None;
        }
        let has = |names: &[&str]| entries.iter().any(|entry| names.contains(&entry.as_str()));
        if has(&["Makefile", "GNUmakefile", "makefile"]) {
            return Script::Runs("make".into());
        }
        if has(&["build.ninja"]) {
            return Script::Runs("ninja".into());
        }
        if has(&["compile_commands.json"]) {
            return Script::Runs("make".into());
        }
        let read = |name: &str| fs::read_to_string(folder.join(name)).ok();
        let (package_json, pyproject) = (read("package.json"), read("pyproject.toml"));
        let probe = Probe { entries: &entries, package_json: package_json.as_deref(), pyproject: pyproject.as_deref() };
        if let Some(found) = oracle::detect(probe) {
            let is_script = found.command.starts_with("npm run ") || found.command.starts_with("./");
            return if is_script { Script::Runs(found.command.into()) } else { Script::None };
        }
    }
    // What Knox runs when it finds nothing.
    Script::Runs("make".into())
}
