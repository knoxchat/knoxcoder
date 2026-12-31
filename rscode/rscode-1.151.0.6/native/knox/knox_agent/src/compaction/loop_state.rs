// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a development loop has to remember when its chat is shortened: the last build errors, the plan, running jobs and what the
//! user wants (HL-16, HL-17, K-063). It goes into the chat as a system message that compaction leaves alone.

use super::summary::unique;
use knox_llm::messages::{content::render, markers};
use knox_shell::build::diagnostics::{BuildDiagnostic, DiagnosticKind, format_build_diagnostics, parse_build_output};
use knox_shell::build::oops::{format_oops, parse_oops};
use knox_shell::build::qemu_monitor::{format_qemu_monitor, parse_qemu_monitor};
use knox_types::ChatMessage;
use knox_util::js;
use serde_json::Value;

const MAX_ERRORS: usize = 12;
const MAX_JOBS: usize = 12;

/// The first capture of the first match.
fn capture<'t>(pattern: &regex::Regex, text: &'t str) -> Option<&'t str> {
    pattern.captures(text)?.get(1).map(|found| js::trim(found.as_str())).filter(|found| !found.is_empty())
}

/// The state of the loop as the text of a system message; `None` when there is nothing to keep. `plan` is the text of the
/// session's plan. Without one, the last plan in the messages counts.
pub(super) fn describe(messages: &[ChatMessage], plan: Option<&str>) -> Option<String> {
    let text = messages.iter().map(|message| render(message)).collect::<Vec<_>>().join("\n");
    let build = parse_build_output(&text);
    let errors: Vec<String> = build.errors().take(MAX_ERRORS).map(error_line).collect();
    let compiled = count_compiled_files(&text);

    let mut parts: Vec<String> = Vec::new();
    parts.extend(plan.filter(|plan| !plan.is_empty()).map(str::to_owned).or_else(|| last_plan(&text)));
    parts.extend(verify_command(&text).map(|command| format!("verifyCommand: {command}")));
    if compiled > 0 || !errors.is_empty() {
        parts.push(format!("make: {compiled} files, {} error(s)", errors.len()));
    }
    let is_only_warnings = errors.is_empty() && build.warnings().next().is_some();
    if !errors.is_empty() {
        parts.push(markers::LAST_BUILD_ERRORS.into());
        parts.extend(errors);
    }

    let mut later: Vec<String> = Vec::new();
    let jobs = job_ids(&text, MAX_JOBS);
    if !jobs.is_empty() {
        later.push(format!("Active Jobs: {}", jobs.join(", ")));
    }
    let sessions = debug_sessions(&text);
    if !sessions.is_empty() {
        later.push("Sessions:".into());
        later.extend(sessions);
    }
    // Also matches prose such as `failed because`, which does no harm here.
    let failing_test = capture(re!(r"(?i)(?:FAIL(?:ED)?|not ok)\s*:?\s+([A-Za-z0-9_./:-]+)"), &text).filter(|name| name.len() >= 3);
    later.extend(failing_test.map(|name| format!("Last failing test: {name}")));
    later.extend(parse_oops(&text).map(|oops| format_oops(&oops)));
    later.extend(parse_qemu_monitor(&text).map(|monitor| format_qemu_monitor(&monitor)));
    later.extend(last_user_intent(messages).map(|intent| format!("{}: {intent}", markers::LAST_USER_INTENT)));
    later.extend(last_mutated_file(messages).map(|file| format!("{}: {file}", markers::LAST_MUTATING_FILE)));
    later.extend(recipe_decision(&text).map(|decision| format!("{}: {decision}", markers::LAST_RECIPE_DECISION)));

    // Warnings alone are no reason to keep a state.
    if parts.is_empty() && later.is_empty() {
        return None;
    }
    if is_only_warnings {
        parts.push(build.summary());
    }
    let head = [markers::DEVELOPMENT_LOOP_STATE.to_owned(), "[pinned]".to_owned()];
    Some(head.into_iter().chain(parts).chain(later).collect::<Vec<_>>().join("\n"))
}

/// Puts the state after the first system messages, in place of an earlier one.
pub(super) fn insert(messages: &mut Vec<ChatMessage>, state: &str) {
    messages.retain(|message| {
        !matches!(message, ChatMessage::System { content } if content.contains(markers::DEVELOPMENT_LOOP_STATE) || content.contains(markers::LAST_BUILD_ERRORS))
    });
    let at = messages.iter().position(|message| !matches!(message, ChatMessage::System { .. })).unwrap_or_default();
    messages.insert(at, ChatMessage::system(state));
}

fn error_line(error: &BuildDiagnostic) -> String {
    let place = match (&error.file, error.line.filter(|line| *line > 0)) {
        (Some(file), Some(line)) => format!("{file}:{line}"),
        (Some(file), None) => file.clone(),
        (None, _) => match error.kind {
            DiagnosticKind::Link => "link",
            DiagnosticKind::Make => "make",
            _ => "error",
        }
        .into(),
    };
    // `E0502` says more than the message does. 2.x left it out.
    let code = error.code.as_deref().filter(|code| !error.message.contains(code)).map(|code| format!("{code}: ")).unwrap_or_default();
    format!("{place}: {code}{}", error.message)
}

fn count_compiled_files(text: &str) -> usize {
    text.split('\n').filter(|line| re!(r"^\s*CC\b").is_match(line)).count()
}

fn verify_command(text: &str) -> Option<&str> {
    // Only its own line: 2.x went on over line breaks, up to the next quote.
    capture(re!(r#"(?i)(?:knoxchat\.)?verifyCommand\s*[:=]\s*[`"']?([^\s`"'\n]+(?:[ \t]+[^\s`"'\n]+)*)"#), text)
}

pub(super) fn job_ids(text: &str, max: usize) -> Vec<&str> {
    let found = re!(r#"(?i)\bjob_id["']?\s*[:=]\s*["']?([A-Za-z0-9_-]+)"#).captures_iter(text);
    unique(found.filter_map(|found| found.get(1)).map(|id| id.as_str()), max)
}

fn debug_sessions(text: &str) -> Vec<String> {
    let find = |pattern: &regex::Regex, max| pattern.find(text).map(|found| js::truncate(js::trim(found.as_str()), max).to_owned());
    let qemu = find(re!(r"(?i)qemu-system-[\w-]+[^\n]{0,160}"), 160).map(|line| format!("- QEMU {}", js::trim(&line)));
    let gdb = find(re!(r"(?i)\b(?:gdb|kgdb)(?:stub)?[^\n]{0,120}"), 120).map(|line| format!("- GDB {}", js::trim(&line)));
    qemu.into_iter().chain(gdb).collect()
}

fn last_plan(text: &str) -> Option<String> {
    let plan = js::truncate(&text[text.rfind(markers::TASK_EXECUTION_PLAN)?..], 4000);
    let lines: Vec<&str> = plan.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line)).take(40).collect();
    Some(js::trim(&lines.join("\n")).to_owned())
}

fn last_user_intent(messages: &[ChatMessage]) -> Option<String> {
    let user_messages = messages.iter().rev().filter(|message| matches!(message, ChatMessage::User { .. }));
    user_messages.map(|message| first_sentence(&render(message))).find(|intent| !intent.is_empty())
}

fn first_sentence(text: &str) -> String {
    let text = re!(r"\s+").replace_all(text, " ");
    let text = js::trim(&text);
    let sentence = re!(r"^[^.!?\n]+[.!?]?").find(text).map_or(text, |found| found.as_str());
    js::trim(js::truncate(sentence, 240)).to_owned()
}

fn last_mutated_file(messages: &[ChatMessage]) -> Option<String> {
    let is_mutating = re!(r"(?i)builtin_(?:edit_file|write_file|apply_patch|create_new_file)|(?:^|_)(?:edit_file|write_file|apply_patch|create_new_file)$");
    messages.iter().rev().find_map(|message| {
        let calls = if matches!(message, ChatMessage::Assistant(_)) { message.tool_calls() } else { &[] };
        let called = calls.iter().rev().filter_map(|call| call.function.as_ref()).find_map(|function| {
            is_mutating.is_match(function.name.as_deref().unwrap_or_default()).then(|| path_of_arguments(function.arguments.as_deref()?)).flatten()
        });
        called.or_else(|| {
            let text = render(message);
            // What the edit tools answer.
            let path = capture(re!(r"(?:^|\n)Path:\s+(\S+)"), &text).filter(|path| !path.contains("://"));
            path.or_else(|| capture(re!(r#"Updated\s+"([^"]+\.[A-Za-z]{1,10})""#), &text)).map(str::to_owned)
        })
    })
}

fn path_of_arguments(arguments: &str) -> Option<String> {
    match serde_json::from_str::<Value>(arguments) {
        Ok(arguments) => {
            let text = |key: &str| arguments.get(key).and_then(Value::as_str);
            let path = ["filepath", "path", "file_path"].into_iter().filter_map(text).map(js::trim).find(|path| !path.is_empty());
            path.or_else(|| capture(re!(r"(?m)^\*\*\* (?:Update|Add|Delete) File:\s*(.+)"), text("patch")?)).map(str::to_owned)
        }
        // Cut off arguments can still have the path.
        Err(_) => re!(r#""(?:filepath|path|file_path)"\s*:\s*"([^"]+)""#).captures(arguments).map(|found| found[1].to_owned()),
    }
}

/// What became of a recipe in this turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecipeMode {
    Exact,
    Adapt,
    Suggest,
    Preview,
    Skip,
}

/// The line about a recipe that the state keeps (`formatRecipeDecisionLoopLine`). `why` shows only without a title.
pub fn recipe_line(mode: RecipeMode, title: &str, id: Option<&str>, why: Option<&str>) -> String {
    let verb = match mode {
        RecipeMode::Exact => "reused",
        RecipeMode::Adapt => "adapted",
        RecipeMode::Suggest => "hinted",
        RecipeMode::Preview => "previewed",
        RecipeMode::Skip => "skipped",
    };
    let title = title.replace('"', "");
    let id = id.filter(|id| !id.is_empty()).map(|id| format!(" id={id}")).unwrap_or_default();
    if !title.is_empty() {
        return format!("{verb} \"{}\"{id}", js::truncate(&title, 80));
    }
    let why = why.filter(|why| !why.is_empty()).map(|why| format!(" {}", js::truncate(&re!(r"\s+").replace_all(why, " "), 120)));
    js::trim(&format!("{verb}{id}{}", why.unwrap_or_default())).to_owned()
}

fn recipe_decision(text: &str) -> Option<String> {
    // A state from before, in the words of `markers::LAST_RECIPE_DECISION`.
    if let Some(found) = re!(r"(?i)Last recipe decision:\s*(.+)").captures(text) {
        return Some(js::truncate(js::trim(&found[1]), 240).to_owned());
    }
    let first = |found: &regex::Captures<'_>, groups: [usize; 2]| groups.into_iter().find_map(|group| found.get(group)).map(|found| found.as_str().to_owned());
    let tag = re!(r#"(?i)<verified_recipe(?:_stub)? title=(?:"([^"]+)"|'([^']+)')(?:[^>]*\sid=(?:"([^"]+)"|'([^']+)'))?"#).captures(text);
    let id = tag.as_ref().and_then(|tag| first(tag, [3, 4]));
    let id = id.or_else(|| re!(r#"(?i)\b(?:recipe_id|id)\s*[=:]\s*["']?([a-f0-9]{12,64})["']?"#).captures(text).map(|found| found[1].to_owned()));
    let id = id.as_deref();
    if let Some(title) = tag.as_ref().and_then(|tag| first(tag, [1, 2])) {
        return Some(recipe_line(RecipeMode::Suggest, &title, id, None));
    }
    if let Some(applied) = re!(r#"(?i)Applied verified recipe\s+"([^"]+)""#).captures(text) {
        return Some(recipe_line(RecipeMode::Exact, &applied[1], id, None));
    }
    if let Some(notice) = re!(r"(?i)(Reusing|Adapting|Using|Previewing) verified recipe[^\n]{0,200}").captures(text) {
        let mode = match notice[1].to_lowercase().as_str() {
            "adapting" => RecipeMode::Adapt,
            "using" => RecipeMode::Suggest,
            "previewing" => RecipeMode::Preview,
            _ => RecipeMode::Exact,
        };
        let title = re!(r#""([^"]+)""#).captures(&notice[0]).map(|found| found[1].to_owned()).unwrap_or_default();
        return Some(recipe_line(mode, &title, id, None));
    }
    if id.is_some() {
        return Some(recipe_line(RecipeMode::Skip, "", id, None));
    }
    re!(r"(?i)recipe_decision[^\n]{0,200}").find(text).map(|found| js::trim(found.as_str()).to_owned())
}

/// A build log as the number of compiled files and the errors.
pub(super) fn summarize_build_log(text: &str, max_chars: usize) -> String {
    let lines: Vec<&str> = text.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line)).collect();
    let files = match count_compiled_files(text) {
        0 => lines.len().saturating_sub(8),
        files => files,
    };
    let make = format!("make: {files} files, {} error(s)", parse_build_output(text).errors().count());
    let parts = [lines[..lines.len().min(2)].join("\n"), make, format_build_diagnostics(text)];
    let summary = parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n");
    if js::len(&summary) > max_chars { format!("{}...", js::truncate(&summary, max_chars)) } else { summary }
}

/// Whether most of a tool result is the progress of make, cargo or rustc.
pub(super) fn looks_like_build_log(text: &str) -> bool {
    let is_longer = |length| js::len(text) > length;
    count_compiled_files(text) >= 8
        || (is_longer(800) && re!(r"(?:^|\n)\s*(?:CC|LD|AR|AS)\s+\S+").is_match(text))
        || (is_longer(800) && re!(r"(?m)^\s{2,}(?:Compiling|Checking)\s+\S+").is_match(text))
        || (is_longer(400) && re!(r"\berror\[E\d+\]").is_match(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(text: &str) -> String {
        describe(&[ChatMessage::system(text)], None).unwrap_or_default()
    }

    #[test]
    fn finds_the_recipe_of_a_stub() {
        let stub = "<verified_recipe_stub title=\"Add Button\" id=\"abcdef123456\">\nrecipe_id: abcdef123456\nFiles: src/Button.tsx\n</verified_recipe_stub>";
        assert_eq!(state(stub), "## Development Loop State\n[pinned]\nLast recipe decision: hinted \"Add Button\" id=abcdef123456");
    }

    #[test]
    fn a_verify_command_ends_with_its_line() {
        // 2.x kept the text up to the next quote, here all of it.
        assert_eq!(state("verifyCommand: make -j8\nand so on"), "## Development Loop State\n[pinned]\nverifyCommand: make -j8");
        assert_eq!(state("\"knoxchat.verifyCommand\": x").lines().count(), 0);
    }

    #[test]
    fn takes_the_file_of_the_last_edit() {
        for (arguments, expected) in [
            (r#"{"filepath": " a.ts "}"#, Some("a.ts")),
            (r#"{"filepath": "", "path": "b.ts"}"#, Some("b.ts")),
            (r#"{"patch": "*** Begin Patch\r\n*** Update File: c.ts\r\n"}"#, Some("c.ts")),
            (r#"{"file_path": "d.ts", "content": "cut o"#, Some("d.ts")),
            ("null", None),
            ("", None),
        ] {
            assert_eq!(path_of_arguments(arguments).as_deref(), expected, "{arguments}");
        }
    }
}
