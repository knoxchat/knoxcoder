// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A ticket that needs a design gets one before any code (`rituals/designReview.ts`). A Tech Lead writes the RFC, an Architect who did not
//! write it decides, and at L3 the CEO approves too (contract I-5). Until then the ticket waits, and a later call goes on where this one
//! stopped.

use super::finding_line;
use crate::crew::Crew;
use crate::department::LOG;
use crate::outputs::{ReviewDraft, RfcDraft};
use crate::session::Section;
use crate::store::By;
use crate::types::*;
use crate::workflow::WorkflowEnv;
use anyhow::{Context, Result};
use knox_util::js;

/// How many drafts one call may write before the ticket waits for a person.
pub const MAX_ROUNDS: usize = 2;

/// Where the design of a ticket stands (`DesignReviewResult`).
#[derive(Clone, Debug)]
pub struct Design {
    pub ticket: Ticket,
    pub rfc: Option<Rfc>,
    /// The Architect approved, and the CEO has not yet.
    pub awaits_ceo: bool,
    /// Why nobody may start the ticket.
    pub reason: Option<String>,
    /// The drafts that this call wrote.
    pub rounds: usize,
}

/// The RFC as its reviewer reads it.
pub fn rfc_text(rfc: &Rfc) -> String {
    let mut text = format!("# {} {} ({})\n\n## Problem\n{}\n\n## Options\n", rfc.id, rfc.title, rfc.risk, rfc.problem);
    text.extend(rfc.options.iter().zip(1..).map(|(option, n)| format!("{n}. {}: {}\n", option.title, option.summary)));
    if let Some(decision) = rfc.decision.as_ref().filter(|decision| !decision.is_empty()) {
        text.push_str(&format!("\n## Recommendation\n{decision}\n"));
    }
    if let Some(interfaces) = rfc.interfaces.as_ref().filter(|interfaces| !interfaces.is_empty()) {
        text.push_str(&format!("\n## Interfaces\n- {}", interfaces.join("\n- ")));
    }
    text
}

fn rejection(rfc: &Rfc, reviewer: &str, review: &ReviewDraft) -> Section {
    let summary = Some(review.summary.clone()).filter(|summary| !summary.is_empty());
    let lines: Vec<String> = summary.into_iter().chain(review.findings.iter().map(finding_line)).collect();
    Section::new(format!("{reviewer} rejected {}", rfc.id), lines.join("\n"))
}

impl Crew {
    /// Brings the design of a ticket as far as it goes.
    pub async fn design(&self, ticket_id: &str) -> Result<Design> {
        let mut ticket = self.ticket_in(ticket_id, &[TicketState::NeedsDesign, TicketState::DesignReview])?;
        let mut rounds = 0;
        let mut rejected = None;
        let waits = |ticket: &Ticket, rfc: Option<Rfc>, rounds, reason: String| {
            Ok(Design { ticket: ticket.clone(), rfc, awaits_ceo: false, reason: Some(reason), rounds })
        };
        loop {
            let drafts = self.rfcs_of(ticket_id)?;
            let current = drafts.iter().rfind(|rfc| matches!(rfc.state, RfcState::InReview | RfcState::Approved)).cloned();
            let rfc = match current {
                Some(rfc) => rfc,
                None if rounds >= MAX_ROUNDS => {
                    return waits(&ticket, drafts.last().cloned(), rounds, format!("{MAX_ROUNDS} RFC drafts without approval; waiting for the CEO"));
                }
                None => {
                    if ticket.state == TicketState::DesignReview {
                        // An earlier rejection left it in review with nothing to review.
                        let Some(architect) = self.chart.pick_seat(&self.store, OrgRole::Architect, &[], &[])? else {
                            return waits(&ticket, None, rounds, "no Architect seat".into());
                        };
                        ticket = self.advance(ticket_id, TicketState::NeedsDesign, &self.actor(architect.id())?)?;
                    }
                    rounds += 1;
                    match self.draft_rfc(&ticket, &drafts, rejected.take()).await? {
                        Ok(rfc) => rfc,
                        Err(reason) => return waits(&ticket, None, rounds, reason),
                    }
                }
            };
            if ticket.state == TicketState::NeedsDesign {
                ticket = self.advance(ticket_id, TicketState::DesignReview, &self.actor(&rfc.author)?)?;
            }
            if rfc.state == RfcState::Approved {
                let is_architect = |seat: &&str| self.env.role_of(seat) == Some(OrgRole::Architect);
                let approver = rfc.approvals.iter().map(|approval| approval.seat.as_str()).find(is_architect);
                let Some(approver) = approver.filter(|_| rfc.is_approved_for(ticket.risk, &*self.env)) else {
                    let reason = format!("{} waits on the CEO's approval", rfc.id);
                    return Ok(Design { ticket, rfc: Some(rfc), awaits_ceo: true, reason: Some(reason), rounds });
                };
                let ticket = self.step(ticket_id, TicketState::Ready, &self.actor(approver)?, &format!("{} approved", rfc.id))?;
                return Ok(Design { ticket, rfc: Some(rfc), awaits_ceo: false, reason: None, rounds });
            }

            let Some(reviewer) = self.chart.pick_seat(&self.store, OrgRole::Architect, &[&rfc.author], &[])? else {
                let reason = format!("no Architect other than {} can review {}", rfc.author, rfc.id);
                return waits(&ticket, Some(rfc), rounds, reason);
            };
            let reviewer = reviewer.id();
            let task = format!(
                "Review {}. Approve it, or request changes with one finding per problem (module boundaries, public contracts, a smaller design that fits).",
                rfc.id
            );
            let asked = self.ask::<ReviewDraft>(reviewer, task, |seat| {
                seat.ticket = Some(ticket.clone());
                seat.sections = vec![Section::new(format!("RFC {} by {}", rfc.id, rfc.author), rfc_text(&rfc))];
            });
            let review = match asked.await? {
                Ok(answer) => answer.draft,
                Err(error) => return waits(&ticket, Some(rfc), rounds, format!("design review session failed: {error:#}")),
            };
            let now = self.store.now();
            let has_blocker = review.findings.iter().any(|finding| finding.severity == Severity::Blocker);
            let mut next = Rfc { updated_at: now.max(rfc.updated_at), ..rfc.clone() };
            match review.verdict {
                ReviewVerdict::Approve if !has_blocker => {
                    next.state = RfcState::Approved;
                    next.decision = rfc.decision.clone().or_else(|| Some(rfc.options.first()?.title.clone()));
                    next.approvals.retain(|approval| approval.seat != reviewer);
                    next.approvals.push(Approval { seat: reviewer.into(), at: now });
                    if next.adr_number.is_none() {
                        next.adr_number = Some(self.store.all::<Rfc>()?.iter().filter_map(|rfc| rfc.adr_number).max().unwrap_or(0) + 1);
                    }
                    let why = Some(js::truncate(&review.summary, 500)).filter(|summary| !summary.is_empty()).unwrap_or("approved");
                    self.store.put(&next, By::because(reviewer, why))?;
                }
                ReviewVerdict::Comment => {
                    let reason = format!("{reviewer} commented on {} without a verdict", rfc.id);
                    return waits(&ticket, Some(rfc), rounds, reason);
                }
                _ => {
                    next.state = RfcState::Rejected;
                    self.store.put(&next, By::because(reviewer, "changes requested"))?;
                    ticket = self.step(ticket_id, TicketState::NeedsDesign, &self.actor(reviewer)?, &format!("{} rejected", rfc.id))?;
                    rejected = Some(rejection(&rfc, reviewer, &review));
                }
            }
        }
    }

    /// The designs of a ticket, the oldest first.
    fn rfcs_of(&self, ticket_id: &str) -> Result<Vec<Rfc>> {
        let mut rfcs = self.store.all::<Rfc>()?;
        rfcs.retain(|rfc| rfc.ticket_id.as_deref() == Some(ticket_id));
        rfcs.sort_by(|a, b| a.created_at.cmp(&b.created_at).then_with(|| compare_ids(&a.id, &b.id)));
        Ok(rfcs)
    }

    /// The Tech Lead who owns the files writes it, or else any Tech Lead or Architect. The inner error is why there is none.
    async fn draft_rfc(&self, ticket: &Ticket, drafts: &[Rfc], rejected: Option<Section>) -> Result<Result<Rfc, String>> {
        let scope: Vec<&str> = ticket.scope.iter().map(String::as_str).collect();
        let author = match self.env.owners_of(&scope).first() {
            Some(owner) => Some(self.chart.staffed_seat(owner)?),
            None => match self.chart.pick_seat(&self.store, OrgRole::TechLead, &[], &[])? {
                Some(lead) => Some(lead),
                None => self.chart.pick_seat(&self.store, OrgRole::Architect, &[], &[])?,
            },
        };
        let Some(author) = author.map(|author| author.id()) else { return Ok(Err("no Tech Lead or Architect seat to write the RFC".into())) };
        let scope = if scope.is_empty() { "(none)".into() } else { scope.join(", ") };
        let mut sections = vec![Section::new("Why this ticket needs a design", format!("Risk {}. Scope: {scope}", ticket.risk))];
        if !drafts.is_empty() {
            let lines: Vec<String> = drafts.iter().map(|rfc| format!("{} [{}] {}", rfc.id, rfc.state, rfc.title)).collect();
            sections.push(Section::new("Earlier drafts", lines.join("\n")));
        }
        sections.extend(rejected);
        let task = format!(
            "Write the RFC for {}: the problem, two or three options with trade-offs, your recommendation, and the interfaces it adds or changes.",
            ticket.id
        );
        let asked = self.ask::<RfcDraft>(author, task, |seat| (seat.ticket, seat.sections) = (Some(ticket.clone()), sections));
        let draft = match asked.await? {
            Ok(answer) => answer.draft,
            Err(error) => return Ok(Err(format!("RFC session failed: {error:#}"))),
        };
        let now = self.store.now();
        let rfc = Rfc {
            schema_version: SCHEMA_VERSION,
            id: self.store.next_id(RowKind::Rfc)?,
            epic_id: ticket.epic_id.clone(),
            ticket_id: Some(ticket.id.clone()),
            title: draft.title,
            author: author.into(),
            risk: ticket.risk,
            problem: draft.problem,
            options: draft.options.into_iter().map(|option| RfcOption { title: option.title, summary: option.summary }).collect(),
            decision: draft.recommendation,
            consequences: None,
            interfaces: Some(draft.interfaces).filter(|interfaces| !interfaces.is_empty()),
            state: RfcState::InReview,
            approvals: Vec::new(),
            adr_number: None,
            superseded_by: None,
            created_at: now,
            updated_at: now,
        };
        Ok(Ok(self.store.put(&rfc, By::because(author, &format!("RFC for {}", ticket.id)))?))
    }

    /// The designs of those of `tickets` that need one, one after the other. What fails stops one ticket and not the others.
    pub async fn design_all(&self, tickets: &[String]) -> Result<Vec<Design>> {
        let mut designs = Vec::new();
        for id in tickets {
            self.check_running()?;
            let Some(ticket) = self.store.get::<Ticket>(id)? else { continue };
            if !matches!(ticket.state, TicketState::NeedsDesign | TicketState::DesignReview) {
                continue;
            }
            match self.design(id).await {
                Ok(design) => designs.push(design),
                Err(error) => {
                    self.check_running()?;
                    LOG.warn(format_args!("design review of {id} failed: {error:#}"));
                    let ticket = self.store.get(id)?.context("the ticket is gone")?;
                    designs.push(Design { ticket, rfc: None, awaits_ceo: false, reason: Some(format!("{error:#}")), rounds: 0 });
                }
            }
        }
        Ok(designs)
    }
}
