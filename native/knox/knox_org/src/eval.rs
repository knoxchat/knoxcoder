// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The evaluation of the Department (`eval/org`): whole epics with scripted seats, as 2.x ran them. Every request to a seat, every row and
//! every file must be the same ([`Replay::check`]); the tests here add what the rows do not say.

mod candidate;
mod live;

use crate::bench::{BenchRecord, BenchTotals, EpicMetrics, SeededBug};
use crate::board::{NoEffects, apply_ceo_action};
use crate::chart::{BuildOptions, OrgChart, OrgPreset};
use crate::charter::{Charter, CharterOrigin, CharterSet};
use crate::crew::Crew;
use crate::dispatcher::RunOptions;
use crate::drive::TicketRun;
use crate::epic::{Driven, Epics, Outcome};
use crate::hiring::{FailureClass, with_specialist};
use crate::human_seats::{pending_reviews, remind};
use crate::ports::{OrgVerifier, VerifyPurpose, VerifyResult, VerifyTarget};
use crate::roadmap::{self, DAY, Goal, WEEK};
use crate::testing::replay::{Replay, request};
use crate::testing::{PM, chart};
use crate::types::*;
use crate::workflow::WorkflowEnv;
use anyhow::{Result, bail, ensure};
use async_trait::async_trait;
use knox_types::protocol::org::OrgCeoAction;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

/// One of the ten epics of the bench (`benchEpics.ts`).
struct BenchEpic {
    name: &'static str,
    preset: OrgPreset,
    risk: RiskLevel,
    /// The file and a part of the line of a bug that the first change has.
    seeded: Option<(&'static str, &'static str)>,
    /// How often a review and QA find it.
    caught: (usize, usize),
    /// What the tests of the project say about its files.
    is_green: fn(&dyn Fn(&str) -> String) -> bool,
}

static BENCH: [BenchEpic; 10] = {
    use OrgPreset::{Rust, Standard, Systems};
    use RiskLevel::{L1, L2, L3};
    [
        BenchEpic {
            name: "feature",
            preset: Standard,
            risk: L1,
            seeded: None,
            caught: (0, 0),
            is_green: |read| {
                let cli = read("src/cli.ts");
                cli.contains("parseArgs") && (!cli.contains("verbose") || read("test/cli.test.ts").contains("\"--verbose\""))
            },
        },
        BenchEpic {
            name: "bug",
            preset: Standard,
            risk: L1,
            seeded: Some(("src/math.ts", "xs[0] ?? 0")),
            caught: (1, 0),
            is_green: |read| !read("src/math.ts").contains("a + b);") || !read("test/math.test.ts").contains("sum([])"),
        },
        BenchEpic {
            name: "refactor",
            preset: Standard,
            risk: L2,
            seeded: None,
            caught: (0, 0),
            is_green: |read| {
                let has_log = read("src/shared/log.ts").contains("export const log");
                ["src/api/server.ts", "src/web/app.ts"].iter().all(|file| has_log || !read(file).contains("../shared/log"))
            },
        },
        BenchEpic {
            name: "dep_bump",
            preset: Standard,
            risk: L3,
            seeded: None,
            caught: (0, 0),
            is_green: |read| {
                let package: serde_json::Value = serde_json::from_str(&read("package.json")).unwrap_or_default();
                package["dependencies"]["left-pad"].as_str().is_some_and(|version| !version.is_empty())
            },
        },
        BenchEpic {
            name: "flaky",
            preset: Standard,
            risk: L1,
            seeded: Some(("test/timer.test.ts", "retry: 3")),
            caught: (0, 1),
            is_green: |read| read("test/timer.test.ts").contains("delay"),
        },
        BenchEpic {
            name: "security",
            preset: Standard,
            risk: L3,
            seeded: Some(("src/auth/login.ts", ".toString(\"hex\") === stored")),
            caught: (1, 0),
            is_green: |read| read("src/auth/login.ts").contains("export function check"),
        },
        BenchEpic { name: "docs", preset: Standard, risk: L1, seeded: None, caught: (0, 0), is_green: |_| true },
        BenchEpic {
            name: "rust_borrow",
            preset: Rust,
            risk: L1,
            seeded: None,
            caught: (0, 0),
            is_green: |read| !read("src/parser.rs").contains("let first = &tokens[0];"),
        },
        BenchEpic {
            name: "kconfig",
            preset: Systems,
            risk: L3,
            seeded: None,
            caught: (0, 0),
            // Each symbol that another one depends on is there.
            is_green: |read| {
                let text = read("drivers/foo/Kconfig");
                let mut needed = re!(r"depends on (\w+)").captures_iter(&text);
                needed.all(|name| text.lines().any(|line| line.strip_prefix("config ").is_some_and(|rest| rest.trim_end() == &name[1])))
            },
        },
        BenchEpic {
            name: "parallel",
            preset: Standard,
            risk: L1,
            seeded: None,
            caught: (0, 0),
            is_green: |read| re!(r#"mode = "[A-Z]+""#).is_match(&read("src/config.ts")),
        },
    ]
};

struct Ran {
    epic: Epic,
    driven: Driven,
    /// The designs that the CEO approved.
    approved: Vec<String>,
}

/// Runs the request of the CEO, who then approves every design that waits, as often as one does.
async fn run(replay: &Replay) -> Ran {
    run_epic(replay, replay.message()).await.unwrap()
}

async fn run_epic(crew: &Crew, message: &str) -> Result<Ran> {
    let (epic, mut driven) = match crew.run_epic(request(message), &mut |_| Ok(()), &RunOptions::default()).await? {
        Outcome::Epic { epic, driven, .. } => (epic, *driven),
        Outcome::FastPath(risk) => bail!("the chat does it: {risk:?}"),
    };
    let mut approved = Vec::new();
    for _ in 0..3 {
        let mut waiting: Vec<Rfc> = crew.store.in_states(&[RfcState::Approved.as_str()])?;
        waiting.retain(|rfc| rfc.risk == RiskLevel::L3 && !rfc.approvals.iter().any(|approval| approval.seat == CEO_SEAT_ID));
        if waiting.is_empty() {
            break;
        }
        for rfc in waiting {
            approved.push(rfc.id.clone());
            let result = apply_ceo_action(crew, &NoEffects, OrgCeoAction::ApproveRfc { id: rfc.id }).await;
            ensure!(result.ok, "{result:?}");
        }
        let designs = std::mem::take(&mut driven.designs);
        driven = crew.continue_epic(&epic.id, &RunOptions::default()).await?;
        driven.designs.splice(..0, designs);
    }
    Ok(Ran { epic, driven, approved })
}

/// The numbers of the epic, with every patch that a seat ever made.
fn measure(replay: &Replay, epic: &str, seeded: &[(&str, &str)]) -> EpicMetrics {
    let mut record = BenchRecord::load(&replay.store).unwrap();
    for change in replay.store.all::<ChangeRequest>().unwrap() {
        let known = record.patches.entry(change.id).or_default();
        let captured = replay.test.trees.captured.lock();
        let own = captured.iter().filter(|(ticket, _)| *ticket == change.ticket_id).map(|(_, patch)| (String::new(), patch.clone()));
        known.extend(own);
    }
    let seeded: Vec<SeededBug> = seeded.iter().map(|(file, marker)| SeededBug { ticket_id: "KX-1", file, marker }).collect();
    record.measure(epic, &seeded, |seat| replay.env.role_of(seat))
}

/// ORG-120: ten epics land green, every bug that an engineer put in is caught before, and the CEO acts only in the inbox.
#[tokio::test]
async fn the_bench() {
    let mut measured = Vec::new();
    for BenchEpic { name, preset, risk, seeded, caught, is_green } in &BENCH {
        println!("{name}");
        let mut replay = Replay::with_chart(name, chart(*preset));
        if *name == "parallel" {
            replay.all_green_in_any_order();
        }
        let Ran { epic, driven, approved } = run(&replay).await;
        replay.check();
        assert_eq!(replay.store.get::<Epic>(&epic.id).unwrap().unwrap().state, EpicState::Done);
        assert!(replay.store.verify().unwrap().problems.is_empty());
        let files = replay.test.tree.files.lock().clone();
        assert!(is_green(&|path| files.get(path).cloned().unwrap_or_default()));
        let tickets = replay.tickets_of(&epic.id).unwrap();
        assert_eq!(tickets.iter().map(|ticket| ticket.risk).max(), Some(*risk));
        assert_eq!(approved.is_empty(), *risk != RiskLevel::L3);
        let metrics = measure(&replay, &epic.id, seeded.as_slice());
        assert_eq!((metrics.landed_green, metrics.reopened, metrics.ceo_interrupts), (tickets.len(), 0, 0));
        assert_eq!((metrics.seeded, metrics.caught.review, metrics.caught.qa), (seeded.iter().count(), caught.0, caught.1));
        assert!(metrics.violations.is_empty() && metrics.escaped.is_empty(), "{metrics:?}");
        if *name == "parallel" {
            assert_eq!(driven.dispatched.stats.peak_lanes, 2);
        }
        measured.push(metrics);
    }
    let totals = BenchTotals::of(&measured);
    assert_eq!((totals.epics, totals.landed_green_rate, totals.reopen_rate, totals.catch_rate), (10, 1.0, 0.0, 1.0));
    assert_eq!((totals.violations, totals.ceo_interrupts_per_epic), (0, 0.0));
}

/// ORG-142, ORG-144: a charter that is on trial leads the paths it knows. Its reviews replace those of the tech lead.
#[tokio::test]
async fn a_candidate_on_the_bench() {
    let kconfig = FailureClass::of("drivers/foo/Kconfig").unwrap();
    let api = &FailureClass { id: "api", label: "public API", globs: &["src/**"] };
    for (name, preset, class, charter, reviewers) in [
        ("hiring", OrgPreset::Systems, kconfig, "kconfig-specialist", ["kconfig-specialist", "security"].as_slice()),
        ("marketplace", OrgPreset::Standard, api, "api-reviewer", ["api-reviewer"].as_slice()),
    ] {
        let mut charters = CharterSet::builtin().staffed_from(preset);
        let text = format!("---\nname: {charter}\ndescription: Reviews {}\nrole: tech-lead\noutputSchema: review\n---\nYou review it.\n", class.label);
        charters.charters.insert(charter.into(), Charter::parse(&text, "bench.md", CharterOrigin::Workspace).unwrap());
        let base = OrgChart::build(None, &charters, &BuildOptions { preset: Some(preset), source: None }).unwrap().0;
        let yaml = with_specialist(&base, None, charter, class).unwrap();
        let replay = Replay::with_chart(name, OrgChart::of_yaml(&yaml, "org.yaml", &charters, preset).unwrap().0);
        let ran = run(&replay).await;
        replay.check();
        let metrics = measure(&replay, &ran.epic.id, &[]);
        assert_eq!((metrics.landed_green, metrics.violations.len()), (1, 0));
        let mut by: Vec<String> = replay.store.all::<Review>().unwrap().into_iter().map(|review| review.reviewer).collect();
        by.sort();
        assert_eq!(by, reviewers);
    }
}

/// A design that is rejected goes back to its author with the findings. One that nobody approves holds the ticket after two drafts.
#[tokio::test]
async fn designs() {
    let replay = Replay::new("design_review_redo");
    assert_eq!(run(&replay).await.approved, ["RFC-2"]);
    replay.check();
    let replay = Replay::new("design_review_stuck");
    let Ran { driven, approved, .. } = run(&replay).await;
    replay.check();
    let [design] = driven.designs.as_slice() else { panic!("{:?}", driven.designs) };
    assert_eq!((design.rounds, design.awaits_ceo, approved.len()), (2, false, 0));
    assert!(design.reason.as_ref().unwrap().contains("2 RFC drafts without approval"), "{design:?}");
}

/// ORG-032: the way of a ticket and what can happen on it.
#[tokio::test]
async fn a_flag_with_a_test() {
    use TicketState::{Done, Escalated, Landed};
    for (name, stages, state) in [
        ("golden_whole", "engineer review engineer review qa land accept docs", Done),
        // The tree is red with the change, and then nobody can read the review of the next one.
        ("golden_bounce", "engineer review engineer review qa land engineer review review", Escalated),
        ("golden_open_criteria", "engineer review engineer review qa land accept docs", Landed),
        ("golden_security", "engineer review qa security engineer review qa land accept docs", Done),
    ] {
        println!("{name}");
        let replay = Replay::new(name);
        let Ran { epic, driven, .. } = run(&replay).await;
        replay.check();
        let [run] = driven.dispatched.runs.as_slice() else { panic!("{:?}", driven.dispatched) };
        assert_eq!((run.stages.join(" ").as_str(), run.state), (stages, state));
        assert_eq!(replay.store.get::<Epic>(&epic.id).unwrap().unwrap().state, if state == Done { EpicState::Done } else { EpicState::Open });
        assert!(replay.test.tree.has_no_copies() && replay.test.tree.restores.lock().is_empty());
        assert!(replay.store.verify().unwrap().problems.is_empty());
    }
}

/// Contract I-7: the chat does what is small.
#[tokio::test]
async fn a_typo_is_nothing_for_the_department() {
    let replay = Replay::new("golden_fast_path");
    let outcome = replay.run_epic(request(replay.message()), &mut |_| panic!("no epic"), &RunOptions::default()).await.unwrap();
    assert!(matches!(outcome, Outcome::FastPath(risk) if risk.level == RiskLevel::L0));
    assert_eq!(replay.store.latest_seq().unwrap(), 0);
    replay.check();
}

/// Has no answer for the tests.
struct Crashes(Arc<dyn OrgVerifier>);

#[async_trait]
impl OrgVerifier for Crashes {
    async fn verify(&self, target: &VerifyTarget) -> Result<VerifyResult> {
        if target.purpose == VerifyPurpose::Tests {
            bail!("test runner crashed");
        }
        self.0.verify(target).await
    }
}

#[tokio::test]
async fn a_stage_that_fails_stops_its_ticket() {
    let mut replay = Replay::new("golden_crash");
    replay.crew.department.primary.verifier = Arc::new(Crashes(replay.primary.verifier.clone()));
    let ran = run(&replay).await;
    replay.check();
    let TicketRun { state, stopped, .. } = &ran.driven.dispatched.runs[0];
    assert_eq!((*state, stopped.as_deref()), (TicketState::Escalated, Some("test runner crashed")));
    assert!(ran.driven.report.unwrap().markdown.contains("KX-1 Add --verbose flag — escalated"));
}

/// ORG-067: two teams with three tickets at once. One conflicts with what the user edits meanwhile, and one is green alone and red on the tree.
#[tokio::test]
async fn two_teams() {
    let yaml = "version: 1
teams:
  - { id: api, name: API, lead: tl-api, owns: [\"src/api/**\"] }
  - { id: web, name: Web, lead: tl-web, owns: [\"src/web/**\", \"src/shared/**\"] }
headcount: { seatsInFlight: 4, worktrees: 6 }
seats:
  - { id: hoe, charter: head-of-engineering }
  - { id: pm, charter: product-manager }
  - { id: em, charter: engineering-manager }
  - { id: tl-api, charter: tech-lead, team: api }
  - { id: tl-web, charter: tech-lead, team: web }
  - { id: eng-api, charter: engineer, team: api }
  - { id: eng-web, charter: engineer, team: web, count: 2 }
  - { id: qa, charter: qa }
  - { id: release, charter: release }
";
    let mut replay = Replay::with_org_yaml("multi_team", yaml);
    replay.is_parallel = true;
    let is_green = |files: &crate::testing::Files| {
        let has = |path: &str, text: &str| files.get(path).is_some_and(|file| file.contains(text));
        let (web, config) = ("src/web/c.ts", "src/shared/config.ts");
        !(has(web, "OLD_NAME") && has(config, "NEW_NAME")) && !(has(web, "NEW_NAME") && has(config, "OLD_NAME"))
    };
    *replay.test.tree.check.lock() = Some(Box::new(move |files, _| Some(is_green(files))));
    let Ran { driven, .. } = run(&replay).await;
    replay.check();
    let stats = driven.dispatched.stats;
    assert_eq!((stats.peak_lanes, stats.peak_seats), (3, 3));
    let mut rebases = replay.test.trees.rebases.lock().clone();
    rebases.sort();
    assert_eq!(rebases, ["KX-2", "KX-3"]);
    let retro = driven.retro.unwrap();
    assert_eq!(retro.dropped.iter().map(|dropped| dropped.reason.as_str()).collect::<Vec<_>>(), ["cites no fact from this retro"]);
    assert!(is_green(&replay.test.tree.files.lock()));
}

/// ORG-145: a person holds the seat that owns `src/ui/**`.
#[tokio::test]
async fn a_person_in_a_seat() {
    let yaml = "version: 1
teams:
  - { id: core, name: Core, lead: tech-lead, owns: [\"**\"] }
  - { id: ui, name: UI, lead: ui-lead, owns: [\"src/ui/**\"] }
seats:
  - { id: head-of-engineering, charter: head-of-engineering }
  - { id: product-manager, charter: product-manager }
  - { id: architect, charter: architect }
  - { id: engineering-manager, charter: engineering-manager, team: core }
  - { id: tech-lead, charter: tech-lead, team: core }
  - { id: ui-lead, charter: tech-lead, team: ui, holder: human, slaHours: 4 }
  - { id: engineer, charter: engineer, team: core, count: 2 }
  - { id: qa, charter: qa, team: core }
  - { id: security, charter: security, onDemand: true }
  - { id: release, charter: release }
";
    let mut replay = Replay::with_org_yaml("human_seats", yaml);
    // 2.x also gave a number to a review that it refused.
    replay.is_parallel = true;
    let go_on = async || replay.continue_epic("EP-1", &RunOptions::default()).await.unwrap();
    let asked = || replay.store.all::<Memo>().unwrap().iter().filter(|memo| memo.subject.starts_with("Review requested:")).count();
    let waiting = || pending_reviews(&replay).unwrap().into_iter().map(|review| review.change_request.clone()).next();

    let ran = run(&replay).await;
    let TicketRun { state, stopped, .. } = &ran.driven.dispatched.runs[0];
    assert_eq!((*state, stopped.as_ref().unwrap().contains("waiting for ui-lead")), (TicketState::InReview, true), "{stopped:?}");
    assert_eq!(asked(), 1);
    go_on().await;
    assert_eq!(asked(), 1);

    // The time that the seat promises for a review.
    assert_eq!(remind(&replay).unwrap(), []);
    let hour = 3_600_000;
    let clock = &replay.test.records.clock;
    let start = clock.load(Ordering::Relaxed);
    clock.store(start + 5 * hour, Ordering::Relaxed);
    assert_eq!(remind(&replay).unwrap().iter().map(|memo| memo.to.is_seat("ui-lead")).collect::<Vec<_>>(), [true]);
    assert_eq!(remind(&replay).unwrap(), []);
    clock.store(start + 10 * hour, Ordering::Relaxed);
    assert_eq!(remind(&replay).unwrap().len(), 1);

    let first = waiting().unwrap();
    let review = |change: &ChangeRequest, verdict: &str, summary: Option<&str>| OrgCeoAction::SubmitReview {
        seat: "ui-lead".into(),
        change_request_id: change.id.clone(),
        diff_hash: change.head_diff_hash.clone(),
        verdict: verdict.into(),
        summary: summary.map(str::to_string),
        findings: None,
    };
    for (action, problem) in [
        (review(&ChangeRequest { head_diff_hash: "0".repeat(64), ..first.clone() }, "approve", None), "moved"),
        (review(&first, "request_changes", None), "what needs to change"),
    ] {
        let error = apply_ceo_action(&replay, &NoEffects, action).await.error.unwrap();
        assert!(error.contains(problem), "{error}");
    }
    replay.act(review(&first, "request_changes", Some("Capitalise it: Save"))).await;
    go_on().await;
    let second = waiting().unwrap();
    assert_ne!(first.head_diff_hash, second.head_diff_hash);
    let error = apply_ceo_action(&replay, &NoEffects, review(&first, "approve", None)).await.error.unwrap();
    assert!(error.contains("moved") && asked() == 2, "{error}");
    replay.act(review(&second, "approve", None)).await;
    go_on().await;
    replay.check();
    assert!(waiting().is_none());
}

/// ORG-140: the roadmap of the CEO's goal, over ticks of a scheduler that remembers nothing.
#[tokio::test]
async fn a_roadmap() {
    let replay = Replay::new("roadmap_whole");
    let tick = async || {
        let epics = Epics { crew: replay.crew.clone(), options: RunOptions::default() };
        roadmap::tick(&replay, &*replay.seats, &epics, "RM-1", &mut HashMap::new(), &replay.cancel).await.unwrap()
    };
    let goal = Goal { text: "Every export has a 2 suffix this quarter".into(), weeks: Some(12), ..Goal::default() };
    let (_, decision) = roadmap::draft(&replay, &*replay.seats, &goal).await.unwrap();
    // A draft does nothing.
    assert_eq!(tick().await.started, None);
    replay.act(OrgCeoAction::AnswerDecision { id: decision.id, option_id: Some("approve".into()), text: None }).await;
    assert_eq!(tick().await.started, Some(("it-1".into(), Some("EP-1".into()))));
    assert_eq!(tick().await.started, Some(("it-2".into(), Some("EP-2".into()))));
    replay.test.records.clock.fetch_add(WEEK + DAY, Ordering::Relaxed);
    let last = tick().await;
    assert!(last.closed);
    let report = replay.store.get::<Memo>(&last.report.unwrap()).unwrap().unwrap();
    assert!(report.body.contains("Progress: 2/2 items") && report.body.contains("## Shipped this week"), "{}", report.body);
    replay.check();
}

#[tokio::test]
async fn a_roadmap_stops_at_its_budget() {
    let replay = Replay::new("roadmap_budget");
    let tick = async || {
        let epics = Epics { crew: replay.crew.clone(), options: RunOptions::default() };
        roadmap::tick(&replay, &*replay.seats, &epics, "RM-1", &mut HashMap::new(), &replay.cancel).await.unwrap()
    };
    let approve = async |id: &str| replay.act(OrgCeoAction::AnswerDecision { id: id.into(), option_id: Some("approve".into()), text: None }).await;
    let goal = Goal { text: "Rename things".into(), budget_tokens: Some(1_000), ..Goal::default() };
    approve(&roadmap::draft(&replay, &*replay.seats, &goal).await.unwrap().1.id).await;
    replay.act(OrgCeoAction::Pause { epic_id: None }).await;
    assert_eq!(tick().await.started, None);
    replay.act(OrgCeoAction::Resume { epic_id: None }).await;
    assert_eq!(tick().await.started.unwrap().0, "it-1");
    let capped = tick().await;
    assert!(capped.plan.over_budget && capped.plan.tokens > 1_000 && capped.started.is_none(), "{capped:?}");
    // It asks once.
    let first = capped.budget_decision.unwrap();
    assert_eq!(tick().await.budget_decision.as_ref(), Some(&first));
    approve(&first).await;
    let still = tick().await;
    assert!(still.started.is_none() && still.budget_decision.unwrap() != first);
    let mut row = replay.store.get::<Roadmap>("RM-1").unwrap().unwrap();
    assert_eq!(row.budget.as_ref().unwrap().tokens, Some(1_500));
    row.budget = Some(Budget { tokens: Some(1_000_000), ..Budget::default() });
    replay.store.put(&row, PM).unwrap();
    assert_eq!(tick().await.started.unwrap().0, "it-2");
    replay.check();
}
