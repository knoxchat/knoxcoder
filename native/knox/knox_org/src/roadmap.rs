// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Roadmaps (`roadmap.ts`, ORG-140). The CEO writes a goal for a period, the Head of Engineering proposes milestones with items of one
//! epic each, and the Department works through them, across restarts, with a report each week.
//!
//! Nothing runs before the CEO adopts the draft, which is the one consent to what all of it spends (contract I-8). Code numbers the items
//! and lets them depend only on earlier ones, so there is no circle. [`plan_tick`] decides what one tick of the scheduler may do; one
//! item is under way at a time, and none starts after the period or while the roadmap is paused. An item notes its epic before
//! the planning begins, so a crash never starts it twice.

use crate::board::EffectOutcome;
use crate::budget::{half_again, more_tokens, spent};
use crate::department::{LOG, NewMemo, Office, Proposal};
use crate::outputs::{OutputKind, RoadmapPlan, SeatOutput, StatusReport};
use crate::resume::is_waiting;
use crate::session::{EpicRun, EpicRunner, SeatRequest, SeatRunner, Section};
use crate::store::By;
use crate::types::*;
use anyhow::{Context, Result, bail, ensure};
use indexmap::IndexMap;
use knox_types::CancellationToken;
use knox_util::js;
use std::collections::{BTreeSet, HashMap, HashSet};

pub const DAY: i64 = 86_400_000;
pub const WEEK: i64 = 7 * DAY;

fn day(at: i64) -> String {
    js::truncate(&js::iso_string(at), 10).into()
}

// The draft

#[derive(Clone, Debug, Default)]
pub struct Goal {
    pub text: String,
    /// 13 without a number, and from 1 to 52.
    pub weeks: Option<i64>,
    /// A cap over every epic of the roadmap.
    pub budget_tokens: Option<i64>,
}

/// Asks the Head of Engineering for a roadmap, and files the decision about it.
pub async fn draft(office: &Office, runner: &dyn SeatRunner, goal: &Goal) -> Result<(Roadmap, DecisionRequest)> {
    let text = js::truncate(js::trim(&goal.text), 8_000);
    ensure!(!text.is_empty(), "Write the goal first.");
    let head = office.first_with_role(OrgRole::HeadOfEngineering).context("The org chart has no Head of Engineering seat.")?.id();
    let (store, now) = (&office.store, office.store.now());
    let weeks = goal.weeks.unwrap_or(13).clamp(1, 52);
    let open: Vec<String> = store.in_states::<Epic>(&["open", "paused"])?.iter().map(|epic| format!("- {} {} ({})", epic.id, epic.title, epic.state)).collect();
    let task = "Turn the CEO's goal into a roadmap: a few milestones in order, each with the items (one epic each) that deliver it. \
                Each item's intent is the request the department starts that epic from: concrete, checkable, naming the paths. \
                Use deps for items that need an earlier one. Do not repeat the open epics.";
    let sections = vec![
        Section::new("CEO goal", text),
        Section::new("Period", format!("{weeks} weeks from today")),
        Section::new("Open epics", if open.is_empty() { "- none".into() } else { open.join("\n") }),
    ];
    let request = SeatRequest { sections, ..SeatRequest::new(head, OutputKind::RoadmapPlan, task) };
    let session = runner.run(request).await.context("The Head of Engineering did not produce a roadmap")?;
    let SeatOutput::RoadmapPlan(plan) = session.output else { bail!("The Head of Engineering did not produce a roadmap") };
    let (title, (milestones, items)) = (plan.title.clone(), numbered(plan, now, weeks));
    let roadmap = Roadmap {
        schema_version: SCHEMA_VERSION,
        id: store.next_id(RowKind::Roadmap)?,
        title,
        goal: text.into(),
        period: Period { start: now, end: now + weeks * WEEK },
        budget: goal.budget_tokens.filter(|tokens| *tokens > 0).map(|tokens| Budget { tokens: Some(tokens), ..Budget::default() }),
        milestones,
        items,
        state: RoadmapState::Draft,
        author: head.into(),
        last_weekly_report_at: None,
        created_at: now,
        updated_at: now,
    };
    let roadmap = store.put(&roadmap, By::because(head, "roadmap draft"))?;
    let decision = office.propose(adoption(&roadmap, weeks), "roadmap proposal")?;
    Ok((roadmap, decision))
}

/// The milestones and items of a plan with their ids. An item keeps only the dependencies on earlier ones.
fn numbered(plan: RoadmapPlan, now: i64, weeks: i64) -> (Vec<Milestone>, Vec<RoadmapItem>) {
    let (mut milestones, mut items) = (Vec::new(), Vec::new());
    for planned in plan.milestones.into_iter().take(20) {
        let milestone = format!("ms-{}", milestones.len() + 1);
        let due = planned.due_in_days.filter(|days| *days != 0).map(|days| now + days.min(weeks * 7) * DAY);
        milestones.push(Milestone { id: milestone.clone(), title: planned.title, due });
        for item in planned.items {
            let at = items.len();
            if at >= 60 {
                break;
            }
            let mut seen = HashSet::new();
            let deps = item.deps.into_iter().filter(|dep| *dep < at && seen.insert(*dep)).map(|dep| format!("it-{}", dep + 1)).collect();
            let (id, milestone) = (format!("it-{}", at + 1), milestone.clone());
            items.push(RoadmapItem { id, milestone, title: item.title, intent: item.intent, deps, epic_id: None, skipped: None });
        }
    }
    (milestones, items)
}

fn tokens_of(roadmap: &Roadmap) -> Option<i64> {
    roadmap.budget.as_ref()?.tokens
}

fn adoption(roadmap: &Roadmap, weeks: i64) -> Proposal<'_> {
    let cap = tokens_of(roadmap).filter(|tokens| *tokens > 0).map_or("no token cap".into(), |tokens| format!("{tokens} tokens"));
    let question = format!(
        "Adopt roadmap {} \"{}\" ({} milestones, {} epics over {weeks} weeks)? The department then starts the items in order in the background, within {cap}.",
        roadmap.id,
        roadmap.title,
        roadmap.milestones.len(),
        roadmap.items.len()
    );
    let consequence = "Replaces any active roadmap. Pause the Department to stop it.";
    Proposal {
        from: &roadmap.author,
        question,
        approve: ("Adopt and start".into(), Some(consequence.into())),
        decline: ("Keep it as a draft", None),
        advice: Some(true),
        blocking: Vec::new(),
        effect: DecisionEffect {
            kind: DecisionEffectKind::RoadmapAdopt,
            target: roadmap.id.clone(),
            data: Some(IndexMap::from([("roadmap".into(), js::truncate(&render(roadmap, &HashMap::new()), 16_000).into())])),
        },
    }
}

/// The items by milestone, each with where it stands.
fn milestone_lines(roadmap: &Roadmap, epics: &HashMap<String, Epic>) -> String {
    let status = |item: &RoadmapItem| match (item.skipped, &item.epic_id) {
        (Some(skipped), _) => skipped.as_str().replacen('_', " ", 1),
        (None, Some(id)) => epics.get(id).map_or_else(|| id.clone(), |epic| format!("{id} {}", epic.state)),
        (None, None) => "not started".into(),
    };
    let mut lines = Vec::new();
    for milestone in &roadmap.milestones {
        let due = milestone.due.map(|due| format!(" (due {})", day(due))).unwrap_or_default();
        lines.push(format!("## {}{due}", milestone.title));
        for item in roadmap.items.iter().filter(|item| item.milestone == milestone.id) {
            let after = if item.deps.is_empty() { String::new() } else { format!(" (after {})", item.deps.join(", ")) };
            lines.push(format!("- {} {} — {}{after}", item.id, item.title, status(item)));
        }
        lines.push(String::new());
    }
    lines.join("\n").trim_end().into()
}

/// The roadmap as Markdown.
pub fn render(roadmap: &Roadmap, epics: &HashMap<String, Epic>) -> String {
    let head = format!("# {} {}\n\nGoal: {}\n\n", roadmap.id, roadmap.title, roadmap.goal);
    (head + &milestone_lines(roadmap, epics)).trim_end().into()
}

/// Makes a draft the active roadmap, from today on, and cancels any other one. The epics that the other one started stay as they are.
pub fn adopt_roadmap(office: &Office, id: &str) -> Result<EffectOutcome> {
    let store = &office.store;
    let roadmap = store.get::<Roadmap>(id)?.with_context(|| format!("no roadmap {id}"))?;
    ensure!(roadmap.state == RoadmapState::Draft, "{id} is {}", roadmap.state);
    let now = store.now();
    let mut replaced = Vec::new();
    for old in store.in_states::<Roadmap>(&["active", "paused"])? {
        replaced.push(old.id.clone());
        let old = Roadmap { state: RoadmapState::Cancelled, updated_at: now.max(old.updated_at), ..old };
        store.put(&old, By::because(CEO_SEAT_ID, &format!("replaced by {id}")))?;
    }
    let period = Period { start: now, end: now + roadmap.period.end - roadmap.period.start };
    let active = Roadmap { state: RoadmapState::Active, period, updated_at: now.max(roadmap.updated_at), ..roadmap };
    store.put(&active, By::because(CEO_SEAT_ID, "roadmap adopted"))?;
    let cancelled = if replaced.is_empty() { String::new() } else { format!("; {} cancelled", replaced.join(", ")) };
    replaced.insert(0, id.into());
    Ok(EffectOutcome { message: format!("{id} adopted{cancelled}"), changed: replaced })
}

// The scheduler

/// What the scheduler looks at.
#[derive(Clone, Copy, Debug)]
pub struct TickInput<'a> {
    pub roadmap: &'a Roadmap,
    pub epics: &'a [Epic],
    pub tickets: &'a [Ticket],
    pub ledger: &'a [LedgerEntry],
    pub now: i64,
    /// When a tick last drove each epic.
    pub last_driven: &'a HashMap<String, i64>,
}

/// What one tick may do.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TickPlan {
    pub weekly_report_due: bool,
    /// What the epics of the roadmap spent.
    pub tokens: i64,
    pub budget: Option<i64>,
    pub over_budget: bool,
    /// Epics under way in which a ticket can move.
    pub continue_epics: Vec<String>,
    /// The next item, when nothing that began is still moving.
    pub start_item: Option<RoadmapItem>,
    /// Every item is done, cancelled or skipped.
    pub finished: bool,
    /// The period is over, so nothing starts.
    pub expired: bool,
}

/// The epics that a roadmap has begun.
pub(crate) fn epics_of(roadmap: &Roadmap) -> HashSet<&str> {
    roadmap.items.iter().filter_map(|item| item.epic_id.as_deref()).collect()
}

fn is_settled(item: &RoadmapItem, state_of: impl Fn(&str) -> Option<EpicState>) -> bool {
    let is_over = |epic: &String| matches!(state_of(epic), Some(EpicState::Done | EpicState::Cancelled));
    item.skipped.is_some() || item.epic_id.as_ref().is_some_and(is_over)
}

/// Decides what a tick does, without doing it.
pub fn plan_tick(input: &TickInput) -> TickPlan {
    let TickInput { roadmap, now, .. } = *input;
    let epics: HashMap<&str, &Epic> = input.epics.iter().map(|epic| (epic.id.as_str(), epic)).collect();
    let settled = |item: &RoadmapItem| is_settled(item, |id| epics.get(id).map(|epic| epic.state));
    let mut plan = TickPlan {
        tokens: spent(&epics_of(roadmap), input.tickets, input.ledger.iter()),
        budget: tokens_of(roadmap),
        finished: roadmap.items.iter().all(settled),
        expired: now >= roadmap.period.end,
        ..TickPlan::default()
    };
    if roadmap.state != RoadmapState::Active {
        return plan;
    }
    plan.weekly_report_due = now - roadmap.last_weekly_report_at.unwrap_or(roadmap.period.start) >= WEEK;
    plan.over_budget = plan.budget.is_some_and(|budget| plan.tokens >= budget);
    if plan.over_budget || plan.finished {
        return plan;
    }
    let mut is_moving = false;
    for epic in roadmap.items.iter().filter_map(|item| epics.get(item.epic_id.as_deref()?)) {
        if epic.state != EpicState::Open {
            // The CEO paused it, which also holds the next items back.
            is_moving |= epic.state == EpicState::Paused;
            continue;
        }
        let tickets: Vec<&Ticket> = input.tickets.iter().filter(|ticket| ticket.epic_id.as_ref() == Some(&epic.id)).collect();
        if tickets.iter().all(|ticket| is_waiting(ticket.state)) {
            // It waits for a person, or is about to close.
            is_moving |= tickets.iter().any(|ticket| !matches!(ticket.state, TicketState::Done | TicketState::Cancelled));
            continue;
        }
        is_moving = true;
        // One that did not change since it was driven is tried again once a day.
        let is_due = |last: i64| now - last >= DAY || epic.updated_at > last || tickets.iter().any(|ticket| ticket.updated_at > last);
        if input.last_driven.get(&epic.id).is_none_or(|last| is_due(*last)) {
            plan.continue_epics.push(epic.id.clone());
        }
    }
    if !is_moving && !plan.expired {
        let is_ready = |item: &&RoadmapItem| {
            let mut deps = item.deps.iter().map(|dep| roadmap.items.iter().find(|item| item.id == *dep));
            item.epic_id.is_none() && item.skipped.is_none() && deps.all(|dep| dep.is_some_and(settled))
        };
        plan.start_item = roadmap.items.iter().find(is_ready).cloned();
    }
    plan
}

// The weekly report

/// What the records say about a week.
#[derive(Clone, Debug)]
pub struct WeeklyFacts {
    pub roadmap: Roadmap,
    pub from: i64,
    pub to: i64,
    pub epics: HashMap<String, Epic>,
    /// The tickets that were done in this time.
    pub shipped: Vec<Ticket>,
    pub spent_in_week: i64,
    pub spent: i64,
    pub open_decisions: Vec<String>,
}

pub fn weekly_facts(office: &Office, roadmap: Roadmap) -> Result<WeeklyFacts> {
    let store = &office.store;
    let to = store.now();
    let from = roadmap.last_weekly_report_at.unwrap_or(roadmap.period.start).max(to - WEEK);
    let ids = epics_of(&roadmap);
    let epics: Vec<Epic> = store.all::<Epic>()?.into_iter().filter(|epic| ids.contains(epic.id.as_str())).collect();
    let mut tickets: Vec<Ticket> = store.all()?;
    tickets.retain(|ticket| ticket.epic_id.as_deref().is_some_and(|epic| ids.contains(epic)));
    let ledger: Vec<LedgerEntry> = store.all()?;
    let is_about_it = |decision: &DecisionRequest| {
        let target = decision.effect.as_ref().map(|effect| effect.target.as_str());
        target.is_some_and(|target| target == roadmap.id || ids.contains(target))
            || decision.blocking.iter().any(|id| tickets.iter().any(|ticket| ticket.id == *id))
    };
    let open = store.in_states::<DecisionRequest>(&["open"])?.into_iter().filter(is_about_it);
    let open_decisions = open.map(|decision| format!("{}: {}", decision.id, decision.question)).collect();
    let spent_in_week = spent(&ids, &tickets, ledger.iter().filter(|row| (from..=to).contains(&row.at)));
    let spent = spent(&ids, &tickets, ledger.iter());
    tickets.retain(|ticket| ticket.state == TicketState::Done && (from..=to).contains(&ticket.updated_at));
    Ok(WeeklyFacts {
        from,
        to,
        epics: epics.into_iter().map(|epic| (epic.id.clone(), epic)).collect(),
        shipped: tickets,
        spent_in_week,
        spent,
        open_decisions,
        roadmap,
    })
}

/// The report as Markdown: facts from the records, and around them the words of the Head of Engineering, if there are any.
pub fn render_weekly(facts: &WeeklyFacts, narrative: Option<&StatusReport>) -> String {
    let WeeklyFacts { roadmap, from, to, .. } = facts;
    let short = |tokens: i64| if tokens >= 10_000 { format!("{}k", (tokens + 500) / 1_000) } else { tokens.to_string() };
    let list = |items: Vec<String>, none: &str| if items.is_empty() { format!("- {none}") } else { items.join("\n") };
    let bullets = |texts: &[String]| texts.iter().map(|text| format!("- {text}")).collect::<Vec<_>>();
    let settled = roadmap.items.iter().filter(|item| is_settled(item, |id| facts.epics.get(id).map(|epic| epic.state))).count();
    let none = "(No narrative: the Head of Engineering session did not report. Facts below are from the board and ledger.)";
    let summary = narrative.map_or(none, |narrative| &narrative.summary);
    let ended = if *to >= roadmap.period.end { " (ended)" } else { "" };
    let shipped = facts.shipped.iter().map(|ticket| format!("- {} {} ({})", ticket.id, ticket.title, ticket.epic_id.as_deref().unwrap_or_default()));
    let cap = tokens_of(roadmap).filter(|cap| *cap > 0).map(|cap| format!(" of {}", short(cap))).unwrap_or_default();
    let mut asks = bullets(&facts.open_decisions);
    asks.extend(narrative.into_iter().flat_map(|narrative| bullets(&narrative.asks)));
    [
        format!("# Weekly: {} ({} – {})\n\n{summary}", roadmap.title, day(*from), day(*to)),
        format!("Progress: {settled}/{} items; period ends {}{ended}.", roadmap.items.len(), day(roadmap.period.end)),
        format!("## Shipped this week ({})\n{}", facts.shipped.len(), list(shipped.collect(), "none")),
        format!("## Roadmap\n{}", milestone_lines(roadmap, &facts.epics)),
        format!("## Risks\n{}", list(narrative.map(|narrative| bullets(&narrative.risks)).unwrap_or_default(), "none reported")),
        format!("## Spend\n- this week {} tokens; total {}{cap}", short(facts.spent_in_week), short(facts.spent)),
        format!("## Decisions needed\n{}", list(asks, "none")),
    ]
    .join("\n\n")
}

/// Writes the report of a week to the CEO; without the Head of Engineering, with the facts alone.
pub async fn weekly_report(office: &Office, runner: &dyn SeatRunner, id: &str) -> Result<Memo> {
    let store = &office.store;
    let facts = weekly_facts(office, load(office, id)?)?;
    let head = office.first_with_role(OrgRole::HeadOfEngineering).map(|head| head.id());
    let mut narrative = None;
    if let Some(head) = head {
        let task = format!(
            "Write this week's report on roadmap {id} for the CEO: what shipped, whether the goal is on track, the real risks, and any decisions you need. Use only the facts given."
        );
        let sections = vec![Section::new("Board and ledger", render_weekly(&facts, None))];
        match runner.run(SeatRequest { sections, ..SeatRequest::new(head, OutputKind::StatusReport, task) }).await.map(|session| session.output) {
            Ok(SeatOutput::StatusReport(report)) => narrative = Some(report),
            Ok(_) => LOG.warn("the weekly report has no narrative: the session gave another output"),
            Err(error) => LOG.warn(format_args!("the weekly report has no narrative: {error:#}")),
        }
    }
    let author = head.unwrap_or(&facts.roadmap.author);
    // In the order of the ids; 2.x listed them as the store gave them.
    let epics: BTreeSet<(i64, &String)> = facts.epics.keys().map(|id| (id_number(id).unwrap_or_default(), id)).collect();
    let links: Vec<String> = std::iter::once(id.to_string()).chain(epics.into_iter().map(|(_, id)| id.clone())).take(20).collect();
    let (subject, body) = (format!("Weekly: {}", facts.roadmap.title), render_weekly(&facts, narrative.as_ref()));
    let memo = office.send(NewMemo { from: author, to: CEO_SEAT_ID, subject, body, links: &links }, "weekly report")?;
    let latest = load(office, id)?;
    let updated_at = store.now().max(latest.updated_at);
    store.put(&Roadmap { last_weekly_report_at: Some(facts.to), updated_at, ..latest }, By::because(author, "weekly report"))?;
    Ok(memo)
}

// A tick

/// What a tick did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tick {
    pub plan: TickPlan,
    /// The memo with the weekly report.
    pub report: Option<String>,
    pub continued: Vec<String>,
    /// The item that began, with its epic unless it was too small for one.
    pub started: Option<(String, Option<String>)>,
    /// The question whether to spend more.
    pub budget_decision: Option<String>,
    pub closed: bool,
}

fn load(office: &Office, id: &str) -> Result<Roadmap> {
    office.store.get::<Roadmap>(id)?.with_context(|| format!("no roadmap {id}"))
}

/// The one active roadmap.
pub fn active(office: &Office) -> Result<Option<Roadmap>> {
    Ok(office.store.in_states::<Roadmap>(&["active"])?.into_iter().next())
}

fn set_item(office: &Office, actor: &str, id: &str, item: &str, reason: &str, change: impl FnOnce(&mut RoadmapItem)) -> Result<()> {
    let mut roadmap = load(office, id)?;
    change(roadmap.items.iter_mut().find(|stored| stored.id == item).with_context(|| format!("{id} has no {item}"))?);
    roadmap.updated_at = office.store.now().max(roadmap.updated_at);
    office.store.put(&roadmap, By::because(actor, &format!("{item} {reason}")))?;
    Ok(())
}

/// Does what [`plan_tick`] allows. The caller keeps `last_driven` between ticks, and calls this only when nothing else runs.
pub async fn tick(
    office: &Office,
    seats: &dyn SeatRunner,
    epics: &dyn EpicRunner,
    id: &str,
    last_driven: &mut HashMap<String, i64>,
    cancel: &CancellationToken,
) -> Result<Tick> {
    let store = &office.store;
    let roadmap = load(office, id)?;
    let (all_epics, tickets, ledger) = (store.all()?, store.all()?, store.all()?);
    let input = TickInput { roadmap: &roadmap, epics: &all_epics, tickets: &tickets, ledger: &ledger, now: store.now(), last_driven };
    let mut done = Tick { plan: plan_tick(&input), ..Tick::default() };
    if roadmap.state != RoadmapState::Active {
        return Ok(done);
    }
    let actor = office.first_with_role(OrgRole::HeadOfEngineering).map_or(roadmap.author.as_str(), |head| head.id());
    if done.plan.weekly_report_due {
        match weekly_report(office, seats, id).await {
            Ok(memo) => done.report = Some(memo.id),
            Err(error) => LOG.warn(format_args!("weekly report failed: {error:#}")),
        }
    }
    if done.plan.finished {
        let latest = load(office, id)?;
        let updated_at = store.now().max(latest.updated_at);
        store.put(&Roadmap { state: RoadmapState::Done, updated_at, ..latest }, By::because(actor, "every item settled"))?;
        done.closed = true;
        return Ok(done);
    }
    if done.plan.over_budget {
        done.budget_decision = Some(ask_for_budget(office, &roadmap, done.plan.tokens, actor)?.id);
        return Ok(done);
    }
    for epic in &done.plan.continue_epics {
        if cancel.is_cancelled() {
            return Ok(done);
        }
        let at = store.now();
        // When it could not be driven, the epic is not held back for a day.
        epics.continue_epic(epic).await?;
        last_driven.insert(epic.clone(), at);
        done.continued.push(epic.clone());
    }
    if let Some(item) = done.plan.start_item.clone().filter(|_| !cancel.is_cancelled()) {
        let mut epic = None;
        let mut on_epic = |started: &str| {
            epic = Some(started.to_string());
            last_driven.insert(started.into(), store.now());
            set_item(office, actor, id, &item.id, &format!("started as {started}"), |item| item.epic_id = Some(started.into()))
        };
        if epics.run_epic(&item.intent, &mut on_epic).await? == EpicRun::FastPath {
            set_item(office, actor, id, &item.id, ItemSkipped::FastPath.as_str(), |item| item.skipped = Some(ItemSkipped::FastPath))?;
        }
        done.started = Some((item.id, epic));
    }
    Ok(done)
}

/// Asks the CEO once whether to spend half as much again.
fn ask_for_budget(office: &Office, roadmap: &Roadmap, tokens: i64, actor: &str) -> Result<DecisionRequest> {
    let store = &office.store;
    let is_about_it = |decision: &DecisionRequest| {
        decision.effect.as_ref().is_some_and(|effect| effect.kind == DecisionEffectKind::BudgetExtend && effect.target == roadmap.id)
    };
    if let Some(open) = store.in_states::<DecisionRequest>(&["open"])?.into_iter().find(is_about_it) {
        return Ok(open);
    }
    let budget = tokens_of(roadmap).unwrap_or_default();
    let raise = half_again(budget);
    let question = format!("Roadmap {} \"{}\" spent {tokens} of its {budget}-token budget. Raise it by {raise} tokens?", roadmap.id, roadmap.title);
    let proposal = Proposal {
        from: actor,
        question,
        approve: (format!("Raise by {raise} tokens"), None),
        decline: ("Stop the roadmap here", Some("Nothing new starts; started epics keep their own budgets.")),
        advice: Some(false),
        blocking: Vec::new(),
        effect: more_tokens(&roadmap.id, raise),
    };
    office.propose(proposal, "roadmap budget cap")
}

#[cfg(test)]
mod tests;
