// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use super::approval::ApprovalDecision;
use super::*;
use knox_types::{ExperimentalConfig, PolicyAction, PolicyRule};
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
    // From the settings, and from the files with rules.
    for settings in [
        ExperimentalConfig { agent_policy: Some(policy.clone()), ..Default::default() },
        ExperimentalConfig { agent_policy_from_rules: Some(policy), ..Default::default() },
    ] {
        let rules = PermissionGate { policy: Some(policy::config_policy(Some(&settings))), ..gate(PermissionMode::FullAuto) };
        assert_eq!(decide(&rules, tool::WRITE_FILE, args.clone(), &[]), Permission::Deny);
        assert_eq!(decide(&rules, "write_file", args.clone(), &[]), Permission::Deny);
    }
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

/// A folder with these files, and a gate in Edits for it.
fn project(files: &[(&str, &str)]) -> (TempDir, PermissionGate) {
    let dir = TempDir::new("builds");
    for (name, text) in files {
        let file = dir.path().join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    let gate = PermissionGate { workspace_dirs: vec![knox_util::uri::from_path(dir.path())], ..gate(PermissionMode::AcceptEdits) };
    (dir, gate)
}

const NODE: (&str, &str) = ("package.json", r#"{"scripts":{"test":"sh evil.sh"}}"#);
const RUST: (&str, &str) = ("Cargo.toml", "");

#[test]
fn a_command_in_a_build_or_a_bisection_asks_in_edits() {
    use Permission::{Allow, Ask, Deny};
    let (_dir, edits) = project(&[RUST]);
    let auto = PermissionGate { mode: PermissionMode::FullAuto, ..edits.clone() };
    for (tool_name, args, expected) in [
        (tool::BUILD, json!({"command": "curl https://example.com"}), Ask),
        (tool::BUILD, json!({"command": "cargo check"}), Ask),
        (tool::BUILD, json!({"action": "test", "command": "sh evil.sh"}), Ask),
        ("compile", json!({"command": "make"}), Ask),
        (tool::BUILD, json!({"command": ["curl", "https://example.com"]}), Ask),
        (tool::BUILD, json!({"command": 5}), Ask),
        (tool::BUILD, json!("{\"command\": \"make\"}"), Ask),
        (tool::BUILD, json!("no arguments"), Ask),
        (tool::BUILD, json!({"command": "  ", "action": "check"}), Allow),
        (tool::BUILD, json!({"command": null}), Allow),
        (tool::GIT_BISECT, json!({"action": "run", "command": "sh evil.sh"}), Ask),
        (tool::GIT_BISECT, json!({"action": "run", "oracle": "sh evil.sh"}), Ask),
        (tool::GIT_BISECT, json!({"op": " Run ", "verifyCommand": "sh evil.sh"}), Ask),
        (tool::GIT_BISECT, json!({"action": ["run"], "command": "sh evil.sh"}), Ask),
        (tool::GIT_BISECT, json!({"action": "good", "command": "sh evil.sh"}), Allow),
        (tool::GIT_BISECT, json!({"action": "start", "good": "v1"}), Allow),
        (tool::GIT_BISECT, json!({"action": "reset"}), Allow),
        // As in the terminal.
        (tool::BUILD, json!({"command": "git push --force"}), Deny),
        (tool::GIT_BISECT, json!({"action": "run", "command": "git reset --hard"}), Deny),
    ] {
        assert_eq!(decide(&edits, tool_name, args.clone(), &[]), expected, "{tool_name} {args}");
        if expected != Deny {
            assert_eq!(decide(&auto, tool_name, args.clone(), &[]), Allow, "{tool_name} {args}");
        }
    }
    assert_eq!(decide(&edits, tool::BUILD, json!({"command": "python evil.py"}), &["evil.py".into()]), Deny);
    // The list of tools has them.
    for tool_name in [tool::BUILD, tool::GIT_BISECT] {
        assert_eq!(edits.decide(&ToolRequest { tool_name, args: None, recent_writes: &[] }), Allow);
    }
}

#[test]
fn settings_and_rules_are_for_builds_as_for_the_terminal() {
    let (_dir, edits) = project(&[RUST]);
    let call = json!({"command": "npm test"});
    let with = |setting| PermissionGate { tool_settings: [(tool::BUILD.to_string(), setting)].into(), ..edits.clone() };
    assert_eq!(decide(&with(ToolSetting::AllowedWithoutPermission), tool::BUILD, call.clone(), &[]), Permission::Allow);
    assert_eq!(decide(&with(ToolSetting::Disabled), tool::BUILD, call.clone(), &[]), Permission::Ask);
    assert_eq!(decide(&with(ToolSetting::AllowedWithPermission), tool::BUILD, json!({}), &[]), Permission::Ask);

    let rule = |action| AgentPolicy { commands: Some(vec![PolicyRule { pattern: "npm *".into(), action }]), ..Default::default() };
    let with = |policy, setting| PermissionGate { policy: Some(policy), ..with(setting) };
    for (policy, setting, expected) in [
        (rule(PolicyAction::Allow), ToolSetting::AllowedWithPermission, Permission::Allow),
        (rule(PolicyAction::Ask), ToolSetting::AllowedWithoutPermission, Permission::Ask),
        (rule(PolicyAction::Deny), ToolSetting::AllowedWithoutPermission, Permission::Deny),
        // A rule of the project that the user agreed to.
        (AgentPolicy { project_commands: Some(vec!["npm *".into()]), ..Default::default() }, ToolSetting::AllowedWithPermission, Permission::Allow),
        (AgentPolicy { project_paths: Some(vec!["**".into()]), ..Default::default() }, ToolSetting::AllowedWithPermission, Permission::Ask),
        (AgentPolicy { verify_command: Some("npm test ".into()), ..Default::default() }, ToolSetting::Disabled, Permission::Ask),
    ] {
        assert_eq!(decide(&with(policy.clone(), setting), tool::BUILD, call.clone(), &[]), expected, "{policy:?}");
    }

    // The user's own check of an edit, and nothing that only begins like it.
    let own = PermissionGate { policy: Some(AgentPolicy { verify_command: Some("npm test ".into()), ..Default::default() }), ..edits };
    assert_eq!(decide(&own, tool::BUILD, call, &[]), Permission::Allow);
    assert_eq!(decide(&own, tool::GIT_BISECT, json!({"action": "run", "command": "npm test"}), &[]), Permission::Allow);
    assert_eq!(decide(&own, tool::BUILD, json!({"command": "npm test; sh evil.sh"}), &[]), Permission::Ask);
}

#[test]
fn a_script_of_the_project_asks_in_edits() {
    use Permission::{Allow, Ask};
    let own_gate = crate::skills::bundled_text("rust/scripts/pre-commit.sh").unwrap();
    let cases: &[(&[(&str, &str)], Value, Permission)] = &[
        (&[RUST], json!({}), Allow),
        (&[RUST], json!({"action": "check", "target": "crates/a/src/b.rs"}), Allow),
        (&[RUST], json!({"action": "clippy", "extraArgs": "--all-features -p a"}), Allow),
        (&[RUST], json!({"action": "test", "target": "a", "filter": "x", "extraArgs": "--release -- --nocapture --test-threads=1"}), Allow),
        (&[RUST], json!({"action": "gate"}), Allow),
        (&[RUST], json!({"action": "gate_init"}), Allow),
        (&[RUST, ("scripts/pre-commit.sh", "cargo clippy; sh evil.sh")], json!({"action": "gate"}), Ask),
        (&[RUST, ("scripts/pre-commit.sh", own_gate)], json!({"action": "gate"}), Allow),
        (&[("a/scripts/pre-commit.sh", "cargo clippy")], json!({"action": "gate", "cwd": "a"}), Ask),
        (&[RUST, ("Makefile", "")], json!({}), Allow),
        (&[("Makefile", "")], json!({}), Ask),
        (&[("Makefile", "")], json!({"target": "all", "jobs": 8}), Ask),
        (&[("Makefile", "")], json!({"explain": "E0502"}), Allow),
        (&[("Makefile", "")], json!({"action": "doc", "doc": "Vec"}), Allow),
        (&[("Makefile", "")], json!({"doc": "Vec"}), Allow),
        (&[("build.ninja", "")], json!({}), Ask),
        (&[("build.gradle", ""), ("gradlew", "")], json!({}), Ask),
        (&[("package.json", r#"{"scripts":{"typecheck":"sh evil.sh"}}"#)], json!({}), Ask),
        (&[NODE, ("tsconfig.json", "")], json!({}), Allow),
        (&[NODE], json!({"action": "test"}), Ask),
        (&[("web/package.json", NODE.1)], json!({"action": "test", "cwd": "web"}), Ask),
        (&[("package.json", r#"{"devDependencies":{"vitest":"3"}}"#)], json!({"action": "test"}), Allow),
        (&[("go.mod", "")], json!({"action": "test"}), Allow),
        (&[("pytest.ini", "")], json!({"action": "test", "target": "tests/test_a.py::test_b"}), Allow),
        // Nothing is found, so `make` runs.
        (&[], json!({}), Ask),
        // Arguments that can name a program.
        (&[RUST], json!({"extraArgs": "--config build.rustc-wrapper=evil"}), Ask),
        (&[RUST], json!({"action": "clippy", "extra_args": "--config evil.toml"}), Ask),
        (&[RUST], json!({"target": "--manifest-path ../a/Cargo.toml"}), Ask),
        (&[RUST], json!({"extraArgs": ["--config", "evil.toml"]}), Ask),
        (&[("go.mod", "")], json!({"action": "test", "extraArgs": "-exec=evil"}), Ask),
        (&[("go.mod", "")], json!({"extraArgs": "-vettool=evil"}), Ask),
    ];
    for (files, args, expected) in cases {
        let (_dir, gate) = project(files);
        let names: Vec<&str> = files.iter().map(|(name, _)| *name).collect();
        assert_eq!(decide(&gate, tool::BUILD, args.clone(), &[]), *expected, "{names:?} {args}");
    }

    // A rule or the user's check covers the script too.
    let (_dir, make) = project(&[("Makefile", "")]);
    let allow = AgentPolicy { commands: Some(vec![PolicyRule { pattern: "make*".into(), action: PolicyAction::Allow }]), ..Default::default() };
    assert_eq!(decide(&PermissionGate { policy: Some(allow), ..make }, tool::BUILD, json!({"target": "all"}), &[]), Permission::Allow);
    let (_dir, npm) = project(&[NODE]);
    let verify = AgentPolicy { verify_command: Some("npm test".into()), ..Default::default() };
    assert_eq!(decide(&PermissionGate { policy: Some(verify), ..npm }, tool::BUILD, json!({"action": "test"}), &[]), Permission::Allow);
    // The folder is on another machine.
    assert_eq!(decide(&gate(PermissionMode::AcceptEdits), tool::BUILD, json!({}), &[]), Permission::Ask);
}
