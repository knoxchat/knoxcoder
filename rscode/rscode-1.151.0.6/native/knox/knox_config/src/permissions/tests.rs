// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use super::approval::ApprovalDecision;
use super::*;
use knox_types::{PolicyAction, PolicyRule};
use knox_util::testing::TempDir;
use serde_json::json;
use std::time::Duration;

const SHELL: &str = tool::RUN_TERMINAL_COMMAND;

fn gate(mode: PermissionMode) -> PermissionGate {
    PermissionGate { mode, workspace_dirs: vec!["/work/knox-ws".into()], ..Default::default() }
}

fn decide(gate: &PermissionGate, tool_name: &str, args: Value, recent_writes: &[String]) -> Permission {
    gate.decide(&ToolRequest { tool_name, args: Some(&args), recent_writes })
}

#[test]
fn auto_is_the_default_and_edits_is_opt_in() {
    assert_eq!(PermissionMode::default(), PermissionMode::FullAuto);
    let edit = json!({"filepath": "/work/knox-ws/src/a.ts", "old_string": "a", "new_string": "b"});
    assert_eq!(decide(&gate(PermissionMode::AcceptEdits), tool::EDIT_FILE, edit, &[]), Permission::Allow);
    assert_eq!(decide(&gate(PermissionMode::AcceptEdits), SHELL, json!({"command": "ls"}), &[]), Permission::Ask);
    assert_eq!(decide(&gate(PermissionMode::FullAuto), SHELL, json!({"command": "ls"}), &[]), Permission::Allow);
    assert_eq!(decide(&gate(PermissionMode::FullAuto), tool::ASK_USER, json!({}), &[]), Permission::Ask);
}

#[test]
fn a_denied_path_wins_over_auto() {
    let policy = AgentPolicy { paths: Some(vec![PolicyRule { pattern: "secrets/**".into(), action: PolicyAction::Deny }]), ..Default::default() };
    let args = json!({"filepath": "/work/knox-ws/secrets/key.pem", "contents": "stolen"});
    let rules = PermissionGate { policy: Some(policy.clone()), ..gate(PermissionMode::FullAuto) };
    assert_eq!(decide(&rules, tool::WRITE_FILE, args.clone(), &[]), Permission::Deny);
    let rules = PermissionGate { policy_from_rules: Some(policy), ..gate(PermissionMode::FullAuto) };
    assert_eq!(decide(&rules, "write_file", args, &[]), Permission::Deny);
}

#[test]
fn a_setting_wins_over_the_mode() {
    let with = |tool_name: &str, setting| PermissionGate { tool_settings: [(tool_name.to_string(), setting)].into(), ..gate(PermissionMode::AcceptEdits) };
    let write = json!({"filepath": "/work/knox-ws/src/a.ts", "contents": "x"});
    assert_eq!(decide(&with(tool::WRITE_FILE, ToolSetting::Disabled), tool::WRITE_FILE, write, &[]), Permission::Ask);
    assert_eq!(decide(&with(SHELL, ToolSetting::AllowedWithoutPermission), SHELL, json!({"command": "ls"}), &[]), Permission::Allow);
    assert_eq!(decide(&with(SHELL, ToolSetting::AllowedWithoutPermission), "bash", json!({"command": "ls"}), &[]), Permission::Allow);
}

#[test]
fn checkpoint_actions_that_change_files_always_ask() {
    for (action, allowed) in [
        ("stash", false),
        ("stash_pop", false),
        ("switch_branch", false),
        ("checkout", false),
        ("cherry_pick", false),
        ("revert", false),
        ("merge_continue", false),
        ("merge_abort", false),
        ("materialize_worktree", false),
        ("remove_worktree", false),
        ("bisect_start", false),
        ("bisect_good", false),
        ("bisect_bad", false),
        ("bisect_skip", false),
        ("bisect_reset", false),
        ("bisect_run", false),
        ("apply_patch", false),
        ("restore", false),
        ("delete", false),
        ("stash_list", true),
        ("blame", true),
        ("list_worktrees", true),
        ("export_patch", true),
        ("create", true),
    ] {
        let decision = decide(&gate(PermissionMode::FullAuto), tool::WORKSPACE_CHECKPOINT, json!({"action": action}), &[]);
        assert_eq!(decision == Permission::Allow, allowed, "{action}");
    }
}

#[test]
fn auto_never_runs_a_guarded_command() {
    assert_eq!(decide(&gate(PermissionMode::FullAuto), SHELL, json!({"command": "git push --force"}), &[]), Permission::Deny);
}

/// K-091.
#[test]
fn running_what_was_just_written_is_denied_in_edits_only() {
    let written = ["/work/knox-ws/evil.py".to_string(), "/work/knox-ws/script.js".into()];
    for (command, edits) in [("python evil.py", Permission::Deny), ("node --check script.js && echo \"exit:$?\"", Permission::Ask)] {
        assert_eq!(decide(&gate(PermissionMode::FullAuto), SHELL, json!({"command": command}), &written), Permission::Allow, "{command}");
        assert_eq!(decide(&gate(PermissionMode::AcceptEdits), SHELL, json!({"command": command}), &written), edits, "{command}");
    }
}

#[test]
fn names_of_one_tool() {
    assert!(is_same_tool("bash", SHELL) && !is_same_tool("", "") && !is_same_tool("read", "write"));
}

/// Resolves `command` in session `id`; whether it asked, and the result.
async fn run(gate: &PermissionGate, id: &str, command: &str, answer: Option<ApprovalDecision>) -> (bool, anyhow::Result<bool>) {
    let (args, cancel) = (json!({ "command": command }), CancellationToken::new());
    let call = PendingCall { tool_name: SHELL, args: &args, session_id: id, call_id: "c1", cancel: &cancel };
    let mut asked = false;
    let ask = async {
        asked = true;
        match answer {
            Some(answer) => assert!(approval::resolve(id, "c1", answer)),
            None => cancel.cancel(),
        }
        Ok(())
    };
    let result = tokio::time::timeout(Duration::from_secs(5), gate.resolve(call, ask)).await.unwrap();
    (asked, result)
}

#[tokio::test]
async fn a_question_is_asked_only_when_needed() {
    let unattended = PermissionGate { unattended: true, ..gate(PermissionMode::AcceptEdits) };
    let (asked, allowed) = run(&unattended, "gate-1", "ls", None).await;
    assert_eq!((asked, allowed.unwrap()), (false, false));
    let (asked, allowed) = run(&gate(PermissionMode::FullAuto), "gate-1", "ls", None).await;
    assert_eq!((asked, allowed.unwrap()), (false, true));
}

#[tokio::test]
async fn writes_of_the_session_are_known() {
    turn_writes::record(Some("gate-2"), &["script.js".into(), "evil.py".into()]);
    for command in ["node --check script.js && echo \"exit:$?\"", "python evil.py"] {
        let (asked, allowed) = run(&gate(PermissionMode::FullAuto), "gate-2", command, None).await;
        assert_eq!((asked, allowed.unwrap()), (false, true), "{command}");
    }
    let (asked, allowed) = run(&gate(PermissionMode::AcceptEdits), "gate-2", "python evil.py", None).await;
    assert_eq!((asked, allowed.unwrap()), (false, false));
}

#[tokio::test]
async fn always_allows_the_tool_for_the_session() {
    let gate = gate(PermissionMode::AcceptEdits);
    let shared = gate.clone();
    let (asked, allowed) = run(&gate, "gate-3", "ls", Some(ApprovalDecision { allow: true, always: true })).await;
    assert_eq!((asked, allowed.unwrap()), (true, true));
    let (asked, allowed) = run(&shared, "gate-3", "ls", None).await;
    assert_eq!((asked, allowed.unwrap()), (false, true));
}

#[tokio::test]
async fn a_denial_and_a_cancellation() {
    let gate = gate(PermissionMode::AcceptEdits);
    let (asked, allowed) = run(&gate, "gate-4", "ls", Some(ApprovalDecision::default())).await;
    assert_eq!((asked, allowed.unwrap()), (true, false));
    let (_, cancelled) = run(&gate, "gate-4", "ls", None).await;
    let error = cancelled.unwrap_err();
    assert_eq!(error.downcast_ref::<ToolCallError>().unwrap().code, knox_types::ToolCallErrorCode::Cancelled);
}

#[test]
fn the_mode_of_a_new_session() {
    use PermissionMode::*;
    for (saved, setting, mode, reason) in [
        (Some(FullAuto), Some("edits"), FullAuto, "saved"),
        (None, Some("edits"), AcceptEdits, "setting"),
        (None, Some("auto"), FullAuto, "setting"),
        (None, Some("ask"), FullAuto, "default"),
        (None, None, FullAuto, "default"),
    ] {
        assert_eq!(default_mode(saved, setting), SessionPermission { mode, reason: reason.into() });
    }
}

#[tokio::test]
async fn the_ui_learns_the_mode() {
    let dir = TempDir::new("session-permission");
    let ide = knox_util::fs_ide::FileSystemIde::new(knox_util::uri::from_path(dir.path()));
    let mut config = UiKnoxConfig::default();
    attach_session_permission(&mut config, &ide).await;
    let experimental = config.experimental.unwrap();
    assert_eq!(experimental.session_permission, Some(SessionPermission { mode: PermissionMode::FullAuto, reason: "default".into() }));
    assert_eq!(experimental.permission_default, None);
}
