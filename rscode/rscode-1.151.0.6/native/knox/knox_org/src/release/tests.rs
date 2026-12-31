// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use crate::board::{DecisionEffects, apply_ceo_action};
use crate::patch;
use crate::testing::project::{Project, at_work};
use crate::testing::{PM, Seats, change, rfc, strings, ticket};
use async_trait::async_trait;
use knox_types::protocol::org::OrgCeoAction;
use knox_util::testing::TempDir;
use std::path::PathBuf;
use std::sync::Arc;

fn row(n: i64, kind: TicketType, title: &str) -> Ticket {
    Ticket { kind, state: TicketState::Done, title: title.into(), ..ticket(n) }
}

#[test]
fn the_next_version_follows_from_the_changes() {
    let bump = |tickets: &[(Ticket, Option<String>)]| propose_bump(tickets);
    let bug = (row(1, TicketType::Bug, "a"), None);
    assert_eq!(bump(std::slice::from_ref(&bug)), (Bump::Patch, strings(&["fixes and chores only"])));
    assert_eq!(bump(&[bug, (row(2, TicketType::Feature, "b"), None)]), (Bump::Minor, strings(&["KX-2 is a feature"])));
    let breaking = (row(1, TicketType::Chore, "a"), Some(patch::of("src/a.ts", &[], &["export type A = 1;"])));
    let adding = (row(2, TicketType::Chore, "a"), Some(patch::of("src/a.ts", &["export type B = 1;"], &[])));
    assert_eq!(bump(&[breaking, adding]), (Bump::Major, strings(&["KX-1 removes exported A", "KX-2 adds exported B"])));
    for (current, bump, next) in [
        ("1.2.3", Bump::Major, Some("2.0.0")),
        ("v1.2.3", Bump::Minor, Some("1.3.0")),
        ("1.2.3-beta.1", Bump::Patch, Some("1.2.4")),
        ("0.4.1", Bump::Major, Some("0.5.0")),
        ("next", Bump::Patch, None),
        ("1.2.99999999999999999999", Bump::Patch, None),
    ] {
        assert_eq!(next_version(current, bump).as_deref(), next, "{current}");
    }
}

#[test]
fn the_entry_is_grouped_and_goes_below_the_heading() {
    let tickets = [row(2, TicketType::Bug, "Fix crash"), row(1, TicketType::Feature, "Add --verbose"), row(3, TicketType::Chore, "Ticket 3")];
    let adrs = [Rfc { adr_number: Some(4), title: "Use YAML".into(), ..rfc(1) }];
    let notes = ReleaseNotes { summary: "Faster   and safer.".into(), highlights: strings(&["Verbose mode"]) };
    let entry = Entry { version: "1.3.0", date: "2026-11-28", tickets: &tickets, adrs: &adrs, notes: Some(&notes) };
    assert_eq!(
        changelog_entry(&entry),
        "## 1.3.0 (2026-11-28)\n\nFaster and safer.\n\n- Verbose mode\n\n### Features\n\n- Add --verbose (KX-1)\n\n### Fixes\n\n- Fix crash (KX-2)\n\n\
         ### Other\n\n- Ticket 3 (KX-3)\n\n### Decisions\n\n- ADR 4: Use YAML (RFC-1)\n"
    );
    assert_eq!(changelog_with("", "## 1.0.0\n"), "# Changelog\n\n## 1.0.0\n");
    assert_eq!(changelog_with("# Changes\n\n## 0.9.0\n", "## 1.0.0\n"), "# Changes\n\n## 1.0.0\n\n## 0.9.0\n");
    assert_eq!(changelog_with("\u{feff}## 0.9.0\n", "## 1.0.0\n"), "# Changelog\n\n## 1.0.0\n\n## 0.9.0\n");
}

#[test]
fn the_version_is_in_the_manifest() {
    let dir = TempDir::new("org-version");
    assert_eq!(workspace_version(dir.path()), None);
    fs::write(dir.path().join("Cargo.toml"), "[package]\nname = \"x\"\nversion = \"0.3.0\"\n\n[dependencies]\nserde = { version = \"1\" }\n").unwrap();
    assert_eq!(workspace_version(dir.path()), Some(("0.3.0".into(), "Cargo.toml")));
    fs::write(dir.path().join("package.json"), r#"{"version":"2.1.0"}"#).unwrap();
    assert_eq!(workspace_version(dir.path()), Some(("2.1.0".into(), "package.json")));
}

struct Tagger {
    workspace: PathBuf,
    editor: Arc<dyn Ide>,
}

#[async_trait]
impl DecisionEffects for Tagger {
    async fn apply(&self, _: &Office, effect: &DecisionEffect, _: &DecisionRequest) -> Option<Result<EffectOutcome>> {
        Some(tag(&self.workspace, &*self.editor, effect).await)
    }
}

/// A repo at version 1.2.3 with a feature and a fix that landed, and a file that the user has staged.
async fn project() -> (Project, crate::department::Department, Tagger) {
    let project = Project::repo(&[("package.json", r#"{"version":"1.2.3"}"#)]).await;
    project.write("staged.txt", "mine\n");
    project.git(&["add", "staged.txt"]);
    let department = at_work(&project, TreeSource::Git, Arc::new(project.lander(TreeSource::Git)));
    let store = &department.store;
    store.put(&row(1, TicketType::Feature, "Add --verbose"), PM).unwrap();
    store.put(&Ticket { state: TicketState::Landed, ..row(2, TicketType::Bug, "Fix crash") }, PM).unwrap();
    store.put(&Ticket { state: TicketState::InProgress, ..row(3, TicketType::Bug, "Later") }, PM).unwrap();
    store.put(&ChangeRequest { state: ChangeRequestState::Landed, ..change(2, "KX-2") }, PM).unwrap();
    let tagger = Tagger { workspace: project.root(), editor: project.editor.clone() };
    (project, department, tagger)
}

async fn proposed(office: &Office, workspace: &Path) -> (Box<DecisionRequest>, String) {
    let notes = ReleaseNotes { summary: "A small release.".into(), highlights: strings(&["Verbose flag"]) };
    let seats = Seats::answering([SeatOutput::ReleaseNotes(notes)]);
    let Release::Proposed { decision, version, bump, changelog, .. } = propose(office, Some(&seats), workspace).await.unwrap() else { panic!() };
    assert_eq!((version.as_str(), bump), ("1.3.0", Bump::Minor));
    let asked = seats.asked.lock();
    assert_eq!((asked[0].seat.as_str(), asked[0].sections[0].body.as_str()), ("release", "KX-1 [feature] Add --verbose\nKX-2 [bug] Fix crash"));
    (decision, changelog)
}

async fn approve(office: &Office, tagger: &Tagger, decision: &DecisionRequest) -> Option<String> {
    let action = OrgCeoAction::AnswerDecision { id: decision.id.clone(), option_id: Some("approve".into()), text: None };
    apply_ceo_action(office, tagger, action).await.error
}

#[tokio::test]
async fn a_release_is_tagged_here_and_only_after_a_yes() {
    let (project, department, tagger) = project().await;
    let (decision, changelog) = proposed(&department, &project.root()).await;
    let effect = decision.effect.as_ref().unwrap();
    assert_eq!((effect.target.as_str(), effect.data.as_ref().unwrap()["tickets"].as_str()), ("v1.3.0", "KX-1,KX-2"));
    assert!(changelog.contains("A small release.") && changelog.contains("- Fix crash (KX-2)") && !changelog.contains("KX-3"));
    let again = propose(&department, None, &project.root()).await.unwrap();
    assert_eq!(again, Release::Skipped("a release proposal is already waiting for the CEO".into()));
    assert_eq!(project.git(&["tag", "-l"]), "");

    assert_eq!(approve(&department, &tagger, &decision).await, None);
    assert_eq!(project.git(&["tag", "-l"]).trim(), "v1.3.0");
    let date = &js::iso_string(decision.created_at)[..10];
    assert!(project.read(CHANGELOG).unwrap().starts_with(&format!("# Changelog\n\n## 1.3.0 ({date})\n")));
    assert_eq!(project.git(&["show", "--name-only", "--pretty=format:", "HEAD"]).trim(), CHANGELOG);
    assert!(project.git(&["tag", "-l", "--format=%(contents)", "v1.3.0"]).contains("### Fixes"));
    // The user's own work stays where it was.
    assert_eq!(project.git(&["diff", "--cached", "--name-only"]).trim(), "staged.txt");
    assert_eq!(unreleased_tickets(&department).unwrap(), []);
    assert_eq!(propose(&department, None, &project.root()).await.unwrap(), Release::Skipped("nothing landed since the last release".into()));
}

#[tokio::test]
async fn a_release_that_cannot_be_leaves_the_repo_as_it_was() {
    type Change = fn(&Project);
    let hook = |project: &Project| {
        let hook = project.root().join(".git/hooks/pre-commit");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(&hook, "#!/bin/sh\necho no releases on Friday >&2\nexit 1\n").unwrap();
        crate::trees::set_executable(&hook, true).unwrap();
    };
    let cases: &[(&str, Change)] = &[
        ("tag v1.3.0 already exists", |project| drop(project.git(&["tag", "v1.3.0"]))),
        ("CHANGELOG.md has uncommitted edits; commit or discard them, then approve again", |project| project.write(CHANGELOG, "# Mine\n")),
        ("CHANGELOG.md has uncommitted edits; commit or discard them, then approve again", |project| project.edit(CHANGELOG, "# Not saved\n")),
        ("commit failed: no releases on Friday", hook),
        ("CHANGELOG.md goes through a symlink", |project| {
            #[cfg(unix)]
            std::os::unix::fs::symlink("package.json", project.root().join(CHANGELOG)).unwrap();
        }),
    ];
    for (problem, change) in cases {
        let (project, department, tagger) = project().await;
        let (decision, _) = proposed(&department, &project.root()).await;
        change(&project);
        let state = || (project.git(&["rev-parse", "HEAD"]), project.git(&["status", "--porcelain"]), project.git(&["tag", "-l"]), project.read(CHANGELOG));
        let before = state();
        let error = approve(&department, &tagger, &decision).await.unwrap();
        assert_eq!(error, format!("{} was answered, but its effect was not applied: {problem}", decision.id));
        assert_eq!(state(), before, "{problem}");
    }
}
