// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Security Officer reads a change that a [rule](crate::security) flagged (`stages/security.ts`, ORG-100). Code says what the answer
//! means: any critical or high finding blocks, whatever the seat said, and a block without a finding is no verdict. New dependencies bring
//! the findings of the code about their licenses and advisories (ORG-101).
//!
//! What the seat finds outside of this change becomes tickets of the backlog, outside of the epic, so that it can still close.

use super::patch_section;
use crate::crew::Lane;
use crate::department::NewTicket;
use crate::dependencies::{gather_evidence, local_license};
use crate::outputs::{SecurityReview, SecurityVerdict};
use crate::security::change_security_triggers;
use crate::session::Section;
use crate::store::By;
use crate::types::*;
use crate::workflow::current_change_request;
use anyhow::Result;

const MAX_DIFF: usize = 24_000;
const MAX_FIX_TICKETS: usize = 5;

/// What the review came to (`SecurityStageResult`).
#[derive(Clone, Debug)]
pub struct Secured {
    pub ticket: Ticket,
    /// `None` when nothing was decided, and `problem` says why.
    pub verdict: Option<SecurityVerdict>,
    pub review_id: Option<String>,
    pub fix_tickets: Vec<String>,
    /// The findings, for the author.
    pub output: String,
    pub problem: Option<String>,
}

fn line_of(finding: &Finding) -> String {
    let line = finding.line.map(|line| format!(":{line}")).unwrap_or_default();
    format!("[{}] {}{line} {}", finding.severity, finding.file, finding.message)
}

impl Lane<'_> {
    pub async fn security(&self, ticket_id: &str) -> Result<Secured> {
        let ticket = self.ticket_in(ticket_id, &[TicketState::SecurityReview])?;
        let undecided = |problem: String| {
            let ticket = ticket.clone();
            Ok(Secured { ticket, verdict: None, review_id: None, fix_tickets: Vec::new(), output: String::new(), problem: Some(problem) })
        };
        let Some(change) = current_change_request(&self.store, ticket_id)? else { return undecided("no change request to review".into()) };
        let mut exclude = vec![change.author.as_str()];
        exclude.extend(ticket.assignee.as_deref());
        let Some(officer) = self.chart.pick_seat(&self.store, OrgRole::Security, &exclude, &[])? else {
            return undecided("no Security Officer seat can review this change; escalate".into());
        };
        let officer = officer.id();
        let Some(patch) = change.read_patch() else {
            return undecided(format!("{} patch is missing or does not match its hash", change.id));
        };
        let triggers = change_security_triggers(&ticket, Some(&change), &self.chart.risky_paths);
        let tree = self.ports.trees.open(&ticket).await?;
        let evidence = gather_evidence(&tree.path, &patch, &self.chart.dependencies, self.crew.auditor.as_deref(), local_license).await;
        let reasons = if triggers.is_empty() { "a risk rule asked for it".into() } else { triggers.join("\n") };
        let mut sections = vec![Section::new("Why this change needs security sign-off", reasons)];
        sections.extend(evidence.as_ref().map(|evidence| Section::new("Dependency evidence (from code, not the author)", evidence.to_string())));
        sections.push(patch_section(&change, &patch, MAX_DIFF));
        let task = format!(
            "Security review of {} for {ticket_id}. Report every finding with a severity. Any critical or high finding blocks the merge. Ask for a fix ticket only for an issue outside this change.",
            change.id
        );
        let rfcs = self.linked_rfcs(&ticket)?;
        let asked = self.crew.ask::<SecurityReview>(officer, task, |request| {
            (request.ticket, request.tree) = (Some(ticket.clone()), Some(tree));
            (request.adrs, request.sections) = (rfcs, sections);
        });
        let draft = match asked.await? {
            Ok(answer) => answer.draft,
            Err(error) => return undecided(format!("security session failed: {error:#}")),
        };
        if self.has_moved(&change)? {
            return undecided("the diff changed during the security review; review discarded".into());
        }
        let own = draft.review_findings();
        let mut findings = evidence.map(|evidence| evidence.findings()).unwrap_or_default();
        findings.extend_from_slice(&own);
        findings.truncate(200);
        let verdict = draft.verdict_on(&findings);
        if verdict == SecurityVerdict::Block && findings.is_empty() {
            return undecided("security blocked without a finding; not a verdict".into());
        }
        let is_approved = verdict == SecurityVerdict::Approve;
        let review = Review {
            schema_version: SCHEMA_VERSION,
            id: self.store.next_id(RowKind::Review)?,
            change_request_id: change.id.clone(),
            diff_hash: change.head_diff_hash.clone(),
            reviewer: officer.into(),
            verdict: if is_approved { ReviewVerdict::Approve } else { ReviewVerdict::RequestChanges },
            findings,
            created_at: self.store.now(),
        };
        let review = self.store.put(&review, By::because(officer, &format!("security {verdict}")))?;
        // The tickets name findings of the seat, not those of the code.
        let fix_tickets = self.file_fix_tickets(&ticket, officer, &draft, &own)?;
        let actor = self.actor(officer)?;
        let (ticket, output) = if is_approved {
            (self.step(ticket_id, TicketState::Queued, &actor, &format!("security sign-off {}", review.id))?, String::new())
        } else {
            self.set_change_state(&change, ChangeRequestState::ChangesRequested, officer)?;
            let ticket = self.step(ticket_id, TicketState::ChangesRequested, &actor, &format!("security blocked {}", review.id))?;
            let lines = review.findings.iter().map(|finding| format!("- {}", line_of(finding)));
            let lines: Vec<String> = Some(draft.summary).filter(|summary| !summary.is_empty()).into_iter().chain(lines).collect();
            (ticket, lines.join("\n"))
        };
        Ok(Secured { ticket, verdict: Some(verdict), review_id: Some(review.id), fix_tickets, output, problem: None })
    }

    fn file_fix_tickets(&self, ticket: &Ticket, officer: &str, draft: &SecurityReview, findings: &[Finding]) -> Result<Vec<String>> {
        let mut ids = Vec::new();
        for fix in draft.fix_tickets.iter().take(MAX_FIX_TICKETS) {
            let Some(finding) = findings.get(fix.finding) else { continue };
            if fix.scope.is_empty() || !fix.scope.iter().all(|path| is_scope_path(path)) {
                continue;
            }
            let mut acceptance = fix.acceptance.clone();
            if acceptance.is_empty() {
                acceptance.push(format!("The {} finding in {} no longer reproduces", finding.severity, finding.file));
            }
            let description = format!("Found during the security review of {}.\n\nFinding: {}\n\n{}", ticket.id, line_of(finding), fix.description);
            let row = NewTicket {
                kind: TicketType::Bug,
                title: &format!("Security: {}", fix.title),
                description: &description,
                acceptance: &acceptance,
                scope: &fix.scope,
                risk: RiskLevel::L3,
                reporter: officer,
                // 2.x left it out, so the ticket was worked on in the wrong repo.
                repo: ticket.repo.clone(),
            };
            ids.push(self.file_backlog(row, &format!("security fix from {}", ticket.id))?.id);
        }
        Ok(ids)
    }
}
