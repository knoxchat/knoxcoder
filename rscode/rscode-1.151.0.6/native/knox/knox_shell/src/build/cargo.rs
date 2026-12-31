// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Commands of cargo, and what they say about an edit (RL-41 to RL-47, `rustVerify.ts` and the cargo half of
//! `verifyCommand.ts`).
//!
//! After an edit `cargo check` runs first; when it is green, fmt and clippy follow. Tests and miri only run when they
//! are asked for.

use super::diagnostics::{DiagnosticKind, parse_build_output};
use knox_types::ContextItem;
use knox_util::js;
use serde_json::Value;

pub const CARGO_CHECK_COMMAND: &str = "cargo check --workspace --all-targets";
pub const CARGO_FMT_COMMAND: &str = "cargo fmt --check";
pub const CARGO_JSON_MESSAGE_FORMAT: &str = "--message-format=json-diagnostic-rendered-ansi";
const DENY_WARNINGS: &str = "-- -D warnings";
/// A library must not panic for its caller.
const DENY_IN_LIBRARY: &str = "-- -D warnings -D clippy::unwrap_used -D clippy::expect_used -D clippy::await_holding_lock";

/// The parts that are not empty, with spaces between them.
pub(super) fn words(parts: &[&str]) -> String {
    parts.iter().filter(|part| !part.is_empty()).copied().collect::<Vec<_>>().join(" ")
}

/// A string argument of a tool call without the space around it; empty when it is missing.
pub(super) fn text_argument<'a>(arguments: &'a Value, name: &str) -> &'a str {
    arguments[name].as_str().map(js::trim).unwrap_or_default()
}

/// `extraArgs`, also as `extra_args`.
pub(super) fn extra_arguments(arguments: &Value) -> &str {
    match text_argument(arguments, "extraArgs") {
        "" => text_argument(arguments, "extra_args"),
        extra => extra,
    }
}

/// `-j8` for `jobs`, 256 at most.
pub(super) fn jobs_flag(arguments: &Value) -> String {
    let jobs = arguments["jobs"].as_f64().unwrap_or(0.0).clamp(0.0, 256.0) as u32;
    if jobs > 0 { format!("-j{jobs}") } else { String::new() }
}

pub fn is_cargo_command(command: &str) -> bool {
    pattern!(r"(?i)(?:^|[\s;|&])cargo(?:\s+\+\S+)?\s+").is_match(command)
}

pub fn is_cargo_check_command(command: &str) -> bool {
    pattern!(r"(?i)(?:^|[\s;|&])cargo(?:\s+\+\S+)?\s+check\b").is_match(command)
}

/// Asks cargo for its messages as JSON, unless the command says how it wants them or does not compile.
pub fn ensure_cargo_json(command: &str) -> String {
    let compiles = pattern!(r"(?i)(?:^|[\s;|&])cargo(?:\s+\+\S+)?\s+(?:check|build|test|clippy|nextest|bench|doc|miri)\b").is_match(command);
    if !compiles || pattern!(r"(?i)--message-format\b").is_match(command) {
        return command.to_string();
    }
    format!("{command} {CARGO_JSON_MESSAGE_FORMAT}")
}

/// Files that change what cargo check, fmt or clippy says.
pub fn is_rust_related_path(path: &str) -> bool {
    let path = path.replace('\\', "/");
    pattern!(r"(?i)\.rs$|(?:^|\/)(?:Cargo\.(?:toml|lock)|rust-toolchain(?:\.toml)?|\.?rustfmt\.toml|clippy\.toml)$|(?:^|\/)\.cargo\/config(?:\.toml)?$")
        .is_match(&path)
}

/// The crate of `crates/foo/src/lib.rs` or `foo/Cargo.toml`; None in the root crate.
pub fn cargo_package_of(path: &str) -> Option<String> {
    let path = path.replace('\\', "/");
    let path = path.strip_prefix("./").unwrap_or(&path);
    let package = pattern!(r"^(?:[\w.-]+\/)*([\w.-]+)\/src\/").captures(path);
    let package = package.or_else(|| pattern!(r"(?i)^(?:[\w.-]+\/)*([\w.-]+)\/Cargo\.toml$").captures(path))?;
    Some(package[1].to_string())
}

/// `-p name` for the name of a crate; anything else is an argument already.
pub fn cargo_package_arguments(target: &str) -> String {
    let target = js::trim(target);
    if pattern!(r"^[\w.-]+$").is_match(target) { format!("-p {target}") } else { target.to_string() }
}

/// The command of a `builtin_build` action. `doc` is a lookup in rustdoc, and an unknown one is None.
pub fn cargo_action_command(action: &str, arguments: &Value) -> Option<String> {
    let jobs = jobs_flag(arguments);
    let target = cargo_package_arguments(text_argument(arguments, "target"));
    let scope = if target.is_empty() { "--workspace" } else { &target };
    let extra = extra_arguments(arguments);
    Some(match js::trim(action).to_lowercase().as_str() {
        "clippy" => {
            let deny = if arguments["lib"] == true { DENY_IN_LIBRARY } else { DENY_WARNINGS };
            words(&["cargo clippy", scope, "--all-targets", &jobs, extra, CARGO_JSON_MESSAGE_FORMAT, deny])
        }
        "fmt" => words(&[CARGO_FMT_COMMAND, extra]),
        "test" => {
            let doc = arguments["docTests"] == true && !pattern!(r"\b--doc\b").is_match(extra);
            words(&["cargo test", scope, &jobs, extra, if doc { "--doc" } else { "" }])
        }
        "fix" => words(&["cargo fix --allow-dirty", &target, extra]),
        "expand" => words(&["cargo expand", &target, extra]),
        "miri" => words(&["cargo +nightly miri test", &target, extra]),
        "deny" => words(&["cargo deny check", extra]),
        "audit" => words(&["cargo audit", extra]),
        "tree" => words(&["cargo tree", extra]),
        _ => return None,
    })
}

/// `rustOuterVerifyCommands`: what follows a green `cargo check` of an edited file.
pub(super) fn stages_after_check(file: Option<&str>, is_library: bool) -> [String; 2] {
    let scope = file.and_then(cargo_package_of).map_or_else(|| "--workspace".to_string(), |package| format!("-p {package}"));
    let deny = if is_library { DENY_IN_LIBRARY } else { DENY_WARNINGS };
    [CARGO_FMT_COMMAND.into(), words(&["cargo clippy", &scope, "--all-targets", CARGO_JSON_MESSAGE_FORMAT, deny])]
}

/// Whether the output of a cargo command is a failure (`cargoOracleRed`).
pub fn is_cargo_red(log: &str) -> bool {
    let has = |pattern: &regex::Regex| pattern.is_match(log);
    has(pattern!(r"\bExit:\s*[1-9]\d*\b"))
        || has(pattern!(r"(?i)error\[E\d{4}\]|error:\s+could not compile"))
        || has(pattern!(r"(?m)^test\s+\S+\s+\.\.\.\s+FAILED\b"))
        || (has(pattern!(r"\bclippy::")) && has(pattern!(r"(?i)\berror:")))
        || has(pattern!(r"(?m)^Diff in "))
        || (has(pattern!(r"\b rustfmt \b")) && has(pattern!(r"\bDiff\b")))
}

/// What is known of the crate of an edited file.
#[derive(Clone, Copy, Debug, Default)]
pub struct CrateHints<'a> {
    pub file: Option<&'a str>,
    /// The text of its Cargo.toml.
    pub cargo_toml: Option<&'a str>,
    /// `src/lib.rs` is there.
    pub has_lib_rs: bool,
}

/// A library, whose clippy also denies `unwrap` (`resolveRustIsLib`).
pub fn is_rust_library(hints: CrateHints) -> bool {
    let lib_rs = |file: &str| pattern!(r"(?i)(?:^|\/)lib\.rs$").is_match(&file.replace('\\', "/"));
    let manifest = |toml: &str| pattern!(r#"(?m)^\s*\[lib\]\s*$|^\s*path\s*=\s*"src\/lib\.rs""#).is_match(toml);
    hints.has_lib_rs || hints.file.is_some_and(lib_rs) || hints.cargo_toml.is_some_and(manifest)
}

/// Asks for miri after an edit of `unsafe`.
pub(super) fn miri_reminder(file: Option<&str>) -> ContextItem {
    let place = file.map(|file| format!(" ({file})")).unwrap_or_default();
    let text = format!(
        "This edit touched `unsafe`{place}. Run `builtin_build action=miri` (`cargo +nightly miri test`) before claiming soundness. If miri is missing: rustup +nightly component add miri (install miri). Never invent UB-free claims."
    );
    ContextItem::new("Miri gate", "unsafe touched", text)
}

/// How many errors a log has.
pub(super) fn error_count(log: &str) -> usize {
    parse_build_output(log).diagnostics.iter().filter(|item| !matches!(item.kind, DiagnosticKind::Warning | DiagnosticKind::Note)).count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_path_names_its_crate() {
        for (path, package) in [
            ("crates/foo/src/lib.rs", Some("foo")),
            ("crates/foo/Cargo.toml", Some("foo")),
            (".\\foo\\src\\lib.rs", Some("foo")),
            ("src/lib.rs", None),
            ("Cargo.toml", None),
        ] {
            assert_eq!(cargo_package_of(path).as_deref(), package, "{path}");
        }
    }

    #[test]
    fn fmt_and_clippy_follow_a_check() {
        let [fmt, clippy] = stages_after_check(Some("crates/foo/src/lib.rs"), true);
        assert_eq!(fmt, "cargo fmt --check");
        assert_eq!(
            clippy,
            "cargo clippy -p foo --all-targets --message-format=json-diagnostic-rendered-ansi -- -D warnings -D clippy::unwrap_used -D clippy::expect_used -D clippy::await_holding_lock"
        );
        assert_eq!(stages_after_check(None, false)[1], "cargo clippy --workspace --all-targets --message-format=json-diagnostic-rendered-ansi -- -D warnings");
    }

    #[test]
    fn actions_have_commands() {
        let clippy = "--all-targets --message-format=json-diagnostic-rendered-ansi -- -D warnings";
        for (action, arguments, command) in [
            ("clippy", json!({"target": "foo"}), format!("cargo clippy -p foo {clippy}")),
            (" Clippy ", json!({"jobs": 2.5}), format!("cargo clippy --workspace --all-targets -j2 {}", &clippy["--all-targets ".len()..])),
            ("fmt", json!({}), CARGO_FMT_COMMAND.into()),
            ("test", json!({}), "cargo test --workspace".into()),
            ("test", json!({"target": "mini_rust"}), "cargo test -p mini_rust".into()),
            ("test", json!({"target": "mini_rust", "docTests": true, "extra_args": "-q"}), "cargo test -p mini_rust -q --doc".into()),
            ("deny", json!({}), "cargo deny check".into()),
            ("audit", json!({}), "cargo audit".into()),
            ("tree", json!({"extraArgs": " -i foo "}), "cargo tree -i foo".into()),
            ("expand", json!({"target": "foo"}), "cargo expand -p foo".into()),
            ("fix", json!({}), "cargo fix --allow-dirty".into()),
            ("miri", json!({"target": "--test a"}), "cargo +nightly miri test --test a".into()),
        ] {
            assert_eq!(cargo_action_command(action, &arguments).as_deref(), Some(command.as_str()));
        }
        assert_eq!(cargo_action_command("doc", &json!({})), None);
        assert!(cargo_action_command("clippy", &json!({"lib": true})).unwrap().contains("clippy::unwrap_used"));
    }

    #[test]
    fn a_failure_of_cargo_is_seen() {
        for (log, red) in [
            ("Exit: 0\n", false),
            ("Exit: 1\nDiff in src/lib.rs:\n", true),
            ("Diff in src/lib.rs:\n", true),
            ("error: used unwrap()\n  = note: `#[deny(clippy::unwrap_used)]`", true),
            ("warning: used unwrap()\n  = note: `#[warn(clippy::unwrap_used)]`", false),
            ("error[E0425]: cannot find value", true),
            ("test a::b ... FAILED", true),
        ] {
            assert_eq!(is_cargo_red(log), red, "{log}");
        }
    }

    #[test]
    fn a_library_is_known_by_its_file_or_manifest() {
        let library = |file, cargo_toml, has_lib_rs| is_rust_library(CrateHints { file, cargo_toml, has_lib_rs });
        assert!(library(Some("crates\\foo\\src\\lib.rs"), None, false));
        assert!(library(Some("src/a.rs"), Some("[package]\r\nname = \"x\"\r\n[lib]\r\n"), false));
        assert!(library(None, Some("[lib]\npath = \"src/lib.rs\""), false));
        assert!(library(None, None, true));
        assert!(!library(Some("src/main.rs"), Some("[package]\n"), false));
    }

    #[test]
    fn only_rust_files_concern_cargo() {
        for path in
            ["src/main.rs", "crates/foo/src/lib.rs", "Cargo.toml", "cli/Cargo.lock", "build.rs", ".cargo/config.toml", "a\\rust-toolchain", ".rustfmt.toml"]
        {
            assert!(is_rust_related_path(path), "{path}");
        }
        for path in ["index.html", "styles.css", "script.js", "README.md", "web/app.tsx", "myCargo.toml", "cargo/config"] {
            assert!(!is_rust_related_path(path), "{path}");
        }
    }
}
