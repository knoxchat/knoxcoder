// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use crate::board::{NoEffects, apply_ceo_action};
use crate::chart::OrgPreset;
use crate::outputs::{PlannedItem, PlannedMilestone};
use crate::session::OnEpic;
use crate::testing::{PM, Seats, T, TestStore, block_on, epic, office, session_row, strings, ticket};
use async_trait::async_trait;
use knox_types::protocol::org::{OrgActionResult, OrgCeoAction};
use parking_lot::Mutex;
use std::sync::atomic::Ordering;

/// Epics that are done as soon as they begin, for 600 tokens each.
struct Epics<'a> {
    office: &'a Office,
    log: Mutex<Vec<String>>,
}

#[async_trait]
impl EpicRunner for Epics<'_> {
    async fn continue_epic(&self, epic_id: &str) -> Result<()> {
        self.log.lock().push(format!("continue {epic_id}"));
        Ok(())
    }

    async fn run_epic(&self, request: &str, on_epic: &mut OnEpic<'_>) -> Result<EpicRun> {
        self.log.lock().push(request.into());
        if request.contains("typo") {
            return Ok(EpicRun::FastPath);
        }
        let store = &self.office.store;
        let id = store.next_id(RowKind::Epic)?;
        on_epic(&id)?;
        let n = id_number(&id).unwrap();
        store.put(&Epic { state: EpicState::Done, ..epic(n) }, PM)?;
        let ticket = Ticket { epic_id: Some(id), state: TicketState::Done, updated_at: store.now(), ..ticket(n) };
        store.put(&ticket, PM)?;
        store.put(&session_row(n, "engineer-1", Some(&ticket.id), 600), PM)?;
        Ok(EpicRun::Epic)
    }
}

fn plan() -> SeatOutput {
    let item = |title: &str, intent: &str, deps: &[usize]| PlannedItem { title: title.into(), intent: intent.into(), deps: deps.to_vec() };
    let first = PlannedMilestone { title: "A first".into(), due_in_days: Some(30), items: vec![item("Rename A", "Rename A to A2 in src/a.ts", &[])] };
    // Only the first dependency is on an earlier item.
    let second = PlannedMilestone { title: "Then B".into(), due_in_days: None, items: vec![item("Rename B", "Rename B to B2 in src/b.ts", &[0, 1, 5])] };
    SeatOutput::RoadmapPlan(RoadmapPlan { title: "Rename the exports".into(), milestones: vec![first, second], notes: None })
}

fn act(office: &Office, action: OrgCeoAction) -> OrgActionResult {
    block_on(apply_ceo_action(office, &NoEffects, action))
}

fn approve(office: &Office, id: &str) {
    let action = OrgCeoAction::AnswerDecision { id: id.into(), option_id: Some("approve".into()), text: None };
    assert_eq!(act(office, action).error, None);
}

/// A tick after a restart, which remembers nothing.
fn tick_once(office: &Office, epics: &Epics, seats: &Seats) -> Tick {
    block_on(tick(office, seats, epics, "RM-1", &mut HashMap::new(), &CancellationToken::new())).unwrap()
}

fn drafted(office: &Office, budget_tokens: Option<i64>) -> (Roadmap, DecisionRequest) {
    let goal = Goal { text: " Every export has a 2 suffix ".into(), weeks: Some(12), budget_tokens };
    block_on(draft(office, &Seats::answering([plan()]), &goal)).unwrap()
}

#[test]
fn a_roadmap_waits_for_the_ceo_then_runs_in_order_and_closes() {
    let store = TestStore::new();
    let office = office(&store, OrgPreset::Standard);
    let (epics, silent) = (Epics { office: &office, log: Mutex::default() }, Seats::default());
    let (roadmap, decision) = drafted(&office, None);
    assert_eq!(
        (roadmap.state, roadmap.goal.as_str(), roadmap.period.end - roadmap.period.start),
        (RoadmapState::Draft, "Every export has a 2 suffix", 12 * WEEK)
    );
    let items: Vec<_> = roadmap.items.iter().map(|item| (item.id.as_str(), item.milestone.as_str(), item.deps.clone())).collect();
    assert_eq!(items, [("it-1", "ms-1", vec![]), ("it-2", "ms-2", strings(&["it-1"]))]);
    let effect = decision.effect.unwrap();
    assert_eq!((effect.kind, effect.target.as_str()), (DecisionEffectKind::RoadmapAdopt, "RM-1"));
    let due = day(roadmap.created_at + 30 * DAY);
    let shown = format!(
        "# RM-1 Rename the exports\n\nGoal: Every export has a 2 suffix\n\n## A first (due {due})\n- it-1 Rename A — not started\n\n\
         ## Then B\n- it-2 Rename B — not started (after it-1)"
    );
    assert_eq!(effect.data.unwrap()["roadmap"], shown);

    // A draft never runs.
    assert_eq!(tick_once(&office, &epics, &silent).started, None);
    approve(&office, "DR-1");
    assert_eq!(active(&office).unwrap().unwrap().id, "RM-1");
    assert_eq!(tick_once(&office, &epics, &silent).started, Some(("it-1".into(), Some("EP-1".into()))));
    assert_eq!(load(&office, "RM-1").unwrap().items[0].epic_id.as_deref(), Some("EP-1"));
    assert_eq!(tick_once(&office, &epics, &silent).started, Some(("it-2".into(), Some("EP-2".into()))));
    assert_eq!(*epics.log.lock(), ["Rename A to A2 in src/a.ts", "Rename B to B2 in src/b.ts"]);

    store.clock.fetch_add(WEEK + DAY, Ordering::Relaxed);
    let report = StatusReport { summary: "On track.".into(), risks: strings(&["none known"]), asks: Vec::new() };
    let last = tick_once(&office, &epics, &Seats::answering([SeatOutput::StatusReport(report)]));
    assert!(last.closed);
    let memo = store.get::<Memo>(&last.report.unwrap()).unwrap().unwrap();
    assert_eq!((memo.subject.as_str(), memo.links), ("Weekly: Rename the exports", strings(&["RM-1", "EP-2", "EP-1"])));
    for part in ["On track.", "Progress: 2/2 items;", "## Risks\n- none known\n", "- it-1 Rename A — EP-1 done\n", "total 1200\n"] {
        assert!(memo.body.contains(part), "{part} in {}", memo.body);
    }
    let roadmap = load(&office, "RM-1").unwrap();
    assert!(roadmap.state == RoadmapState::Done && roadmap.last_weekly_report_at > Some(roadmap.created_at));
}

#[test]
fn a_roadmap_stops_on_a_pause_and_at_its_cap() {
    let store = TestStore::new();
    let office = office(&store, OrgPreset::Standard);
    let (epics, silent) = (Epics { office: &office, log: Mutex::default() }, Seats::default());
    drafted(&office, Some(500));
    approve(&office, "DR-1");
    assert_eq!(act(&office, OrgCeoAction::Pause { epic_id: None }).changed, ["RM-1"]);
    assert_eq!(tick_once(&office, &epics, &silent).started, None);
    act(&office, OrgCeoAction::Resume { epic_id: None });
    assert_eq!(tick_once(&office, &epics, &silent).started.unwrap().0, "it-1");
    let capped = tick_once(&office, &epics, &silent);
    assert_eq!((capped.plan.over_budget, capped.plan.tokens, capped.started), (true, 600, None));
    assert_eq!(capped.budget_decision.as_deref(), Some("DR-2"));
    // It is asked once.
    assert_eq!(tick_once(&office, &epics, &silent).budget_decision.as_deref(), Some("DR-2"));
    approve(&office, "DR-2");
    assert_eq!(tokens_of(&load(&office, "RM-1").unwrap()), Some(750));
    assert_eq!(tick_once(&office, &epics, &silent).started.unwrap().0, "it-2");
}

#[test]
fn a_small_item_needs_no_epic() {
    let store = TestStore::new();
    let office = office(&store, OrgPreset::Standard);
    let epics = Epics { office: &office, log: Mutex::default() };
    let (roadmap, _) = drafted(&office, None);
    let mut items = roadmap.items.clone();
    items[0].intent = "Fix a typo".into();
    store.put(&Roadmap { items, state: RoadmapState::Active, ..roadmap }, PM).unwrap();
    assert_eq!(tick_once(&office, &epics, &Seats::default()).started, Some(("it-1".into(), None)));
    assert_eq!(load(&office, "RM-1").unwrap().items[0].skipped, Some(ItemSkipped::FastPath));
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert_eq!(block_on(tick(&office, &Seats::default(), &epics, "RM-1", &mut HashMap::new(), &cancel)).unwrap().started, None);
}

#[test]
fn a_draft_needs_a_goal_and_an_answer() {
    let store = TestStore::new();
    let office = office(&store, OrgPreset::Standard);
    let error = |text: &str| block_on(draft(&office, &Seats::default(), &Goal { text: text.into(), ..Goal::default() })).unwrap_err();
    assert_eq!(error("  ").to_string(), "Write the goal first.");
    assert_eq!(format!("{:#}", error("Grow")), "The Head of Engineering did not produce a roadmap: model down");
    assert_eq!(store.all::<Roadmap>().unwrap(), []);
}

// The plan of a tick

fn roadmap() -> Roadmap {
    let item = |n: i64, deps: &[&str], epic: Option<&str>| RoadmapItem {
        id: format!("it-{n}"),
        milestone: "ms-1".into(),
        title: "a".into(),
        intent: "a".into(),
        deps: strings(deps),
        epic_id: epic.map(str::to_string),
        skipped: None,
    };
    Roadmap {
        schema_version: SCHEMA_VERSION,
        id: "RM-1".into(),
        title: "r".into(),
        goal: "g".into(),
        period: Period { start: T, end: T + 10 * WEEK },
        budget: None,
        milestones: vec![Milestone { id: "ms-1".into(), title: "m".into(), due: None }],
        items: vec![item(1, &[], Some("EP-1")), item(2, &["it-1"], None), item(3, &[], None)],
        state: RoadmapState::Active,
        author: "head-of-engineering".into(),
        last_weekly_report_at: None,
        created_at: T,
        updated_at: T,
    }
}

struct World {
    roadmap: Roadmap,
    epic: EpicState,
    ticket: TicketState,
    ticket_changed: i64,
    ledger: Vec<LedgerEntry>,
    driven: Option<i64>,
}

impl World {
    fn new(epic: EpicState, ticket: TicketState) -> Self {
        Self { roadmap: roadmap(), epic, ticket, ticket_changed: T, ledger: Vec::new(), driven: None }
    }

    fn plan(&self, now: i64) -> TickPlan {
        let epics = [Epic { state: self.epic, ..epic(1) }];
        let tickets = [Ticket { epic_id: Some("EP-1".into()), state: self.ticket, updated_at: self.ticket_changed, ..ticket(1) }];
        let last_driven = self.driven.map(|at| ("EP-1".to_string(), at)).into_iter().collect();
        plan_tick(&TickInput { roadmap: &self.roadmap, epics: &epics, tickets: &tickets, ledger: &self.ledger, now, last_driven: &last_driven })
    }
}

#[test]
fn an_epic_under_way_goes_on_first_and_is_tried_again_once_a_day() {
    let mut world = World::new(EpicState::Open, TicketState::Ready);
    let plan = world.plan(T + 1);
    assert_eq!((plan.continue_epics, plan.start_item), (strings(&["EP-1"]), None));
    world.driven = Some(T + 1);
    assert!(world.plan(T + 2).continue_epics.is_empty());
    assert_eq!(world.plan(T + 2 + DAY).continue_epics, ["EP-1"]);
    world.ticket_changed = T + 5;
    assert_eq!(world.plan(T + 6).continue_epics, ["EP-1"]);
}

#[test]
fn an_item_starts_when_what_it_needs_is_done() {
    let waiting = World::new(EpicState::Open, TicketState::Escalated).plan(T + 1);
    assert_eq!((waiting.continue_epics.len(), waiting.start_item), (0, None));
    let mut world = World::new(EpicState::Done, TicketState::Done);
    assert_eq!(world.plan(T + 1).start_item.unwrap().id, "it-2");
    let late = world.plan(T + 11 * WEEK);
    assert!(late.expired && late.start_item.is_none());
    world.roadmap.state = RoadmapState::Paused;
    assert_eq!(world.plan(T + 1).start_item, None);
    assert_eq!(World::new(EpicState::Paused, TicketState::Done).plan(T + 1).start_item, None);
}

#[test]
fn what_the_epics_spend_counts_against_the_cap() {
    let mut world = World::new(EpicState::Done, TicketState::Done);
    let of_epic = |n, epic: &str, tokens| LedgerEntry { epic_id: Some(epic.into()), ..session_row(n, "s", None, tokens) };
    world.ledger = vec![of_epic(1, "EP-1", 500), session_row(2, "s", Some("KX-1"), 500), of_epic(3, "EP-9", 9_000)];
    world.roadmap.budget = Some(Budget { tokens: Some(1_000), ..Budget::default() });
    let plan = world.plan(T + 1);
    assert_eq!((plan.over_budget, plan.tokens, plan.budget, plan.start_item), (true, 1_000, Some(1_000), None));
}
