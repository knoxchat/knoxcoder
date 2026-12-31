// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use crate::protocol::{core, host, org, turn};
use crate::*;
use serde_json::{Value, json};
use std::collections::HashSet;

fn round_trip<T: serde::Serialize + serde::de::DeserializeOwned>(json: Value) {
    let value: T = serde_json::from_value(json.clone()).expect("reads the TypeScript shape");
    assert_eq!(serde_json::to_value(&value).expect("writes"), json);
}

#[test]
fn a_saved_session_keeps_every_field() {
    round_trip::<Session>(json!({
        "sessionId": "s1", "title": "Fix the parser", "workspaceDirectory": "/w",
        "history": [
            {"message": {"role": "user", "content": [{"type": "text", "text": "hi"}, {"type": "imageUrl", "imageUrl": {"url": "data:image/png;base64,AA"}}]}, "contextItems": [],
             "aFieldOfALaterVersion": {"x": 1}},
            {"message": {"role": "assistant", "content": "", "toolCalls": [{"id": "c1", "type": "function", "function": {"name": "builtin_read_file", "arguments": "{\"filepath\":\"a.rs\"}"}}]}, "contextItems": []},
            {"message": {"role": "tool", "content": "text", "toolCallId": "c1"}, "contextItems": [{"content": "text", "name": "a.rs", "description": "file"}]}
        ]
    }));
}

#[test]
fn unset_options_are_left_out() {
    assert_eq!(serde_json::to_value(CompletionOptions { temperature: Some(0.5), ..Default::default() }).unwrap(), json!({"temperature": 0.5}));
    assert_eq!(serde_json::to_value(CheckpointOutcome { success: true, message: None }).unwrap(), json!({"success": true}));
    let row = core::InjectedMemory { kind: "memory".into(), topic_id: Some(3), ..Default::default() };
    assert_eq!(serde_json::to_value(row).unwrap(), json!({"kind": "memory", "title": "", "reason": "", "topic_id": 3}));
    let summary = core::LlmSummary { summary: "s".into(), llm_used: true };
    assert_eq!(serde_json::to_value(summary).unwrap(), json!({"summary": "s", "llm_used": true}));
}

#[test]
fn ceo_actions_have_the_typescript_shape() {
    round_trip::<org::OrgCeoAction>(json!({"action": "answerDecision", "id": "D-1", "optionId": "a", "text": null}));
    round_trip::<org::OrgCeoAction>(json!({"action": "undoEpic", "epicId": "E-1", "confirm": true}));
    let short: org::OrgCeoAction = serde_json::from_value(json!({"action": "cancel", "ticketId": "T-1"})).unwrap();
    assert_eq!(short, org::OrgCeoAction::Cancel { ticket_id: "T-1".into(), reason: None });
}

#[test]
fn a_legacy_permission_mode_reads_as_full_auto() {
    for (raw, mode) in [("default", PermissionMode::FullAuto), ("fullAuto", PermissionMode::FullAuto), ("acceptEdits", PermissionMode::AcceptEdits)] {
        assert_eq!(serde_json::from_value::<PermissionMode>(json!(raw)).unwrap(), mode);
    }
}

#[test]
fn errors_are_classified_in_order() {
    use ToolCallErrorCode::*;
    for (message, code, retryable) in [
        ("The operation was aborted", Cancelled, false),
        ("Tool foo not found", ToolNotFound, false),
        ("File does not exist; use a workspace-relative path", FileNotFound, false),
        ("No such file or directory (os error 2)", FileNotFound, false),
        ("old_string is not unique", InvalidArguments, false),
        ("EACCES: permission denied", PermissionDenied, false),
        ("File already exists", FileAlreadyExists, false),
        ("No space left on device (os error 28)", FileSystemError, false),
        ("fetch failed", NetworkError, true),
        ("a networked thing broke", InternalError, false),
        ("the network is down", NetworkError, true),
        ("Command timed out", ExecutionTimeout, true),
        ("HTTP 429", RateLimited, true),
        ("The editor is closed", IdeOperationFailed, true),
        ("Unexpected token } in JSON", ArgumentParseError, false),
        ("something else", InternalError, false),
        ("Failed to resolve file path 'x.rs': Could not find file x.rs Use a workspace-relative path (e.g. src/main.rs).", FileNotFound, false),
        ("Patch for \"editor/config.ts\" produced no changes.", InvalidArguments, false),
        ("old_string and new_string are identical; nothing would change.", InvalidArguments, false),
        ("old_string was not found in \"a.ts\".", InvalidArguments, false),
        ("old_string matched 3 times in \"a.ts\".", InvalidArguments, false),
        ("ECONNRESET while fetching", NetworkError, true),
        ("Tool timed out after 30000ms", ExecutionTimeout, true),
        ("Extension host: editor disposed", IdeOperationFailed, true),
        ("429 Too Many Requests", RateLimited, true),
        ("Tool \"foo\" not found.", ToolNotFound, false),
    ] {
        assert_eq!(classify_error(message), (code, retryable), "{message}");
    }
}

/// The text of the system is in the language of the user on Windows, and the number is not the same everywhere.
#[test]
fn a_system_error_is_known_by_its_number() {
    use ToolCallErrorCode::*;
    let [denied, exists, full, refused] = if cfg!(windows) {
        [5, 183, 112, 10061]
    } else if cfg!(target_os = "macos") {
        [13, 17, 28, 61]
    } else {
        [13, 17, 28, 111]
    };
    for (number, code, retryable) in [
        (2, FileNotFound, false),
        (denied, PermissionDenied, false),
        (exists, FileAlreadyExists, false),
        (full, FileSystemError, false),
        (refused, NetworkError, true),
    ] {
        assert_eq!(classify_error(&format!("a.txt: 系统说了什么。 (os error {number})")), (code, retryable), "{number}");
    }
    assert_eq!(classify_error("it ended (os error x)"), (InternalError, false));
}

#[test]
fn failures_have_a_category() {
    use ToolCallErrorCode::*;
    let category = |code| ToolCallError::new(code, "t", "m").category();
    assert_eq!(category(ArgumentParseError), ToolFailureCategory::InvalidJson);
    assert_eq!(category(ToolNotFound), ToolFailureCategory::UnknownName);
    assert_eq!(category(MissingRequiredParam), ToolFailureCategory::SchemaMismatch);
    assert_eq!(category(Cancelled), ToolFailureCategory::Cancelled);
    assert_eq!(category(NetworkError), ToolFailureCategory::Execution);
    assert!(InvalidArguments.is_input_error() && FileNotFound.is_input_error() && !NetworkError.is_input_error());
}

#[test]
fn the_model_reads_the_code_once_and_a_hint() {
    let text = ToolCallError::new(ToolCallErrorCode::FileNotFound, "t", "File missing").for_model();
    assert!(text.starts_with("FILE_NOT_FOUND: File missing") && text.contains("builtin_glob"), "{text}");
    assert_eq!(ToolCallError::new(ToolCallErrorCode::NetworkError, "t", "NETWORK_ERROR: down").for_model(), "NETWORK_ERROR: down");
}

#[test]
fn arguments_are_checked() {
    let args = json!({"path": "  a.rs ", "empty": " ", "limit": "12 lines", "bad": "x", "big": 900});
    assert_eq!(required_string(&args, "path", "t").unwrap(), "a.rs");
    assert_eq!(required_string(&args, "missing", "t").unwrap_err().code, ToolCallErrorCode::MissingRequiredParam);
    assert_eq!(required_string(&args, "empty", "t").unwrap_err().code, ToolCallErrorCode::InvalidArguments);
    assert_eq!(optional_number(&args, "limit", "t", None, None).unwrap(), Some(12.0));
    assert_eq!(optional_number(&args, "missing", "t", None, None).unwrap(), None);
    assert!(optional_number(&args, "bad", "t", None, None).is_err());
    assert_eq!(optional_number(&args, "big", "t", Some(1.0), Some(500.0)).unwrap_err().message, "Parameter \"big\" must be <= 500, got: 900");
}

/// Requests of 2.3.6 with no Rust request, and why.
const DROPPED: &[(&str, &str)] = &[
    ("llm/streamChat", "protocol::core::StreamChat answers with a stream"),
    ("streamDiffLines", "protocol::core::StreamDiffLines answers with a stream"),
    ("openUrl", "Ide::open_url"),
    ("showFile", "Ide::open_file"),
    ("focusEditor", "a workbench command"),
    ("copyText", "the clipboard, in process"),
    ("toggleDevTools", "there is no webview"),
    ("reloadWindow", "a workbench command"),
    ("knox/heartbeat", "there is no webview to watch"),
    ("knox/reloadWebview", "there is no webview to watch"),
    ("vscode/openMoveRightMarkdown", "a workbench command"),
    ("getActiveChatSession", "the chat model holds it"),
    ("auth/getAuthUrl", "declared, but nothing answered or sent it"),
    ("config/addOpenAiKey", "declared, but nothing answered or sent it"),
];

#[test]
fn every_request_of_2_3_6_has_a_place() {
    let ported: Vec<&str> = [core::CORE, turn::TURN, host::HOST].concat();
    let unique: HashSet<&str> = ported.iter().copied().collect();
    assert_eq!(unique.len(), ported.len(), "a name is used twice");
    let dropped: HashSet<&str> = DROPPED.iter().map(|(name, _)| *name).collect();
    assert!(dropped.is_disjoint(&unique));
    let missing: Vec<&str> = include_str!("requests-2.3.6.txt").lines().filter(|name| !unique.contains(name) && !dropped.contains(name)).collect();
    assert!(missing.is_empty(), "no Rust request for {missing:?}");
}
