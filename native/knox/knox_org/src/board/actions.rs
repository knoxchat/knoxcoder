// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the CEO does on the board, and what an approved proposal does (`decisionEffects.ts`).
//!
//! The Department never changes its own authority, hires a seat, ships a skill or tags a release by itself: it files a decision with an
//! effect, and only the answer `approve` runs it, through a handler in code. A memo tells the seat that asked what came of it.

use crate::contracts::file_contract_ticket;
use crate::department::{LOG, NewMemo, Office};
use crate::human_seats::{HumanReview, submit_review};
use crate::roadmap::adopt_roadmap;
use crate::store::By;
use crate::types::*;
use crate::workflow::OrgActor;
use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use knox_types::protocol::org::{OrgActionResult, OrgCeoAction, OrgFinding};
use knox_util::js;

/// What an effect did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EffectOutcome {
    pub message: String,
    /// The artifacts that it made or changed.
    pub changed: Vec<String>,
}

/// The effects that touch files, git or the chart. The running half has them.
#[async_trait]
pub trait DecisionEffects: Send + Sync {
    /// `None` when there is no handler for this kind. An error means that nothing was applied.
    async fn apply(&self, office: &Office, effect: &DecisionEffect, decision: &DecisionRequest) -> Option<Result<EffectOutcome>>;
}

/// Only those that need nothing but the store.
pub struct NoEffects;

#[async_trait]
impl DecisionEffects for NoEffects {
    async fn apply(&self, _: &Office, _: &DecisionEffect, _: &DecisionRequest) -> Option<Result<EffectOutcome>> {
        None
    }
}

fn by_ceo(reason: &str) -> By<'_> {
    By::because(CEO_SEAT_ID, reason)
}

/// Raises the budget of an epic or of a roadmap by what the decision says (ORG-102, ORG-140).
fn extend_budget(office: &Office, effect: &DecisionEffect) -> Result<EffectOutcome> {
    let amount = effect.data.as_ref().and_then(|data| data.get("tokens"));
    let tokens = amount.and_then(|amount| js::trim(amount).parse::<i64>().ok()).filter(|tokens| *tokens > 0).context("the proposal carries no token amount")?;
    let raised = |budget: &Option<Budget>| {
        let budget = budget.clone().unwrap_or_default();
        Budget { tokens: Some(budget.tokens.unwrap_or(0).saturating_add(tokens)), ..budget }
    };
    let (store, id, reason) = (&office.store, &effect.target, format!("budget +{tokens} tokens"));
    let budget = if id.starts_with("RM-") {
        let roadmap = store.get::<Roadmap>(id)?.with_context(|| format!("no roadmap {id}"))?;
        let budget = raised(&roadmap.budget);
        store.put(&Roadmap { budget: Some(budget.clone()), updated_at: store.now().max(roadmap.updated_at), ..roadmap }, by_ceo(&reason))?;
        budget
    } else {
        let epic = store.get::<Epic>(id)?.with_context(|| format!("no epic {id}"))?;
        let budget = raised(&epic.budget);
        store.put(&Epic { budget: Some(budget.clone()), updated_at: store.now(), ..epic }, by_ceo(&reason))?;
        budget
    };
    let message = format!("{id} budget raised to {} tokens", budget.tokens.unwrap_or_default());
    Ok(EffectOutcome { message, changed: vec![id.clone()] })
}

/// Runs the effect of a decision that was approved; `None` when there is nothing to run. An error says why nothing was applied.
pub async fn apply_decision_effect(office: &Office, effects: &dyn DecisionEffects, decision: &DecisionRequest) -> Option<Result<EffectOutcome>> {
    let effect = decision.effect.as_ref()?;
    if decision.answer.as_ref()?.option_id.as_deref() != Some("approve") {
        return None;
    }
    let outcome = match (effects.apply(office, effect, decision).await, effect.kind) {
        (Some(outcome), _) => outcome,
        (None, DecisionEffectKind::BudgetExtend) => extend_budget(office, effect),
        (None, DecisionEffectKind::RoadmapAdopt) => adopt_roadmap(office, &effect.target),
        (None, kind) => Err(anyhow::anyhow!("no handler for {kind} in this build; nothing was applied")),
    };
    let (what, body) = match &outcome {
        Ok(outcome) => ("applied", outcome.message.clone()),
        Err(error) => ("not applied", format!("{error:#}")),
    };
    let to = if decision.from == CEO_SEAT_ID { "head-of-engineering" } else { &decision.from };
    let subject = format!("{} {}: {what}", decision.id, effect.kind);
    if let Err(error) = office.send(NewMemo { from: CEO_SEAT_ID, to, subject, body, links: std::slice::from_ref(&decision.id) }, "decision effect") {
        LOG.warn(format_args!("no memo about the effect of {}: {error:#}", decision.id));
    }
    Some(outcome)
}

fn done(changed: Vec<String>) -> OrgActionResult {
    OrgActionResult { ok: true, error: None, changed }
}

/// Whether something other than `decision` still blocks the ticket.
fn is_blocked_by_another(office: &Office, ticket: &Ticket, decision: &str) -> bool {
    let is_open = |id: &String| {
        let other = office.store.get::<DecisionRequest>(id).ok().flatten();
        artifact_kind_of(id) != Some(RowKind::Decision) || other.is_none_or(|other| other.state == DecisionState::Open)
    };
    ticket.blocked_by.iter().flatten().filter(|id| *id != decision).any(is_open)
}

async fn answer(office: &Office, effects: &dyn DecisionEffects, id: &str, option_id: Option<String>, text: Option<String>) -> Result<OrgActionResult> {
    let decision = office.store.get::<DecisionRequest>(id)?.with_context(|| format!("no decision {id}"))?;
    ensure!(decision.state == DecisionState::Open, "{id} is {}", decision.state);
    let text = text.map(|text| js::truncate(js::trim(&text), 4_000).to_string()).filter(|text| !text.is_empty());
    ensure!(option_id.is_some() || text.is_some(), "pick an option or write an answer");
    let reason = format!("answered {}", option_id.as_deref().unwrap_or("(text)"));
    let answer = DecisionAnswer { option_id, text, at: office.store.now() };
    let answered = office.store.put(&DecisionRequest { state: DecisionState::Answered, answer: Some(answer), ..decision }, by_ceo(&reason))?;
    let mut changed = vec![answered.id.clone()];
    match apply_decision_effect(office, effects, &answered).await {
        Some(Err(error)) => {
            let error = format!("{id} was answered, but its effect was not applied: {error:#}");
            return Ok(OrgActionResult { error: Some(error), ..done(changed) });
        }
        Some(Ok(outcome)) => changed.extend(outcome.changed),
        None => {}
    }
    for blocked in &answered.blocking {
        let Some(ticket) = office.store.get::<Ticket>(blocked).ok().flatten().filter(|ticket| ticket.state == TicketState::Blocked) else { continue };
        if !is_blocked_by_another(office, &ticket, id) {
            match office.step(blocked, TicketState::Ready, &OrgActor::ceo(), &format!("{id} answered")) {
                Ok(_) => changed.push(blocked.clone()),
                // The guards say no: the ticket waits for its manager.
                Err(error) => LOG.info(format_args!("{blocked} stays blocked: {error:#}")),
            }
        }
    }
    Ok(done(changed))
}

/// Accepts a landed ticket: the word of the CEO is the evidence of the criteria that are still open.
fn accept(office: &Office, id: &str) -> Result<OrgActionResult> {
    let ticket = office.ticket(id)?;
    ensure!(ticket.state == TicketState::Landed, "{id} is {}; only a landed ticket can be accepted", ticket.state);
    let now = office.store.now();
    let mut accepted = Ticket { updated_at: now.max(ticket.updated_at), ..ticket };
    for criterion in accepted.acceptance.iter_mut().filter(|criterion| !criterion.met) {
        criterion.met = true;
        criterion.evidence = Some(Evidence::Ceo { at: now });
    }
    office.store.put(&accepted, by_ceo("CEO accepted the open criteria"))?;
    for to in [TicketState::Accepted, TicketState::Done] {
        office.step(id, to, &OrgActor::ceo(), "CEO accept")?;
    }
    Ok(done(vec![id.into()]))
}

fn reprioritise(office: &Office, id: &str, priority: &str) -> Result<OrgActionResult> {
    let priority = Priority::parse(priority).with_context(|| format!("unknown priority {priority}"))?;
    let ticket = office.ticket(id)?;
    if ticket.priority == priority {
        return Ok(done(Vec::new()));
    }
    let reason = format!("{} → {priority}", ticket.priority);
    office.store.put(&Ticket { priority, updated_at: office.store.now().max(ticket.updated_at), ..ticket }, by_ceo(&reason))?;
    Ok(done(vec![id.into()]))
}

/// Pauses or resumes one epic, or all of them with the roadmap, so that the scheduler starts nothing (ORG-140).
fn set_paused(office: &Office, epic_id: Option<&str>, is_paused: bool) -> Result<OrgActionResult> {
    let store = &office.store;
    let (from, to) = if is_paused { (EpicState::Open, EpicState::Paused) } else { (EpicState::Paused, EpicState::Open) };
    let epics = match epic_id {
        Some(id) => {
            let epic = store.get::<Epic>(id)?.with_context(|| format!("no epic {id}"))?;
            ensure!(epic.state == from, "{id} is {}", epic.state);
            vec![epic]
        }
        None => store.in_states(&[from.as_str()])?,
    };
    let reason = by_ceo(if is_paused { "CEO paused" } else { "CEO resumed" });
    let mut changed = Vec::new();
    for epic in epics {
        changed.push(epic.id.clone());
        store.put(&Epic { state: to, updated_at: store.now().max(epic.updated_at), ..epic }, reason)?;
    }
    if epic_id.is_none() {
        let (from, state) = if is_paused { ("active", RoadmapState::Paused) } else { ("paused", RoadmapState::Active) };
        for roadmap in store.in_states::<Roadmap>(&[from])? {
            changed.push(roadmap.id.clone());
            store.put(&Roadmap { state, updated_at: store.now().max(roadmap.updated_at), ..roadmap }, reason)?;
        }
    }
    Ok(done(changed))
}

/// Sends a comment to who has the artifact now. It is a memo, so a seat reads it as data (contract I-6).
fn comment(office: &Office, id: &str, body: &str) -> Result<OrgActionResult> {
    let text = js::trim(body);
    ensure!(!text.is_empty(), "write a comment");
    let kind = artifact_kind_of(id).with_context(|| format!("unknown artifact {id}"))?;
    let row = office.store.get_raw(kind, id)?.with_context(|| format!("no artifact {id}"))?;
    let named = ["assignee", "author", "from", "reporter", "seat"].into_iter().filter_map(|field| row.fields().get(field)?.as_str());
    let to = named.filter(|seat| *seat != CEO_SEAT_ID).find(|seat| office.chart.seat(seat).is_some());
    let head = || office.chart.seats.iter().find(|seat| seat.role() == OrgRole::HeadOfEngineering).map(|seat| seat.id());
    let to = to.or_else(head).context("no seat to address the comment to")?;
    let links = [id.to_string()];
    let memo = NewMemo { from: CEO_SEAT_ID, to, subject: format!("CEO comment on {id}"), body: text.into(), links: &links };
    Ok(done(vec![office.send(memo, &format!("comment on {id}"))?.id]))
}

fn judge_rfc(office: &Office, id: &str, is_approved: bool) -> Result<OrgActionResult> {
    let rfc = office.store.get::<Rfc>(id)?.with_context(|| format!("no RFC {id}"))?;
    ensure!(matches!(rfc.state, RfcState::InReview | RfcState::Approved), "{id} is {}", rfc.state);
    let now = office.store.now();
    let updated_at = now.max(rfc.updated_at);
    if !is_approved {
        office.store.put(&Rfc { state: RfcState::Rejected, updated_at, ..rfc }, by_ceo("CEO rejected"))?;
        return Ok(done(vec![id.into()]));
    }
    if rfc.approvals.iter().any(|approval| approval.seat == CEO_SEAT_ID) {
        return Ok(done(Vec::new()));
    }
    let mut approved = Rfc { updated_at, ..rfc };
    approved.approvals.push(Approval { seat: CEO_SEAT_ID.into(), at: now });
    office.store.put(&approved, by_ceo("CEO approved"))?;
    let mut changed = vec![id.to_string()];
    // An approval that completes a design with interfaces files its contract ticket (ORG-064).
    match file_contract_ticket(office, &approved) {
        Ok(Ok(contract)) if !contract.existed => {
            changed.push(contract.ticket.id);
            changed.extend(contract.dependents);
        }
        Ok(_) => {}
        Err(error) => LOG.warn(format_args!("no contract ticket for {id}: {error:#}")),
    }
    Ok(done(changed))
}

fn step(office: &Office, id: &str, to: TicketState, reason: Option<String>, default: &str) -> Result<OrgActionResult> {
    let reason = reason.as_deref().map(|reason| js::truncate(reason, 500)).filter(|reason| !reason.is_empty()).unwrap_or(default);
    office.step(id, to, &OrgActor::ceo(), reason)?;
    Ok(done(vec![id.into()]))
}

fn finding(finding: OrgFinding) -> Result<Finding> {
    let severity = Severity::parse(&finding.severity).with_context(|| format!("unknown severity {}", finding.severity))?;
    Ok(Finding { file: finding.file, line: finding.line.map(i64::from), severity, message: finding.message })
}

async fn apply(office: &Office, effects: &dyn DecisionEffects, action: OrgCeoAction) -> Result<OrgActionResult> {
    match action {
        OrgCeoAction::AnswerDecision { id, option_id, text } => answer(office, effects, &id, option_id, text).await,
        OrgCeoAction::Accept { ticket_id } => accept(office, &ticket_id),
        OrgCeoAction::Reprioritise { ticket_id, priority } => reprioritise(office, &ticket_id, &priority),
        OrgCeoAction::Pause { epic_id } => set_paused(office, epic_id.as_deref(), true),
        OrgCeoAction::Resume { epic_id } => set_paused(office, epic_id.as_deref(), false),
        OrgCeoAction::Cancel { ticket_id, reason } => step(office, &ticket_id, TicketState::Cancelled, reason, "CEO cancelled"),
        OrgCeoAction::Transition { ticket_id, to, reason } => match TicketState::parse(&to) {
            Some(state) if state != TicketState::Blocked => step(office, &ticket_id, state, reason, &format!("CEO moved to {to}")),
            _ => bail!("the CEO cannot move a ticket to {to}"),
        },
        OrgCeoAction::Comment { id, body } => comment(office, &id, &body),
        OrgCeoAction::ApproveRfc { id } => judge_rfc(office, &id, true),
        OrgCeoAction::RejectRfc { id } => judge_rfc(office, &id, false),
        OrgCeoAction::SubmitReview { seat, change_request_id, diff_hash, verdict, summary, findings } => {
            let verdict = ReviewVerdict::parse(&verdict).with_context(|| format!("unknown verdict {verdict}"))?;
            let findings = findings.unwrap_or_default().into_iter().map(finding).collect::<Result<_>>()?;
            submit_review(office, HumanReview { seat, change_request_id, diff_hash, verdict, summary, findings }).map(done)
        }
        OrgCeoAction::Continue => bail!("the running Department continues its work, not the board"),
        OrgCeoAction::UndoEpic { .. } => bail!("an epic is undone by the running Department, not here"),
        OrgCeoAction::StandDown { .. } => bail!("stand down is run by the host, not the board"),
    }
}

/// Does one action of the CEO. A refusal of a guard is in the result, too.
pub async fn apply_ceo_action(office: &Office, effects: &dyn DecisionEffects, action: OrgCeoAction) -> OrgActionResult {
    apply(office, effects, action).await.unwrap_or_else(|error| OrgActionResult { ok: false, error: Some(format!("{error:#}")), changed: Vec::new() })
}
