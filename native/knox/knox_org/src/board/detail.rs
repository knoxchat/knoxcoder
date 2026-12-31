// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! One artifact with all that belongs to it. Texts leave without their secrets.

use super::{count, ledger_row, redacted, size, timeline};
use crate::department::{LOG, Office};
use crate::landing::{LandingRecord, LandingStatus, Landings};
use crate::rounds::Lane;
use crate::store::events::OrgEvent;
use crate::types::*;
use crate::workflow::{OrgActor, TransitionRequest, check_transition, current_change_request, load_workflow_facts, successors};
use anyhow::Result;
use knox_types::protocol::org::*;
use knox_util::js;
use serde_json::Value;

/// How much of a patch the view gets, in UTF-16 units. The rest is there in the editor.
const MAX_PATCH: usize = 200_000;

/// The states to which the CEO can move a ticket now. `blocked` needs a reason that is an artifact, so the CEO blocks a ticket with a
/// decision.
pub fn ceo_transitions(office: &Office, ticket: &Ticket) -> Result<Vec<TicketState>> {
    let facts = load_workflow_facts(&office.store, ticket.clone(), &*office.env)?;
    let ceo = OrgActor::ceo();
    let is_allowed =
        |to: &TicketState| *to != TicketState::Blocked && check_transition(&facts, &TransitionRequest { to: *to, actor: &ceo, blocked_by: &[] }).is_ok();
    Ok(successors(ticket.state).into_iter().filter(is_allowed).collect())
}

fn evidence_label(evidence: &Evidence) -> String {
    let verdict = |passed: bool| if passed { "pass" } else { "fail" };
    match evidence {
        Evidence::Oracle { oracle } => {
            let command = oracle.command.as_ref().map(|command| format!(" {command}")).unwrap_or_default();
            format!("{}{command}: {}", oracle.kind, verdict(oracle.passed))
        }
        Evidence::Test { name, passed } => format!("test {name}: {}", verdict(*passed)),
        Evidence::Ceo { .. } => "CEO accept".into(),
    }
}

fn ticket_view(ticket: &Ticket) -> OrgTicketView {
    let criterion = |criterion: &AcceptanceCriterion| OrgAcceptance {
        id: criterion.id.clone(),
        text: criterion.text.clone(),
        met: criterion.met,
        evidence: criterion.evidence.as_ref().map(evidence_label),
    };
    OrgTicketView {
        id: ticket.id.clone(),
        title: ticket.title.clone(),
        kind: ticket.kind.to_string(),
        state: ticket.state.to_string(),
        priority: ticket.priority.to_string(),
        risk: ticket.risk.to_string(),
        estimate: ticket.estimate.map(f64::from),
        assignee: ticket.assignee.clone(),
        reporter: ticket.reporter.clone(),
        epic_id: ticket.epic_id.clone(),
        description: redacted(&ticket.description),
        scope: ticket.scope.clone(),
        deps: ticket.deps.clone(),
        blocked_by: ticket.blocked_by.clone(),
        acceptance: ticket.acceptance.iter().map(criterion).collect(),
        created_at: ticket.created_at,
        updated_at: ticket.updated_at,
    }
}

fn change_view(change: &ChangeRequest) -> OrgChangeRequestView {
    let patch = change.read_patch();
    let is_cut = patch.as_deref().is_some_and(|patch| js::len(patch) > MAX_PATCH);
    let oracle = |oracle: &SoulOracle| OrgOracleRun { kind: oracle.kind.to_string(), passed: oracle.passed, command: oracle.command.clone() };
    OrgChangeRequestView {
        id: change.id.clone(),
        author: change.author.clone(),
        branch: change.branch.clone(),
        state: change.state.to_string(),
        head_diff_hash: change.head_diff_hash.clone(),
        diffstat: change.diffstat.iter().map(|(path, stat)| (path.clone(), OrgDiffstat { added: count(stat.added), removed: count(stat.removed) })).collect(),
        oracles: change.oracles.iter().map(oracle).collect(),
        patch: patch.map(|patch| redacted(js::truncate(&patch, MAX_PATCH))),
        patch_truncated: is_cut.then_some(true),
    }
}

fn review_view(review: &Review, head: Option<&str>) -> OrgReviewView {
    let finding = |finding: &Finding| OrgFinding {
        file: finding.file.clone(),
        line: finding.line.map(count),
        severity: finding.severity.to_string(),
        message: redacted(&finding.message),
    };
    OrgReviewView {
        id: review.id.clone(),
        reviewer: review.reviewer.clone(),
        verdict: review.verdict.to_string(),
        current: head == Some(&review.diff_hash),
        findings: review.findings.iter().map(finding).collect(),
        created_at: review.created_at,
    }
}

fn report_view(report: &TestReport, head: Option<&str>) -> OrgTestReportView {
    let run = |run: &TestRun| OrgTestRun { command: run.command.clone(), passed: run.oracle.passed, duration_ms: run.duration_ms.map(count) };
    OrgTestReportView {
        id: report.id.clone(),
        seat: report.seat.clone(),
        current: head.is_some() && report.diff_hash.as_deref() == head,
        runs: report.runs.iter().map(run).collect(),
        new_tests: report.new_tests.clone(),
        created_at: report.created_at,
    }
}

/// The rounds and the landing (ORG-194).
fn history(office: &Office, ticket: &str, reviews: &[Review]) -> Option<OrgTicketHistory> {
    let lane = Lane::read(&office.store.dir().join("trees"), ticket).unwrap_or_else(|error| {
        LOG.warn(format_args!("{error:#}"));
        None
    });
    let rounds: Vec<OrgRound> = lane
        .into_iter()
        .flat_map(|lane| lane.rounds)
        .map(|round| OrgRound {
            n: count(round.n),
            at: round.at,
            files: size(round.files.len()),
            passed: round.oracle.map(|oracle| oracle.passed),
            attempt: round.attempt.map(count),
            reviews: reviews.iter().filter(|review| review.diff_hash == round.diff_hash).map(|review| format!("{} {}", review.id, review.verdict)).collect(),
            seat: round.seat,
        })
        .collect();
    let landings = Landings::every(&office.store).into_iter().flat_map(|landings| landings.all());
    let landing = landings.filter(|record| record.ticket_id == ticket).last().map(landing_view);
    (!rounds.is_empty() || landing.is_some()).then_some(OrgTicketHistory { rounds, landing })
}

fn landing_view(record: LandingRecord) -> OrgLandingView {
    let work = record.work.as_ref();
    OrgLandingView {
        status: work.map_or(LandingStatus::Live, |work| work.status).to_string(),
        reason: work.and_then(|work| work.reason.clone()),
        cited: size(work.map_or(0, |work| work.memories_used.cited.len())),
        learned: size(work.map_or(0, |work| work.memories_made.iter().filter(|fact| fact.closed.is_none()).count())),
        recipe: work.and_then(|work| Some(work.recipe.as_ref()?.how.to_string())),
        change_request_id: record.cr_id,
        checkpoint_id: record.checkpoint_id,
        at: record.at,
    }
}

fn ticket_detail(office: &Office, ticket: &Ticket) -> Result<OrgTicketDetail> {
    let store = &office.store;
    let is_own = |id: &str| id == ticket.id;
    let change = current_change_request(store, &ticket.id)?;
    let mut reviews = store.all::<Review>()?;
    reviews.retain(|review| change.as_ref().is_some_and(|change| change.id == review.change_request_id));
    reviews.sort_by_key(|review| review.created_at);
    let mut reports = store.all::<TestReport>()?;
    reports.retain(|report| is_own(&report.ticket_id));
    reports.sort_by_key(|report| report.created_at);
    let mut ledger = store.all::<LedgerEntry>()?;
    ledger.retain(|row| row.ticket_id.as_deref().is_some_and(is_own));
    ledger.sort_by_key(|row| row.at);
    let mut handoffs = store.all::<Handoff>()?;
    handoffs.retain(|handoff| is_own(&handoff.ticket_id));
    handoffs.sort_by_key(|handoff| handoff.created_at);
    let mut memos = store.all::<Memo>()?;
    memos.retain(|memo| memo.links.contains(&ticket.id));
    memos.sort_by_key(|memo| memo.created_at);
    let mut events: Vec<OrgEvent> = store.history(RowKind::Ticket, &ticket.id)?;
    if let Some(change) = &change {
        events.extend(store.history(RowKind::ChangeRequest, &change.id)?);
        events.sort_by_key(|event| event.seq);
    }
    let head = change.as_ref().map(|change| change.head_diff_hash.as_str());
    let handoff = |handoff: Handoff| OrgHandoffView {
        id: handoff.id,
        from: handoff.from,
        to: handoff.to,
        reason: handoff.reason.to_string(),
        next_step: redacted(&handoff.next_step),
        created_at: handoff.created_at,
    };
    let memo =
        |memo: Memo| OrgMemoView { id: memo.id, from: memo.from, subject: redacted(&memo.subject), body: redacted(&memo.body), created_at: memo.created_at };
    Ok(OrgTicketDetail {
        ticket: ticket_view(ticket),
        ceo_transitions: ceo_transitions(office, ticket)?.into_iter().map(|state| state.to_string()).collect(),
        timeline: timeline(&events),
        change_request: change.as_ref().map(change_view),
        reviews: reviews.iter().map(|review| review_view(review, head)).collect(),
        test_reports: reports.iter().map(|report| report_view(report, head)).collect(),
        ledger: ledger.iter().map(ledger_row).collect(),
        handoffs: handoffs.into_iter().map(handoff).collect(),
        history: history(office, &ticket.id, &reviews),
        memos: memos.into_iter().map(memo).collect(),
    })
}

fn redact_row(value: Value) -> Value {
    match value {
        Value::String(text) => redacted(&text).into(),
        Value::Array(items) => items.into_iter().map(redact_row).collect(),
        Value::Object(fields) => Value::Object(fields.into_iter().map(|(key, value)| (key, redact_row(value))).collect()),
        value => value,
    }
}

/// The artifact with this id, such as `KX-3` or `MM-2`; `None` when there is none.
pub fn artifact_detail(office: &Office, id: &str) -> Result<Option<OrgArtifactDetail>> {
    let Some(kind) = artifact_kind_of(id) else { return Ok(None) };
    let store = &office.store;
    if kind == RowKind::Ticket {
        let Some(ticket) = store.get::<Ticket>(id)? else { return Ok(None) };
        return Ok(Some(OrgArtifactDetail::Ticket(Box::new(ticket_detail(office, &ticket)?))));
    }
    let Some(row) = store.get_raw(kind, id)? else { return Ok(None) };
    Ok(Some(OrgArtifactDetail::Artifact(OrgGenericDetail {
        artifact_kind: kind.to_string(),
        id: id.into(),
        row: redact_row(Value::Object(row.into_fields())),
        timeline: timeline(&store.history(kind, id)?),
    })))
}
