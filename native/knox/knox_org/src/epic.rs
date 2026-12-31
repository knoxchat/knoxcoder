// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! One epic from the request of the CEO to its report (`runEpic.ts`): intake, planning, designs, the tickets, and then what follows from
//! them. A run that was stopped goes on with the same epic later, and what it accepted is not done again.
//!
//! What comes after the tickets stops nothing: when a report or a proposal fails, the log says so and the rest goes on.

use crate::crew::Crew;
use crate::department::LOG;
use crate::dispatcher::{Dispatched, RunOptions};
use crate::drive::TicketRun;
use crate::hiring::{self, HiringReview};
use crate::landing::journal;
use crate::release::{self, Release};
use crate::reorg::{self, ReorgReview};
use crate::resume::is_waiting;
use crate::risk::RiskAssessment;
use crate::rituals::design_review::Design;
use crate::rituals::intake::{Hint, Intaken};
use crate::rituals::librarian::{Lessons, Trigger};
use crate::rituals::planning::{Planned, PlanningInput};
use crate::rituals::postmortem::Written;
use crate::rituals::retro::Retro;
use crate::rituals::status_report::Reported;
use crate::session::{EpicRun, EpicRunner, OnEpic};
use crate::types::*;
use crate::{gc, git_host, work};
use anyhow::{Context, Result};
use async_trait::async_trait;
use indexmap::IndexSet;
use knox_tools::plan::TaskPlan;
use std::collections::{HashMap, HashSet};

/// A fix that causes an incident of its own gets one more round.
const MAX_FIX_ROUNDS: usize = 2;

/// What an epic starts from.
#[derive(Clone, Copy, Debug)]
pub struct EpicRequest<'a> {
    pub message: &'a str,
    pub hint: Hint,
    /// The plan of the chat, whose open steps become tickets.
    pub plan: Option<&'a TaskPlan>,
}

/// `RunEpicResult`
#[derive(Clone, Debug)]
pub enum Outcome {
    /// Too small for the Department.
    FastPath(RiskAssessment),
    Epic {
        epic: Epic,
        planned: Planned,
        driven: Box<Driven>,
    },
}

/// What followed from the incidents of a run: the runs of their fixes, their postmortems, and which are resolved.
#[derive(Clone, Debug, Default)]
pub struct Aftermath {
    pub fixes: Vec<TicketRun>,
    pub postmortems: Vec<Written>,
    pub resolved: Vec<String>,
}

/// What a run did for an epic. A part is `None` when there was no reason for it, it failed, or the run was stopped before.
#[derive(Clone, Debug, Default)]
pub struct Driven {
    /// The tickets that the run began with.
    pub ticket_ids: Vec<String>,
    pub designs: Vec<Design>,
    pub dispatched: Dispatched,
    pub aftermath: Aftermath,
    pub report: Option<Reported>,
    pub retro: Option<Retro>,
    pub reorg: Option<ReorgReview>,
    pub hiring: Option<HiringReview>,
    pub release: Option<Release>,
}

/// The tickets so that each comes after those that it depends on, else the oldest first (`dependencyOrder`).
pub fn dependency_order(tickets: &[Ticket]) -> Vec<String> {
    let by_id: HashMap<&str, &Ticket> = tickets.iter().map(|ticket| (ticket.id.as_str(), ticket)).collect();
    fn visit<'a>(ticket: &'a Ticket, by_id: &HashMap<&str, &'a Ticket>, seen: &mut HashSet<&'a str>, order: &mut Vec<String>) {
        if !seen.insert(&ticket.id) {
            return;
        }
        for dep in ticket.deps.iter().filter_map(|dep| by_id.get(dep.as_str())) {
            visit(dep, by_id, seen, order);
        }
        order.push(ticket.id.clone());
    }
    let mut oldest: Vec<&Ticket> = tickets.iter().collect();
    oldest.sort_by(|a, b| a.created_at.cmp(&b.created_at).then_with(|| compare_ids(&a.id, &b.id)));
    let (mut seen, mut order) = (HashSet::new(), Vec::new());
    oldest.into_iter().for_each(|ticket| visit(ticket, &by_id, &mut seen, &mut order));
    order
}

impl Crew {
    /// What every run does first: it ends a landing or a revert that a crash cut short, lets the memory follow the tree, and proves that
    /// the check is green.
    pub async fn before_run(&self) -> Result<()> {
        journal::recover(self).await?;
        self.recover_reverts().await?;
        work::reconcile(self).await;
        self.file_open_lessons().await?;
        if let Some(gate) = &self.gate {
            gate.check(self).await?;
        }
        self.check_running()
    }

    /// The Librarian catches up with landings that it has not seen (ORG-185).
    async fn file_open_lessons(&self) -> Result<()> {
        if self.memory.is_none() {
            return Ok(());
        }
        for site in self.sites() {
            for record in work::not_filed(&site)? {
                let filed = self.file_lessons(Lessons::of(&record.ticket_id, Trigger::Landed)).await;
                self.settled("what a landing taught is not filed", filed)?;
            }
        }
        Ok(())
    }

    /// What a step gave that nothing waits for. The error is that the run was stopped.
    fn settled<T>(&self, problem: &str, result: Result<T>) -> Result<Option<T>> {
        self.check_running()?;
        Ok(result.inspect_err(|error| LOG.warn(format_args!("{problem}: {error:#}"))).ok())
    }

    /// Runs a request of the CEO from its intake to its report.
    pub async fn run_epic(&self, request: EpicRequest<'_>, on_epic: &mut OnEpic<'_>, options: &RunOptions) -> Result<Outcome> {
        self.before_run().await?;
        let (epic, risk) = match self.intake(request.message, request.hint).await? {
            Intaken::FastPath(risk) => return Ok(Outcome::FastPath(risk)),
            Intaken::Epic { epic, risk } => (epic, risk),
        };
        on_epic(&epic.id)?;
        let planned = self.plan(&epic, risk.level, PlanningInput { plan: request.plan, ..PlanningInput::default() }).await?;
        let driven = self.drive_epic(&epic.id, dependency_order(&planned.tickets), options).await?;
        Ok(Outcome::Epic { epic, planned, driven: Box::new(driven) })
    }

    /// Goes on with an open epic, after a restart or an answer of the CEO. Tickets that wait for a person stay where they are.
    pub async fn continue_epic(&self, epic_id: &str, options: &RunOptions) -> Result<Driven> {
        let epic = self.store.get::<Epic>(epic_id)?.with_context(|| format!("no epic {epic_id}"))?;
        if epic.state != EpicState::Open {
            return Ok(Driven::default());
        }
        let mut tickets = self.tickets_of(epic_id)?;
        tickets.retain(|ticket| !is_waiting(ticket.state));
        if !tickets.is_empty() {
            self.before_run().await?;
        }
        self.drive_epic(epic_id, dependency_order(&tickets), options).await
    }

    pub(crate) fn tickets_of(&self, epic_id: &str) -> Result<Vec<Ticket>> {
        let mut tickets = self.store.all::<Ticket>()?;
        tickets.retain(|ticket| ticket.epic_id.as_deref() == Some(epic_id));
        Ok(tickets)
    }

    /// Takes tickets of an epic through their designs and stages, and then does what follows from them. When the run is stopped, the
    /// handoffs say how far it came.
    pub async fn drive_epic(&self, epic_id: &str, ticket_ids: Vec<String>, options: &RunOptions) -> Result<Driven> {
        let mut driven = Driven { ticket_ids, ..Driven::default() };
        match self.drive_all(epic_id, options, &mut driven).await {
            Err(_) if self.cancel.is_cancelled() => Ok(driven),
            done => done.map(|()| driven),
        }
    }

    async fn drive_all(&self, epic_id: &str, options: &RunOptions, driven: &mut Driven) -> Result<()> {
        driven.designs = self.design_all(&driven.ticket_ids).await?;
        driven.dispatched = self.dispatch(&driven.ticket_ids, options).await?;
        self.check_running()?;
        let aftermath = self.follow_incidents(epic_id, options, driven).await;
        self.settled("incident follow-up failed", aftermath)?;
        driven.report = self.settled("status report failed", self.report_status(epic_id).await)?;
        if self.store.get::<Epic>(epic_id)?.is_some_and(|epic| epic.state == EpicState::Done) {
            driven.retro = self.settled("retro failed", self.hold_retro(epic_id).await)?;
        }
        if let Some(workspace) = &self.workspace {
            if driven.retro.is_some() {
                driven.reorg = self.settled("reorg review failed", reorg::review(self, &workspace.files))?;
                driven.hiring = self.settled("hiring review failed", hiring::review(self, &workspace.charters))?;
            }
            driven.release = self.settled("release ritual failed", release::propose(self, Some(&*self.seats), &workspace.dir).await)?;
        }
        if let Some(target) = &self.git_host {
            self.settled("pull request proposals failed", git_host::propose(self, target))?;
        }
        self.settled("the garbage collection failed", gc::collect(self).await)?;
        Ok(())
    }

    /// Runs the tickets that code filed in this epic meanwhile, such as the fix of an incident, and writes the postmortems.
    async fn follow_incidents(&self, epic_id: &str, options: &RunOptions, driven: &mut Driven) -> Result<()> {
        let mut known: HashSet<String> = driven.ticket_ids.iter().cloned().collect();
        for _ in 0..MAX_FIX_ROUNDS {
            let mut new = self.store.in_states::<Ticket>(&[TicketState::Ready.as_str()])?;
            new.retain(|ticket| ticket.epic_id.as_deref() == Some(epic_id) && !known.contains(&ticket.id));
            new.sort_by_key(|ticket| ticket.created_at);
            if new.is_empty() {
                break;
            }
            let new: Vec<String> = new.into_iter().map(|ticket| ticket.id).collect();
            driven.aftermath.fixes.extend(self.dispatch(&new, options).await?.runs);
            known.extend(new);
            self.check_running()?;
        }
        for incident in self.store.all::<Incident>()? {
            if incident.state == IncidentState::Mitigated && incident.postmortem.is_none() {
                driven.aftermath.postmortems.push(self.write_postmortem(&incident.id).await?);
            }
        }
        let written = driven.aftermath.postmortems.iter().filter_map(|written| written.incident.as_ref());
        let mut resolved: IndexSet<String> = written.filter(|incident| incident.state == IncidentState::Resolved).map(|incident| incident.id.clone()).collect();
        resolved.extend(self.resolve_incidents()?);
        driven.aftermath.resolved = resolved.into_iter().collect();
        Ok(())
    }
}

/// The epics of a roadmap (ORG-140), run by a crew.
pub struct Epics {
    pub crew: Crew,
    pub options: RunOptions,
}

#[async_trait]
impl EpicRunner for Epics {
    async fn continue_epic(&self, epic_id: &str) -> Result<()> {
        self.crew.continue_epic(epic_id, &self.options).await.map(drop)
    }

    async fn run_epic(&self, request: &str, on_epic: &mut OnEpic<'_>) -> Result<EpicRun> {
        // An item of a roadmap is an epic, however small it sounds.
        let request = EpicRequest { message: request, hint: Hint { at_least: Some(RiskLevel::L1), ..Hint::default() }, plan: None };
        Ok(match self.crew.run_epic(request, on_epic, &self.options).await? {
            Outcome::FastPath(_) => EpicRun::FastPath,
            Outcome::Epic { .. } => EpicRun::Epic,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{strings, ticket};

    #[test]
    fn a_ticket_comes_after_those_it_depends_on() {
        let with = |n, deps: &[&str]| Ticket { deps: strings(deps), ..ticket(n) };
        assert_eq!(dependency_order(&[with(1, &["KX-3"]), with(2, &["KX-1"]), with(3, &[])]), ["KX-3", "KX-1", "KX-2"]);
        // A circle ends, and an unknown ticket is no reason to wait.
        assert_eq!(dependency_order(&[with(1, &["KX-2", "KX-9"]), with(2, &["KX-1"])]), ["KX-2", "KX-1"]);
    }
}
