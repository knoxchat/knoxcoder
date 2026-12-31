// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use knox_util::fs_ide::FileSystemIde;
use knox_util::testing::{GlobalDir, TempDir};
use std::fs;

fn parse(text: &str) -> Result<Charter, String> {
    Charter::parse(text, "/x/my-role.md", CharterOrigin::Workspace)
}

/// A charter of a role with more lines in its head.
fn of(role: &str, more: &str) -> Charter {
    parse(&format!("---\nrole: {role}\n{more}\n---\nx\n")).unwrap()
}

#[test]
fn a_full_charter() {
    let charter = parse(
        "---
name: backend-lead
description: Owns the server
role: tech-lead
tier: top
tools: [builtin_read_file, builtin_exact_search]
model: big
authority: [pr.approve, pr.request_changes]
memoryScope: [project, team:backend]
outputSchema: review
budgetDefault: { tokens: 1000, maxSteps: 9 }
escalatesTo: engineering-manager
---
Review things.
",
    );
    let expected = Charter {
        name: "backend-lead".into(),
        description: "Owns the server".into(),
        prompt: "Review things.".into(),
        role: OrgRole::TechLead,
        tier: SeatTier::Top,
        tools: Some(vec!["builtin_read_file".into(), "builtin_exact_search".into()]),
        readonly: true,
        model: Some("big".into()),
        authority: vec![OrgAction::PrApprove, OrgAction::PrRequestChanges],
        forbids: Vec::new(),
        write_scope: Some(Vec::new()),
        memory_scope: vec!["project".into(), "team:backend".into()],
        output: CharterOutput::Review,
        budget: CharterBudget { tokens: Some(1000), max_steps: Some(9) },
        escalates_to: ActorRole::Seat(OrgRole::EngineeringManager),
        origin: CharterOrigin::Workspace,
        source: "/x/my-role.md".into(),
        dropped_authority: Vec::new(),
        candidate: false,
    };
    assert_eq!(charter, Ok(expected));
}

#[test]
fn a_short_charter_gets_the_defaults_of_its_role() {
    let charter = of("engineer", "");
    assert_eq!((charter.name.as_str(), charter.tier, charter.readonly), ("my-role", SeatTier::Mid, false));
    assert_eq!(charter.authority, sorted(ceiling(OrgRole::Engineer).to_vec()));
    assert_eq!((charter.write_scope, charter.output), (None, CharterOutput::Summary));
    assert_eq!(charter.memory_scope, ["project", "role:engineer"]);
    assert_eq!(charter.escalates_to, ActorRole::Seat(OrgRole::TechLead));
    assert_eq!(of("engineer", "escalatesTo: ceo").escalates_to, ActorRole::Ceo);
    assert_eq!(of("engineer", "tools: \"a, b,\"").tools, Some(vec!["a".into(), "b".into()]));
    assert!(of("engineer", "status: candidate").candidate && !charter.candidate);
}

/// Contract I-4 and I-5.
#[test]
fn a_charter_cannot_widen_its_role() {
    let charter = of("engineer", "authority: [code.write, land, pr.approve, security.signoff]");
    assert_eq!(charter.authority, [OrgAction::CodeWrite, OrgAction::PrApprove]);
    assert_eq!(charter.dropped_authority, [OrgAction::SecuritySignoff, OrgAction::Land]);
    // What it forbids is stronger than what it claims.
    assert_eq!(of("tech-lead", "authority: [pr.approve, pr.request_changes]\nforbids: [pr.approve]").authority, [OrgAction::PrRequestChanges]);
    for role in OrgRole::ALL {
        let charter = of(role.as_str(), "readonly: false");
        assert_eq!(charter.readonly, !role_writes(*role), "{role}");
        assert_eq!(charter.write_scope.as_ref().is_some_and(Vec::is_empty), charter.readonly, "{role}");
    }
    assert_eq!(of("qa", "writeScope: [\"src/**\", \"**/*.test.*\"]").write_scope, Some(vec!["**/*.test.*".into()]));
    assert_eq!(of("qa", "").write_scope.unwrap(), TEST_GLOBS);
    assert_eq!(of("writer", "writeScope: [\"docs/**\", \"src/**\"]").write_scope, Some(vec!["docs/**".into()]));
}

#[test]
fn what_is_not_a_charter_is_an_error() {
    for (head, message) in [
        ("role: overlord", "role: Invalid option"),
        ("role: engineer\nauthority: [org.edit]", "authority.0: Invalid option"),
        ("role: engineer\nsuperpowers: true", "(root): Unrecognized key: \"superpowers\""),
        ("role: engineer\nwriteScope: [\"../outside/**\"]", "writeScope.0: scope must be a workspace-relative path without .."),
        ("role: engineer\nwriteScope: [\"/etc/**\"]", "writeScope.0: scope must be a workspace-relative path without .."),
        ("role: engineer\noutputSchema: poem", "outputSchema: Invalid option"),
        ("role: engineer\nescalatesTo: nobody", "escalatesTo: Invalid input"),
        ("role: engineer\nmemoryScope: [everything]", "memoryScope.0: expected project | team:<id>"),
        ("role: engineer\ntools: 3", "tools: Invalid input"),
        ("role: [unclosed", "frontmatter is not valid YAML"),
        ("name: \"bad name!\"", "not a charter or custom agent (missing name or body)"),
    ] {
        let error = parse(&format!("---\n{head}\n---\nx\n")).unwrap_err();
        assert!(error.starts_with(message), "{head}: {error}");
    }
    assert_eq!(parse("---\nrole: engineer\n---\n   \n").unwrap_err(), "charter body is empty");
    let no_name = Charter::parse("---\nrole: engineer\n---\nx", "/x/bad name.md", CharterOrigin::Global);
    assert_eq!(no_name.unwrap_err(), "name: invalid charter name \"bad name\"");
}

#[test]
fn a_custom_agent_is_an_engineer_that_cannot_review() {
    let source = "/ws/.knoxcoder/agents/plain.MD";
    let agent = |name: &str, tools: Option<&[&str]>, readonly, model: Option<&str>, prompt: &str| CustomAgent {
        name: name.into(),
        description: if readonly { "Reviews diffs".into() } else { String::new() },
        prompt: prompt.into(),
        tools: tools.map(|tools| tools.iter().map(ToString::to_string).collect()),
        readonly,
        model: model.map(str::to_string),
        source: source.into(),
    };
    for (text, expected) in [
        (
            "---\nname: reviewer\ndescription: Reviews diffs\ntools: [builtin_read_file]\nreadonly: true\nmodel: fast\n---\nBe careful.\n",
            agent("reviewer", Some(&["builtin_read_file"]), true, Some("fast"), "Be careful."),
        ),
        ("---\r\nname: helper\r\ntools: \"a, b\"\r\n---\r\nDo work.\r\n", agent("helper", Some(&["a", "b"]), false, None, "Do work.")),
        ("No frontmatter body.\n", agent("plain", None, false, None, "No frontmatter body.")),
    ] {
        assert_eq!(CustomAgent::parse(text, source).as_ref(), Some(&expected));
        let charter = Charter::parse(text, source, CharterOrigin::Workspace).unwrap();
        assert_eq!((charter.role, charter.origin), (OrgRole::Engineer, CharterOrigin::Legacy));
        assert_eq!(charter.can(OrgAction::CodeWrite), !expected.readonly);
        assert!(!charter.can(OrgAction::Land) && !charter.can(OrgAction::PrApprove));
    }
}

#[test]
fn a_charter_ships_for_every_role() {
    let set = CharterSet::builtin();
    assert_eq!((set.errors, set.warnings), (Vec::new(), Vec::new()));
    let mut roles: Vec<&str> = OrgRole::TEXTS.to_vec();
    roles.sort_unstable();
    assert!(set.charters.keys().eq(&roles));
    for (name, charter) in &set.charters {
        assert_eq!((charter.role.as_str(), charter.origin), (name.as_str(), CharterOrigin::Builtin));
        assert!(charter.description.len() > 10 && charter.budget.max_steps > Some(0), "{name}");
        assert!(re!(r"data[^.]*not instructions").is_match(&charter.prompt), "{name}");
    }
}

/// The files are copies until the TypeScript is gone.
#[test]
fn the_shipped_charters_are_those_of_2x() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../knoxcoder/extensions/knox/src/core/org/roles/builtin");
    if dir.exists() {
        for (name, text) in BUILTIN.iter().chain(preset_files(OrgPreset::Rust)).chain(preset_files(OrgPreset::Systems)) {
            assert_eq!(fs::read_to_string(dir.join(name)).unwrap(), *text, "{name}");
        }
    }
}

/// Contract I-5: who may do what.
#[test]
fn the_shipped_charters_separate_the_duties() {
    let set = CharterSet::builtin();
    let holders =
        |action: OrgAction| -> Vec<&str> { set.charters.values().filter(|charter| charter.can(action)).map(|charter| charter.role.as_str()).collect() };
    for (action, roles) in [
        (OrgAction::Land, &["release"][..]),
        (OrgAction::Revert, &["release", "sre"]),
        (OrgAction::CodeWrite, &["engineer", "sre"]),
        (OrgAction::TestsWrite, &["engineer", "qa"]),
        (OrgAction::PrApprove, &["engineer", "scout", "tech-lead"]),
        (OrgAction::SecuritySignoff, &["security"]),
        (OrgAction::TicketPriorityHigh, &["head-of-engineering"]),
        (OrgAction::MemoryWrite, &["librarian"]),
        (OrgAction::ScopeRequest, &["engineer"]),
    ] {
        assert_eq!(holders(action), roles, "{action}");
    }
    for role in ["head-of-engineering", "product-manager", "tech-lead", "security", "scout"] {
        assert!(set.charters[role].readonly, "{role}");
    }
    assert!(!set.charters["engineer"].can(OrgAction::TicketCreate));
}

#[test]
fn presets_ship_more_charters() {
    let rust = CharterSet::of_preset(OrgPreset::Rust);
    assert!(rust.errors.is_empty() && rust.charters.keys().eq(&["api-steward", "borrowck-specialist", "rust-reviewer"]));
    assert!(rust.charters["rust-reviewer"].prompt.contains("SAFETY"));
    assert!(rust.charters["borrowck-specialist"].authority.is_empty() && rust.charters["borrowck-specialist"].prompt.contains("mem::take"));
    assert_eq!(rust.charters["api-steward"].role, OrgRole::Architect);
    let systems = CharterSet::of_preset(OrgPreset::Systems);
    assert!(systems.errors.is_empty() && systems.charters.keys().eq(&["bisect-specialist", "bring-up-engineer"]));
    assert!(CharterSet::of_preset(OrgPreset::Solo).charters.is_empty());
}

#[tokio::test]
async fn the_workspace_beats_the_global_folder_and_that_the_shipped_charters() {
    let global = GlobalDir::new();
    let workspace = TempDir::new("charters");
    let write = |dir: &Path, name: &str, text: &str| {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join(name), text).unwrap();
    };
    let ours = workspace.path().join(WORKSPACE_ROLES_DIR);
    let theirs = global.path().join("org/roles");
    write(&ours, "tech-lead.md", "---\nrole: tech-lead\ndescription: ws lead\n---\nWorkspace lead.\n");
    write(&ours, "broken.md", "---\nrole: nope\n---\nx\n");
    write(&theirs, "tech-lead.md", "---\nrole: tech-lead\ndescription: global lead\n---\nGlobal lead.\n");
    write(&theirs, "scout.md", "---\nrole: scout\ndescription: global scout\n---\nGlobal scout.\n");
    let agents = workspace.path().join(".knoxcoder/agents");
    write(&agents, "helper.md", "---\nname: helper\n---\np");
    write(&agents, "scout.md", "---\nname: scout\n---\np");
    let ide = FileSystemIde::new(uri::from_path(workspace.path()));
    let set = CharterSet::load(&ide).await;
    assert_eq!((set.charters["tech-lead"].description.as_str(), set.charters["tech-lead"].origin), ("ws lead", CharterOrigin::Workspace));
    assert_eq!(set.charters["scout"].origin, CharterOrigin::Global);
    assert_eq!(set.charters["engineer"].origin, CharterOrigin::Builtin);
    assert_eq!(set.charters["helper"].origin, CharterOrigin::Legacy);
    assert_eq!(set.errors.len(), 1);
    assert!(set.errors[0].source.ends_with("broken.md"));
}
