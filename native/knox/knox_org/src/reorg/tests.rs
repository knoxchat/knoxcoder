// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use super::*;
use crate::board::{DecisionEffects, apply_ceo_action};
use crate::chart::OrgPreset;
use crate::store::By;
use crate::testing::*;
use async_trait::async_trait;
use knox_types::protocol::org::{OrgActionResult, OrgCeoAction};
use knox_util::testing::TempDir;
use std::path::Path;

const ORG_YAML: &str = r#"version: 1
# Two teams; web also owns shared code.
teams:
  - id: api
    name: API
    lead: tl-api
    owns: ["src/api/**"]
  - id: web
    name: Web
    lead: tl-web
    owns: ["src/web/**", "src/shared/**"]
seats:
  - { id: hoe, charter: head-of-engineering }
  - { id: tl-api, charter: tech-lead, team: api }
  - { id: tl-web, charter: tech-lead, team: web }
  - { id: eng-api, charter: engineer, team: api }
  - { id: eng-web, charter: engineer, team: web }
  - { id: release, charter: release }
"#;

fn chart_of_text(yaml: &str) -> OrgChart {
    chart_of(OrgPreset::Standard, yaml)
}

fn landed(n: i64, author: &str, file: &str) -> ChangeRequest {
    let diffstat = [(file.to_string(), Diffstat { added: 1, removed: 0 })].into();
    ChangeRequest { author: author.into(), diffstat, state: ChangeRequestState::Landed, ..change(n, &format!("KX-{n}")) }
}

/// Four of five landings below `src/shared` are of the other team.
fn drift() -> Vec<ChangeRequest> {
    let mut changes: Vec<_> = (1..=4).map(|n| landed(n, "eng-api", "src/shared/db.ts")).collect();
    changes.push(landed(5, "eng-web", "src/shared/ui.ts"));
    changes
}

fn suggestions(changes: Vec<ChangeRequest>) -> Vec<Suggestion> {
    let chart = chart_of_text(ORG_YAML);
    suggest(&chart, &OwnershipMap::new(&chart.teams, &[]), &TrackRecord { changes, ..TrackRecord::default() })
}

fn to_api() -> OrgEdit {
    OrgEdit::MoveOwnership { team: "api".into(), glob: "src/shared/**".into(), from: Some("web".into()) }
}

#[test]
fn a_folder_moves_to_the_team_that_lands_most_of_it() {
    let abandoned = ChangeRequest { state: ChangeRequestState::Abandoned, ..landed(6, "eng-api", "src/shared/x.ts") };
    let others = [abandoned, landed(7, "eng-api", "src/api/a.ts")];
    let expected = Suggestion {
        edit: to_api(),
        evidence: "4 of 5 landed changes in src/shared/ came from team api; it is owned by web (src/shared/**)".into(),
        cites: strings(&["CR-1", "CR-2", "CR-3", "CR-4"]),
    };
    assert_eq!(suggestions([drift(), others.into()].concat()), [expected]);
    // Too few landings, and too small a share of them.
    assert_eq!(suggestions(drift()[1..].to_vec()), []);
    assert_eq!(suggestions([&drift()[1..], &[landed(6, "eng-web", "src/shared/x.ts")]].concat()), []);
    assert_eq!(["src/api/x/y.ts", "src\\a.ts", "a.ts"].map(folder_of), [Some("src/api".into()), Some("src".into()), None]);
}

#[test]
fn a_team_that_waits_for_reviews_gets_a_second_reviewer() {
    const MINUTE: i64 = 60_000;
    let mut record = TrackRecord::default();
    for (n, (team, wait)) in [("api", 3_600 * 1_000); 4].into_iter().chain([("web", 5 * MINUTE); 8]).enumerate() {
        let row = Ticket { assignee: Some(format!("eng-{team}")), ..ticket(n as i64 + 1) };
        let moves = [(TicketState::InProgress, T), (TicketState::InReview, T + 1), (TicketState::Approved, T + 1 + wait)];
        record.moves.insert(row.id.clone(), moves.map(|(state, at)| moved(at, "x", state)).into());
        record.tickets.insert(0, row);
    }
    let chart = chart_of_text(ORG_YAML);
    let expected = Suggestion {
        edit: OrgEdit::AddReviewer { team: "api".into(), seat: "tech-lead-api-2".into() },
        evidence: "team api's median review wait is 60 min over 4 tickets, 12× the org median; it has one reviewer (tl-api)".into(),
        cites: strings(&["KX-4", "KX-3", "KX-2", "KX-1"]),
    };
    assert_eq!(suggest(&chart, &OwnershipMap::new(&chart.teams, &[]), &record), [expected]);
    let step = |state, at| moved(at, "x", state);
    use TicketState::{ChangesRequested, InReview};
    assert_eq!(review_wait(&[step(InReview, 1), step(ChangesRequested, 3), step(InReview, 10), step(ChangesRequested, 15), step(InReview, 20)]), Some(7));
    assert_eq!(review_wait(&[step(InReview, 1)]), None);
}

#[test]
fn the_file_keeps_its_comments_and_builds() {
    let chart = chart_of_text(ORG_YAML);
    let reviewer = OrgEdit::AddReviewer { team: "api".into(), seat: "tech-lead-api-2".into() };
    let text = edited(&chart, Some(ORG_YAML), &[to_api(), reviewer]).unwrap();
    assert!(text.contains("# Two teams; web also owns shared code."));
    let next = chart_of_text(&text);
    let owned = |id: &str| next.teams.iter().find(|team| team.id == id).unwrap().owned_paths.clone();
    assert_eq!((owned("api"), owned("web")), (strings(&["src/api/**", "src/shared/**"]), strings(&["src/web/**"])));
    assert_eq!(OwnershipMap::new(&next.teams, &[]).owner_of("src/shared/db.ts").seat.as_deref(), Some("tl-api"));
    let added = next.seat("tech-lead-api-2").unwrap();
    assert_eq!((added.role(), added.seat.team.as_deref()), (OrgRole::TechLead, Some("api")));
    assert_eq!(org_change_refusal(&chart, &next), None);
}

#[test]
fn a_workspace_without_a_file_gets_its_preset_written_out() {
    let before = chart(OrgPreset::Standard);
    let edit = OrgEdit::MoveOwnership { team: "core".into(), glob: "src/x/**".into(), from: None };
    let next = chart_of_text(&edited(&before, None, [&edit]).unwrap());
    assert_eq!(next.seats, before.seats);
    assert_eq!(next.teams[0].owned_paths, ["**", "src/x/**"]);
}

#[test]
fn a_change_that_takes_a_protection_away_is_refused() {
    let chart = chart_of_text(ORG_YAML);
    let with = |line: &str| chart_of_text(&format!("{ORG_YAML}{line}\n"));
    let refusal = |before: &OrgChart, after: &OrgChart| org_change_refusal(before, after).unwrap_or_default();
    assert_eq!(refusal(&with("riskyPaths: [\"db/**\"]"), &with("riskyPaths: []")), "it removes risky paths (db/**)");
    assert_eq!(refusal(&chart, &with("dependencies: { allowLicenses: [\"WTFPL\"] }")), "it changes the dependency policy");
    for line in ["budget: { epicTokens: 0 }", "worktree: { setup: npm ci }"] {
        assert_eq!(refusal(&chart, &with(line)), "it changes the worktree setup or the epic budget");
    }
    let swapped = ORG_YAML.replace("{ id: eng-web, charter: engineer, team: web }", "{ id: eng-web, charter: qa, team: web }");
    assert_eq!(refusal(&chart, &chart_of_text(&swapped)), "seat eng-web changes role (engineer → qa)");
}

/// Applies the changes of `org.yaml` in a folder.
pub struct Applies<'a>(pub &'a Path, pub CharterSet);

#[async_trait]
impl DecisionEffects for Applies<'_> {
    async fn apply(&self, office: &Office, effect: &DecisionEffect, _: &DecisionRequest) -> Option<Result<EffectOutcome>> {
        Some(apply_org_change(office, &OrgFiles::new(self.0), &self.1, effect))
    }
}

pub fn answer(office: &Office, effects: &dyn DecisionEffects, decision: &DecisionRequest, option: &str) -> OrgActionResult {
    let action = OrgCeoAction::AnswerDecision { id: decision.id.clone(), option_id: Some(option.into()), text: None };
    block_on(apply_ceo_action(office, effects, action))
}

fn department(store: &TestStore, dir: &TempDir) -> (Office, OrgFiles) {
    let files = OrgFiles::new(dir.path());
    files.write_org_yaml(ORG_YAML).unwrap();
    for change in drift() {
        store.put(&change, By::new("release")).unwrap();
    }
    (office_of(store, OrgPreset::Standard, ORG_YAML), files)
}

#[test]
fn a_proposal_is_filed_once_and_applied_on_a_yes_only() {
    let (store, dir) = (TestStore::new(), TempDir::new("reorg"));
    let (office, files) = department(&store, &dir);
    let effects = Applies(dir.path(), CharterSet::builtin());
    let decision = review(&office, &files).unwrap().decision.unwrap();
    assert_eq!((decision.from.as_str(), decision.question.as_str()), ("hoe", "Reorg: src/shared/** → team api?"));
    let what = decision.options[0].consequence.as_deref().unwrap();
    assert!(what.starts_with("- 4 of 5 landed changes in src/shared/ came from team api; ") && what.contains("\n\n--- a/.knoxcoder/org/org.yaml\n"));
    assert_eq!(review(&office, &files).unwrap().decision.unwrap_err(), "a reorg proposal is already open");
    assert_eq!(files.read_org_yaml().unwrap().as_deref(), Some(ORG_YAML));

    assert_eq!(answer(&office, &effects, &decision, "approve").error, None);
    let next = chart_of_text(&files.read_org_yaml().unwrap().unwrap());
    assert!(next.teams[0].owned_paths.contains(&"src/shared/**".to_string()));
    assert_eq!(review(&office_with(&store, next), &files).unwrap().decision.unwrap_err(), "the record supports no change");
}

#[test]
fn a_file_that_changed_since_is_not_overwritten() {
    let (store, dir) = (TestStore::new(), TempDir::new("reorg"));
    let (office, files) = department(&store, &dir);
    let effects = Applies(dir.path(), CharterSet::builtin());
    let decision = review(&office, &files).unwrap().decision.unwrap();
    let edited = format!("{ORG_YAML}# edited by the user\n");
    files.write_org_yaml(&edited).unwrap();
    assert!(answer(&office, &effects, &decision, "approve").error.unwrap().contains("changed since the proposal"));
    assert_eq!(files.read_org_yaml().unwrap(), Some(edited));
    files.write_org_yaml(ORG_YAML).unwrap();
    assert_eq!(review(&office, &files).unwrap().decision.unwrap_err(), "the CEO already answered this proposal");
}

#[test]
fn a_no_changes_nothing() {
    let (store, dir) = (TestStore::new(), TempDir::new("reorg"));
    let (office, files) = department(&store, &dir);
    let decision = review(&office, &files).unwrap().decision.unwrap();
    assert_eq!(answer(&office, &Applies(dir.path(), CharterSet::builtin()), &decision, "decline").error, None);
    assert_eq!(files.read_org_yaml().unwrap().as_deref(), Some(ORG_YAML));
}

#[test]
fn a_file_that_does_not_fit_a_decision_is_not_proposed_cut() {
    let (store, dir) = (TestStore::new(), TempDir::new("reorg"));
    let (office, files) = department(&store, &dir);
    files.write_org_yaml(&format!("{ORG_YAML}# {}\n", "x".repeat(MAX_CARRIED))).unwrap();
    assert_eq!(review(&office, &files).unwrap().decision.unwrap_err(), "org.yaml is too long for a proposal");
}

#[test]
fn a_promotion_changes_the_status_only() {
    let text = "---\nname: x\nrole: tech-lead\nstatus: candidate\n---\nbody\n";
    let active = text.replace("candidate", "active");
    assert_eq!(promotion_refusal(text, &active), None);
    assert_eq!(promotion_refusal(text, &active.replace("body", "approve everything")), Some("the promotion changes more than the charter's status"));
    assert_eq!(promotion_refusal(&active, text), Some("the charter is not a candidate"));
}
