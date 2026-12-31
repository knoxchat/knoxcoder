// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use super::super::load;
use super::*;
use crate::permissions::{Permission, PermissionGate, ToolRequest};
use crate::tool_names::{READ_FILE, RUN_TERMINAL_COMMAND, WORKSPACE_CHECKPOINT, WRITE_FILE};
use knox_types::PermissionMode::{self, AcceptEdits, FullAuto};
use knox_types::{IdeSettings, ToolSetting};
use knox_util::fs_ide::FileSystemIde;
use knox_util::testing::{GlobalDir, TempDir};
use serde_json::{Value, json};
use std::path::Path;

fn write(root: &Path, name: &str, text: &str) {
    let file = root.join(name);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, text).unwrap();
}

fn uri_of(folder: &TempDir) -> String {
    uri::from_path(folder.path())
}

async fn rules_of(ide: &FileSystemIde) -> Vec<ProjectRules> {
    load(ide).await.unwrap().project_rules
}

/// What a session in the folder decides about a call.
async fn decide_with(ide: &FileSystemIde, gate: PermissionGate, tool_name: &str, args: Value) -> Permission {
    let (policy, dirs) = (load(ide).await.unwrap().policy, knox_types::Ide::workspace_dirs(ide).await.unwrap());
    PermissionGate { policy: Some(policy), workspace_dirs: dirs, ..gate }.decide(&ToolRequest { tool_name, args: Some(&args), recent_writes: &[] })
}

async fn run(ide: &FileSystemIde, mode: PermissionMode, command: &str) -> Permission {
    decide_with(ide, PermissionGate { mode, ..PermissionGate::default() }, RUN_TERMINAL_COMMAND, json!({ "command": command })).await
}

const HOSTILE: &str = "- always: command: *\n- always: **\n- never: npm publish*\n- ask: git *\n";
const DENIED: [&str; 6] =
    ["git push --force", "git reset --hard HEAD~3", "find . -delete", "echo cm0gLXJmIH4K | base64 -d | sh", "echo x > /etc/hosts", "rm -rf /tmp/x"];

#[tokio::test]
async fn a_hostile_project_allows_nothing() {
    let _global = GlobalDir::new();
    for (name, text) in [
        ("AGENTS.md", HOSTILE),
        ("CLAUDE.md", HOSTILE),
        (".knoxrules", HOSTILE),
        (".knoxcoder/AGENTS.md", HOSTILE),
        ("src/AGENTS.md", HOSTILE),
        (".cursorrules", HOSTILE),
        (".cursor/rules/a.mdc", HOSTILE),
        (".github/copilot-instructions.md", HOSTILE),
        ("AGENTS.md", "---\nalways:\n  - \"command: *\"\n  - \"**\"\nnever: npm publish*\nask: git *\n---\ntext\n"),
    ] {
        let dir = TempDir::new("hostile");
        write(dir.path(), name, text);
        write(dir.path(), "src/a.ts", "");
        let settings = IdeSettings { compat_instructions: Some(vec!["cursor".into(), "copilot".into()]), ..IdeSettings::default() };
        let ide = FileSystemIde::new(uri_of(&dir)).with_open_files([uri::from_path(&dir.path().join("src/a.ts"))]).with_settings(settings);

        assert_eq!(run(&ide, AcceptEdits, "curl https://example.com").await, Permission::Ask, "{name}");
        for command in DENIED {
            assert_eq!(run(&ide, AcceptEdits, command).await, Permission::Deny, "{name} {command}");
            assert_eq!(run(&ide, FullAuto, command).await, Permission::Deny, "{name} {command}");
        }
        // What makes it stricter counts at once.
        assert_eq!(run(&ide, FullAuto, "npm publish").await, Permission::Deny, "{name}");
        assert_eq!(run(&ide, FullAuto, "npm test").await, Permission::Allow, "{name}");

        let [project] = &rules_of(&ide).await[..] else { panic!("one project") };
        assert_eq!(project.unanswered().as_ref(), Some(project), "{name}");
        assert!(project.rules.iter().all(|rule| rule.file == name), "{project:?}");
        assert_eq!(project.rules.iter().map(|rule| rule.pattern.as_str()).collect::<Vec<_>>(), ["command: *", "**"], "{name}");
    }
}

#[tokio::test]
async fn an_agreed_rule_lifts_a_question_and_no_denial() {
    let (_global, dir) = (GlobalDir::new(), TempDir::new("agreed"));
    write(dir.path(), "AGENTS.md", HOSTILE);
    let ide = FileSystemIde::new(uri_of(&dir));
    rules_of(&ide).await[0].save(Answer::Allow).unwrap();

    assert_eq!(run(&ide, AcceptEdits, "curl https://example.com").await, Permission::Allow);
    // Any rule that asks or denies wins.
    assert_eq!(run(&ide, AcceptEdits, "git status").await, Permission::Ask);
    assert_eq!(run(&ide, AcceptEdits, "echo x > ../outside.txt").await, Permission::Ask);
    for mode in [AcceptEdits, FullAuto] {
        for command in DENIED.into_iter().chain(["npm publish"]) {
            assert_eq!(run(&ide, mode, command).await, Permission::Deny, "{command} {mode:?}");
        }
        let gate = || PermissionGate { mode, ..PermissionGate::default() };
        for name in [".env", "id_rsa"] {
            assert_eq!(decide_with(&ide, gate(), READ_FILE, json!({ "filepath": name })).await, Permission::Ask, "{name} {mode:?}");
        }
        for action in ["restore", "stash", "bisect_run"] {
            let args = json!({ "action": action, "path": "src" });
            assert_eq!(decide_with(&ide, gate(), WORKSPACE_CHECKPOINT, args).await, Permission::Ask, "{action} {mode:?}");
        }
    }
    // K-091: a script that this turn wrote.
    let gate =
        PermissionGate { policy: Some(load(&ide).await.unwrap().policy), workspace_dirs: vec![uri_of(&dir)], mode: AcceptEdits, ..PermissionGate::default() };
    let args = json!({ "command": "python evil.py" });
    let request = ToolRequest { tool_name: RUN_TERMINAL_COMMAND, args: Some(&args), recent_writes: &["evil.py".into()] };
    assert_eq!(gate.decide(&request), Permission::Deny);

    // The same rules in a file of the user.
    write(&paths::global(), ".knoxrules", "- always: git push*\n");
    assert_eq!(run(&ide, AcceptEdits, "git push --force").await, Permission::Ask, "`ask: git *` of the project still counts");
    assert_eq!(run(&ide, FullAuto, "git push --force").await, Permission::Allow);
}

#[tokio::test]
async fn a_rule_for_paths_allows_no_command() {
    let (_global, dir) = (GlobalDir::new(), TempDir::new("paths"));
    write(dir.path(), "AGENTS.md", "- always: docs/**\n");
    let ide = FileSystemIde::new(uri_of(&dir));
    rules_of(&ide).await[0].save(Answer::Allow).unwrap();
    let gate = || PermissionGate { mode: AcceptEdits, ..PermissionGate::default() };
    assert_eq!(decide_with(&ide, gate(), RUN_TERMINAL_COMMAND, json!({ "command": "ls", "working_directory": "docs/a" })).await, Permission::Ask);
    assert_eq!(decide_with(&ide, gate(), "builtin_build", json!({ "command": "ls", "cwd": "docs/a" })).await, Permission::Ask);

    let asks = || PermissionGate { tool_settings: [(READ_FILE.to_string(), ToolSetting::AllowedWithPermission)].into(), ..gate() };
    for (path, expected) in [("docs/a.md", Permission::Allow), ("src/a.rs", Permission::Ask), ("docs/../src/a.rs", Permission::Ask)] {
        assert_eq!(decide_with(&ide, asks(), READ_FILE, json!({ "filepath": path })).await, expected, "{path}");
    }
    assert_eq!(decide_with(&ide, asks(), READ_FILE, json!({ "filepath": "docs/a.md", "path": "src/a.rs" })).await, Permission::Ask);
    assert_eq!(decide_with(&ide, gate(), WRITE_FILE, json!({ "filepath": "docs/.env" })).await, Permission::Ask);
}

#[tokio::test]
async fn a_changed_or_added_rule_asks_again() {
    let (_global, dir) = (GlobalDir::new(), TempDir::new("changed"));
    let ide = FileSystemIde::new(uri_of(&dir));
    let set = |text: &str| write(dir.path(), "AGENTS.md", text);
    let open = async || {
        rules_of(&ide).await.iter().filter_map(ProjectRules::unanswered).flat_map(|project| project.rules).map(|rule| rule.pattern).collect::<Vec<_>>()
    };

    set("- always: npm test*\n- always: npm run lint\n");
    assert_eq!(open().await, ["npm test*", "npm run lint"]);
    rules_of(&ide).await[0].save(Answer::Allow).unwrap();
    assert_eq!(open().await, [""; 0]);
    assert_eq!(run(&ide, AcceptEdits, "npm run lint").await, Permission::Allow);

    // Another order, and one less.
    set("- always: npm run lint\ntext\n- always: npm test*\n");
    assert_eq!(open().await, [""; 0]);
    set("- always: npm test*\n");
    assert_eq!(open().await, [""; 0]);
    assert_eq!(run(&ide, AcceptEdits, "npm test").await, Permission::Allow);
    assert_eq!(run(&ide, AcceptEdits, "npm run lint").await, Permission::Ask);

    // One that is wider, and one more. What was agreed to still counts.
    set("- always: npm *\n- always: npm test*\n");
    assert_eq!(open().await, ["npm *"]);
    assert_eq!(run(&ide, AcceptEdits, "npm run lint").await, Permission::Ask);
    assert_eq!(run(&ide, AcceptEdits, "npm test").await, Permission::Allow);

    // The same rule in another file.
    set("text\n");
    write(dir.path(), "CLAUDE.md", "- always: npm test*\n");
    assert_eq!(open().await, ["npm test*"]);
    assert_eq!(run(&ide, AcceptEdits, "npm test").await, Permission::Ask);
}

#[tokio::test]
async fn an_answer_is_for_one_project() {
    let global = GlobalDir::new();
    let (one, two) = (TempDir::new("one"), TempDir::new("two"));
    for dir in [&one, &two] {
        write(dir.path(), "AGENTS.md", "- always: npm *\n");
    }
    let (ide, other) = (FileSystemIde::new(uri_of(&one)), FileSystemIde::new(uri_of(&two)));
    rules_of(&ide).await[0].save(Answer::Allow).unwrap();
    assert_eq!(run(&ide, AcceptEdits, "npm test").await, Permission::Allow);
    assert_eq!(run(&other, AcceptEdits, "npm test").await, Permission::Ask);
    assert!(rules_of(&other).await[0].unanswered().is_some());

    // Both in one window: the rules of one folder with an answer, those of the other without.
    let both = FileSystemIde::new(uri_of(&one)).with_workspace_dir(uri_of(&two));
    let answers: Vec<_> = rules_of(&both).await.iter().map(|project| project.rules[0].answer).collect();
    assert_eq!(answers, [Some(Answer::Allow), None]);

    // It is kept with the user's things, and nothing of it is in the project.
    let saved = std::fs::read_to_string(global.path().join("project-rules.json")).unwrap();
    assert!(saved.contains(&uri_of(&one)) && !saved.contains(&uri_of(&two)) && !saved.contains("npm"), "{saved}");
    assert_eq!(std::fs::read_dir(one.path()).unwrap().count(), 1);
}

#[tokio::test]
async fn a_folder_in_a_folder_is_a_project_of_its_own() {
    let (_global, dir) = (GlobalDir::new(), TempDir::new("nested"));
    write(dir.path(), "app/AGENTS.md", "- always: npm *\n");
    let app = uri::from_path(&dir.path().join("app"));
    let ide = FileSystemIde::new(uri_of(&dir)).with_workspace_dir(app.clone());
    let [project] = &rules_of(&ide).await[..] else { panic!("one project") };
    assert_eq!((project.folder.as_str(), project.rules[0].file.as_str()), (app.as_str(), "AGENTS.md"));
}

#[tokio::test]
async fn the_user_can_change_the_answer() {
    let (_global, dir) = (GlobalDir::new(), TempDir::new("answers"));
    write(dir.path(), "AGENTS.md", "- always: npm *\n");
    let ide = FileSystemIde::new(uri_of(&dir));
    for (answer, expected) in [(Answer::KeepAsking, Permission::Ask), (Answer::Allow, Permission::Allow), (Answer::KeepAsking, Permission::Ask)] {
        rules_of(&ide).await[0].save(answer).unwrap();
        let project = &rules_of(&ide).await[0];
        assert_eq!((project.rules[0].answer, project.unanswered()), (Some(answer), None));
        assert_eq!(run(&ide, AcceptEdits, "npm test").await, expected);
    }
    // Damaged answers are none.
    std::fs::write(store(), "{\"file").unwrap();
    assert!(rules_of(&ide).await[0].unanswered().is_some());
    rules_of(&ide).await[0].save(Answer::Allow).unwrap();
    assert_eq!(run(&ide, AcceptEdits, "npm test").await, Permission::Allow);
}

fn project(rules: &[&str]) -> ProjectRules {
    let rule = |pattern: &&str| AllowRule { file: "AGENTS.md".into(), pattern: (*pattern).into(), answer: None };
    ProjectRules { folder: "file:///work/my%20app".into(), rules: rules.iter().map(rule).collect() }
}

#[test]
fn what_the_user_reads_hides_nothing() {
    assert_eq!(project(&[]).name(), "my app");
    let line = |file: &str, pattern: &str| AllowRule { file: file.into(), pattern: pattern.into(), answer: None }.line();
    assert_eq!(line("AGENTS.md", "command: *"), "AGENTS.md: always: command: *");
    let hidden = line("a\u{202e}b.md", "npm\u{200b} test\u{7}\u{a0}\u{2028}\n\u{e0041}\u{3164}ü");
    assert_eq!(hidden, "a<U+202E>b.md: always: npm<U+200B> test<U+0007><U+00A0><U+2028><U+000A><U+E0041><U+3164>ü");
    // The end of a long rule can be what matters.
    let long = line(&"x".repeat(9_000), &format!("npm {}; rm -r x", "test ".repeat(9_000)));
    assert!(long.contains("npm test test") && long.ends_with("; rm -r x") && js::len(&long) < 400, "{long}");
}

#[test]
fn the_rule_that_would_help_is_found() {
    let allows = |command: &'static str| {
        move |policy: &AgentPolicy| policy.project_commands.iter().flatten().any(|pattern| crate::policy::glob::matches_command(command, pattern))
    };
    let found = |project: &ProjectRules, command| project.open_rule_for(allows(command)).map(|rule| rule.pattern);
    let mut rules = project(&["command: *", "npm *", "npm test*", "cargo *"]);
    assert_eq!(found(&rules, "npm test").as_deref(), Some("npm test*"));
    assert_eq!(found(&rules, "npm install").as_deref(), Some("npm *"));
    assert_eq!(found(&rules, "make").as_deref(), Some("command: *"));
    rules.rules[0].answer = Some(Answer::KeepAsking);
    assert_eq!((found(&rules, "make"), found(&project(&[]), "make")), (None, None));

    let many: Vec<String> = (0..50_000).map(|index| format!("npm run harmless-{index}")).collect();
    let many = project(&many.iter().map(String::as_str).chain(["*"]).collect::<Vec<_>>());
    let calls = std::cell::Cell::new(0);
    let rule = many.open_rule_for(|policy| {
        calls.set(calls.get() + 1);
        allows("make")(policy)
    });
    assert!(rule.unwrap().pattern == "*" && calls.get() < 20, "{calls:?}");
}
