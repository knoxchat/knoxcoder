// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::intake::{Hint, Intaken, classify, paths_in};
use super::librarian::{Lessons, Trigger};
use super::planning::PlanningInput;
use crate::outputs::{OutputKind, SeatOutput};
use crate::store::By;
use crate::testing::{PM, Seats, TestDepartment, approval, change, crew_of, epic, strings, ticket};
use crate::types::*;
use knox_tools::plan::TaskPlan;
use serde_json::{Value, json};
use std::sync::Arc;

fn answer(output: OutputKind, value: &Value) -> SeatOutput {
    SeatOutput::parse(output, &value.to_string()).unwrap()
}

#[test]
fn paths_and_hints_raise_the_risk_of_a_request() {
    assert_eq!(paths_in("look at src/cli/main.ts and `docs/` please, not /etc/passwd or ../x"), ["src/cli/main.ts", "docs/"]);
    let test = TestDepartment::new();
    let level = |message: &str, is_hard| classify(message, &test.chart.risky_paths, Hint { is_hard, at_least: None }).level;
    assert_eq!(level("Fix the crash on empty input", true), RiskLevel::L2);
    assert_eq!(level("Fix the crash on empty input", false), RiskLevel::L1);
    assert_eq!(level("Add OAuth login", true), RiskLevel::L3);
    assert_eq!(level("Fix the typo", false), RiskLevel::L0);
}

#[tokio::test]
async fn intake_opens_an_epic_in_the_words_of_the_ceo() {
    let (test, seats) = (TestDepartment::new(), Arc::new(Seats::default()));
    let crew = crew_of(&test, seats.clone());
    // Contract I-7: no model and no write.
    assert!(matches!(crew.intake("fix the typo in docs/guide.md", Hint::default()).await.unwrap(), Intaken::FastPath(_)));
    assert_eq!((seats.asked.lock().len(), test.store.latest_seq().unwrap()), (0, 0));

    let request = "Make startup faster\nIt takes 9 seconds now.";
    let Intaken::Epic { epic, .. } = crew.intake(request, Hint::default()).await.unwrap() else { panic!("no epic") };
    assert_eq!((epic.title.as_str(), epic.intent.as_str(), epic.state), ("Make startup faster", request, EpicState::Open));
    assert_eq!(test.store.history(RowKind::Epic, &epic.id).unwrap()[0].actor, "head-of-engineering");
}

#[tokio::test]
async fn a_plan_becomes_tickets_with_people() {
    let test = TestDepartment::new();
    test.store.put(&epic(1), PM).unwrap();
    let planned = |title: &str, kind: &str, path: &str, deps: &[usize]| json!({ "title": title, "type": kind, "description": "", "acceptance": [format!("{title} works")], "scope": [path], "deps": deps });
    let plan = json!({ "tickets": [
        planned("A", "feature", "src/a.ts", &[1]),
        planned("B", "feature", "src/b.ts", &[0, 0, 7]),
        planned("C auth", "feature", "src/auth/c.ts", &[]),
        planned("D", "chore", "src/d.ts", &[]),
    ] });
    let staffing = json!({ "tickets": [
        { "index": 0, "estimate": 2, "assignee": "engineer-2" },
        { "index": 1, "estimate": 3, "assignee": "tech-lead" },
        { "index": 2, "estimate": 5 },
    ] });
    let seats = Seats::answering([answer(OutputKind::Plan, &plan), answer(OutputKind::Staffing, &staffing)]);
    let crew = crew_of(&test, Arc::new(seats));
    let planned = crew.plan(&epic(1), RiskLevel::L1, PlanningInput::default()).await.unwrap();
    assert_eq!(planned.problem, None);
    let facts: Vec<_> = planned.tickets.iter().map(|ticket| (ticket.state, ticket.assignee.as_deref(), ticket.estimate, ticket.deps.clone())).collect();
    // The tech lead is no engineer, so the one with less to do gets B. Nobody estimated D.
    assert_eq!(facts[0], (TicketState::Ready, Some("engineer-2"), Some(2), Vec::new()));
    assert_eq!(facts[1], (TicketState::Ready, Some("engineer-1"), Some(3), strings(&["KX-1"])));
    assert_eq!((facts[2].0, planned.tickets[2].risk), (TicketState::NeedsDesign, RiskLevel::L3));
    assert_eq!(facts[3].0, TicketState::Triaged);
    let [(id, reason)] = planned.not_ready.as_slice() else { panic!("{:?}", planned.not_ready) };
    assert!(id == "KX-4" && reason.contains("needs an estimate"), "{reason}");
    let criterion = AcceptanceCriterion { id: "ac-1".into(), text: "A works".into(), met: false, evidence: None };
    assert_eq!(planned.tickets[0].acceptance, [criterion]);
    assert_eq!(test.store.history(RowKind::Ticket, "KX-1").unwrap()[0].actor, "product-manager");
}

#[tokio::test]
async fn without_a_plan_there_are_no_tickets() {
    let (test, seats) = (TestDepartment::new(), Arc::new(Seats::default()));
    test.store.put(&epic(1), PM).unwrap();
    let steps = json!([{ "id": "1", "title": "Write parser", "status": "done" }, { "id": "2", "title": "Add flag", "status": "pending" }]);
    let plan: TaskPlan = serde_json::from_value(json!({ "title": "Ship it", "updatedAt": 1, "steps": steps })).unwrap();
    let input = PlanningInput { plan: Some(&plan), ..PlanningInput::default() };
    let planned = crew_of(&test, seats.clone()).plan(&epic(1), RiskLevel::L1, input).await.unwrap();
    assert!(planned.problem.is_some() && planned.tickets.is_empty());
    assert!(test.store.all::<Ticket>().unwrap().is_empty());
    // The open steps of the plan in the chat are there to start from.
    let asked = seats.asked.lock();
    let section = asked[0].sections.iter().find(|section| section.title == "Task plan from the chat: Ship it").unwrap();
    assert_eq!(section.body, "1. Add flag");
}

/// ORG-081: a fact is kept when the ticket can speak for its scope and it cites what happened.
#[tokio::test]
async fn the_librarian_keeps_facts_with_a_scope_and_a_source() {
    let test = TestDepartment::new();
    let landed = Ticket { scope: strings(&["src/cli.ts", "test/**"]), state: TicketState::Landed, assignee: Some("engineer-1".into()), ..ticket(1) };
    test.store.put(&landed, PM).unwrap();
    let diffstat = [("src/cli.ts".to_string(), Diffstat { added: 2, removed: 1 })].into();
    test.store.put(&ChangeRequest { diffstat, state: ChangeRequestState::Landed, ..change(1, "KX-1") }, PM).unwrap();
    let finding = Finding { file: "src/cli.ts".into(), line: Some(4), severity: Severity::Major, message: "HELP does not mention --verbose".into() };
    let review = Review { verdict: ReviewVerdict::RequestChanges, findings: vec![finding], ..approval(1, "CR-1", "tech-lead") };
    test.store.put(&review, By::new("tech-lead")).unwrap();
    test.store.put(&Ticket { updated_at: landed.updated_at + 5, ..landed }, By::because("release", "CR-1 landed at checkpoint cp-7")).unwrap();

    let entries = [
        ("file:src/cli.ts", "HELP text must list every flag; reviewers check it", ["RV-1", "KX-1"].as_slice()),
        ("project", "Land CLI changes with a test for each new flag", &["CR-1", "cp-7"]),
        ("file:src/server.ts", "The server parses flags too, keep them in sync", &["KX-1"]),
        ("ticket:KX-1", "A made-up fact with an invented citation", &["RV-99"]),
        ("role:engineer", "too short", &["KX-1"]),
        ("team:nope", "Unknown team scope is not ours to write", &["KX-1"]),
    ];
    let entries: Vec<Value> = entries.iter().map(|(scope, text, cites)| json!({ "scope": scope, "text": text, "cites": cites })).collect();
    let seats = Arc::new(Seats::answering([answer(OutputKind::MemoryEntries, &json!({ "entries": entries }))]));
    let filed = crew_of(&test, seats.clone()).file_lessons(Lessons::of("KX-1", Trigger::Landed)).await.unwrap();

    let asked = seats.asked.lock();
    assert_eq!((asked[0].seat.as_str(), asked[0].output), ("librarian", OutputKind::MemoryEntries));
    let offered = &asked[0].sections.iter().find(|section| section.title == "Citations you may use").unwrap().body;
    let mut offered: Vec<&str> = offered.lines().collect();
    offered.sort_unstable();
    assert_eq!(offered, ["CR-1", "KX-1", "RV-1", "cp-7"]);

    let stored: Vec<_> = filed.stored.iter().map(|stored| (stored.memory.scope.as_str(), stored.cites.join(" "))).collect();
    assert_eq!(stored, [("file:src/cli.ts", "RV-1 KX-1".to_string()), ("project", "CR-1 cp-7".to_string())]);
    let reasons: Vec<&str> = filed.dropped.iter().map(|dropped| dropped.reason.as_str()).collect();
    assert_eq!(
        reasons,
        [
            "scope file:src/server.ts is not one KX-1 can speak for",
            "no citation from the offered list",
            "not a single fact of a useful length",
            "scope team:nope is not one KX-1 can speak for",
        ]
    );
    let memo = test.store.all::<Memo>().unwrap().remove(0);
    assert!(memo.from == "librarian" && memo.to.is_seat("engineering-manager") && memo.links == ["KX-1"], "{memo:?}");
    assert!(memo.body.contains("memory 1 [file:src/cli.ts]"), "{}", memo.body);
}

#[tokio::test]
async fn without_a_memory_the_librarian_is_not_asked() {
    let (mut test, seats) = (TestDepartment::new(), Arc::new(Seats::default()));
    test.department.memory = None;
    test.store.put(&ticket(1), PM).unwrap();
    let filed = crew_of(&test, seats.clone()).file_lessons(Lessons::of("KX-1", Trigger::Landed)).await.unwrap();
    assert_eq!((filed.stored.len(), filed.skipped.as_deref()), (0, Some("no memory to write to")));
    assert!(seats.asked.lock().is_empty());
}
