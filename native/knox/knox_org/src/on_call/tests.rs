// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A regression on the tree that no check saw: `shared.ts` has a line that only a strict `config.json` rejects, and the config turns
//! strict after the landing. The queue cannot see that, and on-call is there for it.

use super::*;
use crate::crew::Crew;
use crate::department::Department;
use crate::landing::recovery::Outcome;
use crate::outputs::{self, ActionItem, ContributingFactor};
use crate::ports::{VerifyPurpose, VerifyTarget};
use crate::queue::{LandOutcome, QueueOptions};
use crate::testing::project::{Project, at_work, mortal};
use crate::testing::*;
use std::fs;
use std::path::Path;
use std::sync::atomic::Ordering;

const BASE: &str = "line1\nline2\nline3\nline4\nline5\nline6\nline7\nline8\n";
const FILE: &str = "src/shared.ts";
const CONFIG: &str = "config.json";

fn with_bug() -> String {
    BASE.replace("line4", "BUG")
}

fn is_green(config: Option<&str>, shared: Option<&str>) -> bool {
    match config {
        Some("strict\n") => !shared.is_some_and(|text| text.contains("BUG")),
        config => config != Some("broken\n"),
    }
}

/// A crew with on-call, whose seats give these answers.
fn setup(options: QueueOptions, answers: Vec<SeatOutput>) -> (TestDepartment, Crew) {
    let mut test = TestDepartment::new();
    for (path, text) in [("package.json", "{}\n"), (CONFIG, "lax\n"), (FILE, BASE)] {
        test.tree.set(path, Some(text));
    }
    *test.tree.check.lock() = Some(Box::new(|files, _| {
        let text = |path: &str| files.get(path).map(String::as_str);
        Some(is_green(text(CONFIG), text(FILE)))
    }));
    let seats = Arc::new(Seats::answering(answers));
    test.department.queue = options;
    test.department.on_call = Some(Arc::new(Sre { seats: seats.clone() }));
    let crew = crew_of(&test.department, seats);
    (test, crew)
}

fn red(trigger: &str, output: Option<&str>) -> RedTreeReport {
    RedTreeReport { trigger: trigger.into(), source: RedTreeSource::UserBuild, output: output.map(str::to_string), oracle: None, after_ticket: None }
}

async fn report(department: &Department, trigger: &str) -> OnCallResult {
    let sre = Sre { seats: Arc::new(Seats::default()) };
    sre.report(&department.site(None).unwrap(), red(trigger, Some("error: BUG"))).await.unwrap()
}

fn state_of(department: &Department, ticket: &str) -> TicketState {
    department.ticket(ticket).unwrap().state
}

fn postmortem() -> SeatOutput {
    let factor = |text: &str, fact: &str| ContributingFactor { text: text.into(), cites: strings(&[fact]) };
    let item = |title: &str, scope: &str, fact: &str| ActionItem {
        title: title.into(),
        description: String::new(),
        acceptance: strings(&["strict verify in CI"]),
        scope: strings(&[scope]),
        cites: strings(&[fact]),
    };
    SeatOutput::Postmortem(outputs::Postmortem {
        summary: "A latent regression reached the tree.".into(),
        root_cause: "The verify command did not run in strict mode, so the BUG line passed every gate.".into(),
        contributing_factors: vec![factor("QA added no test for strict mode", "P3"), factor("Invented factor", "Z9")],
        action_items: vec![item("Run the verify command in strict mode", "package.json", "T1"), item("Uncited item", "src/**", "nope")],
    })
}

/// ORG-113, ORG-111 and ORG-112: a landing of L3 gets every check, the red tree has its cause in an earlier one, and that one is taken back.
#[tokio::test]
async fn the_landing_that_broke_the_tree_goes_and_the_others_stay() {
    let story = SeatOutput::Incident(outputs::IncidentReport { summary: "Strict\nmode broke.".into(), suspects: Vec::new(), root_cause: Some("BUG".into()) });
    let (test, crew) = setup(QueueOptions { batch_size: 1, ..QueueOptions::default() }, vec![story, postmortem()]);
    test.queued(ticket(1), &[(FILE, &with_bug())]).await;
    assert!(test.land_one().await.is_landed());
    // The user makes the config strict while the second one is verified on a copy from before.
    *test.tree.on_verify.lock() = Some(Box::new(|tree, n| {
        if n == 2 {
            tree.set(CONFIG, Some("strict\n"));
        }
    }));
    test.queued(Ticket { risk: RiskLevel::L3, priority: Priority::P1, ..ticket(2) }, &[("src/feature.ts", "export const f = 1;\n")]).await;
    let land = test.land_all(&[2]).await.remove(0);
    assert_eq!(land.outcome, LandOutcome::Landed);
    let (integrated, tests) = (VerifyPurpose::Integrated, VerifyPurpose::Tests);
    let verifies = test.tree.verifies.lock().clone();
    assert_eq!(verifies[1..4], [(integrated, Some(true)), (tests, Some(true)), (integrated, Some(false))]);
    let oracles = |change: &str| test.store.get::<ChangeRequest>(change).unwrap().unwrap().oracles.iter().map(|oracle| oracle.passed).collect::<Vec<_>>();
    assert_eq!(oracles("CR-2"), [true, true, true, false]);

    let OnCallResult { incident, outcome, culprit, fix_ticket, .. } = land.incident.unwrap();
    let (incident, fix) = (incident.unwrap(), fix_ticket.unwrap());
    assert_eq!((outcome, culprit.as_deref()), (OnCallOutcome::Reverted, Some("KX-1")));
    assert_eq!((incident.state, incident.severity), (IncidentState::Mitigated, IncidentSeverity::Sev1));
    assert_eq!((incident.suspects.as_slice(), incident.fix_ticket.as_ref()), (strings(&["KX-1", "KX-2"]).as_slice(), Some(&fix.id)));
    assert_eq!((test.tree.get(FILE).as_deref(), test.tree.get("src/feature.ts").is_some()), (Some(BASE), true));
    assert_eq!(verifies.last(), Some(&(integrated, Some(true))));
    assert_eq!((state_of(&test, "KX-1"), state_of(&test, "KX-2")), (TicketState::Cancelled, TicketState::Landed));
    assert!(test.tree.has_no_copies() && test.tree.restores.lock().is_empty());
    let summaries: Vec<&str> = incident.timeline.iter().map(|entry| entry.summary.as_str()).collect();
    assert_eq!(
        summaries,
        [
            "Post-land verify red after KX-2: the user's tree is red after landing KX-2 (npm test)",
            "probe: first 0 of 2 landings applied → green",
            "probe: first 1 of 2 landings applied → red",
            "bisect: KX-1 (CR-1) turns the tree red",
            "reverted CR-1 (src/shared.ts) at checkpoint cp-3",
            "user tree after the revert: green",
            "fix ticket KX-3 filed (ready, engineer-1)",
            "SRE: Strict mode broke. Root cause: BUG",
        ]
    );
    assert_eq!((fix.kind, fix.state, fix.assignee.as_deref()), (TicketType::Bug, TicketState::Ready, Some("engineer-1")));
    assert_eq!((fix.priority, fix.risk, fix.reporter.as_str()), (Priority::P1, RiskLevel::L1, "sre"));
    let wanted: Vec<&str> = fix.acceptance.iter().map(|criterion| criterion.text.as_str()).collect();
    assert_eq!(wanted, ["it works", "A new test reproduces the IN-1 regression and passes; the verify command is green"]);
    let memos: Vec<Memo> = test.store.all().unwrap();
    assert!(memos.iter().any(|memo| memo.to.is_seat(CEO_SEAT_ID) && memo.subject == "IN-1: reverted KX-1"));
    let post_land: Vec<_> = test.site(None).unwrap().landings().all().into_iter().map(|record| record.post_land.map(|check| check.passed)).collect();
    assert_eq!(post_land, [None, Some(false)]);

    // Only what cites a fact counts.
    let written = crew.write_postmortem("IN-1").await.unwrap();
    assert_eq!(written.dropped.iter().map(|dropped| dropped.reason.as_str()).collect::<Vec<_>>(), ["cites no fact"; 2]);
    let [item] = written.action_items.as_slice() else { panic!("{written:?}") };
    assert_eq!((item.title.as_str(), item.state, item.kind), ("Run the verify command in strict mode", TicketState::Triaged, TicketType::Chore));
    let incident = written.incident.unwrap();
    assert_eq!((incident.state, incident.postmortem.unwrap().action_items), (IncidentState::Mitigated, vec![fix.id.clone(), item.id.clone()]));
    let text = test.store.get::<Memo>(&written.memo_id.unwrap()).unwrap().unwrap().body;
    for part in ["## Timeline", "review of CR-1 by the tech-lead: approve", "QA added no test for strict mode (P3)"] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(!text.contains("Invented factor"));
    assert_eq!(crew.write_postmortem("IN-1").await.unwrap().skipped.unwrap(), "IN-1 already has a postmortem");

    assert!(crew.resolve_incidents().unwrap().is_empty());
    test.store.put(&Ticket { state: TicketState::Landed, ..fix }, PM).unwrap();
    assert_eq!(crew.resolve_incidents().unwrap(), ["IN-1"]);
    assert_eq!(test.store.get::<Incident>("IN-1").unwrap().unwrap().state, IncidentState::Resolved);
}

#[tokio::test]
async fn a_red_build_of_the_user_is_tried_first() {
    let (test, _) = setup(QueueOptions::default(), Vec::new());
    assert_eq!(report(&test, "npm run build failed").await.outcome, OnCallOutcome::NoSuspects);
    for (n, path, text) in [(1, "src/a.ts", "a\n"), (2, FILE, &with_bug()), (3, "src/c.ts", "c\n")] {
        test.queued(ticket(n), &[(path, text)]).await;
        assert!(test.land_all(&[n]).await[0].is_landed());
    }
    let green = report(&test, "npm run build failed").await;
    assert_eq!((green.outcome, green.incident, green.probes), (OnCallOutcome::NotReproduced, None, 1));
    // Red without any landing: nothing is taken back, and one incident is enough for it.
    test.tree.set(CONFIG, Some("broken\n"));
    for _ in 0..2 {
        let foreign = report(&test, "npm run build failed").await;
        assert_eq!((foreign.outcome, foreign.incident.unwrap().id.as_str()), (OnCallOutcome::NotLandings, "IN-1"));
    }
    assert_eq!((test.store.all::<Incident>().unwrap().len(), test.tree.checkpoints.lock().len()), (1, 3));
    test.tree.set(CONFIG, Some("strict\n"));
    let found = report(&test, "npm run build failed").await;
    assert_eq!((found.outcome, found.culprit.as_deref()), (OnCallOutcome::Reverted, Some("KX-2")));
    assert!(found.probes <= 5, "{}", found.probes);
    assert_eq!([FILE, "src/a.ts", "src/c.ts"].map(|path| test.tree.get(path).unwrap()), [BASE, "a\n", "c\n"]);
    assert_eq!(found.incident.unwrap().severity, IncidentSeverity::Sev2);
    // What was taken back is no suspect any more, and nor is what landed before.
    assert!(suspects(&test.site(None).unwrap()).unwrap().is_empty());
}

#[tokio::test]
async fn it_gives_up_with_nothing_changed() {
    let after_bug = with_bug().replace("line8", "BUG2");
    for (without, broken, outcome, reason) in [
        (None, None, OnCallOutcome::RevertRefused, "undoing CR-1 alone is still red (a later landing depends on it); nothing reverted"),
        (Some(OrgRole::Sre), None, OnCallOutcome::NoSre, "no SRE seat in this org; the CEO decides what to revert"),
        (None, Some(false), OnCallOutcome::RevertRefused, "no space; not reverting"),
        (None, Some(true), OnCallOutcome::Inconclusive, "the tree with every suspect reverted could not be verified"),
    ] {
        let (mut test, _) = setup(QueueOptions::default(), Vec::new());
        test.queued(ticket(1), &[(FILE, &with_bug())]).await;
        test.land_one().await;
        if broken.is_none() {
            test.queued(ticket(2), &[(FILE, &after_bug)]).await;
            test.land_all(&[2]).await;
        }
        if let Some(role) = without {
            let mut chart = (*test.chart).clone();
            chart.seats.retain(|seat| seat.role() != role);
            test.department.office.chart = Arc::new(chart);
        }
        test.tree.has_no_checkpoints.store(broken == Some(false), Ordering::Relaxed);
        if broken == Some(true) {
            *test.tree.check.lock() = Some(Box::new(|files, _| files.get(FILE).is_some_and(|text| text.contains("BUG")).then_some(false)));
        }
        test.tree.set(CONFIG, Some("strict\n"));
        let result = report(&test, "red").await;
        assert_eq!((result.outcome, result.reason.as_deref()), (outcome, Some(reason)));
        assert!(test.tree.get(FILE).unwrap().contains("BUG"));
        assert_eq!(state_of(&test, "KX-1"), TicketState::Landed);
        let incident = result.incident.unwrap();
        assert_eq!(incident.state, IncidentState::Open);
        let memo = test.store.all::<Memo>().unwrap().into_iter().next_back().unwrap();
        assert_eq!((memo.subject, memo.body), (format!("IN-1: {}", outcome.as_str().replace('_', " ")), format!("red\n\n{reason}\n\nerror: BUG")));
    }
}

/// ORG-163: wherever the process dies, the next run ends the revert with every row once, or the landing is still there.
#[tokio::test]
async fn it_dies_at_every_step() {
    const NEW: &str = "src/new.ts";
    let ports = |department: &mut Department| {
        let check = UserTree::default();
        *check.check.lock() = Some(Box::new(|_, target: &VerifyTarget| {
            let text = |path: &str| fs::read_to_string(Path::new(&target.root).join(path)).ok();
            Some(is_green(text(CONFIG).as_deref(), text(FILE).as_deref()))
        }));
        department.primary.verifier = Arc::new(check);
        department.on_call = Some(Arc::new(Sre { seats: Arc::new(Seats::default()) }));
    };
    let (mut kept, mut reverted) = (0, 0);
    for at in 1.. {
        let project = Project::plain(&[(CONFIG, "lax\n"), (FILE, BASE)]).await;
        let (mut department, death) = mortal(&project, TreeSource::Checkpoint, false);
        ports(&mut department);
        let edit = |tree: &crate::trees::TicketTree| {
            fs::write(tree.path.join(FILE), with_bug()).unwrap();
            fs::write(tree.path.join(NEW), "export const n = 1;\n").unwrap();
        };
        queue_ticket(&department, ticket(1), edit).await;
        assert!(department.site(None).unwrap().land("KX-1").await.unwrap().is_landed());
        project.write(CONFIG, "strict\n");
        death.0.store(at, Ordering::Relaxed);
        let dying = department.clone();
        let result = tokio::spawn(async move { report(&dying, "npm test").await.outcome }).await;
        let is_dead = death.0.load(Ordering::Relaxed) == 0;
        assert_eq!(result.is_err(), is_dead, "step {at}: {result:?}");
        let is_open = RevertJournal::exists(&department.store, None);
        department.store.close();

        let mut department = at_work(&project, TreeSource::Checkpoint, Arc::new(project.lander(TreeSource::Checkpoint)));
        ports(&mut department);
        if is_open {
            assert_eq!(report(&department, "npm test").await.outcome, OnCallOutcome::Inconclusive, "step {at}");
        }
        let recovered = department.recover_reverts().await.unwrap();
        assert!(recovered.iter().all(|recovery| recovery.outcome != Outcome::Left), "step {at}: {recovered:?}");
        assert!(!RevertJournal::exists(&department.store, None));
        if state_of(&department, "KX-1") == TicketState::Landed {
            assert_eq!((project.read(FILE), project.read(NEW).is_some()), (Some(with_bug()), true), "step {at}");
            // The user sees the red tree again, and this time nothing dies.
            assert_eq!(report(&department, "npm test").await.outcome, OnCallOutcome::Reverted, "step {at}");
            kept += 1;
        } else {
            reverted += 1;
        }
        assert_eq!((project.read(FILE).as_deref(), project.read(NEW)), (Some(BASE), None), "step {at}");
        assert_eq!(state_of(&department, "KX-1"), TicketState::Cancelled);
        let incidents: Vec<Incident> = department.store.all().unwrap();
        let [incident] = incidents.as_slice() else { panic!("step {at}: {incidents:?}") };
        assert_eq!((incident.state, incident.culprit.as_deref()), (IncidentState::Mitigated, Some("KX-1")), "step {at}");
        let fixes: Vec<Ticket> = department.store.all::<Ticket>().unwrap().into_iter().filter(|ticket| ticket.kind == TicketType::Bug).collect();
        assert_eq!(fixes.iter().map(|fix| Some(&fix.id)).collect::<Vec<_>>(), [incident.fix_ticket.as_ref()], "step {at}");
        assert_eq!(fixes[0].scope, ["src/**", NEW, FILE]);
        let memos: Vec<Memo> = department.store.all().unwrap();
        assert_eq!(memos.iter().filter(|memo| memo.subject == "IN-1: reverted KX-1").count(), 1, "step {at}");
        department.store.close();
        if !is_dead {
            break;
        }
    }
    assert!(kept > 5 && reverted > 5, "{kept} {reverted}");
}
