// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use crate::chart::OrgPreset;
use crate::outputs::OutputKind;
use crate::store::By;
use crate::testing::{PM, TestDepartment, chart_of, crew_of, strings};
use anyhow::bail;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};

const ORG_YAML: &str = "version: 1
teams:
  - { id: core, name: Core, lead: tech-lead, owns: [\"src/**\"] }
seats:
  - { charter: head-of-engineering }
  - { charter: product-manager }
  - { charter: engineering-manager }
  - { charter: tech-lead, team: core }
  - { id: engineer, charter: engineer, count: 4, team: core }
  - { charter: qa }
  - { charter: release }
";

/// A ticket of `engineer-<engineer>` in a folder of its own.
fn ticket(n: i64, engineer: i64) -> Ticket {
    let (assignee, scope) = (Some(format!("engineer-{engineer}")), vec![format!("src/t{n}/**")]);
    Ticket { assignee, scope, created_at: n, ..crate::testing::ticket(n) }
}

/// Seats that only count how many of them work at once.
#[derive(Default)]
struct Busy {
    now: AtomicUsize,
    peak: AtomicUsize,
    /// Work until the run is stopped, which this many of them do together.
    stops_at: Option<usize>,
    cancel: CancellationToken,
}

#[async_trait]
impl SeatRunner for Busy {
    async fn run(&self, _: SeatRequest) -> Result<SeatSession> {
        let now = self.now.fetch_add(1, Ordering::Relaxed) + 1;
        self.peak.fetch_max(now, Ordering::Relaxed);
        if self.stops_at == Some(now) {
            self.cancel.cancel();
        }
        if self.stops_at.is_some() {
            self.cancel.cancelled().await;
            bail!(Stopped);
        }
        tokio::task::yield_now().await;
        self.now.fetch_sub(1, Ordering::Relaxed);
        bail!("nothing to say");
    }
}

/// One session, and then the ticket is escalated or done.
#[derive(Default)]
struct OneSession {
    escalates: Option<&'static str>,
    order: Mutex<Vec<String>>,
}

impl Driver for OneSession {
    fn drive<'a>(&'a self, crew: &'a Crew, id: &'a str) -> BoxFuture<'a, TicketRun> {
        Box::pin(async move {
            self.order.lock().push(id.into());
            let ticket = crew.store.get::<Ticket>(id).unwrap().unwrap();
            let seat = ticket.assignee.clone().unwrap();
            let request = SeatRequest { ticket: Some(ticket.clone()), ..SeatRequest::new(&seat, OutputKind::ChangeRequest, "work") };
            assert!(crew.seats.run(request).await.is_err());
            let state = if self.escalates == Some(id) { TicketState::Escalated } else { TicketState::Done };
            crew.store.put(&Ticket { state, ..ticket }, By::new("release")).unwrap();
            TicketRun { id: id.into(), state, stages: strings(&["engineer"]), stopped: None }
        })
    }
}

struct Office {
    crew: Crew,
    seats: Arc<Busy>,
    lane: Arc<OneSession>,
    _test: TestDepartment,
}

fn office(tickets: &[Ticket], stops_at: Option<usize>, escalates: Option<&'static str>) -> Office {
    let test = TestDepartment::with(chart_of(OrgPreset::Standard, ORG_YAML));
    tickets.iter().for_each(|ticket| drop(test.store.put(ticket, PM).unwrap()));
    let seats = Arc::new(Busy { stops_at, ..Busy::default() });
    let crew = Crew { cancel: seats.cancel.clone(), ..crew_of(&test.department, seats.clone()) };
    Office { crew, seats, lane: Arc::new(OneSession { escalates, ..OneSession::default() }), _test: test }
}

impl Office {
    async fn run(&self, tickets: &[i64], seats_in_flight: usize, worktrees: usize, pool: PriorityGate) -> Dispatched {
        let headcount = Headcount { seats_in_flight, worktrees, ..self.crew.chart.headcount };
        let options = RunOptions { headcount: Some(headcount), pool, driver: Some(self.lane.clone()), ..RunOptions::default() };
        let ids: Vec<String> = tickets.iter().map(|n| format!("KX-{n}")).collect();
        let result = self.crew.dispatch(&ids, &options).await.unwrap();
        assert_eq!((options.pool.stats().waiting, self.seats.now.load(Ordering::Relaxed)), (0, 0));
        result
    }

    fn peak(&self) -> usize {
        self.seats.peak.load(Ordering::Relaxed)
    }
}

fn ends(result: &Dispatched) -> Vec<(&str, TicketState)> {
    result.runs.iter().map(|run| (run.id.as_str(), run.state)).collect()
}

fn with_deps(ticket: Ticket, deps: &[&str]) -> Ticket {
    Ticket { deps: strings(deps), ..ticket }
}

#[test]
fn urgent_tickets_go_first_then_those_that_others_wait_for() {
    let chain = [ticket(1, 1), with_deps(ticket(2, 1), &["KX-1"]), with_deps(ticket(3, 1), &["KX-2"]), ticket(4, 1)];
    let lengths = critical_paths(chain.iter());
    assert_eq!([1, 2, 3, 4].map(|n| lengths[&format!("KX-{n}")]), [3, 2, 1, 1]);
    // A circle ends.
    let circle = [with_deps(ticket(1, 1), &["KX-2"]), with_deps(ticket(2, 1), &["KX-1"])];
    assert_eq!(critical_paths(circle.iter()).len(), 2);

    let critical = HashMap::from([("KX-1".to_string(), 1), ("KX-2".into(), 3), ("KX-3".into(), 1)]);
    let mut tickets = [ticket(1, 1), ticket(2, 1), Ticket { priority: Priority::P0, ..ticket(3, 1) }];
    tickets.sort_by_key(|ticket| Order::of(ticket, &critical));
    assert_eq!(tickets.map(|ticket| ticket.id), ["KX-3", "KX-2", "KX-1"]);
}

#[tokio::test]
async fn sessions_run_at_once_within_the_share_of_the_department_and_the_pool() {
    use TicketState::Done;
    let four = [1, 2, 3, 4].map(|n| ticket(n, n));
    let office_of_four = office(&four, None, None);
    let result = office_of_four.run(&[1, 2, 3, 4], 2, 6, PriorityGate::new(8)).await;
    assert_eq!(ends(&result), [("KX-1", Done), ("KX-2", Done), ("KX-3", Done), ("KX-4", Done)]);
    assert_eq!((office_of_four.peak(), result.stats.peak_seats, result.stats.peak_lanes), (2, 2, 4));

    // One seat has one session at a time.
    let one_seat = office(&[1, 2, 3].map(|n| ticket(n, 1)), None, None);
    assert_eq!(one_seat.run(&[1, 2, 3], 3, 6, PriorityGate::new(8)).await.runs.len(), 3);
    assert_eq!(one_seat.peak(), 1);

    // A child of the chat has one of the two places.
    let pool = PriorityGate::new(2);
    let task = WorkRequest { kind: WorkKind::Task, rank: -1, key: Vec::new(), label: "chat".into() };
    let _chat = pool.acquire(task, &CancellationToken::new()).await.unwrap();
    let beside_chat = office(&four, None, None);
    assert_eq!(beside_chat.run(&[1, 2, 3], 3, 6, pool).await.runs.len(), 3);
    assert_eq!(beside_chat.peak(), 1);
}

#[tokio::test]
async fn one_checkout_goes_to_the_most_urgent_ticket() {
    let tickets = [
        Ticket { priority: Priority::P3, ..ticket(1, 1) },
        ticket(2, 2),
        ticket(3, 3),
        with_deps(ticket(4, 4), &["KX-3"]),
        Ticket { priority: Priority::P0, ..ticket(5, 1) },
    ];
    let office = office(&tickets, None, None);
    office.run(&[1, 2, 3, 4, 5], 1, 1, PriorityGate::new(8)).await;
    assert_eq!(*office.lane.order.lock(), ["KX-5", "KX-3", "KX-2", "KX-4", "KX-1"]);
}

#[tokio::test]
async fn a_ticket_waits_for_its_dependencies_and_is_skipped_behind_one_that_stopped() {
    let tickets = [ticket(1, 1), with_deps(ticket(2, 2), &["KX-1"]), ticket(3, 3), with_deps(ticket(4, 4), &["KX-3"]), with_deps(ticket(5, 1), &["KX-4"])];
    let office_of_five = office(&tickets, None, Some("KX-3"));
    let result = office_of_five.run(&[1, 2, 3, 4, 5], 4, 6, PriorityGate::new(8)).await;
    // Two tickets wait for KX-3, and one for KX-1.
    assert_eq!(*office_of_five.lane.order.lock(), ["KX-3", "KX-1", "KX-2"]);
    let skipped = [("KX-4", "dependency KX-3 is escalated"), ("KX-5", "dependency KX-4 was not started")];
    assert_eq!(result.skipped, skipped.map(|(id, reason)| (id.to_string(), reason.to_string())));

    // A dependency that is not part of the run.
    let outside = office(&[Ticket { state: TicketState::Triaged, ..ticket(1, 1) }, with_deps(ticket(2, 1), &["KX-1"])], None, None);
    let result = outside.run(&[2], 4, 6, PriorityGate::new(8)).await;
    assert!(result.runs.is_empty());
    assert_eq!(result.skipped, [("KX-2".to_string(), "dependencies never landed".to_string())]);
}

#[tokio::test]
async fn tickets_with_scopes_that_meet_run_one_after_the_other() {
    let scope = |n, scope: &str| Ticket { scope: strings(&[scope]), ..ticket(n, n) };
    let office = office(&[scope(1, "src/shared/**"), scope(2, "src/shared/util.ts"), scope(3, "docs/**")], None, None);
    let events = Arc::new(Mutex::new(Vec::new()));
    let heard = events.clone();
    let on_event = move |event: &Event| {
        heard.lock().push(match event {
            Event::Admitted { ticket_id, .. } => format!("admitted {ticket_id}"),
            Event::Deferred { ticket_id, behind, .. } => format!("deferred {ticket_id} behind {behind}"),
            Event::Finished(run) => format!("finished {}", run.id),
            event => panic!("{event:?}"),
        });
    };
    let options = RunOptions { driver: Some(office.lane.clone()), on_event: Some(Arc::new(on_event)), ..RunOptions::default() };
    let result = office.crew.dispatch(&strings(&["KX-1", "KX-2", "KX-3"]), &options).await.unwrap();
    assert_eq!((result.runs.len(), result.stats.peak_lanes), (3, 2));
    let events = events.lock();
    assert_eq!(events[..3], ["admitted KX-1", "deferred KX-2 behind KX-1", "admitted KX-3"]);
    let place = |text: &str| events.iter().position(|event| event == text).unwrap();
    assert!(place("admitted KX-2") > place("finished KX-1"));
}

#[tokio::test]
async fn a_run_that_is_stopped_hands_its_tickets_over() {
    let office = office(&[ticket(1, 1), ticket(2, 2), with_deps(ticket(3, 3), &["KX-1"])], Some(2), None);
    let options = RunOptions::default();
    let result = office.crew.dispatch(&strings(&["KX-1", "KX-2", "KX-3"]), &options).await.unwrap();
    for (run, id) in result.runs.iter().zip(["KX-1", "KX-2"]) {
        assert_eq!((run.id.as_str(), run.state, run.stopped.as_deref()), (id, TicketState::InProgress, Some(KILLED)));
        assert_eq!(office.crew.store.get::<Ticket>(id).unwrap().unwrap().state, TicketState::InProgress);
    }
    assert_eq!(result.skipped, [("KX-3".to_string(), KILLED.to_string())]);
    let handoffs: Vec<_> = result.handoffs.iter().map(|handoff| (handoff.ticket_id.as_str(), handoff.from.as_str(), handoff.reason)).collect();
    assert_eq!(handoffs, [("KX-1", "engineer-1", HandoffReason::Killed), ("KX-2", "engineer-2", HandoffReason::Killed)]);
    let first = &result.handoffs[0];
    assert!(first.state_of_work.contains("KX-1 \"Ticket 1\" is in_progress (stopped: killed)."), "{}", first.state_of_work);
    assert!(first.state_of_work.contains("No change request yet."));
    assert!(first.next_step.contains("Continue in the ticket worktree"), "{}", first.next_step);
    let stats = options.pool.stats();
    assert_eq!((stats.in_flight, stats.waiting), (0, 0));
    assert_eq!(office.crew.store.all::<Handoff>().unwrap().len(), 2);
}

/// Lands its ticket, which nobody has to accept.
struct Lands(Arc<crate::testing::MemoryTrees>);

impl Driver for Lands {
    fn drive<'a>(&'a self, crew: &'a Crew, id: &'a str) -> BoxFuture<'a, TicketRun> {
        Box::pin(async move {
            let land = crew.site(None).unwrap().land(id).await.unwrap();
            let mut ticket = crew.store.get::<Ticket>(id).unwrap().unwrap();
            if land.is_landed() {
                ticket.state = TicketState::Done;
                crew.store.put(&ticket, PM).unwrap();
                crate::trees::TicketTrees::release(&*self.0, id).await.unwrap();
            }
            TicketRun { id: id.into(), state: ticket.state, stages: strings(&["land"]), stopped: None }
        })
    }
}

/// ORG-123: 200 tickets on a real file. The store stays flat, a decision is quick, and no checkout outlives its ticket.
#[tokio::test]
async fn two_hundred_tickets() {
    let mut test = TestDepartment::new();
    test.department.queue.batch_size = 4;
    test.tree.set("src/shared.ts", Some("a\nb\nc\n"));
    let crew = crew_of(&test.department, Arc::new(Busy::default()));
    let (mut ticks, mut growth) = (Vec::new(), Vec::new());
    let mut bytes = crate::gc::store_bytes(&test.store);
    for half in [1..=100, 101..=200] {
        for n in half.clone() {
            let deps = if n % 10 == 0 { vec![format!("KX-{}", n - 1)] } else { Vec::new() };
            let priority = [Priority::P1, Priority::P2, Priority::P3][n as usize % 3];
            let (path, id) = (format!("src/t{n}.ts"), format!("KX-{n}"));
            // The first head is one that nobody keeps.
            crate::testing::queue_ticket(&test, Ticket { deps, priority, ..crate::testing::ticket(n) }, |_| {
                test.trees.set(&id, &path, Some("draft\n"));
            })
            .await;
            test.trees.set(&id, &path, Some(&format!("export const t{n} = {n};\n")));
            if [7, 41, 97, 120, 151].contains(&n) {
                test.trees.set(&id, "src/shared.ts", Some(&format!("a\nb from {n}\nc\n")));
            }
            crate::testing::new_head(&test, &id).await;
        }
        let ids: Vec<String> = half.map(|n| format!("KX-{n}")).collect();
        let options = RunOptions { pool: PriorityGate::new(64), driver: Some(Arc::new(Lands(test.trees.clone()))), ..RunOptions::default() };
        ticks.extend(crew.dispatch(&ids, &options).await.unwrap().stats.ticks);
        let collected = crate::gc::collect(&test).await.unwrap();
        assert_eq!((collected.free_pages, collected.patches.len()), (0, 100));
        let after = crate::gc::store_bytes(&test.store);
        growth.push(after.saturating_sub(bytes));
        bytes = after;
        assert!(crate::gc::collect(&test).await.unwrap().patches.is_empty());
        assert_eq!(crate::gc::store_bytes(&test.store), after);
    }

    let bounced: BTreeSet<String> = test.store.in_states::<Ticket>(&["in_progress"]).unwrap().into_iter().map(|ticket| ticket.id).collect();
    // KX-7 landed before 41 and 97. Of 120 and 151 the one that comes second loses.
    assert!(bounced.len() == 3 && bounced.contains("KX-41") && bounced.contains("KX-97"), "{bounced:?}");
    assert_eq!(test.store.in_states::<Ticket>(&["done"]).unwrap().len(), 197);
    assert_eq!(test.trees.open_checkouts(), bounced);
    assert!(growth[1] <= growth[0] * 5 / 4 + 64 * 1024 && bytes / 200 < 64 * 1024, "{growth:?}");
    ticks.sort();
    // The one in the middle, because the slowest ones only tell what else the machine does.
    assert!(ticks.len() > 200 && ticks[ticks.len() / 2] < Duration::from_millis(5), "{ticks:?}");
    assert!(test.store.verify().unwrap().problems.is_empty());
}
