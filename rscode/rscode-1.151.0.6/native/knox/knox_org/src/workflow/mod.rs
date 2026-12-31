// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The life of a ticket (ORG-023).
//!
//! ```text
//! intake → triaged → (needs_design → design_review →) ready → in_progress → in_review
//!   → changes_requested ↺ in_progress
//!   → approved → qa → (security_review →) queued → landing → landed → accepted → done
//! most states → blocked (names its blocker) | cancelled | escalated
//! ```
//!
//! Each step has the roles that may take it, and a guard: a pure function over the records of the ticket. [`check_transition`]
//! decides, and it alone: a model can only ask for a step through a tool (contract I-2).
//!
//! The guards hold the separation of duties (contract I-5). An approval counts only when it is about the head of the change, its
//! reviewer is not the author, and the role of the reviewer may approve that change; every later step up to the landing checks it
//! again, so a new head voids it. A test report counts only for the head that it ran on. What is missing is never a pass.

#[cfg(test)]
mod tests;

use crate::store::{By, OrgStore};
use crate::types::*;
use anyhow::Result;
use knox_util::js;
use std::collections::HashSet;
use std::fmt;

/// Every role, and the CEO.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ActorRole {
    Seat(OrgRole),
    Ceo,
}

impl fmt::Display for ActorRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Self::Seat(role) => role.as_str(),
            Self::Ceo => CEO_SEAT_ID,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrgActor {
    pub seat: String,
    pub role: ActorRole,
}

impl OrgActor {
    pub fn seat(seat: impl Into<String>, role: OrgRole) -> Self {
        Self { seat: seat.into(), role: ActorRole::Seat(role) }
    }

    pub fn ceo() -> Self {
        Self { seat: CEO_SEAT_ID.into(), role: ActorRole::Ceo }
    }
}

/// What the guards ask the organisation.
pub trait WorkflowEnv: Send + Sync {
    /// The role of a staffed seat.
    fn role_of(&self, seat: &str) -> Option<OrgRole>;

    /// The tech leads that own these paths.
    fn owners_of(&self, _paths: &[&str]) -> Vec<String> {
        Vec::new()
    }

    /// Whether a rule asks for the sign-off of security (ORG-100).
    fn security_required(&self, ticket: &Ticket, _change: Option<&ChangeRequest>) -> bool {
        ticket.risk == RiskLevel::L3
    }
}

/// Every record that a guard reads.
#[derive(Clone)]
pub struct WorkflowFacts<'a> {
    pub env: &'a dyn WorkflowEnv,
    pub ticket: Ticket,
    /// The newest one that is not abandoned.
    pub change_request: Option<ChangeRequest>,
    /// Reviews of that change request, about any head.
    pub reviews: Vec<Review>,
    /// Test reports of that change request, about any head.
    pub test_reports: Vec<TestReport>,
    pub rfcs: Vec<Rfc>,
    /// The tickets that this one depends on. One that is missing is not done.
    pub deps: Vec<Ticket>,
    /// The tech leads that own the changed paths; none when nobody owns them.
    pub owner_seats: Vec<String>,
    pub security_required: bool,
    /// Incidents whose SRE reverted the landing of this ticket (ORG-111).
    pub reverted_by: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct TransitionRequest<'a> {
    pub to: TicketState,
    pub actor: &'a OrgActor,
    /// Needed for `blocked`.
    pub blocked_by: &'a [String],
}

/// Allowed, or the rule that forbids it.
pub type Verdict = Result<(), String>;

type Guard = fn(&WorkflowFacts, &TransitionRequest) -> Verdict;

/// One allowed step.
#[derive(Clone, Copy)]
pub struct Edge {
    /// `None` is every state but those in [`NO_WILDCARD`].
    pub from: Option<TicketState>,
    pub to: TicketState,
    pub owners: &'static [ActorRole],
    guard: Guard,
}

fn no<T>(reason: impl Into<String>) -> Result<T, String> {
    Err(reason.into())
}

/// The end, or in the middle of a landing.
const NO_WILDCARD: &[TicketState] = {
    use TicketState::*;
    &[Done, Cancelled, Landing, Landed, Accepted]
};

impl ChangeRequest {
    /// Whether the last oracle passed; without one the change is not verified.
    pub fn oracle_passed(&self) -> bool {
        self.oracles.last().is_some_and(|oracle| oracle.passed)
    }
}

impl WorkflowFacts<'_> {
    fn change(&self) -> Result<&ChangeRequest, String> {
        self.change_request.as_ref().ok_or_else(|| "no change request".into())
    }

    /// The last verdict of each reviewer about the head.
    fn reviews_on_head(&self) -> Vec<&Review> {
        let Some(change) = &self.change_request else { return Vec::new() };
        let mut on_head: Vec<&Review> = self.reviews.iter().filter(|r| r.change_request_id == change.id && r.diff_hash == change.head_diff_hash).collect();
        on_head.sort_by(|a, b| a.created_at.cmp(&b.created_at).then_with(|| compare_ids(&a.id, &b.id)));
        let mut later = HashSet::new();
        let mut latest: Vec<&Review> = on_head.into_iter().rev().filter(|review| later.insert(&review.reviewer)).collect();
        latest.reverse();
        latest
    }

    /// Whether this seat may approve the change.
    pub fn eligible_approver(&self, reviewer: &str) -> Verdict {
        let change = self.change()?;
        if reviewer == change.author {
            return no("the author cannot approve their own change");
        }
        if Some(reviewer) == self.ticket.assignee.as_deref() {
            return no("the assignee cannot approve their own ticket");
        }
        let is_unowned = self.owner_seats.is_empty();
        match self.env.role_of(reviewer) {
            Some(OrgRole::TechLead) if is_unowned || self.owner_seats.iter().any(|owner| owner == reviewer) => Ok(()),
            Some(OrgRole::TechLead) => no(format!("{reviewer} does not own these paths (owners: {})", self.owner_seats.join(", "))),
            Some(OrgRole::Engineer) if is_unowned => Ok(()),
            Some(OrgRole::Engineer) => no("owned paths need their tech lead's approval"),
            Some(OrgRole::Scout) if self.ticket.risk == RiskLevel::L0 => Ok(()),
            Some(OrgRole::Scout) => no("a scout may only approve L0 changes"),
            role => no(format!("role {} cannot approve a change", role.map_or("(none)", OrgRole::as_str))),
        }
    }

    /// Whether somebody who may do so approved the head, and nobody asked for changes of it.
    pub fn approval_valid(&self) -> Verdict {
        let change = self.change()?;
        if matches!(change.state, ChangeRequestState::Abandoned | ChangeRequestState::Bounced) {
            return no(format!("change request {} is {}", change.id, change.state));
        }
        let on_head = self.reviews_on_head();
        let is_blocking = |r: &&&Review| r.verdict == ReviewVerdict::RequestChanges && self.env.role_of(&r.reviewer) != Some(OrgRole::Security);
        if let Some(blocking) = on_head.iter().find(is_blocking) {
            return no(format!("{} requested changes on the current diff", blocking.reviewer));
        }
        if on_head.iter().any(|r| r.verdict == ReviewVerdict::Approve && self.eligible_approver(&r.reviewer).is_ok()) {
            return Ok(());
        }
        let is_stale = self.reviews.iter().any(|r| r.verdict == ReviewVerdict::Approve && r.diff_hash != change.head_diff_hash);
        no(if is_stale { "the approval is for an older diff" } else { "no eligible approval on the current diff" })
    }

    /// Whether the last test report on the head passed, and a bug fix brought a test.
    pub fn tests_valid(&self) -> Verdict {
        let change = self.change()?;
        let is_on_head = |r: &&TestReport| r.change_request_id.as_ref() == Some(&change.id) && r.diff_hash.as_ref() == Some(&change.head_diff_hash);
        let last = self.test_reports.iter().filter(is_on_head).max_by(|a, b| a.created_at.cmp(&b.created_at).then_with(|| compare_ids(&a.id, &b.id)));
        let Some(report) = last else { return no("no test report on the current diff") };
        if !report.passed() {
            return no(format!("test report {} is red or has no runs", report.id));
        }
        if let Some(rejected) = report.rejected.as_ref().filter(|rejected| !rejected.is_empty()) {
            return no(js::truncate(&format!("QA rejected the change: {}", rejected.join("; ")), 500));
        }
        if self.ticket.kind == TicketType::Bug && report.new_tests.is_empty() {
            return no("a bug fix needs a new test");
        }
        Ok(())
    }

    /// Whether security signed the head off, when a rule asked for it.
    pub fn security_valid(&self) -> Verdict {
        if !self.security_required {
            return Ok(());
        }
        let mut on_head = self.reviews_on_head();
        on_head.retain(|r| self.env.role_of(&r.reviewer) == Some(OrgRole::Security));
        if on_head.iter().any(|r| r.verdict == ReviewVerdict::RequestChanges) {
            return no("security blocked the current diff");
        }
        if on_head.iter().any(|r| r.verdict == ReviewVerdict::Approve) { Ok(()) } else { no("security sign-off missing on the current diff") }
    }

    fn signed_off(&self) -> Verdict {
        self.approval_valid()?;
        self.tests_valid()?;
        self.security_valid()
    }

    fn is_ready(&self, _: &TransitionRequest) -> Verdict {
        if self.ticket.acceptance.is_empty() {
            return no("a ready ticket needs at least one acceptance criterion");
        }
        if self.ticket.scope.is_empty() {
            return no("a ready ticket needs scope paths");
        }
        if self.ticket.estimate.is_none() {
            return no("a ready ticket needs an estimate");
        }
        if self.ticket.risk == RiskLevel::L3 && !self.has_approved_rfc() {
            return no("an L3 ticket needs an approved RFC first");
        }
        Ok(())
    }

    fn has_approved_rfc(&self) -> bool {
        self.rfcs.iter().any(|rfc| rfc.is_approved_for(self.ticket.risk, self.env))
    }

    fn is_assignee(&self, request: &TransitionRequest) -> Verdict {
        use OrgRole::{Architect, Engineer, Sre, Writer};
        let Some(assignee) = &self.ticket.assignee else { return no("the ticket has no assignee") };
        let actor = request.actor;
        // Those who implement act on their own ticket; managers act for them.
        if matches!(actor.role, ActorRole::Seat(Engineer | Sre | Architect | Writer)) && actor.seat != *assignee {
            return no(format!("{} is not the assignee ({assignee})", actor.seat));
        }
        if actor.role == ActorRole::Seat(Writer) && self.ticket.kind != TicketType::Docs {
            return no("the writer only implements docs tickets");
        }
        if actor.role == ActorRole::Seat(Architect) && self.ticket.kind != TicketType::Contract {
            return no("the architect only implements contract tickets");
        }
        Ok(())
    }

    fn can_start(&self, request: &TransitionRequest) -> Verdict {
        self.is_assignee(request)?;
        let is_open = |id: &&String| !self.deps.iter().any(|dep| dep.id == **id && dep.state.is_landed());
        let open: Vec<&str> = self.ticket.deps.iter().filter(is_open).map(String::as_str).collect();
        if open.is_empty() { Ok(()) } else { no(format!("waiting on {}", open.join(", "))) }
    }
}

impl Rfc {
    /// Whether an architect approved it, and for L3 the CEO, too (`rfcApproved`).
    pub fn is_approved_for(&self, risk: RiskLevel, env: &dyn WorkflowEnv) -> bool {
        self.state == RfcState::Approved
            && self.approvals.iter().any(|approval| env.role_of(&approval.seat) == Some(OrgRole::Architect))
            && (risk != RiskLevel::L3 || self.approvals.iter().any(|approval| approval.seat == CEO_SEAT_ID))
    }
}

/// The steps, each with its owners and its guard.
pub const TRANSITIONS: &[Edge] =
    {
        use ActorRole::Ceo;
        use TicketState::*;
        const HEAD: ActorRole = ActorRole::Seat(OrgRole::HeadOfEngineering);
        const PM: ActorRole = ActorRole::Seat(OrgRole::ProductManager);
        const ARCHITECT: ActorRole = ActorRole::Seat(OrgRole::Architect);
        const EM: ActorRole = ActorRole::Seat(OrgRole::EngineeringManager);
        const LEAD: ActorRole = ActorRole::Seat(OrgRole::TechLead);
        const ENGINEER: ActorRole = ActorRole::Seat(OrgRole::Engineer);
        const QA: ActorRole = ActorRole::Seat(OrgRole::Qa);
        const SECURITY: ActorRole = ActorRole::Seat(OrgRole::Security);
        const RELEASE: ActorRole = ActorRole::Seat(OrgRole::Release);
        const SRE: ActorRole = ActorRole::Seat(OrgRole::Sre);
        const WRITER: ActorRole = ActorRole::Seat(OrgRole::Writer);
        const SCOUT: ActorRole = ActorRole::Seat(OrgRole::Scout);
        const REVIEWERS: &[ActorRole] = &[LEAD, ENGINEER, SCOUT];
        const IMPLEMENTERS: &[ActorRole] = &[EM, ENGINEER, SRE, ARCHITECT, WRITER];

        const fn edge(from: TicketState, to: TicketState, owners: &'static [ActorRole], guard: Guard) -> Edge {
            Edge { from: Some(from), to, owners, guard }
        }
        const fn from_any(to: TicketState, owners: &'static [ActorRole], guard: Guard) -> Edge {
            Edge { from: None, to, owners, guard }
        }
        const FREE: Guard = |_, _| Ok(());
        const REVERTED: Guard = |f, _| if f.reverted_by.is_empty() { no("only a reverted landing is cancelled after it landed") } else { Ok(()) };
        const SIGNED_OFF: Guard = |f, _| f.signed_off();
        const READY: Guard = |f, r| f.is_ready(r);
        const CAN_START: Guard = |f, r| f.can_start(r);
        const IS_ASSIGNEE: Guard = |f, r| f.is_assignee(r);

        &[
            edge(Intake, Triaged, &[HEAD, PM, EM], FREE),
            edge(Triaged, NeedsDesign, &[HEAD, PM, EM, ARCHITECT, LEAD], FREE),
            edge(Triaged, Ready, &[PM, EM], READY),
            edge(NeedsDesign, DesignReview, &[ARCHITECT, LEAD], |f, _| {
                let is_in_review = f.rfcs.iter().any(|rfc| matches!(rfc.state, RfcState::InReview | RfcState::Approved));
                if is_in_review { Ok(()) } else { no("no RFC in review for this ticket") }
            }),
            edge(DesignReview, Ready, &[ARCHITECT, HEAD], |f, r| {
                if f.has_approved_rfc() {
                    return f.is_ready(r);
                }
                no(if f.ticket.risk == RiskLevel::L3 { "the RFC needs architect and CEO approval" } else { "the RFC needs architect approval" })
            }),
            edge(DesignReview, NeedsDesign, &[ARCHITECT], FREE),
            edge(Ready, InProgress, IMPLEMENTERS, CAN_START),
            edge(InProgress, InReview, IMPLEMENTERS, |f, r| {
                let Some(change) = &f.change_request else { return no("open a change request first") };
                if Some(&change.author) != f.ticket.assignee.as_ref() {
                    return no(format!("change request {} is not by the assignee", change.id));
                }
                if change.diffstat.is_empty() {
                    return no("the change request has an empty diff");
                }
                if !change.oracle_passed() {
                    return no(if change.oracles.is_empty() { "the worktree is not verified" } else { "the oracle on the worktree is red" });
                }
                f.is_assignee(r)
            }),
            edge(InReview, Approved, REVIEWERS, |f, r| f.eligible_approver(&r.actor.seat).and_then(|()| f.approval_valid())),
            edge(InReview, ChangesRequested, REVIEWERS, |f, _| {
                let author = f.change_request.as_ref().map(|change| &change.author);
                let is_asked = f.reviews_on_head().iter().any(|r| r.verdict == ReviewVerdict::RequestChanges && Some(&r.reviewer) != author);
                if is_asked { Ok(()) } else { no("no request for changes on the current diff") }
            }),
            edge(ChangesRequested, InProgress, IMPLEMENTERS, IS_ASSIGNEE),
            edge(Approved, Qa, &[QA, RELEASE, EM], |f, _| f.approval_valid()),
            // QA added tests, so there is a new head to review.
            edge(Qa, InReview, &[QA, EM], |f, _| if f.approval_valid().is_ok() { no("the approval still covers the current diff") } else { Ok(()) }),
            edge(Qa, ChangesRequested, &[QA], |f, _| if f.tests_valid().is_ok() { no("the tests on the current diff are green") } else { Ok(()) }),
            edge(Qa, SecurityReview, &[QA, RELEASE], |f, _| {
                if !f.security_required {
                    return no("no risk rule asked for security");
                }
                f.approval_valid().and_then(|()| f.tests_valid())
            }),
            edge(Qa, Queued, &[QA, RELEASE], |f, _| {
                if f.security_required {
                    return no("security sign-off is required first");
                }
                f.approval_valid().and_then(|()| f.tests_valid())
            }),
            edge(SecurityReview, Queued, &[SECURITY], SIGNED_OFF),
            edge(SecurityReview, ChangesRequested, &[SECURITY], |f, _| {
                if f.security_valid().is_ok() { no("security has not blocked the current diff") } else { Ok(()) }
            }),
            edge(Queued, Landing, &[RELEASE], SIGNED_OFF),
            // Bounced by a conflict or a red merged tree: the author works on.
            edge(Queued, InProgress, &[RELEASE], FREE),
            edge(Landing, InProgress, &[RELEASE], FREE),
            edge(Landing, Landed, &[RELEASE], |f, _| {
                let Some(change) = f.change_request.as_ref().filter(|change| change.state == ChangeRequestState::Landed) else {
                    return no("the change request has not landed");
                };
                if !change.oracle_passed() {
                    return no("the integrated tree did not re-verify green");
                }
                f.signed_off()
            }),
            edge(Landed, Accepted, &[PM, Ceo], |f, _| {
                let open: Vec<&str> =
                    f.ticket.acceptance.iter().filter(|criterion| !criterion.has_passing_evidence()).map(|criterion| criterion.id.as_str()).collect();
                if open.is_empty() { Ok(()) } else { no(format!("criteria without passing evidence: {}", open.join(", "))) }
            }),
            // What the SRE reverted is closed, and its fix ticket has the work (ORG-111).
            edge(Landed, Cancelled, &[SRE], REVERTED),
            edge(Accepted, Cancelled, &[SRE], REVERTED),
            edge(Done, Cancelled, &[SRE], REVERTED),
            edge(Accepted, Done, &[PM, HEAD, RELEASE, Ceo], FREE),
            from_any(Blocked, &[HEAD, PM, EM, LEAD, Ceo, ENGINEER, SRE, QA, SECURITY], |f, r| {
                if r.blocked_by.is_empty() {
                    return no("name the blocker");
                }
                if r.actor.role == ENGINEER { f.is_assignee(r) } else { Ok(()) }
            }),
            edge(Blocked, Ready, &[HEAD, EM, Ceo], READY),
            edge(Blocked, InProgress, &[HEAD, EM, Ceo, ENGINEER, SRE], CAN_START),
            from_any(Cancelled, &[HEAD, PM, EM, Ceo], FREE),
            from_any(Escalated, &[HEAD, PM, EM, LEAD, ENGINEER, QA, SECURITY, RELEASE, SRE, ARCHITECT], FREE),
            edge(Escalated, Ready, &[HEAD, EM, Ceo], READY),
        ]
    };

fn edge_for(from: TicketState, to: TicketState) -> Option<&'static Edge> {
    let has_wildcard = from != to && !NO_WILDCARD.contains(&from);
    let find = |from: Option<TicketState>| TRANSITIONS.iter().find(|edge| edge.from == from && edge.to == to);
    find(Some(from)).or_else(|| find(None).filter(|_| has_wildcard))
}

/// The states that one step can lead to, whatever the guards say.
pub fn successors(from: TicketState) -> Vec<TicketState> {
    TicketState::ALL.iter().copied().filter(|to| edge_for(from, *to).is_some()).collect()
}

/// Decides one step of a ticket. The only place that does.
pub fn check_transition(facts: &WorkflowFacts, request: &TransitionRequest) -> Verdict {
    let (from, to, actor) = (facts.ticket.state, request.to, request.actor);
    let Some(edge) = edge_for(from, to) else { return no(format!("no transition {from} → {to}")) };
    if !edge.owners.contains(&actor.role) {
        return no(format!("{} cannot move a ticket {from} → {to}", actor.role));
    }
    match actor.role {
        _ if actor.seat == CEO_SEAT_ID && actor.role != ActorRole::Ceo => return no("the ceo seat acts only as ceo"),
        ActorRole::Ceo if actor.seat == CEO_SEAT_ID => {}
        ActorRole::Seat(role) if facts.env.role_of(&actor.seat) == Some(role) => {}
        role => return no(format!("seat {} does not hold role {role}", actor.seat)),
    }
    (edge.guard)(facts, request)
}

/// The ticket after a step that was checked.
pub fn apply_transition(ticket: &Ticket, request: &TransitionRequest, now: i64) -> Ticket {
    let blocked_by = (request.to == TicketState::Blocked).then(|| {
        let mut seen = HashSet::new();
        request.blocked_by.iter().filter(|id| seen.insert(*id)).take(20).cloned().collect()
    });
    Ticket { state: request.to, updated_at: now.max(ticket.updated_at), blocked_by, ..ticket.clone() }
}

/// A step that the rules refuse.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrgWorkflowError {
    pub ticket_id: String,
    /// `None` when there is no such ticket.
    pub from: Option<TicketState>,
    pub to: TicketState,
    /// The rule.
    pub reason: String,
}

impl fmt::Display for OrgWorkflowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.from {
            Some(from) => write!(f, "{} {from} → {} refused: {}", self.ticket_id, self.to, self.reason),
            None => f.write_str(&self.reason),
        }
    }
}

impl std::error::Error for OrgWorkflowError {}

/// The newest change request of a ticket that is not abandoned.
pub fn current_change_request(store: &OrgStore, ticket_id: &str) -> Result<Option<ChangeRequest>> {
    let mut changes: Vec<ChangeRequest> = store.all()?;
    changes.retain(|change| change.ticket_id == ticket_id && change.state != ChangeRequestState::Abandoned);
    Ok(changes.into_iter().max_by(|a, b| a.created_at.cmp(&b.created_at).then_with(|| compare_ids(&a.id, &b.id))))
}

/// Reads every record that a guard looks at.
pub fn load_workflow_facts<'a>(store: &OrgStore, ticket: Ticket, env: &'a dyn WorkflowEnv) -> Result<WorkflowFacts<'a>> {
    let change_request = current_change_request(store, &ticket.id)?;
    let change_id = change_request.as_ref().map(|change| &change.id);
    let mut reviews: Vec<Review> = store.all()?;
    reviews.retain(|review| Some(&review.change_request_id) == change_id);
    let mut test_reports: Vec<TestReport> = store.all()?;
    test_reports.retain(|report| change_id.is_some() && report.change_request_id.as_ref() == change_id);
    let mut rfcs: Vec<Rfc> = store.all()?;
    // The design of a contract ticket is the ADR of its epic (ORG-064).
    let is_epics = |rfc: &Rfc| ticket.kind == TicketType::Contract && ticket.epic_id.is_some() && rfc.epic_id == ticket.epic_id;
    rfcs.retain(|rfc| rfc.ticket_id.as_ref() == Some(&ticket.id) || is_epics(rfc));
    // One that cannot be read is not done.
    let deps = ticket.deps.iter().filter_map(|id| store.get(id).ok().flatten()).collect();
    let paths: Vec<&str> = match &change_request {
        Some(change) => change.diffstat.keys().map(String::as_str).collect(),
        None => ticket.scope.iter().map(String::as_str).collect(),
    };
    let mut owner_seats = env.owners_of(&paths);
    let mut seen = HashSet::new();
    owner_seats.retain(|seat| env.role_of(seat) == Some(OrgRole::TechLead) && seen.insert(seat.clone()));
    let mut incidents: Vec<Incident> = if ticket.state.is_landed() { store.all()? } else { Vec::new() };
    let has_text = |text: &Option<String>| text.as_ref().is_some_and(|text| !text.is_empty());
    incidents.retain(|incident| incident.culprit.as_ref() == Some(&ticket.id) && has_text(&incident.revert_checkpoint_id));
    Ok(WorkflowFacts {
        env,
        security_required: env.security_required(&ticket, change_request.as_ref()),
        reverted_by: incidents.into_iter().map(|incident| incident.id).collect(),
        ticket,
        change_request,
        reviews,
        test_reports,
        rfcs,
        deps,
        owner_seats,
    })
}

/// A step of a stored ticket.
#[derive(Clone, Debug)]
pub struct Step<'a> {
    pub ticket_id: &'a str,
    pub to: TicketState,
    pub actor: &'a OrgActor,
    pub blocked_by: &'a [String],
    /// For the log; `from → to` without one.
    pub reason: Option<&'a str>,
    pub now: Option<i64>,
}

impl<'a> Step<'a> {
    pub fn new(ticket_id: &'a str, to: TicketState, actor: &'a OrgActor) -> Self {
        Self { ticket_id, to, actor, blocked_by: &[], reason: None, now: None }
    }
}

/// Checks one step against the store and takes it. The error is an [`OrgWorkflowError`] when a rule refuses it.
pub fn transition_ticket(store: &OrgStore, env: &dyn WorkflowEnv, step: &Step) -> Result<Ticket> {
    let refused = |from, reason| OrgWorkflowError { ticket_id: step.ticket_id.into(), from, to: step.to, reason };
    let Some(ticket) = store.get::<Ticket>(step.ticket_id)? else {
        return Err(refused(None, format!("no ticket {}", step.ticket_id)).into());
    };
    let from = ticket.state;
    let facts = load_workflow_facts(store, ticket, env)?;
    let request = TransitionRequest { to: step.to, actor: step.actor, blocked_by: step.blocked_by };
    check_transition(&facts, &request).map_err(|reason| refused(Some(from), reason))?;
    let next = apply_transition(&facts.ticket, &request, step.now.unwrap_or_else(|| store.now()));
    let reason = format!("{from} → {}", step.to);
    store.put(&next, By::because(&step.actor.seat, step.reason.unwrap_or(&reason)))
}
