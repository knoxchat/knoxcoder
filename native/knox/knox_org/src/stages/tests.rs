// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use crate::crew::Crew;
use crate::drive::DriveLimits;
use crate::outputs::{OutputKind, SeatOutput};
use crate::ports::{OrgVerifier, VerifyResult, VerifyTarget};
use crate::rounds::Rounds;
use crate::session::{SeatRequest, SeatRunner, SeatSession, Section};
use crate::store::By;
use crate::testing::project::{Project, at_work};
use crate::testing::{PM, TestDepartment, crew_of, epic, session_row, strings, ticket};
use crate::types::*;
use anyhow::{Context, Result};
use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::json;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const GREET: &str = "exports.greet = () => 'hi';\n";
const RED: &str = "console.error('1 failing'); process.exit(1);\n";
const SOURCES: [TreeSource; 2] = [TreeSource::Checkpoint, TreeSource::Git];

type Edit = Box<dyn FnOnce(&Path) + Send>;

/// Every session of an engineer makes the next edit in the checkout, and reviews go as they are told.
#[derive(Default)]
struct Scripted {
    edits: Mutex<VecDeque<Edit>>,
    verdicts: Mutex<VecDeque<&'static str>>,
    asked: Mutex<Vec<(OutputKind, Vec<Section>)>>,
}

impl Scripted {
    fn new(edits: Vec<Edit>, verdicts: &[&'static str]) -> Arc<Self> {
        Arc::new(Self { edits: Mutex::new(edits.into()), verdicts: Mutex::new(verdicts.iter().copied().collect()), asked: Mutex::default() })
    }

    fn sections_of(&self, output: OutputKind) -> Vec<Vec<Section>> {
        self.asked.lock().iter().filter(|(asked, _)| *asked == output).map(|(_, sections)| sections.clone()).collect()
    }
}

#[async_trait]
impl SeatRunner for Scripted {
    async fn run(&self, request: SeatRequest) -> Result<SeatSession> {
        self.asked.lock().push((request.output, request.sections));
        let answer = match request.output {
            OutputKind::ChangeRequest => {
                let edit = self.edits.lock().pop_front();
                if let Some(edit) = edit {
                    edit(&request.tree.context("an engineer needs a checkout")?.path);
                }
                json!({ "summary": "done" })
            }
            OutputKind::Review => {
                let verdict = self.verdicts.lock().pop_front().unwrap_or("approve");
                let finding = json!({ "file": "src/greet.js", "severity": "major", "message": "again" });
                json!({ "verdict": verdict, "summary": "", "findings": if verdict == "approve" { json!([]) } else { json!([finding]) } })
            }
            OutputKind::TestReport => json!({ "verdict": "pass", "summary": "ok" }),
            other => anyhow::bail!("no script for {other}"),
        };
        Ok(SeatSession { output: SeatOutput::parse(request.output, &answer.to_string()).unwrap(), ledger_id: None })
    }
}

fn append(path: &'static str, text: &'static str) -> Edit {
    Box::new(move |root| {
        let old = std::fs::read_to_string(root.join(path)).unwrap();
        std::fs::write(root.join(path), old + text).unwrap();
    })
}

fn write(path: &'static str, text: &'static str) -> Edit {
    Box::new(move |root| std::fs::write(root.join(path), text).unwrap())
}

/// Red when `test.js` ends the process with an error.
struct RunsTests;

#[async_trait]
impl OrgVerifier for RunsTests {
    async fn verify(&self, target: &VerifyTarget) -> Result<VerifyResult> {
        let passed = !std::fs::read_to_string(target.root.join("test.js"))?.contains("process.exit(1)");
        let command = Some("npm test".to_string());
        let oracle = SoulOracle { kind: OracleKind::Test, passed, command: command.clone(), signature: None };
        Ok(VerifyResult { oracle: Some(oracle), output: if passed { "1 passing" } else { "1 failing" }.into(), command })
    }
}

async fn project(source: TreeSource) -> Project {
    let files = [("src/greet.js", GREET), ("test.js", "console.log('1 passing');\n"), ("package.json", "{}\n")];
    if source == TreeSource::Git { Project::repo(&files).await } else { Project::plain(&files).await }
}

/// A Department with rounds that works in a project.
fn crew(project: &Project, source: TreeSource, seats: &Arc<Scripted>) -> Crew {
    let mut department = at_work(project, source, Arc::new(project.lander(source)));
    department.primary.verifier = Arc::new(RunsTests);
    department.rounds = Some(Rounds(project.trees(source).checkouts().store().clone()));
    crew_of(&department, seats.clone())
}

fn ready(n: i64) -> Ticket {
    Ticket { assignee: Some("engineer-1".into()), scope: strings(&["**"]), estimate: Some(1), ..ticket(n) }
}

/// ORG-193: a reviewer sees what moved since the last review.
#[tokio::test]
async fn a_second_review_shows_what_changed_since_the_first() {
    for source in SOURCES {
        let project = project(source).await;
        let seats = Scripted::new(vec![append("src/greet.js", "// one\n"), append("src/greet.js", "// two\n")], &["request_changes", "approve"]);
        let crew = crew(&project, source, &seats);
        crew.store.put(&ready(1), PM).unwrap();
        let lane = crew.lane(None).unwrap();
        for state in [TicketState::ChangesRequested, TicketState::Approved] {
            assert_eq!(lane.engineer("KX-1", &[]).await.unwrap().problem, None);
            assert_eq!(lane.review("KX-1").await.unwrap().ticket.state, state);
        }
        let rounds = crew.rounds.as_ref().unwrap();
        let facts: Vec<_> = rounds.list("KX-1").iter().map(|round| (round.n, round.seat.clone(), round.oracle.as_ref().map(|oracle| oracle.passed))).collect();
        assert_eq!(facts, [(1, "engineer-1".to_string(), Some(true)), (2, "engineer-1".to_string(), Some(true))]);
        assert_eq!(crew.store.all::<ChangeRequest>().unwrap()[0].round, Some(2));
        let reviews = seats.sections_of(OutputKind::Review);
        let since = |sections: &[Section]| sections.iter().find(|section| section.title.starts_with("Since the last review")).cloned();
        assert!(since(&reviews[0]).is_none());
        let delta = since(&reviews[1]).unwrap();
        assert_eq!(delta.title, "Since the last review (round 1 to 2)");
        assert!(delta.body.contains("+// two") && !delta.body.contains("+// one"), "{}", delta.body);
        assert!(rounds.diff("KX-1", 0, 2).await.unwrap().contains("+// one\n+// two"));
        // Only a tree without git needs the words about it.
        let is_told = seats.sections_of(OutputKind::ChangeRequest)[0].iter().any(|section| section.title == "This checkout");
        assert_eq!(is_told, source == TreeSource::Checkpoint);
    }
}

#[tokio::test]
async fn a_lost_checkout_gets_its_last_round_back_on_a_tree_that_moved() {
    for source in SOURCES {
        let project = project(source).await;
        let script: Edit = Box::new(|root| {
            append("src/greet.js", "// mine\n")(root);
            write("run.sh", "#!/bin/sh\n")(root);
            #[cfg(unix)]
            std::fs::set_permissions(root.join("run.sh"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        });
        let first = crew(&project, source, &Scripted::new(vec![script], &[]));
        first.store.put(&ready(1), PM).unwrap();
        first.lane(None).unwrap().engineer("KX-1", &[]).await.unwrap();
        let trees = &first.primary.trees;
        let lost = trees.open(&ready(1)).await.unwrap().path;
        trees.release("KX-1").await.unwrap();
        assert!(!lost.exists());
        project.write("src/greet.js", format!("// theirs\n{GREET}"));
        let ticket = first.store.get::<Ticket>("KX-1").unwrap().unwrap();
        first.store.put(&Ticket { state: TicketState::ChangesRequested, ..ticket }, By::new("tech-lead")).unwrap();
        first.store.close();

        let seen = Arc::new(Mutex::new(None));
        let see = seen.clone();
        let look: Edit = Box::new(move |root| {
            let file = std::fs::read_to_string(root.join("src/greet.js")).unwrap();
            #[cfg(unix)]
            let runs = std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(root.join("run.sh")).unwrap().permissions()) & 0o111 != 0;
            #[cfg(not(unix))]
            let runs = root.join("run.sh").exists();
            *see.lock() = Some((file, runs));
            append("src/greet.js", "// more\n")(root);
        });
        let again = crew(&project, source, &Scripted::new(vec![look], &[]));
        assert_eq!(again.lane(None).unwrap().engineer("KX-1", &[]).await.unwrap().problem, None);
        assert_eq!(seen.lock().clone().unwrap(), (format!("// theirs\n{GREET}// mine\n"), true));
    }
}

/// ORG-196: a risky ticket that stays red starts once more from a clean checkout, and only the green try is reviewed.
#[tokio::test]
async fn a_risky_ticket_starts_over_once() {
    let source = TreeSource::Checkpoint;
    let project = project(source).await;
    let is_clean = Arc::new(Mutex::new(false));
    let look = is_clean.clone();
    let other_way: Edit = Box::new(move |root| {
        *look.lock() = !std::fs::read_to_string(root.join("test.js")).unwrap().contains("process.exit");
        append("src/greet.js", "// other way\n")(root);
    });
    let seats = Scripted::new(vec![write("test.js", RED), append("test.js", "// still\n"), other_way], &[]);
    let crew = crew(&project, source, &seats);
    crew.store.put(&Ticket { risk: RiskLevel::L2, ..ready(1) }, PM).unwrap();
    let done = crew.lane(None).unwrap().engineer("KX-1", &[]).await.unwrap();
    assert_eq!((done.problem, done.sessions, *is_clean.lock()), (None, 3, true));
    let third = &seats.sections_of(OutputKind::ChangeRequest)[2];
    assert!(third.iter().find(|section| section.title == "An earlier attempt did not work").unwrap().body.contains("test.js"));
    let change = crew.store.all::<ChangeRequest>().unwrap().remove(0);
    assert_eq!((change.attempt, change.round), (Some(2), Some(3)));
    assert_eq!(change.diffstat.keys().collect::<Vec<_>>(), ["src/greet.js"]);
    let rounds: Vec<_> = crew.rounds.as_ref().unwrap().list("KX-1").iter().map(|round| (round.oracle.as_ref().unwrap().passed, round.attempt)).collect();
    assert_eq!(rounds, [(false, None), (false, None), (true, Some(2))]);
}

#[tokio::test]
async fn nobody_starts_over_without_risk_twice_or_over_the_budget() {
    let source = TreeSource::Checkpoint;
    let project = project(source).await;
    let reds = || vec![write("test.js", RED), append("test.js", "// 2\n"), write("test.js", RED), append("test.js", "// 4\n"), append("test.js", "// 5\n")];
    let seats = Scripted::new(Vec::new(), &[]);
    let crew = crew(&project, source, &seats);
    let sessions = async |id: &str| {
        *seats.edits.lock() = reds().into();
        let done = crew.lane(None).unwrap().engineer(id, &[]).await.unwrap();
        assert_eq!(done.problem.as_deref(), Some("the worktree did not verify green"));
        done.sessions
    };
    crew.store.put(&ready(1), PM).unwrap();
    assert_eq!(sessions("KX-1").await, 2);
    crew.store.put(&Ticket { risk: RiskLevel::L2, ..ready(2) }, PM).unwrap();
    assert_eq!((sessions("KX-2").await, sessions("KX-2").await), (4, 2));

    let budget = Some(Budget { tokens: Some(10), ..Budget::default() });
    crew.store.put(&Epic { budget, ..epic(1) }, By::new("ceo")).unwrap();
    let spent = LedgerEntry { epic_id: Some("EP-1".into()), ..session_row(1, "engineer-1", None, 20) };
    crew.store.put(&spent, By::new("engineer-1")).unwrap();
    crew.store.put(&Ticket { risk: RiskLevel::L2, epic_id: Some("EP-1".into()), ..ready(3) }, PM).unwrap();
    assert_eq!(sessions("KX-3").await, 2);
}

/// ORG-159: the queue cannot send a change back for ever.
#[tokio::test]
async fn a_change_that_is_always_sent_back_is_escalated() {
    struct RedTogether(Arc<dyn OrgVerifier>, AtomicUsize);

    #[async_trait]
    impl OrgVerifier for RedTogether {
        async fn verify(&self, target: &VerifyTarget) -> Result<VerifyResult> {
            let mut verified = self.0.verify(target).await?;
            if target.purpose == crate::ports::VerifyPurpose::Integrated {
                self.1.fetch_add(1, Ordering::Relaxed);
                verified.oracle.iter_mut().for_each(|oracle| oracle.passed = false);
            }
            Ok(verified)
        }
    }

    struct Seat(Arc<Scripted>, Arc<crate::testing::MemoryTrees>);

    #[async_trait]
    impl SeatRunner for Seat {
        async fn run(&self, request: SeatRequest) -> Result<SeatSession> {
            if request.output == OutputKind::ChangeRequest {
                self.1.set("KX-1", "src/a.js", Some("1\n"));
            }
            self.0.run(request).await
        }
    }

    let mut test = TestDepartment::new();
    let verifier = Arc::new(RedTogether(test.tree.clone(), AtomicUsize::new(0)));
    test.department.primary.verifier = verifier.clone();
    test.department.memory = None;
    let crew = crew_of(&test, Arc::new(Seat(Scripted::new(Vec::new(), &[]), test.trees.clone())));
    crew.store.put(&ready(1), PM).unwrap();
    let run = crew.drive("KX-1", DriveLimits::default()).await;
    assert_eq!((run.state, run.stopped.as_deref()), (TicketState::Escalated, Some("bounces exhausted")));
    assert_eq!(verifier.1.load(Ordering::Relaxed), 3);
}
