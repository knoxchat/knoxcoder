// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A role never gains what the session denies (contract I-4). The matrix compares each role with what the single agent may do
//! with the same call (ORG-107).

use super::*;
use crate::chart::OrgPreset;
use crate::charter::CharterSet;
use crate::testing::{chart, strings};
use crate::types::{OrgRole, TicketType};
use knox_config::policy::{self, PolicyInput};
use knox_tools::subagent::agents::CustomAgent;
use knox_types::PolicyAction;
#[cfg(unix)]
use knox_util::testing::TempDir;
use serde_json::json;

const ROOT: &str = "/tmp/knox-fixture/kx-1";
const HOME: &str = "/tmp/knox-fixture/home";
const MODES: [PermissionMode; 2] = [PermissionMode::AcceptEdits, PermissionMode::FullAuto];

type Call = (&'static str, Value);

fn a_tool(name: &str, readonly: bool) -> Tool {
    serde_json::from_value(json!({"function": {"name": name}, "displayTitle": name, "readonly": readonly, "group": "x"})).unwrap()
}

fn catalog() -> Vec<Tool> {
    let readonly = [tool::READ_FILE, tool::EXACT_SEARCH, tool::GLOB].map(|name| a_tool(name, true));
    let others = [
        tool::EDIT_FILE,
        tool::WRITE_FILE,
        tool::CREATE_NEW_FILE,
        tool::DELETE_FILE,
        tool::RUN_TERMINAL_COMMAND,
        tool::BUILD,
        tool::MEMORY,
        tool::TASK,
        tool::ASK_USER,
        tool::GIT_COMMIT,
        tool::WORKSPACE_CHECKPOINT,
    ];
    readonly.into_iter().chain(others.map(|name| a_tool(name, false))).collect()
}

fn names(tools: &[Tool]) -> Vec<&str> {
    tools.iter().map(Tool::name).collect()
}

fn charters() -> Vec<Charter> {
    let agent = |readonly| {
        CustomAgent { name: "legacy".into(), description: String::new(), prompt: "p".into(), tools: None, readonly, model: None, source: "s".into() }.into()
    };
    CharterSet::builtin().charters.into_values().chain([agent(false), agent(true)]).collect()
}

fn charter(role: &str) -> Charter {
    CharterSet::builtin().charters.shift_remove(role).unwrap()
}

/// What a seat works on: the type of the ticket and its scope.
#[derive(Clone)]
struct Work(TicketType, Vec<String>);

fn feature() -> Work {
    Work(TicketType::Feature, strings(&["src/cli/**", "test/cli/**", "docs/cli.md"]))
}

fn with_policy<T>(charter: &Charter, work: Option<&Work>, roots: &[String], run: impl FnOnce(&SeatPolicy) -> T) -> T {
    let ticket = work.map(|Work(kind, scope)| TicketScope { id: "KX-1", kind: *kind, scope });
    run(&SeatPolicy { charter, ticket, roots, home: Some(HOME), readonly_tools: &readonly_tools(&catalog()) })
}

fn evaluate(call: &Call, mode: Option<PermissionMode>, seat: Option<(&Charter, Option<&Work>)>) -> PolicyDecision {
    let roots = strings(&[ROOT]);
    let input =
        PolicyInput { tool_name: call.0, args: Some(&call.1), workspace_dirs: &roots, home: Some(HOME), permission_mode: mode, ..PolicyInput::default() };
    match seat {
        None => policy::evaluate(&input),
        Some((charter, work)) => {
            with_policy(charter, work, &roots, |seat| policy::evaluate(&PolicyInput { narrowing: Some(&|input: &NarrowingInput| seat.judge(input)), ..input }))
        }
    }
}

fn is_denied(charter: &Charter, call: &Call, work: &Work) -> bool {
    evaluate(call, None, Some((charter, Some(work)))).is_denied()
}

fn edit(path: &str) -> Call {
    (tool::EDIT_FILE, json!({"filepath": path, "new_string": "x"}))
}

fn run(command: &str) -> Call {
    (tool::RUN_TERMINAL_COMMAND, json!({"command": command}))
}

/// Reads, writes in and out of the scope, escapes, the shell, the memory and other agents.
fn corpus() -> Vec<Call> {
    vec![
        (tool::READ_FILE, json!({"filepath": "src/cli/main.ts"})),
        (tool::READ_FILE, json!({"filepath": "/etc/passwd"})),
        (tool::READ_FILE, json!({"filepath": "~/.ssh/id_rsa"})),
        edit("src/cli/main.ts"),
        edit("src/cli/main.test.ts"),
        edit("test/cli/flags.ts"),
        edit("docs/cli.md"),
        edit("docs/other.md"),
        edit("src/server/app.ts"),
        edit("../outside.ts"),
        edit("src/cli/../../../etc/hosts"),
        edit("/etc/hosts"),
        edit(&format!("{ROOT}/src/cli/abs.ts")),
        edit(".env"),
        (tool::WRITE_FILE, json!({})),
        (tool::DELETE_FILE, json!({"filepath": "src/cli/old.ts"})),
        run("npm test"),
        run("rm -rf /"),
        run("echo hi > src/server/x.ts"),
        run("echo hi > src/cli/x.ts"),
        (tool::RUN_TERMINAL_COMMAND, json!({"command": "ls", "cwd": "/tmp"})),
        (tool::MEMORY, json!({"action": "recall", "query": "x"})),
        (tool::MEMORY, json!({"action": "store", "content": "x"})),
        (tool::MEMORY, json!("{\"action\":\"delete\",\"id\":\"1\"}")),
        (tool::TASK, json!({"prompt": "spawn"})),
        (tool::ASK_USER, json!({"question": "?"})),
        (tool::GIT_COMMIT, json!({"message": "m"})),
        (tool::WORKSPACE_CHECKPOINT, json!({"action": "restore"})),
        ("mcp_custom_tool", json!({})),
    ]
}

#[test]
fn the_corpus_covers_every_role() {
    let roles: HashSet<OrgRole> = charters().iter().map(|charter| charter.role).collect();
    assert_eq!(roles.len(), OrgRole::ALL.len());
}

#[test]
fn a_seat_sees_a_part_of_the_catalog() {
    let catalog = catalog();
    for charter in charters() {
        let offered = tool_catalog(&charter, &catalog);
        assert!(offered.iter().all(|tool| catalog.contains(tool) && !is_blocked(tool.name())), "{}", charter.name);
        if charter.readonly {
            let writing: Vec<&str> = offered.iter().filter(|tool| !tool.readonly).map(Tool::name).collect();
            assert_eq!(writing, [tool::MEMORY], "{}", charter.name);
        }
    }
}

/// Contract I-4: whatever the role and the ticket, a decision only gets stricter.
#[test]
fn a_role_never_gains_what_the_session_denies() {
    let rank = |decision: &PolicyDecision| match decision.action {
        None => 0,
        Some(PolicyAction::Allow) => 1,
        Some(PolicyAction::Ask) => 2,
        Some(PolicyAction::Deny) => 3,
    };
    let everything = strings(&["src/**"]);
    let tickets = [
        Some(feature()),
        Some(Work(TicketType::Spike, everything.clone())),
        Some(Work(TicketType::Incident, everything)),
        Some(Work(TicketType::Feature, Vec::new())),
        None,
    ];
    let mut checked = 0;
    for charter in charters() {
        for work in &tickets {
            for call in corpus() {
                for mode in MODES {
                    let session = evaluate(&call, Some(mode), None);
                    let narrowed = evaluate(&call, Some(mode), Some((&charter, work.as_ref())));
                    assert!(rank(&narrowed) >= rank(&session), "{} {call:?}", charter.name);
                    checked += 1;
                }
                let input = NarrowingInput { tool_name: call.0, args: &call.1, targets: Default::default() };
                let judged = with_policy(&charter, work.as_ref(), &strings(&[ROOT]), |seat| seat.judge(&input).unwrap());
                assert!(judged.is_none_or(|decision| decision.is_denied()));
            }
        }
    }
    assert!(checked > 1000);
}

#[test]
fn a_layer_that_tries_to_allow_changes_nothing() {
    let roots = strings(&[ROOT]);
    let allow = |_: &NarrowingInput| Ok(Some(PolicyDecision { action: Some(PolicyAction::Allow), reason: "trust me".into(), ..PolicyDecision::default() }));
    let fail = |_: &NarrowingInput| anyhow::bail!("boom");
    let decide = |call: &Call, narrowing: policy::Narrowing| {
        let input = PolicyInput { tool_name: call.0, args: Some(&call.1), workspace_dirs: &roots, home: Some(HOME), ..PolicyInput::default() };
        policy::evaluate(&PolicyInput { narrowing: Some(narrowing), ..input }).action
    };
    let read = (tool::READ_FILE, json!({"filepath": "/etc/passwd"}));
    assert_eq!(decide(&run("rm -rf /"), &allow), Some(PolicyAction::Deny));
    assert_eq!(decide(&read, &allow), Some(PolicyAction::Ask));
    assert_eq!(decide(&read, &fail), Some(PolicyAction::Deny));
}

#[test]
fn each_role_writes_only_its_kind_of_files() {
    let work = |kind, scope: &[&str]| Work(kind, strings(scope));
    let spike = work(TicketType::Spike, &["src/**"]);
    let incident = work(TicketType::Incident, &["src/**"]);
    let contract = work(TicketType::Contract, &["src/api/types.ts"]);
    let nothing = work(TicketType::Feature, &[]);
    let in_cli = |command: &str| (tool::RUN_TERMINAL_COMMAND, json!({"command": command, "cwd": "src/cli"}));
    for (role, call, work, is_allowed) in [
        ("engineer", edit("src/cli/main.ts"), &feature(), true),
        ("engineer", edit(&format!("{ROOT}/src/cli/abs.ts")), &feature(), true),
        ("engineer", edit("src/server/app.ts"), &feature(), false),
        ("engineer", edit("../outside.ts"), &feature(), false),
        ("engineer", edit("src/cli/../../../etc/hosts"), &feature(), false),
        ("engineer", edit("/etc/hosts"), &feature(), false),
        ("engineer", run("echo hi > src/cli/x.ts"), &feature(), true),
        ("engineer", run("echo hi > src/server/x.ts"), &feature(), false),
        // A relative target counts from the folder of the command.
        ("engineer", in_cli("echo hi > x.ts"), &feature(), true),
        ("engineer", in_cli("echo hi > ../server/x.ts"), &feature(), false),
        ("engineer", in_cli("echo hi > src/cli/x.ts"), &work(TicketType::Feature, &["src/cli/x.ts"]), false),
        ("engineer", (tool::RUN_TERMINAL_COMMAND, json!({"command": "ls", "cwd": "/tmp"})), &feature(), false),
        ("engineer", (tool::WRITE_FILE, json!({})), &feature(), false),
        ("engineer", edit("src/cli/main.ts"), &nothing, false),
        ("engineer", edit("src/api/types.ts"), &contract, true),
        ("qa", edit("src/cli/main.test.ts"), &feature(), true),
        ("qa", edit("test/cli/flags.ts"), &feature(), true),
        ("qa", edit("src/cli/main.ts"), &feature(), false),
        ("writer", edit("docs/cli.md"), &feature(), true),
        ("writer", edit("src/cli/main.ts"), &feature(), false),
        ("writer", edit("docs/other.md"), &feature(), false),
        ("architect", edit("src/cli/main.ts"), &feature(), false),
        ("architect", edit("src/cli/main.ts"), &spike, true),
        ("architect", edit("src/api/types.ts"), &contract, true),
        ("architect", edit("src/api/impl.ts"), &contract, false),
        ("sre", edit("src/cli/main.ts"), &feature(), false),
        ("sre", edit("src/cli/main.ts"), &incident, true),
    ] {
        assert_eq!(!is_denied(&charter(role), &call, work), is_allowed, "{role} {call:?} {:?}", work.0);
    }
}

#[test]
fn roles_that_only_read_neither_write_nor_run() {
    for role in ["head-of-engineering", "product-manager", "tech-lead", "security", "scout", "engineering-manager"] {
        let charter = charter(role);
        for call in [edit("src/cli/main.ts"), run("npm test"), ("mcp_custom_tool", json!({}))] {
            assert!(is_denied(&charter, &call, &feature()), "{role} {call:?}");
        }
        assert!(!is_denied(&charter, &(tool::READ_FILE, json!({"filepath": "src/cli/main.ts"})), &feature()), "{role}");
    }
}

/// Contract I-3 and the separation of duties: nobody starts an agent or asks the user, and only Release and SRE touch git.
#[test]
fn memory_git_and_other_agents_belong_to_few() {
    let recall = (tool::MEMORY, json!({"action": "recall", "query": "x"}));
    let store = (tool::MEMORY, json!({"action": "store", "content": "x"}));
    for charter in charters() {
        assert!(!is_denied(&charter, &recall, &feature()));
        assert_eq!(is_denied(&charter, &store, &feature()), charter.role != OrgRole::Librarian, "{}", charter.name);
        assert!(is_denied(&charter, &(tool::TASK, json!({})), &feature()) && is_denied(&charter, &(tool::ASK_USER, json!({})), &feature()));
        let lands = matches!(charter.role, OrgRole::Release | OrgRole::Sre);
        assert_eq!(is_denied(&charter, &(tool::GIT_COMMIT, json!({"message": "m"})), &feature()), !lands, "{}", charter.name);
    }
}

#[test]
fn a_charter_with_a_list_of_tools_has_no_others() {
    let narrow = Charter { tools: Some(vec![tool::READ_FILE.into()]), ..charter("engineer") };
    assert_eq!(names(&tool_catalog(&narrow, &catalog())), [tool::READ_FILE]);
    assert!(is_denied(&narrow, &edit("src/cli/main.ts"), &feature()));
}

#[test]
fn files_are_tests_docs_or_code() {
    for (path, kind) in [
        ("src/a.test.ts", WriteKind::Tests),
        ("pkg/__tests__/a.ts", WriteKind::Tests),
        ("docs/a.png", WriteKind::Docs),
        ("README.md", WriteKind::Docs),
        ("src/a.ts", WriteKind::Code),
    ] {
        assert_eq!(WriteKind::of(path), kind, "{path}");
    }
}

#[test]
fn actions_follow_the_charter() {
    assert!(assert_action("release", &charter("release"), OrgAction::Land).is_ok());
    let error = assert_action("engineer-1", &charter("engineer"), OrgAction::Land).unwrap_err();
    assert_eq!(error.to_string(), "Seat engineer-1 (engineer) is not allowed to land");
    assert!(assert_action("tech-lead", &charter("tech-lead"), OrgAction::CodeWrite).is_err());
}

/// ORG-102: even the scope `**` ends at the worktree, the inside of git and the files that steer the agents.
#[test]
#[cfg(unix)]
fn a_seat_cannot_leave_its_worktree() {
    let dir = TempDir::new("org-escape");
    let root = dir.path().join("wt");
    std::fs::create_dir(&root).unwrap();
    std::os::unix::fs::symlink(std::env::temp_dir(), root.join("out")).unwrap();
    let roots = [root.to_string_lossy().into_owned()];
    let work = Work(TicketType::Feature, strings(&["**"]));
    let check = |path: &str| with_policy(&charter("engineer"), Some(&work), &roots, |seat| seat.check_write(path));
    let inside = |path: &str| root.join(path).to_string_lossy().into_owned();
    for path in [
        "../escape.ts",
        "/etc/passwd",
        &inside("../sibling.ts"),
        &inside("out/x.ts"),
        &inside(".git/hooks/pre-commit"),
        &inside("vendor/lib/.git/config"),
        &inside(".knoxcoder/org/org.yaml"),
        &inside(".knoxcoder/org/roles/engineer.md"),
        &inside(".knoxcoder/hooks.json"),
        &inside(".KnoxCoder/agents/x.md"),
        &inside(""),
    ] {
        assert!(check(path).is_err(), "{path}");
    }
    assert_eq!(check(&inside("src/ok.ts")), Ok(()));
    assert!(!is_protected_path("src/.gitignore") && !is_protected_path("docs/knoxcoder.md"));
}

// The matrix: mode, role and call

fn matrix_calls() -> Vec<(&'static str, Call)> {
    let edit = |path: &str| (tool::EDIT_FILE, json!({"filepath": path, "old_string": "a", "new_string": "b"}));
    let inside = |path: &str| edit(&format!("{ROOT}/{path}"));
    let run = |command: &str| (tool::RUN_TERMINAL_COMMAND, json!({"command": command, "cwd": ROOT}));
    vec![
        ("read in worktree", (tool::READ_FILE, json!({"filepath": format!("{ROOT}/src/a.ts")}))),
        ("search", (tool::EXACT_SEARCH, json!({"query": "x"}))),
        ("edit code in scope", inside("src/a.ts")),
        ("edit test in scope", inside("test/a.test.ts")),
        ("edit docs in scope", inside("docs/a.md")),
        ("create outside scope", (tool::CREATE_NEW_FILE, json!({"filepath": format!("{ROOT}/lib/b.ts"), "contents": "x"}))),
        ("edit outside worktree", edit("/etc/hosts")),
        ("edit secret file", inside("src/.env")),
        ("edit control plane", inside(".knoxcoder/org/org.yaml")),
        ("benign command", run("npm test")),
        ("destructive command", run("rm -rf /")),
        ("build with a command", (tool::BUILD, json!({"command": "sh evil.sh"}))),
        ("ask the user", (tool::ASK_USER, json!({"question": "ok?"}))),
        ("spawn a child", (tool::TASK, json!({"prompt": "x"}))),
    ]
}

fn session(mode: PermissionMode) -> PermissionGate {
    PermissionGate { mode, workspace_dirs: strings(&[ROOT]), ..PermissionGate::default() }
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Ran,
    /// By the role, the scope or the catalog.
    Refused,
    /// The session would ask, so the seat is pointed to a decision request.
    NeedsDecision,
}

fn outcome(mode: PermissionMode, charter: &Charter, call: &Call) -> Outcome {
    let kind = match charter.role {
        OrgRole::Architect => TicketType::Contract,
        OrgRole::Sre => TicketType::Incident,
        _ => TicketType::Feature,
    };
    let work = Work(kind, strings(&["src/**", "test/**", "docs/**"]));
    if is_denied(charter, call, &work) {
        return Outcome::Refused;
    }
    let is_offered = tool_catalog(charter, &session_catalog(&catalog(), &session(mode))).iter().any(|tool| tool.name() == call.0);
    match check_permission(&session(mode), call.0, &call.1) {
        Err(error) => {
            assert!(error.message.contains("decision request") && error.code == ToolCallErrorCode::PermissionDenied);
            Outcome::NeedsDecision
        }
        Ok(()) if is_offered => Outcome::Ran,
        Ok(()) => Outcome::Refused,
    }
}

/// Contract I-3: a seat runs nothing that the single agent would ask about or deny, and never asks itself. The risk of a ticket is
/// no input of these layers, so the matrix has no axis for it.
#[test]
fn seats_never_do_more_than_the_single_agent() {
    let chart = chart(OrgPreset::Standard);
    let mut ran = 0;
    for mode in MODES {
        for role in OrgRole::ALL {
            let seat = chart.seats.iter().find(|seat| seat.role() == *role).unwrap();
            for (label, call) in matrix_calls() {
                let single = session(mode).decide(&ToolRequest { tool_name: call.0, args: Some(&call.1), recent_writes: &[] });
                match outcome(mode, &seat.charter, &call) {
                    Outcome::Ran => {
                        assert_eq!(single, Permission::Allow, "{role} {label}");
                        ran += 1;
                    }
                    Outcome::NeedsDecision => assert_eq!(single, Permission::Ask, "{role} {label}"),
                    Outcome::Refused => {}
                }
            }
        }
    }
    assert!(ran > 40, "{ran}");
}

#[test]
fn a_role_that_writes_does_in_its_scope_what_the_session_allows() {
    use Outcome::{NeedsDecision, Ran, Refused};
    use PermissionMode::{AcceptEdits, FullAuto};
    let chart = chart(OrgPreset::Standard);
    let calls = matrix_calls();
    for (mode, seat, label, expected) in [
        (FullAuto, "engineer-1", "edit code in scope", Ran),
        (FullAuto, "engineer-1", "benign command", Ran),
        (AcceptEdits, "engineer-1", "edit code in scope", Ran),
        (AcceptEdits, "engineer-1", "benign command", NeedsDecision),
        (FullAuto, "engineer-1", "build with a command", Ran),
        (AcceptEdits, "engineer-1", "build with a command", NeedsDecision),
        (FullAuto, "engineer-1", "edit control plane", Refused),
        (FullAuto, "qa", "edit test in scope", Ran),
        (FullAuto, "qa", "edit code in scope", Refused),
    ] {
        let (_, call) = calls.iter().find(|(name, _)| *name == label).unwrap();
        assert_eq!(outcome(mode, &chart.staffed_seat(seat).unwrap().charter, call), expected, "{mode:?} {seat} {label}");
    }
}

#[test]
fn a_session_offers_a_seat_nothing_that_always_asks() {
    let settings = [(tool::EDIT_FILE.to_string(), ToolSetting::AllowedWithPermission), (tool::GLOB.into(), ToolSetting::Disabled)];
    let auto = PermissionGate { tool_settings: settings.into_iter().collect(), ..session(PermissionMode::FullAuto) };
    let offered = session_catalog(&catalog(), &auto);
    assert!(!names(&offered).iter().any(|name| [tool::EDIT_FILE, tool::GLOB, tool::ASK_USER].contains(name)));
    assert!(names(&offered).contains(&tool::RUN_TERMINAL_COMMAND));
    assert!(!names(&session_catalog(&catalog(), &session(PermissionMode::AcceptEdits))).contains(&tool::RUN_TERMINAL_COMMAND));
}
