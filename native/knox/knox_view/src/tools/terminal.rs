// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Cards of shells, builds, terminals and jobs.

use knox_util::i18n::Language;
use knox_util::js;
use serde_json::{Map, Value};

use super::names::bare;
use crate::TEXTS;
use crate::state::ToolOutputItem;

/// A card shows the end of the output.
const TAIL_LINES: usize = 400;
const TAIL_CHARS: usize = 32_000;
/// Rows before the output scrolls.
pub const VISIBLE_LINES: usize = 5;
pub const LINE_HEIGHT: f32 = 18.;
pub const PADDING: f32 = 24.;
pub const MIN_HEIGHT: f32 = 80.;

/// Height of the output with `lines` lines, the command's included.
pub fn body_height(lines: usize) -> f32 {
    (lines.min(VISIBLE_LINES) as f32 * LINE_HEIGHT + PADDING).max(MIN_HEIGHT)
}

/// The item with what the program printed.
pub fn output(items: &[ToolOutputItem]) -> &str {
    let is_terminal = |item: &&ToolOutputItem| {
        let description = item.description.as_deref().unwrap_or_default();
        matches!(item.name.as_deref(), Some("Terminal" | "Build" | "Terminal command output"))
            || ["Terminal command", "Background shell", "Shell job"].iter().any(|start| description.starts_with(start))
            || description.contains("shell job")
    };
    let found = items.iter().find(is_terminal).filter(|item| !item.content.is_empty());
    found.or(items.first()).map_or("", |item| &item.content)
}

fn text<'a>(args: &'a Map<String, Value>, key: &str) -> &'a str {
    js::trim(args.get(key).and_then(Value::as_str).unwrap_or_default())
}

fn first<'a>(args: &'a Map<String, Value>, keys: &[&str]) -> &'a str {
    keys.iter().map(|key| text(args, key)).find(|text| !text.is_empty()).unwrap_or_default()
}

fn join(parts: &[&str]) -> String {
    parts.iter().filter(|part| !part.is_empty()).copied().collect::<Vec<_>>().join(" ")
}

/// The command a call of the build tool stands for.
fn build_command(args: &Map<String, Value>) -> String {
    let explain = text(args, "explain");
    if !explain.is_empty() {
        let upper = explain.to_uppercase();
        return format!("rustc --explain {}", re!(r"E\d{4}").find(&upper).map_or(explain, |code| code.as_str()));
    }
    let action = text(args, "action").to_lowercase();
    let doc = first(args, &["doc", "symbol"]);
    if !doc.is_empty() {
        return format!("rustdoc {doc}");
    }
    if action == "doc" {
        return "rustdoc lookup".into();
    }
    let command = text(args, "command");
    if !command.is_empty() {
        return command.into();
    }
    let extra = first(args, &["extraArgs", "extra_args"]);
    let jobs = args.get("jobs").and_then(Value::as_f64).filter(|jobs| *jobs > 0.).map_or_else(String::new, |jobs| format!("-j{}", jobs.min(256.) as u32));
    let target = text(args, "target");
    let package = if re!(r"^[\w.-]+$").is_match(target) { format!("-p {target}") } else { target.into() };
    let verb = match action.as_str() {
        "check" | "build" | "bench" | "clippy" | "test" | "expand" | "audit" | "tree" => &action,
        "fix" => "fix --allow-dirty",
        "miri" => "+nightly miri test",
        "deny" => "deny check",
        "fmt" => "fmt --check",
        _ if action.is_empty() && jobs.is_empty() && package.is_empty() && extra.is_empty() => return "project build".into(),
        _ => return join(&["build", &jobs, &package, extra]),
    };
    join(&["cargo", verb, &jobs, &package, extra])
}

/// The command line on a card.
pub fn command(name: &str, args: &Map<String, Value>, language: Language) -> String {
    let id = text(args, "job_id");
    let command = args.get("command").and_then(Value::as_str).unwrap_or_default();
    let job = |key| TEXTS.translate(language, key, &[("id", &id)]);
    let is_kill = args.get("kill") == Some(&Value::Bool(true));
    let or = |key, default| Some(text(args, key)).filter(|text| !text.is_empty()).unwrap_or(default);
    match bare(name).as_str() {
        "build" => build_command(args),
        "await_shell" if id.is_empty() => job("jobsListCommand"),
        "await_shell" | "pty_read" if is_kill && !id.is_empty() => job("jobsKillCommand"),
        "await_shell" => job("jobsAwaitCommand"),
        "pty_send" => join(&["pty send", id]),
        "pty_read" => join(&["pty read", id]),
        "qemu" if text(args, "action") != "start" => join(&["qemu", or("action", if id.is_empty() { "session" } else { "status" }), id]),
        "qemu" if command.is_empty() => join(&["qemu", Some(first(args, &["kernel", "arch"])).filter(|text| !text.is_empty()).unwrap_or("session")]),
        "debug" => join(&["debug", or("op", "session")]),
        _ => command.into(),
    }
}

/// The end of the output, and how many lines are before it.
pub fn tail(content: &str) -> (&str, usize) {
    tail_of(content, TAIL_LINES, TAIL_CHARS)
}

fn tail_of(content: &str, max_lines: usize, max_chars: usize) -> (&str, usize) {
    let start = content.rmatch_indices('\n').nth(max_lines - 1).map_or(0, |(at, _)| at + 1);
    let mut tail = &content[start..];
    if js::len(tail) > max_chars {
        tail = js::slice(tail, -(max_chars as isize), None);
        // The first line is cut, so it goes, unless it is all there is.
        if let Some((_, rest)) = tail.split_once('\n').filter(|(_, rest)| !rest.is_empty()) {
            tail = rest;
        }
    }
    (tail, content[..content.len() - tail.len()].matches('\n').count())
}

/// The file with all of the output, if the shell kept one.
pub fn log_path(output: &str) -> Option<&str> {
    re!(r"(?m)^Full log:\s*(.+)$").captures(output).map(|found| js::trim(found.extract::<1>().1[0])).filter(|path| !path.is_empty())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn commands() {
        for (name, args, expected) in [
            ("builtin_build", json!({"action": "check", "extraArgs": "--release"}), "cargo check --release"),
            ("builtin_build", json!({"explain": "error[E0502]"}), "rustc --explain E0502"),
            ("builtin_build", json!({}), "project build"),
            ("builtin_build", json!({"action": "clippy", "extraArgs": "--all-targets"}), "cargo clippy --all-targets"),
            ("builtin_build", json!({"command": "make -j8"}), "make -j8"),
            ("builtin_build", json!({"action": "test", "jobs": 900, "target": "knox_view"}), "cargo test -j256 -p knox_view"),
            ("builtin_build", json!({"target": "arch/x86"}), "build arch/x86"),
            ("builtin_build", json!({"action": "doc"}), "rustdoc lookup"),
            ("builtin_await_shell", json!({"job_id": "sh_1"}), "await sh_1"),
            ("builtin_pty_send", json!({"job_id": "p1"}), "pty send p1"),
            ("builtin_pty_read", json!({}), "pty read"),
            ("builtin_qemu", json!({"action": "start", "arch": "arm"}), "qemu arm"),
            ("builtin_qemu", json!({"job_id": "q1"}), "qemu status q1"),
            ("builtin_debug", json!({}), "debug session"),
            ("builtin_run_terminal_command", json!({"command": "ls"}), "ls"),
        ] {
            assert_eq!(command(name, args.as_object().unwrap(), Language::English), expected, "{name} {args}");
        }
    }

    #[test]
    fn output_of_a_card() {
        let item = |name: &str, content: &str| ToolOutputItem { name: Some(name.into()), description: None, content: content.into() };
        assert_eq!(output(&[item("Terminal", "hi")]), "hi");
        assert_eq!(output(&[item("Build", "Compiling foo"), item("Build diagnostics", "no errors")]), "Compiling foo");
        assert_eq!(output(&[item("x", "a"), item("Terminal", "")]), "a");
        assert_eq!(log_path("Status: exited\nFull log: /tmp/job.log\n--- output ---"), Some("/tmp/job.log"));
        assert_eq!([0, 4, 5, 41].map(body_height), [80., 96., 114., 114.]);
        for (content, lines, chars, expected) in [
            ("a\nb\nc\nd", 2, 100, ("c\nd", 2)),
            ("a\nb\nc", 2, 100, ("b\nc", 1)),
            ("", 2, 100, ("", 0)),
            ("aaaa\nbbbb\ncc", 9, 9, ("bbbb\ncc", 1)),
            ("aaaaaa", 9, 3, ("aaa", 0)),
        ] {
            assert_eq!(tail_of(content, lines, chars), expected, "{content}");
        }
    }
}
