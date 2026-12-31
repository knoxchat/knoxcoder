// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
#![cfg(unix)]
use super::*;
use knox_util::fs_ide::FileSystemIde;
use knox_util::testing::{GlobalDir, TempDir};
use serde_json::json;
use std::time::Instant;

fn hooks(raw: Value) -> Hooks {
    Hooks::parse(&raw, None)
}

fn tool(name: &str, args: Value) -> HookInput {
    HookInput { tool_name: Some(name.into()), args: Some(args), ..HookInput::default() }
}

/// Outcomes of the commands of a test. Other tests write to the same log.
fn audit(commands: &[&str]) -> Vec<(String, String)> {
    log::last(usize::MAX).into_iter().filter(|entry| commands.contains(&entry.command.as_str())).map(|entry| (entry.command, entry.outcome)).collect()
}

#[test]
fn files_are_read_leniently() {
    let parsed =
        hooks(json!({ "hooks": { "PreToolUse": [{ "command": "a", "matcher": "x" }, { "command": " " }, 5], "Bogus": [{ "command": "b" }], "Stop": 1 } }));
    assert_eq!(parsed, hooks(json!({ "PreToolUse": [{ "command": "a", "matcher": "x", "timeoutMs": -1 }] })));
    assert_eq!(parsed.events().collect::<Vec<_>>(), [HookEvent::PreToolUse]);

    let yaml = "name: x\nhooks:\n  PreToolUse:\n    - matcher: edit_file\n      command: ./a.sh\n      timeoutMs: 500\n  Stop:\n    - command: ./b.sh\n";
    let mut parsed = from_yaml(yaml, "", None);
    assert_eq!(parsed.by_event[&HookEvent::PreToolUse][0].timeout, Some(Duration::from_millis(500)));
    parsed.extend(hooks(json!({ "PreToolUse": [{ "command": "./c.sh" }] })));
    let commands: Vec<&str> = parsed.by_event.values().flatten().map(|hook| hook.command.as_str()).collect();
    assert_eq!(commands, ["./a.sh", "./c.sh", "./b.sh"]);
    assert_eq!((from_yaml("::: not yaml [", "", None), from_yaml("name: x", "", None)), (Hooks::default(), Hooks::default()));
    assert!(HookEvent::ALL.iter().all(|event| HookEvent::from_name(event.name()) == Some(*event) && json!(event) == event.name()));
}

#[test]
fn matchers() {
    let cases = [
        (Some("edit_file|write_file"), Some("builtin_edit_file"), Some(true)),
        (Some("edit_file"), Some("builtin_edit_file_x"), Some(false)),
        (Some("builtin_edit_file"), Some("builtin_edit_file"), Some(true)),
        (Some(r"(?!builtin_read|read)\w+"), Some("builtin_edit_file"), Some(true)),
        (Some(r"(?!builtin_read|read)\w+"), Some("builtin_read_file"), Some(false)),
        (Some(" * "), None, Some(true)),
        (None, Some("anything"), Some(true)),
        (Some("x"), None, Some(false)),
        (Some("["), Some("x"), None),
    ];
    for (matcher, name, expected) in cases {
        let hook = Hook { matcher: matcher.map(str::to_string), command: "c".into(), timeout: None, cwd: None };
        assert_eq!(hook.matches(name).ok(), expected, "{matcher:?} {name:?}");
    }
}

#[tokio::test]
async fn a_hook_can_say_no() {
    let denied = |reason: &str, command: &str| Some(Denied { reason: reason.into(), command: command.into() });
    let by_code = "echo no rm >&2; exit 2";
    let outcome =
        hooks(json!({ "PreToolUse": [{ "command": by_code }, { "command": "echo after-no" }] })).run(HookEvent::PreToolUse, tool("t", json!({}))).await;
    assert_eq!(outcome, HookOutcome { denied: denied("no rm", by_code), ..HookOutcome::default() });
    assert_eq!(audit(&[by_code, "echo after-no"]), [(by_code.to_string(), "deny".to_string())]);

    let by_json = r#"echo '{"decision":"deny","reason":"nope"}'"#;
    for (event, expected) in [(HookEvent::UserPromptSubmit, denied("nope", by_json)), (HookEvent::PostToolUse, None)] {
        assert_eq!(hooks(json!({ event.name(): [{ "command": by_json }] })).run(event, HookInput::default()).await.denied, expected);
    }
    let silent = hooks(json!({ "PreLand": [{ "command": "exit 2" }] })).run(HookEvent::PreLand, HookInput::default()).await;
    assert_eq!(silent.denied, denied("Blocked by hook", "exit 2"));
}

#[tokio::test]
async fn arguments_go_from_hook_to_hook() {
    let one = r#"read input; echo '{"updatedArgs":{"n":1},"additionalContext":" noted "}'"#;
    let two = r#"input=$(cat); echo "{\"updatedArgs\":{\"seen\":$input}}""#;
    let hooks = hooks(json!({ "PreToolUse": [{ "command": one }, { "command": two }, { "command": "echo '{\"updatedArgs\":[]}'" }] }));
    let outcome = hooks.run(HookEvent::PreToolUse, tool("t", json!({ "n": 0 }))).await;
    assert_eq!(js::stringify(&outcome.args).unwrap(), r#"{"seen":{"event":"PreToolUse","toolName":"t","args":{"n":1}}}"#);
    assert_eq!(outcome.additional_context, ["noted"]);
    assert_eq!(audit(&[one, two]).iter().map(|(_, outcome)| outcome.as_str()).collect::<Vec<_>>(), ["modify", "modify"]);
}

#[tokio::test]
async fn trouble_stops_nothing() {
    let commands = ["echo skipped", "sleep 5 | cat", "echo boom >&2; exit 1", "kill -9 $$", "echo bad matcher", "exit 2 # after", "echo 'lint: 2 warnings'"];
    let hooks = hooks(json!({ "PostToolUse": [
        { "command": commands[0], "matcher": "other" },
        { "command": commands[1], "timeoutMs": 100 },
        { "command": commands[2] },
        { "command": commands[3] },
        { "command": commands[4], "matcher": "[" },
        { "command": commands[5] },
        { "command": commands[6] },
    ] }));
    let started = Instant::now();
    // Larger than a pipe, and no one reads it.
    let input = HookInput { result: Some("r".repeat(300_000)), ..tool("builtin_read_file", json!({})) };
    let outcome = hooks.run(HookEvent::PostToolUse, input).await;
    assert!(started.elapsed() < Duration::from_secs(4));
    assert_eq!(outcome, HookOutcome { additional_context: vec!["lint: 2 warnings".into()], ..HookOutcome::default() });
    let outcomes: Vec<String> = audit(&commands).into_iter().map(|(_, outcome)| outcome).collect();
    assert_eq!(outcomes, ["timeout", "error", "error", "error", "deny", "context"]);
}

#[tokio::test]
async fn a_hook_that_is_no_longer_wanted_is_killed() {
    let dir = TempDir::new("hooks-drop");
    let hooks = Hooks::parse(&json!({ "Stop": [{ "command": "sleep 0.4; touch late" }] }), Some(dir.path()));
    let run = hooks.run(HookEvent::Stop, HookInput::default());
    assert!(tokio::time::timeout(Duration::from_millis(100), run).await.is_err());
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(!dir.path().join("late").exists());
}

#[tokio::test]
async fn hooks_come_from_the_user_and_each_folder() {
    let (global, app, lib) = (GlobalDir::new(), TempDir::new("hooks-app"), TempDir::new("hooks-lib"));
    let write = |dir: &Path, file: &str, text: &str| {
        let file = dir.join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    };
    write(global.path(), "config.yaml", "hooks:\n  SessionStart:\n    - command: echo global; pwd\n");
    write(app.path(), ".knoxcoder/config.yaml", "hooks:\n  SessionStart:\n    - command: echo wsyaml\n");
    write(app.path(), ".knoxcoder/hooks.json", r#"{"hooks":{"SessionStart":[{"command":"echo json"}]}}"#);
    write(lib.path(), ".knoxcoder/hooks.json", r#"{"SessionStart":[{"command":"pwd"}]}"#);
    let ide = FileSystemIde::new(uri::from_path(app.path())).with_workspace_dir(uri::from_path(lib.path()));
    let real = |dir: &TempDir| knox_util::paths::real(dir.path()).unwrap().display().to_string();
    let user = format!("global\n{}", real(&app));

    let context = |hooks: Option<Hooks>| async move { hooks.unwrap().run(HookEvent::SessionStart, HookInput::default()).await.additional_context };
    assert_eq!(context(Hooks::load(&ide, true).await).await, [user.clone(), "wsyaml".into(), "json".into(), real(&lib)]);
    assert_eq!(context(Hooks::load(&ide, false).await).await, [user]);
    std::fs::remove_file(global.path().join("config.yaml")).unwrap();
    assert_eq!(Hooks::load(&ide, false).await, None);
}

#[test]
fn a_line_of_the_log() {
    let entry = |tool: Option<&str>, detail: Option<&str>| HookEntry {
        at: 1_767_323_045_678,
        event: "PreToolUse".into(),
        tool_name: tool.map(str::to_string),
        command: "./check.sh".into(),
        outcome: "deny".into(),
        duration_ms: 12,
        detail: detail.map(str::to_string),
    };
    assert_eq!(log::format(&entry(Some("builtin_edit_file"), Some("no"))), "03:04:05 PreToolUse builtin_edit_file ./check.sh -> deny (12ms): no");
    assert_eq!(log::format(&entry(None, None)), "03:04:05 PreToolUse ./check.sh -> deny (12ms)");
}
