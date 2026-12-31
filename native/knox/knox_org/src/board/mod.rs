// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The view of the Department (`board.ts`, ORG-040): what it shows, and what the CEO does in it.
//!
//! Reading writes nothing and asks no model. Actions run as the seat `ceo` through the same guards as those of a seat: the view only
//! asks, and the moves that it offers come from the guards (contract I-2).

mod actions;
mod detail;

pub use actions::{DecisionEffects, EffectOutcome, NoEffects, apply_ceo_action, apply_decision_effect};
pub use detail::{artifact_detail, ceo_transitions};

use crate::department::{LOG, Office};
use crate::human_seats::{pending_reviews, sla_hours};
use crate::store::events::OrgEvent;
use crate::store::{EventQuery, OrgStore};
use crate::types::*;
use anyhow::Result;
use knox_types::protocol::org::*;
use knox_util::{js, redact};
use std::cmp::Reverse;
use std::collections::HashMap;

/// A stored number, which is never negative.
fn count<T: TryFrom<i64> + Default>(number: i64) -> T {
    T::try_from(number).unwrap_or_default()
}

fn size(number: usize) -> u32 {
    u32::try_from(number).unwrap_or(u32::MAX)
}

fn redacted(text: &str) -> String {
    redact::redact_secrets(text).into_owned()
}

/// The price of the sessions that have one.
fn cost_of(rows: &[&LedgerEntry]) -> Option<f64> {
    let mut costs = rows.iter().filter_map(|row| row.cost_usd).peekable();
    costs.peek().is_some().then(|| costs.sum())
}

fn budget_of(rows: &[&LedgerEntry], allowance: Option<i64>) -> OrgBudgetBar {
    let used = rows.iter().map(|row| row.tokens_in + row.tokens_out).sum();
    OrgBudgetBar { used_tokens: count(used), allowance_tokens: allowance.map(count), cost_usd: cost_of(rows) }
}

fn oracle_badge(change: Option<&ChangeRequest>) -> OrgOracleBadge {
    match change {
        None => OrgOracleBadge::None,
        Some(change) if change.oracles.is_empty() => OrgOracleBadge::Unverified,
        Some(change) if change.oracles.iter().all(|oracle| oracle.passed) => OrgOracleBadge::Pass,
        Some(_) => OrgOracleBadge::Fail,
    }
}

/// The newest change request of each ticket that was not given up.
fn change_by_ticket(store: &OrgStore) -> Result<HashMap<String, ChangeRequest>> {
    let mut newest: HashMap<String, ChangeRequest> = HashMap::new();
    for change in store.all::<ChangeRequest>()?.into_iter().filter(|change| change.state != ChangeRequestState::Abandoned) {
        let is_newer = |known: &ChangeRequest| change.created_at.cmp(&known.created_at).then_with(|| compare_ids(&change.id, &known.id)).is_gt();
        if newest.get(&change.ticket_id).is_none_or(is_newer) {
            newest.insert(change.ticket_id.clone(), change);
        }
    }
    Ok(newest)
}

/// Whether an assignee is busy with a ticket in this state.
fn is_active(state: TicketState) -> bool {
    use TicketState::*;
    matches!(state, InProgress | ChangesRequested | InReview | Qa | SecurityReview | Landing)
}

/// The team of the assignee, or else of the paths.
fn team_of(office: &Office, ticket: &Ticket) -> Option<String> {
    let seat = ticket.assignee.as_deref().and_then(|id| office.chart.seat(id));
    seat.and_then(|seat| seat.seat.team.clone()).or_else(|| {
        let scope: Vec<&str> = ticket.scope.iter().map(String::as_str).collect();
        office.env.ownership().owners_of(&scope).owners.into_iter().find_map(|owner| owner.team)
    })
}

fn card(office: &Office, ticket: &Ticket, ledger: &[&LedgerEntry], change: Option<&ChangeRequest>) -> Option<OrgBoardCard> {
    let allowance = ticket.assignee.as_deref().and_then(|id| office.chart.seat(id)?.seat.budget_tokens);
    let is_flagged = matches!(ticket.state, TicketState::Blocked | TicketState::Escalated | TicketState::ChangesRequested);
    Some(OrgBoardCard {
        id: ticket.id.clone(),
        title: ticket.title.clone(),
        kind: ticket.kind.to_string(),
        state: ticket.state.to_string(),
        column: OrgBoardColumn::of_state(ticket.state.as_str())?,
        priority: ticket.priority.to_string(),
        risk: ticket.risk.to_string(),
        estimate: ticket.estimate.map(f64::from),
        assignee: ticket.assignee.clone(),
        team: team_of(office, ticket),
        epic_id: ticket.epic_id.clone(),
        budget: budget_of(ledger, allowance),
        oracle: oracle_badge(change),
        ac_met: size(ticket.acceptance.iter().filter(|criterion| criterion.met).count()),
        ac_total: size(ticket.acceptance.len()),
        flag: is_flagged.then(|| ticket.state.to_string()),
        updated_at: ticket.updated_at,
    })
}

fn seats(office: &Office, tickets: &[Ticket]) -> Vec<OrgBoardSeat> {
    let view = |staffed: &crate::chart::StaffedSeat| {
        let seat = &staffed.seat;
        let has = |matches: fn(TicketState) -> bool| tickets.iter().find(|ticket| ticket.assignee.as_ref() == Some(&seat.id) && matches(ticket.state));
        let active = has(is_active);
        let is_parked = has(|state| matches!(state, TicketState::Blocked | TicketState::Escalated)).is_some();
        let status = match seat.status {
            _ if active.is_some() => OrgSeatStatus::Working,
            _ if is_parked => OrgSeatStatus::Parked,
            SeatStatus::Idle => OrgSeatStatus::Idle,
            SeatStatus::Working => OrgSeatStatus::Working,
            SeatStatus::Waiting => OrgSeatStatus::Waiting,
            SeatStatus::Parked => OrgSeatStatus::Parked,
        };
        OrgBoardSeat {
            id: seat.id.clone(),
            role: staffed.role().to_string(),
            team: seat.team.clone(),
            tier: seat.tier.to_string(),
            holder: if seat.holder == Holder::Human { OrgHolder::Human } else { OrgHolder::Agent },
            status,
            ticket_id: active.map(|ticket| ticket.id.clone()),
            model: seat.model.clone(),
            on_demand: staffed.on_demand,
            background: staffed.background,
        }
    };
    office.chart.seats.iter().map(view).collect()
}

/// What waits for the CEO or a person with a seat; what is due first, then the oldest.
fn inbox(office: &Office, tickets: &[Ticket]) -> Result<Vec<OrgInboxItem>> {
    let store = &office.store;
    let mut items: Vec<OrgInboxItem> = Vec::new();
    for decision in store.in_states::<DecisionRequest>(&["open"])? {
        let option = |option: DecisionOption| OrgDecisionOption { id: option.id, label: option.label, consequence: option.consequence };
        items.push(OrgInboxItem {
            id: decision.id,
            kind: if re!("(?i)budget").is_match(&decision.question) { "budget" } else { "decision" }.into(),
            title: decision.question,
            from: decision.from,
            options: Some(decision.options.into_iter().map(option).collect()),
            recommendation: decision.recommendation,
            blocking: decision.blocking,
            deadline: decision.deadline,
            created_at: decision.created_at,
            ..OrgInboxItem::default()
        });
    }
    for rfc in store.in_states::<Rfc>(&["in_review", "approved"])? {
        if rfc.risk == RiskLevel::L3 && !rfc.approvals.iter().any(|approval| approval.seat == CEO_SEAT_ID) {
            let blocking = rfc.ticket_id.into_iter().collect();
            items.push(OrgInboxItem {
                id: rfc.id,
                kind: "rfc".into(),
                title: rfc.title,
                from: rfc.author,
                blocking,
                created_at: rfc.created_at,
                ..OrgInboxItem::default()
            });
        }
    }
    for ticket in tickets.iter().filter(|ticket| ticket.state == TicketState::Landed && ticket.acceptance.iter().any(|criterion| !criterion.met)) {
        items.push(OrgInboxItem {
            id: ticket.id.clone(),
            kind: "acceptance".into(),
            title: ticket.title.clone(),
            from: ticket.reporter.clone(),
            blocking: vec![ticket.id.clone()],
            created_at: ticket.updated_at,
            ..OrgInboxItem::default()
        });
    }
    // The board is there, too, when these cannot be read.
    let reviews = pending_reviews(office).unwrap_or_else(|error| {
        LOG.warn(format_args!("the reviews that wait for people are not known: {error:#}"));
        Vec::new()
    });
    for review in reviews {
        let (ticket, change) = (review.ticket, review.change_request);
        items.push(OrgInboxItem {
            title: js::truncate(&format!("Review {} for {} {}", change.id, ticket.id, ticket.title), 300).into(),
            kind: "review".into(),
            from: change.author,
            blocking: vec![ticket.id],
            deadline: Some(review.since + sla_hours(review.seat) * 3_600_000),
            created_at: review.since,
            seat: Some(review.seat.id().into()),
            change_request_id: Some(change.id.clone()),
            diff_hash: Some(change.head_diff_hash),
            id: change.id,
            ..OrgInboxItem::default()
        });
    }
    items.sort_by_key(|item| (item.deadline.unwrap_or(i64::MAX), item.created_at));
    Ok(items)
}

/// The whole board (`buildBoardSnapshot`). `warnings` are those of the chart.
pub fn snapshot(office: &Office, warnings: &[String]) -> Result<OrgBoardSnapshot> {
    let store = &office.store;
    let seq = store.latest_seq()?;
    let (tickets, epics, ledger) = (store.all::<Ticket>()?, store.all::<Epic>()?, store.all::<LedgerEntry>()?);
    let changes = change_by_ticket(store)?;
    let epic_of: HashMap<&str, Option<&str>> = tickets.iter().map(|ticket| (ticket.id.as_str(), ticket.epic_id.as_deref())).collect();
    let (mut by_ticket, mut by_epic): (HashMap<&str, Vec<&LedgerEntry>>, HashMap<&str, Vec<&LedgerEntry>>) = Default::default();
    for row in &ledger {
        if let Some(ticket) = &row.ticket_id {
            by_ticket.entry(ticket).or_default().push(row);
        }
        if let Some(epic) = row.epic_id.as_deref().or_else(|| *epic_of.get(row.ticket_id.as_deref()?)?) {
            by_epic.entry(epic).or_default().push(row);
        }
    }
    let mut cards: Vec<OrgBoardCard> = tickets
        .iter()
        .filter_map(|ticket| card(office, ticket, by_ticket.get(ticket.id.as_str()).map_or(&[], Vec::as_slice), changes.get(&ticket.id)))
        .collect();
    cards.sort_by(|a, b| a.priority.cmp(&b.priority).then(b.updated_at.cmp(&a.updated_at)).then_with(|| compare_ids(&a.id, &b.id)));

    let epic_view = |epic: &Epic| {
        let own = || tickets.iter().filter(|ticket| ticket.epic_id.as_ref() == Some(&epic.id) && ticket.state != TicketState::Cancelled);
        OrgBoardEpic {
            id: epic.id.clone(),
            title: epic.title.clone(),
            state: epic.state.to_string(),
            budget: budget_of(by_epic.get(epic.id.as_str()).map_or(&[], Vec::as_slice), epic.budget.as_ref().and_then(|budget| budget.tokens)),
            tickets: size(own().count()),
            done: size(own().filter(|ticket| ticket.state == TicketState::Done).count()),
        }
    };
    let mut live = epics.iter().filter(|epic| matches!(epic.state, EpicState::Open | EpicState::Paused)).peekable();
    Ok(OrgBoardSnapshot {
        enabled: true,
        ok: true,
        error: None,
        preset: Some(office.chart.preset.to_string()),
        warnings: warnings.to_vec(),
        paused: live.peek().is_some() && live.all(|epic| epic.state == EpicState::Paused),
        columns: OrgBoardColumn::ALL.to_vec(),
        teams: office.chart.teams.iter().map(|team| OrgBoardTeam { id: team.id.clone(), name: team.name.clone(), lead: team.lead.clone() }).collect(),
        cards,
        seats: seats(office, &tickets),
        epics: epics.iter().filter(|epic| epic.state != EpicState::Cancelled).map(epic_view).collect(),
        inbox: inbox(office, &tickets)?,
        seq: count(seq),
    })
}

fn timeline(events: &[OrgEvent]) -> Vec<OrgTimelineEntry> {
    let entry = |event: &OrgEvent| OrgTimelineEntry {
        seq: count(event.seq),
        at: event.at,
        actor: event.actor.clone(),
        kind: event.kind.clone(),
        id: event.id.clone(),
        op: event.op.to_string(),
        reason: event.reason.as_deref().map(redacted),
    };
    events[events.len().saturating_sub(200)..].iter().map(entry).collect()
}

/// What happened after event `after`.
pub fn events_since(store: &OrgStore, after: i64, limit: Option<usize>) -> Result<OrgEventsResult> {
    let events = store.events(EventQuery { after_seq: after, limit: Some(limit.unwrap_or(500)), ..EventQuery::default() })?;
    let seq = match events.last() {
        Some(last) => last.seq,
        None => store.latest_seq()?.max(after),
    };
    Ok(OrgEventsResult { events: timeline(&events), seq: count(seq) })
}

fn ledger_row(row: &LedgerEntry) -> OrgLedgerRow {
    OrgLedgerRow {
        id: row.id.clone(),
        seat: row.seat.clone(),
        ticket_id: row.ticket_id.clone(),
        epic_id: row.epic_id.clone(),
        model: row.model.clone(),
        tokens_in: count(row.tokens_in),
        tokens_out: count(row.tokens_out),
        cost_usd: row.cost_usd,
        wall_ms: count(row.wall_ms),
        steps: count(row.steps),
        oracle: row.oracle.map(|oracle| oracle.to_string()),
        at: row.at,
    }
}

fn group(key: &str, rows: &[&LedgerEntry]) -> OrgLedgerGroup {
    let sum = |of: fn(&LedgerEntry) -> i64| rows.iter().map(|row| of(row)).sum::<i64>();
    OrgLedgerGroup {
        key: key.into(),
        tokens_in: count(sum(|row| row.tokens_in)),
        tokens_out: count(sum(|row| row.tokens_out)),
        cost_usd: cost_of(rows),
        wall_ms: count(sum(|row| row.wall_ms)),
        steps: count(sum(|row| row.steps)),
        sessions: size(rows.len()),
        red_oracles: size(rows.iter().filter(|row| row.oracle == Some(LedgerOracle::Fail)).count()),
    }
}

/// One group for each key, the largest first.
fn grouped<'a>(rows: &'a [LedgerEntry], key_of: impl Fn(&'a LedgerEntry) -> &'a str) -> Vec<OrgLedgerGroup> {
    let mut groups: HashMap<&str, Vec<&LedgerEntry>> = HashMap::new();
    rows.iter().for_each(|row| groups.entry(key_of(row)).or_default().push(row));
    let mut groups: Vec<OrgLedgerGroup> = groups.into_iter().map(|(key, rows)| group(key, &rows)).collect();
    groups.sort_by(|a, b| (b.tokens_in + b.tokens_out).cmp(&(a.tokens_in + a.tokens_out)).then_with(|| js::locale_compare(&a.key, &b.key)));
    groups
}

/// What was spent for each epic, seat and model (ORG-047): only what the ledger says, without estimates.
pub fn ledger_summary(store: &OrgStore) -> Result<OrgLedgerSummary> {
    let (rows, tickets) = (store.all::<LedgerEntry>()?, store.all::<Ticket>()?);
    let epic_of: HashMap<&str, &str> = tickets.iter().filter_map(|ticket| Some((ticket.id.as_str(), ticket.epic_id.as_deref()?))).collect();
    let mut recent: Vec<&LedgerEntry> = rows.iter().collect();
    recent.sort_by_key(|row| Reverse(row.at));
    Ok(OrgLedgerSummary {
        total: group("total", &rows.iter().collect::<Vec<_>>()),
        by_epic: grouped(&rows, |row| row.epic_id.as_deref().or_else(|| epic_of.get(row.ticket_id.as_deref()?).copied()).unwrap_or("(none)")),
        by_seat: grouped(&rows, |row| &row.seat),
        by_model: grouped(&rows, |row| &row.model),
        recent: recent.into_iter().take(50).map(ledger_row).collect(),
    })
}

#[cfg(test)]
mod tests;
