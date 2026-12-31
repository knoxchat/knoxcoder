// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! An epic becomes tickets (`rituals/planning.ts`, ORG-025). The Product Manager writes them, the Engineering Manager gives each an estimate
//! and an engineer, and code files them. A ticket depends only on earlier ones, so there is no cycle. Code gives the risk, which is never
//! lower than that of the epic, and one of L3 needs a design before anybody starts.

use crate::contracts::file_epic_contracts;
use crate::crew::Crew;
use crate::department::{LOG, open_criteria};
use crate::dossier::past_work;
use crate::outputs::{Plan, PlanTicket, StaffedTicket, Staffing};
use crate::overlap::{Overlap, unordered_overlaps};
use crate::risk::{RiskInput, assess};
use crate::session::Section;
use crate::store::By;
use crate::types::*;
use anyhow::Result;
use indexmap::IndexSet;
use knox_tools::plan::TaskPlan;
use std::collections::BTreeSet;

const MAX_LINKED: usize = 10;

/// What to plan besides the words of the epic.
#[derive(Default)]
pub struct PlanningInput<'a> {
    /// The open steps of the plan of the chat become tickets.
    pub plan: Option<&'a TaskPlan>,
    pub sections: Vec<Section>,
    /// ORG-147: takes the place of the request of the CEO.
    pub brief: Option<String>,
    /// ORG-147: sends a ticket to the design review whatever its risk is.
    pub needs_design: Option<&'a (dyn Fn(&Ticket) -> bool + Send + Sync)>,
}

/// `PlanningResult`
#[derive(Clone, Debug, Default)]
pub struct Planned {
    pub tickets: Vec<Ticket>,
    /// The tickets that nobody may start yet, with the reason.
    pub not_ready: Vec<(String, String)>,
    /// These run one after the other (ORG-063).
    pub overlaps: Vec<Overlap>,
    /// Why there are no tickets.
    pub problem: Option<String>,
}

/// The open steps of a plan of the chat, for the Product Manager.
fn plan_steps(plan: &TaskPlan) -> Option<Section> {
    let steps: Vec<String> = plan.open_steps().zip(1..).map(|(step, n)| format!("{n}. {}", step.title)).collect();
    (!steps.is_empty()).then(|| Section::new(format!("Task plan from the chat: {}", plan.title), steps.join("\n")))
}

/// The positions that are before `at`, in order.
fn earlier(deps: &[usize], at: usize) -> BTreeSet<usize> {
    deps.iter().copied().filter(|dep| *dep < at).collect()
}

impl Crew {
    pub async fn plan(&self, epic: &Epic, risk: RiskLevel, input: PlanningInput<'_>) -> Result<Planned> {
        let failed = |problem: String| Ok(Planned { problem: Some(problem), ..Planned::default() });
        let Some(author) = self.first_of(&[OrgRole::ProductManager, OrgRole::HeadOfEngineering]) else { return failed("no Product Manager seat".into()) };
        let request = format!("{}\n{}", epic.title, epic.intent);
        let mut sections: Vec<Section> = input.plan.and_then(plan_steps).into_iter().collect();
        if !self.repos.is_empty() {
            let repos: Vec<&str> = self.repos.keys().map(String::as_str).collect();
            let body = format!(
                "Primary repo: no \"repo\" field. Other repos: {}.\n\
                 Each ticket's scope is relative to its repo. Put interface or API changes in the providing repo's ticket first and make consumers depend on it; use landWith for changes that must land in two repos at once.",
                repos.join(", ")
            );
            sections.push(Section::new("Repos (multi-repo org)", body));
        }
        // ORG-184: what was done before, and what went wrong there.
        match past_work(self, &request) {
            Ok(past) => sections.extend(past),
            Err(error) => LOG.warn(format_args!("{}: no past work for its plan: {error:#}", epic.id)),
        }
        sections.extend(input.sections);
        let task = format!(
            "Plan epic {}: {}.\n\
             Break it into the fewest tickets that can each be built, reviewed, tested, and landed on their own.\n\
             Every ticket needs checkable acceptance criteria and scope paths (workspace-relative globs, including where its tests go).\n\
             Read the code first if you need to find the right paths.\n\n{}",
            epic.id,
            epic.title,
            input.brief.unwrap_or_else(|| format!("CEO request:\n{}", epic.intent))
        );
        let asked = self.ask::<Plan>(author.id(), task, |seat| {
            (seat.epic_id, seat.sections, seat.memory_query) = (Some(epic.id.clone()), sections, Some(request));
        });
        let plan = match asked.await? {
            Ok(answer) => answer.draft.tickets,
            Err(error) => return failed(format!("planning failed: {error:#}")),
        };

        let mut tickets: Vec<Ticket> = Vec::new();
        for (at, draft) in plan.iter().enumerate() {
            let deps = earlier(&draft.deps, at).into_iter().map(|dep| tickets[dep].id.clone()).collect();
            tickets.push(self.file(epic, risk, draft, deps, author.id())?);
        }
        let staffing = self.staff(epic, &tickets).await?;
        let manager = self.first_with_role(OrgRole::EngineeringManager).unwrap_or(author).id();
        let mut planned = Planned::default();
        for at in 0..tickets.len() {
            let row = staffing.iter().find(|row| row.index == at);
            let mut next = tickets[at].clone();
            next.estimate = row.map(|row| row.estimate).or(next.estimate);
            next.assignee =
                match row.and_then(|row| row.assignee.as_deref()).filter(|seat| self.chart.seats_with_role(OrgRole::Engineer).any(|other| other.id() == *seat))
                {
                    Some(seat) => Some(seat.into()),
                    None => self.chart.pick_seat(&self.store, OrgRole::Engineer, &[], &[])?.map(|seat| seat.id().into()),
                };
            let more = row.and_then(|row| row.deps.as_deref()).unwrap_or_default();
            let deps = next.deps.iter().cloned().chain(earlier(more, at).into_iter().map(|dep| tickets[dep].id.clone()));
            next.deps = deps.collect::<IndexSet<_>>().into_iter().collect();
            next.updated_at = self.store.now();
            let next = self.store.put(&next, By::because(manager, "staffed"))?;
            let needs_design = next.risk == RiskLevel::L3 || input.needs_design.is_some_and(|needs_design| needs_design(&next));
            let to = if needs_design { TicketState::NeedsDesign } else { TicketState::Ready };
            tickets[at] = match self.advance(&next.id, to, &self.actor(manager)?) {
                Ok(ticket) => ticket,
                Err(error) => {
                    planned.not_ready.push((next.id.clone(), format!("{error:#}")));
                    self.ticket(&next.id)?
                }
            };
        }
        self.link(&plan, &mut tickets, manager)?;
        // ORG-064: the stubs of an approved design go first.
        for contract in file_epic_contracts(self, &epic.id)?.into_iter().flatten() {
            for id in &contract.dependents {
                if let Some(ticket) = tickets.iter_mut().find(|ticket| ticket.id == *id) {
                    *ticket = self.ticket(id)?;
                }
            }
            if !tickets.iter().any(|ticket| ticket.id == contract.ticket.id) {
                tickets.insert(0, contract.ticket);
            }
        }
        planned.overlaps = unordered_overlaps(&tickets);
        for Overlap { a, b, globs: (x, y) } in &planned.overlaps {
            LOG.info(format_args!("{a} and {b} may touch the same files ({x} ∩ {y}); they will run one after the other"));
        }
        planned.tickets = tickets;
        Ok(planned)
    }

    /// One planned ticket, in the name of its author.
    fn file(&self, epic: &Epic, risk: RiskLevel, draft: &PlanTicket, deps: Vec<String>, author: &str) -> Result<Ticket> {
        let (now, id) = (self.store.now(), self.store.next_id(RowKind::Ticket)?);
        let scope: Vec<&str> = draft.scope.iter().map(String::as_str).collect();
        let text = format!("{}\n{}", draft.title, draft.description);
        let own = assess(&RiskInput { text: &text, paths: &scope, risky_paths: &self.chart.risky_paths, ..RiskInput::default() });
        // ORG-141: a repo that is not there is never guessed.
        let repo = draft.repo.clone().filter(|repo| !repo.is_empty());
        if let Some(repo) = repo.as_ref().filter(|repo| !self.repos.contains_key(*repo)) {
            LOG.warn(format_args!("{id}: unknown repo \"{repo}\"; planned in the primary repo"));
        }
        let ticket = Ticket {
            schema_version: SCHEMA_VERSION,
            id,
            epic_id: Some(epic.id.clone()),
            kind: draft.kind,
            title: draft.title.clone(),
            description: draft.description.clone(),
            acceptance: open_criteria(&draft.acceptance),
            scope: draft.scope.clone(),
            // Only a person makes a ticket urgent.
            priority: draft.priority.filter(|priority| *priority > Priority::P1).unwrap_or(Priority::P2),
            risk: risk.max(own.level),
            estimate: draft.estimate,
            state: TicketState::Intake,
            reporter: author.into(),
            assignee: None,
            deps,
            blocked_by: None,
            repo: repo.filter(|repo| self.repos.contains_key(repo)),
            linked: None,
            created_at: now,
            updated_at: now,
        };
        let ticket = self.store.put(&ticket, By::because(author, &format!("planned for {}", epic.id)))?;
        self.advance(&ticket.id, TicketState::Triaged, &self.actor(author)?)
    }

    /// Who does what, and how big it is. Nothing without a manager, or when they give no answer.
    async fn staff(&self, epic: &Epic, tickets: &[Ticket]) -> Result<Vec<StaffedTicket>> {
        let Some(manager) = self.first_with_role(OrgRole::EngineeringManager) else { return Ok(Vec::new()) };
        let line = |(at, ticket): (usize, &Ticket)| {
            let estimate = ticket.estimate.map(|points| format!("\n   PM estimate: {points}")).unwrap_or_default();
            format!("{at}. {} [{}, {}] {}\n   scope: {}{estimate}", ticket.id, ticket.kind, ticket.risk, ticket.title, ticket.scope.join(", "))
        };
        let planned: Vec<String> = tickets.iter().enumerate().map(line).collect();
        let engineers = self.chart.seats_with_role(OrgRole::Engineer).map(|seat| format!("{} (tier {})", seat.id(), seat.seat.tier));
        let engineers: Vec<String> = engineers.collect();
        let sections = vec![Section::new("Planned tickets", planned.join("\n")), Section::new("Engineer seats", engineers.join("\n"))];
        let task =
            "Staff the planned tickets: give each an estimate (1, 2, 3, 5, 8, 13), an engineer seat, and any extra dependencies (indexes of earlier tickets).";
        let asked = self.ask::<Staffing>(manager.id(), task, |seat| (seat.epic_id, seat.sections) = (Some(epic.id.clone()), sections));
        Ok(asked.await?.map(|answer| answer.draft.tickets).unwrap_or_else(|error| {
            LOG.warn(format_args!("staffing session failed ({error:#}); using defaults"));
            Vec::new()
        }))
    }

    /// ORG-141: links the tickets that must land together. Those of one repo go through one queue anyway.
    fn link(&self, plan: &[PlanTicket], tickets: &mut [Ticket], manager: &str) -> Result<()> {
        for (at, draft) in plan.iter().enumerate() {
            for with in draft.land_with.iter().flatten().copied() {
                if with == at || tickets.get(with).is_none_or(|other| other.repo == tickets[at].repo) {
                    continue;
                }
                for (one, other) in [(at, with), (with, at)] {
                    let other = tickets[other].id.clone();
                    let mut ticket = self.ticket(&tickets[one].id)?;
                    let linked = ticket.linked.get_or_insert_default();
                    if linked.contains(&other) || linked.len() >= MAX_LINKED {
                        continue;
                    }
                    linked.push(other.clone());
                    ticket.updated_at = self.store.now().max(ticket.updated_at);
                    tickets[one] = self.store.put(&ticket, By::because(manager, &format!("lands with {other}")))?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ticket_depends_on_earlier_ones_only() {
        assert_eq!(earlier(&[2, 0, 5, 0, 3], 3), BTreeSet::from([0, 2]));
        assert!(earlier(&[0, 1], 0).is_empty());
    }
}
