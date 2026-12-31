// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The product manager accepts a landed ticket (`rituals/acceptance.ts`, ORG-030). Code lists the evidence that there is, and the seat says
//! which of it proves which criterion. A criterion is met only by evidence that code offered and that passed.
//!
//! With every criterion met the ticket is done and its checkout goes. Otherwise a new ticket has the open ones, and this one stays `landed`
//! until the CEO accepts it.

use crate::crew::Lane;
use crate::department::{LOG, Office, open_criteria};
use crate::outputs::Acceptance;
use crate::session::Section;
use crate::store::By;
use crate::types::*;
use crate::workflow::current_change_request;
use anyhow::Result;
use indexmap::IndexMap;
use knox_util::js;

/// What the acceptance came to (`AcceptanceResult`).
#[derive(Clone, Debug)]
pub struct Accepted {
    pub ticket: Ticket,
    /// The criteria that nothing proves.
    pub open: Vec<String>,
    /// The ticket that has them.
    pub follow_up: Option<String>,
    /// Why the ticket is not done.
    pub problem: Option<String>,
}

/// Everything that could prove a criterion, by the id that the seat cites.
pub fn evidence_of(office: &Office, ticket: &Ticket) -> Result<IndexMap<String, (String, Evidence)>> {
    let mut found = IndexMap::new();
    let mut add = |label: String, evidence| drop(found.insert(format!("ev-{}", found.len() + 1), (label, evidence)));
    let Some(change) = current_change_request(&office.store, &ticket.id)? else { return Ok(found) };
    let verdict = |passed| if passed { "pass" } else { "fail" };
    for oracle in &change.oracles {
        let label = format!("{} {} → {}", oracle.kind, oracle.command.as_deref().unwrap_or_default(), verdict(oracle.passed));
        add(re!(r"\s+").replace_all(&label, " ").into_owned(), Evidence::Oracle { oracle: oracle.clone() });
    }
    let reports = office.store.all::<TestReport>()?.into_iter();
    let on_head = |report: &TestReport| report.change_request_id.as_ref() == Some(&change.id) && report.diff_hash.as_ref() == Some(&change.head_diff_hash);
    let Some(latest) = reports.filter(on_head).max_by_key(|report| report.created_at) else { return Ok(found) };
    for TestRun { command, oracle, .. } in &latest.runs {
        let evidence = Evidence::Test { name: js::truncate(command, 500).into(), passed: oracle.passed };
        add(format!("QA run {command} → {}", verdict(oracle.passed)), evidence);
    }
    let passed = latest.passed();
    for file in &latest.new_tests {
        let label = format!("test file {file} (in the green QA run: {})", if passed { "yes" } else { "no" });
        add(label, Evidence::Test { name: file.clone(), passed });
    }
    Ok(found)
}

impl Lane<'_> {
    pub async fn accept(&self, ticket_id: &str) -> Result<Accepted> {
        let ticket = self.ticket_in(ticket_id, &[TicketState::Landed])?;
        let Some(manager) = self.first_with_role(OrgRole::ProductManager) else {
            let open = ticket.acceptance.iter().map(|criterion| criterion.id.clone()).collect();
            return Ok(Accepted { ticket, open, follow_up: None, problem: Some("no Product Manager seat".into()) });
        };
        let manager = manager.id();
        let evidence = evidence_of(self, &ticket)?;
        let list: Vec<String> = evidence.iter().map(|(id, (label, _))| format!("{id}: {label}")).collect();
        let task = format!(
            "Accept or reject {ticket_id} against its acceptance criteria. For each criterion, cite the one evidence id that proves it, or mark it not met."
        );
        let asked = self.crew.ask::<Acceptance>(manager, task, |request| {
            request.ticket = Some(ticket.clone());
            request.sections = vec![Section::new("Evidence on record", if list.is_empty() { "(none)".into() } else { list.join("\n") })];
        });
        let session = asked.await?;
        let verdicts = session.as_ref().map(|answer| answer.draft.criteria.as_slice()).unwrap_or_default();
        let mut next = ticket.clone();
        for criterion in next.acceptance.iter_mut().filter(|criterion| !criterion.met) {
            let verdict = verdicts.iter().find(|verdict| verdict.id == criterion.id).filter(|verdict| verdict.met);
            let proof = verdict.and_then(|verdict| evidence.get(verdict.evidence.as_ref()?)).filter(|(_, evidence)| evidence.passes());
            if let Some((_, proof)) = proof {
                (criterion.met, criterion.evidence) = (true, Some(proof.clone()));
            }
        }
        next.updated_at = self.store.now().max(ticket.updated_at);
        let next = self.store.put(&next, By::because(manager, "acceptance review"))?;
        let unmet: Vec<&AcceptanceCriterion> = next.acceptance.iter().filter(|criterion| !criterion.met).collect();
        let open: Vec<String> = unmet.iter().map(|criterion| criterion.id.clone()).collect();
        if open.is_empty() {
            let actor = self.actor(manager)?;
            self.advance(ticket_id, TicketState::Accepted, &actor)?;
            let ticket = self.advance(ticket_id, TicketState::Done, &actor)?;
            if let Err(error) = self.ports.trees.release(ticket_id).await {
                LOG.warn(format_args!("the checkout of {ticket_id} is not removed: {error:#}"));
            }
            return Ok(Accepted { ticket, open, follow_up: None, problem: None });
        }
        let follow_up = self.follow_up(&next, manager, &unmet)?;
        let problem = match session {
            Ok(_) => format!("criteria without passing evidence: {}", open.join(", ")),
            Err(error) => format!("acceptance session failed: {error:#}"),
        };
        Ok(Accepted { ticket: next, open, follow_up: Some(follow_up), problem: Some(problem) })
    }

    /// The ticket for what nothing proves. A ticket that is looked at again, such as after a restart, keeps the one that it has.
    fn follow_up(&self, ticket: &Ticket, manager: &str, unmet: &[&AcceptanceCriterion]) -> Result<String> {
        let title = js::truncate(&format!("Follow-up: {}", ticket.title), 200).to_string();
        let earlier = self.store.all::<Ticket>()?.into_iter().find(|other| other.title == title && other.deps == [ticket.id.as_str()]);
        if let Some(earlier) = earlier {
            return Ok(earlier.id);
        }
        let now = self.store.now();
        let row = Ticket {
            id: self.store.next_id(RowKind::Ticket)?,
            title,
            description: format!("Criteria from {} that had no passing evidence at acceptance.", ticket.id),
            acceptance: open_criteria(unmet.iter().map(|criterion| &criterion.text)),
            estimate: None,
            state: TicketState::Intake,
            reporter: manager.into(),
            assignee: None,
            deps: vec![ticket.id.clone()],
            blocked_by: None,
            linked: None,
            created_at: now,
            updated_at: now,
            ..ticket.clone()
        };
        Ok(self.store.put(&row, By::because(manager, &format!("follow-up for {}", ticket.id)))?.id)
    }
}
