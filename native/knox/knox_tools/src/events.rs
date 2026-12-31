// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a call says about the work, for the Memory Brain: the event of each call, and whether a build, a boot or a check after an edit
//! passed (`context/soul/{oracleEvents,oracleVerdict,extractToolFiles}.ts`).

use crate::tool::{Args, text};
use knox_config::{patch, tool_names as names};
use knox_shell::build::diagnostics::{diagnostic_signature, parse_build_output};
use knox_shell::build::oops::{format_oops, parse_oops};
use knox_types::ContextItem;
use knox_util::js;
use serde::Serialize;
use serde_json::{Map, Value};

/// `SoulEventKind`, those of tools.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum EventKind {
    #[serde(rename = "tool_success")]
    Success,
    #[serde(rename = "tool_denied")]
    Denied,
    #[serde(rename = "tool_error")]
    Error,
    #[serde(rename = "build:fail")]
    BuildFail,
    #[serde(rename = "build:pass")]
    BuildPass,
    #[serde(rename = "qemu:panic")]
    QemuPanic,
    #[serde(rename = "bisect:step")]
    BisectStep,
}

impl EventKind {
    /// The name in the store of the brain.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Success => "tool_success",
            Self::Denied => "tool_denied",
            Self::Error => "tool_error",
            Self::BuildFail => "build:fail",
            Self::BuildPass => "build:pass",
            Self::QemuPanic => "qemu:panic",
            Self::BisectStep => "bisect:step",
        }
    }
}

/// `SoulEvent`: one call of a tool.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolEvent {
    pub session_id: String,
    pub kind: EventKind,
    pub tool_name: String,
    pub files: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace_checkpoint_id: Option<String>,
    pub ok: bool,
    /// `deny` when the call was refused.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub policy: Option<&'static str>,
    pub summary: String,
    /// None: nothing was checked, which is not a pass.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oracle: Option<Verdict>,
    /// `command`, `oracleKind` and `signature`, as far as they are known.
    pub metadata: Map<String, Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum VerdictKind {
    Build,
    Test,
    Lsp,
}

/// `SoulOracle` (MC-13): the result of a check. Recipes are made only of work that has passed one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Verdict {
    pub kind: VerdictKind,
    pub passed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Of the first compiler errors.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

/// `OracleEvent`: a build, a boot or a step of a bisect in the output of a tool (HL-18).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub kind: EventKind,
    pub signature: String,
    pub summary: String,
}

impl Outcome {
    /// `oracleFromBuildEvent`.
    pub fn verdict(&self) -> Option<Verdict> {
        let build = |passed: bool, signature: Option<String>| Some(Verdict { kind: VerdictKind::Build, passed, command: None, signature });
        match self.kind {
            EventKind::BuildPass => build(true, None),
            EventKind::BuildFail => build(false, Some(self.signature.clone())),
            _ => None,
        }
    }
}

/// `classifyOracleEvent`.
pub fn outcome(tool_name: &str, output: &str) -> Option<Outcome> {
    const MAX_SUMMARY: usize = 800;
    let event = |kind: EventKind, signature: String, summary: String| Some(Outcome { kind, signature, summary: js::truncate(&summary, MAX_SUMMARY).into() });
    if tool_name == names::GIT_BISECT {
        let first = |pattern: &regex::Regex| pattern.captures(output).map(|found| found[1].to_string());
        // Newer versions of git put the word in quotes.
        let signature = first(re!(r"(?i)([0-9a-f]{7,40})\s+is the first '?bad'? commit"))
            .or_else(|| first(re!(r"(?i)(\d+)\s+revisions?\s+left")))
            .unwrap_or_else(|| "bisect".into());
        return event(EventKind::BisectStep, signature, format!("bisect:step\n{output}"));
    }
    if let Some(oops) = parse_oops(output) {
        let summary = format!("qemu:panic\n{}", format_oops(&oops));
        return event(EventKind::QemuPanic, oops.rip.unwrap_or(oops.title), summary);
    }
    let is_build = tool_name == names::BUILD;
    if !is_build && !matches!(tool_name, names::RUN_TERMINAL_COMMAND | names::AWAIT_SHELL | names::PTY_READ | names::QEMU) {
        return None;
    }
    let parsed = parse_build_output(output);
    let errors: Vec<String> = parsed
        .errors()
        .take(8)
        .map(|error| {
            let place = match (&error.file, error.line) {
                (Some(file), Some(line)) => format!("{file}:{line}"),
                (Some(file), None) => file.clone(),
                (None, _) => format!("{:?}", error.kind).to_lowercase(),
            };
            format!("{place}: {}", error.message)
        })
        .collect();
    if !errors.is_empty() {
        let signature = diagnostic_signature(output);
        let summary = format!("build:fail\nsignature={signature}\n{}", errors.join("\n"));
        return event(EventKind::BuildFail, signature, summary);
    }
    if is_build { event(EventKind::BuildPass, "ok".into(), "build:pass signature=ok".into()) } else { None }
}

/// `deriveEditOracle`: the verdict of the checks after an edit, a failure before a pass. Checks that were skipped or refused say nothing.
pub fn edit_verdict(items: &[ContextItem]) -> Option<Verdict> {
    let verdicts: Vec<Verdict> = items.iter().filter_map(verdict_in).collect();
    verdicts.iter().find(|verdict| !verdict.passed).or(verdicts.first()).cloned()
}

fn verdict_in(item: &ContextItem) -> Option<Verdict> {
    match item.name.as_str() {
        "Oracle" => {
            let found = re!(r"(?im)^oracle:\s+(.+?)\s+->\s+(pass|fail)\b").captures(&item.content)?;
            let command = js::trim(&found[1]).to_string();
            let is_test = re!(r"(?i)\b(test|tests|pytest|vitest|jest|mocha|nextest|go\s+test|ctest|rspec|phpunit)\b").is_match(&command);
            let kind = if is_test { VerdictKind::Test } else { VerdictKind::Build };
            Some(Verdict { kind, passed: found[2].eq_ignore_ascii_case("pass"), command: Some(command), signature: None })
        }
        "Auto-Verification Result" => {
            let passed = ["Auto-verification: no diagnostics.", "File is now clean."].iter().any(|text| item.content.contains(text));
            Some(Verdict { kind: VerdictKind::Lsp, passed, command: None, signature: None })
        }
        _ => None,
    }
}

/// `extractSoulFiles`: the paths in the arguments of a call.
pub fn touched_files(tool_name: &str, args: &Args) -> Vec<String> {
    const PATHS: [&str; 9] =
        ["filepath", "file_path", "target_file", "path", "outputPath", "output_path", "test_file_path", "directory_path", "target_directory"];
    let mut files = if tool_name == names::APPLY_PATCH { patch::file_paths(text(args, "patch").unwrap_or_default()) } else { Vec::new() };
    files.extend(PATHS.iter().filter_map(|key| text(args, key)).map(str::to_string));
    let listed = args.get("paths").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str);
    files.extend(listed.map(|path| js::trim(path).to_string()));
    let mut seen = std::collections::HashSet::new();
    files.retain(|file| !file.is_empty() && seen.insert(file.clone()));
    files
}

/// `formatSoulCheckpointStamp`: the item that says which checkpoint a result belongs to.
pub fn checkpoint_stamp(checkpoint_id: &str) -> ContextItem {
    ContextItem::new("soul", "checkpoint", format!("[soul checkpoint={checkpoint_id}]"))
}

/// `extractSoulCheckpointId`.
pub fn stamped_checkpoint(content: &str) -> Option<&str> {
    re!(r"\[soul checkpoint=([^\s\]]+)\]").captures(content)?.get(1).map(|id| id.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_failed_build_has_the_signature_of_its_error() {
        let output = "  CC      mm/filemap.o\nmm/filemap.c:42:5: error: implicit declaration of function 'copy_to_user'\nmake: *** [mm/filemap.o] Error 1";
        let event = outcome(names::BUILD, output).unwrap();
        assert_eq!(event.kind, EventKind::BuildFail);
        assert!(event.signature.contains("mm/filemap.c") && event.signature.contains("copy_to_user"), "{}", event.signature);
        assert!(event.summary.starts_with("build:fail\nsignature=") && event.summary.contains("mm/filemap.c:42: implicit declaration"), "{}", event.summary);
        assert_eq!(event.verdict().unwrap(), Verdict { kind: VerdictKind::Build, passed: false, command: None, signature: Some(event.signature.clone()) });
    }

    #[test]
    fn only_a_build_passes_without_errors() {
        let event = outcome(names::BUILD, "  CC      mm/filemap.o\n  LD      vmlinux").unwrap();
        assert_eq!((event.kind, event.signature.as_str(), event.summary.as_str()), (EventKind::BuildPass, "ok", "build:pass signature=ok"));
        assert!(event.verdict().unwrap().passed);
        assert_eq!(outcome(names::RUN_TERMINAL_COMMAND, "hello from echo"), None);
        assert_eq!(outcome(names::READ_FILE, "a.c:1:1: error: x"), None);
    }

    #[test]
    fn a_panic_on_the_serial_line() {
        let output = "Kernel panic - not syncing: Fatal exception\nRIP: 0010:copy_to_user+0x10/0x20\nCall Trace:\n do_fault+0x1c/0x40";
        let event = outcome(names::AWAIT_SHELL, output).unwrap();
        assert!(event.kind == EventKind::QemuPanic && event.signature.contains("copy_to_user"));
        assert!(event.summary.contains("Kernel panic") && event.summary.contains("RIP: copy_to_user+0x10/0x20"), "{}", event.summary);
        assert_eq!(event.verdict(), None);
    }

    #[test]
    fn a_step_of_a_bisect() {
        for (output, signature) in [
            ("Bisecting: 3 revisions left to test after this (roughly 2 steps)", "3"),
            ("0123456789abcdef is the first bad commit", "0123456789abcdef"),
            ("0123456789abcdef is the first 'bad' commit", "0123456789abcdef"),
            ("started", "bisect"),
        ] {
            let event = outcome(names::GIT_BISECT, output).unwrap();
            assert_eq!((event.kind, event.signature.as_str(), event.summary), (EventKind::BisectStep, signature, format!("bisect:step\n{output}")));
        }
    }

    #[test]
    fn verdicts_after_an_edit() {
        let verdict = |items: &[(&str, &str)]| edit_verdict(&items.iter().map(|(name, content)| ContextItem::new(*name, "", *content)).collect::<Vec<_>>());
        let commanded = |kind: VerdictKind, passed: bool, command: &str| Some(Verdict { kind, passed, command: Some(command.into()), signature: None });
        let lsp = |passed: bool| Some(Verdict { kind: VerdictKind::Lsp, passed, command: None, signature: None });
        assert_eq!((verdict(&[]), verdict(&[("edit", "updated")])), (None, None));
        let without = [
            ("Auto-Verification Skipped", "Skipped LSP auto-verification"),
            ("Auto-Verification Error", "Auto-verification failed"),
            ("Build verification", "refused: make clean"),
        ];
        assert_eq!(verdict(&without), None);
        for (line, kind, passed, command) in [
            ("oracle: cargo check -> pass", VerdictKind::Build, true, "cargo check"),
            ("oracle: npx vitest run -> pass (exit 0)", VerdictKind::Test, true, "npx vitest run"),
            ("oracle: go test ./... -> fail", VerdictKind::Test, false, "go test ./..."),
            ("oracle: make -> fail (3 errors)", VerdictKind::Build, false, "make"),
        ] {
            assert_eq!(verdict(&[("Oracle", line)]), commanded(kind, passed, command));
        }
        let clean = ("Auto-Verification Result", "Auto-verification: no diagnostics.");
        assert_eq!(verdict(&[clean]), lsp(true));
        assert_eq!(verdict(&[(clean.0, "Auto-verification: fixed 2 diagnostic issue(s) in 1 iteration(s). File is now clean.")]), lsp(true));
        assert_eq!(verdict(&[(clean.0, "Auto-verification: 1 diagnostic issue(s) detected but could not be auto-fixed: Line 3: x")]), lsp(false));
        assert_eq!(verdict(&[clean, ("Oracle", "oracle: make -> fail (1 error)")]), commanded(VerdictKind::Build, false, "make"));
    }

    #[test]
    fn files_and_checkpoints_of_a_call() {
        let args = |value: Value| if let Value::Object(args) = value { args } else { Args::new() };
        let patch = "*** Begin Patch\n*** Delete File: a.ts\n*** Delete File: b.ts\n*** End Patch";
        assert_eq!(touched_files(names::APPLY_PATCH, &args(json!({ "patch": patch }))), ["a.ts", "b.ts"]);
        assert_eq!(touched_files(names::READ_FILE, &args(json!({"path": " b ", "filepath": "a", "paths": ["a", "c", 1, " "]}))), ["a", "b", "c"]);
        assert_eq!(stamped_checkpoint(&checkpoint_stamp("cp-1").content), Some("cp-1"));
    }
}
