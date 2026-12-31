// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The way of one ticket (`driveTicket.ts`): the state picks the next stage, until the ticket is done, waits for somebody, or the run is
//! stopped. Every stage decides by its own guards; this never skips a state and never tries without an end. A ticket that runs out of
//! rounds goes to the CEO, as `escalated` and with the reason.

use crate::budget::enforce_epic_budget;
use crate::crew::{Crew, Lane};
use crate::department::LOG;
use crate::docs_follow::file_follow_up;
use crate::landing::linked::LinkedLand;
use crate::outputs::SecurityVerdict;
use crate::queue::LandOutcome;
use crate::repos::contract_sections;
use crate::rituals::librarian::{Lessons, Trigger};
use crate::session::Section;
use crate::stages::WhoReviews;
use crate::types::*;
use crate::workflow::OrgActor;
use anyhow::Result;
use futures::FutureExt;
use futures::future::BoxFuture;
use knox_util::js;
use std::ops::ControlFlow::{self, Break, Continue};

/// Why a ticket stopped when the run was.
pub const KILLED: &str = "killed";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DriveLimits {
    /// How often a change may come back from its review.
    pub review_rounds: usize,
    /// How often one may come back from the queue (ORG-159).
    pub bounces: usize,
    pub stages: usize,
}

impl Default for DriveLimits {
    fn default() -> Self {
        Self { review_rounds: 3, bounces: 3, stages: 24 }
    }
}

/// How far a ticket came in this run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TicketRun {
    pub id: String,
    pub state: TicketState,
    pub stages: Vec<String>,
    /// Why it is not done.
    pub stopped: Option<String>,
}

impl TicketRun {
    pub fn is_killed(&self) -> bool {
        self.stopped.as_deref() == Some(KILLED)
    }
}

/// Whether nobody is asked to do anything about a ticket in this state: it is over, or a person has to decide.
fn is_parked(state: TicketState) -> bool {
    use TicketState::*;
    matches!(state, Done | Cancelled | Intake | Triaged | NeedsDesign | DesignReview | Blocked | Escalated | Accepted)
}

struct Drive<'a> {
    crew: &'a Crew,
    lane: Lane<'a>,
    limits: DriveLimits,
    run: TicketRun,
    rounds: usize,
    bounces: usize,
    undecided: usize,
    /// Why the change came back, for the next session of its author.
    carry: Vec<Section>,
    is_filed: bool,
}

/// `Break` with the reason ends the way of the ticket in this run; `None` is a state in which nothing is left to do.
type Next = ControlFlow<Option<String>>;

fn stop(reason: impl Into<String>) -> Result<Next> {
    Ok(Break(Some(reason.into())))
}

impl Crew {
    /// Drives a ticket until it is done or cannot go on. It gives no error: what goes wrong stops this ticket and not the others.
    pub fn drive<'a>(&'a self, ticket_id: &'a str, limits: DriveLimits) -> BoxFuture<'a, TicketRun> {
        async move {
            let failed = |state, error: anyhow::Error| TicketRun { id: ticket_id.into(), state, stages: Vec::new(), stopped: Some(format!("{error:#}")) };
            let ticket = match self.ticket(ticket_id) {
                Ok(ticket) => ticket,
                Err(error) => return failed(TicketState::Intake, error),
            };
            // ORG-141: the repo of a ticket decides about its checkout, its check, its tree and its queue.
            let lane = match self.lane(ticket.repo.as_deref()) {
                Ok(lane) => lane,
                Err(error) => return failed(ticket.state, error),
            };
            let run = TicketRun { id: ticket_id.into(), state: ticket.state, stages: Vec::new(), stopped: None };
            Drive { crew: self, lane, limits, run, rounds: 0, bounces: 0, undecided: 0, carry: Vec::new(), is_filed: false }.run().await
        }
        .boxed()
    }

    /// Gives a ticket to the CEO.
    fn escalate(&self, ticket_id: &str, reason: &str) {
        LOG.info(format_args!("{ticket_id}: {reason}"));
        let Some(manager) = self.first_of(&[OrgRole::EngineeringManager, OrgRole::HeadOfEngineering]) else { return };
        let actor = OrgActor::seat(manager.id(), manager.role());
        if let Err(error) = self.step(ticket_id, TicketState::Escalated, &actor, reason) {
            LOG.warn(format_args!("{ticket_id} is not escalated: {error:#}"));
        }
    }
}

impl Drive<'_> {
    async fn run(mut self) -> TicketRun {
        let mut stopped = None;
        for _ in 0..self.limits.stages {
            let next = self.next().await;
            if self.crew.cancel.is_cancelled() && !matches!(next, Ok(Break(None))) {
                // What was interrupted is no verdict: the dispatcher writes a handoff, and nothing goes to the CEO.
                stopped = Some(Some(KILLED.to_string()));
                break;
            }
            match next {
                Ok(Continue(())) => {}
                Ok(Break(reason)) => {
                    stopped = Some(reason);
                    break;
                }
                Err(error) => {
                    // A rule that refuses, or a tree that fails, stops this ticket and not the epic.
                    let reason = format!("{error:#}");
                    self.crew.escalate(&self.run.id, js::truncate(&reason, 1_000));
                    stopped = Some(Some(reason));
                    break;
                }
            }
        }
        let state_now = || self.crew.ticket(&self.run.id).map(|ticket| ticket.state).unwrap_or(self.run.state);
        self.run.stopped = match stopped {
            Some(reason) => reason,
            None if matches!(state_now(), TicketState::Done | TicketState::Cancelled) => None,
            None => {
                self.crew.escalate(&self.run.id, &format!("{} stages without finishing", self.limits.stages));
                Some("stage budget exhausted".into())
            }
        };
        self.run.state = state_now();
        if let Some(reason) = &self.run.stopped {
            LOG.info(format_args!("{} stopped in {}: {reason}", self.run.id, self.run.state));
        }
        self.run
    }

    fn enter(&mut self, stage: &str) {
        self.run.stages.push(stage.into());
    }

    fn escalate(&self, reason: String) -> Result<Next> {
        self.crew.escalate(&self.run.id, js::truncate(&reason, 1_000));
        stop(reason)
    }

    /// The same stage once more, and then the CEO.
    fn try_again(&mut self, problem: String) -> Result<Next> {
        self.undecided += 1;
        if self.undecided > 1 { self.escalate(problem) } else { Ok(Continue(())) }
    }

    /// ORG-159: a change that the queue sends back again and again needs a person, and not one more pipeline.
    fn bounced(&mut self, reason: &str) -> Result<Next> {
        self.bounces += 1;
        if self.bounces < self.limits.bounces {
            return Ok(Continue(()));
        }
        self.crew.escalate(&self.run.id, js::truncate(&format!("bounced from the merge queue {} times; last: {reason}", self.bounces), 1_000));
        stop("bounces exhausted")
    }

    async fn next(&mut self) -> Result<Next> {
        let ticket = self.crew.ticket(&self.run.id)?;
        self.run.state = ticket.state;
        if is_parked(ticket.state) {
            return Ok(Break(None));
        }
        self.crew.check_running()?;
        if let Some(epic_id) = &ticket.epic_id {
            // The CEO paused the epic (ORG-040). The checkout stays.
            if let Some(epic) = self.crew.store.get::<Epic>(epic_id)?.filter(|epic| epic.state != EpicState::Open) {
                return stop(format!("epic {} is {}", epic.id, epic.state));
            }
            if let Some(parked) = enforce_epic_budget(self.crew, &ticket)? {
                return stop(parked.reason);
            }
        }
        match ticket.state {
            TicketState::Ready | TicketState::InProgress => self.engineer(&ticket).await,
            TicketState::ChangesRequested => {
                self.rounds += 1;
                if self.rounds > self.limits.review_rounds {
                    self.crew.escalate(&ticket.id, &format!("{} review rounds without approval", self.limits.review_rounds));
                    return stop("review rounds exhausted");
                }
                self.engineer(&ticket).await
            }
            TicketState::InReview => self.review(&ticket).await,
            TicketState::Approved | TicketState::Qa => self.test(&ticket).await,
            TicketState::SecurityReview => self.secure(&ticket).await,
            TicketState::Queued => self.land(&ticket).await,
            TicketState::Landed => self.accept(&ticket).await,
            other => stop(format!("no stage for {other}")),
        }
    }

    async fn engineer(&mut self, ticket: &Ticket) -> Result<Next> {
        self.enter("engineer");
        let contracts = contract_sections(self.crew, ticket).await;
        let mut sections = contracts.unwrap_or_else(|error| {
            LOG.warn(format_args!("{}: the contracts of other repos are not known: {error:#}", ticket.id));
            Vec::new()
        });
        sections.append(&mut self.carry);
        match self.lane.engineer(&ticket.id, &sections).await?.problem {
            Some(problem) => self.escalate(problem),
            None => Ok(Continue(())),
        }
    }

    async fn review(&mut self, ticket: &Ticket) -> Result<Next> {
        self.enter("review");
        let reviewed = self.lane.review(&ticket.id).await?;
        match (reviewed.reviewer, reviewed.problem) {
            // ORG-145: the lane goes on after their review.
            (Some(WhoReviews::Person(seat)), _) => stop(format!("waiting for {seat} (a person) to review")),
            (_, Some(problem)) => self.try_again(problem),
            (_, None) => Ok(Continue(())),
        }
    }

    async fn test(&mut self, ticket: &Ticket) -> Result<Next> {
        self.enter("qa");
        let tested = self.lane.qa(&ticket.id).await?;
        if let Some(problem) = tested.problem {
            return self.escalate(problem);
        }
        self.carry.extend(tested.refused);
        Ok(Continue(()))
    }

    async fn secure(&mut self, ticket: &Ticket) -> Result<Next> {
        self.enter("security");
        let secured = self.lane.security(&ticket.id).await?;
        if let Some(problem) = secured.problem {
            return self.try_again(problem);
        }
        if secured.verdict == Some(SecurityVerdict::Block) {
            self.carry = vec![Section::new("Security blocked the change", secured.output)];
        }
        Ok(Continue(()))
    }

    async fn land(&mut self, ticket: &Ticket) -> Result<Next> {
        self.enter("land");
        if ticket.linked.as_ref().is_some_and(|linked| !linked.is_empty()) {
            return self.land_together(ticket).await;
        }
        self.land_alone(ticket).await
    }

    async fn land_alone(&mut self, ticket: &Ticket) -> Result<Next> {
        let land = self.lane.land(&ticket.id).await?;
        match land.outcome {
            LandOutcome::Landed => Ok(Continue(())),
            LandOutcome::NotStarted => stop(land.reason.unwrap_or_default()),
            LandOutcome::Bounced => {
                let body = format!("{}\n{}", land.reason.as_deref().unwrap_or_default(), land.output.unwrap_or_default());
                self.carry = vec![Section::new("Release bounced the change", js::trim(&body))];
                self.bounced(land.reason.as_deref().unwrap_or("bounced"))
            }
        }
    }

    /// ORG-141: linked tickets land together or not at all.
    async fn land_together(&mut self, ticket: &Ticket) -> Result<Next> {
        match self.crew.land_linked(&ticket.id).await? {
            LinkedLand::NotLinked => self.land_alone(ticket).await,
            LinkedLand::Waiting(on) if on.is_empty() => stop("the linked group is landing from another lane"),
            LinkedLand::Waiting(on) => stop(format!("waiting for linked {} to be ready to land", on.join(", "))),
            LinkedLand::Landed { members, .. } => {
                // The lanes of the others stopped to wait, so their acceptance is done here.
                for id in members.iter().filter(|id| **id != ticket.id) {
                    if self.crew.ticket(id)?.state == TicketState::Landed {
                        self.run.stages.push(format!("accept {id}"));
                        self.crew.drive(id, DriveLimits { stages: self.limits.stages.min(6), ..self.limits }).await;
                    }
                }
                Ok(Continue(()))
            }
            LinkedLand::Bounced { culprit, reason, reverted, incident_id, .. } => {
                let mut body = format!("{culprit}: {reason}");
                if !reverted.is_empty() {
                    body.push_str(&format!("\nReverted: {} ({})", reverted.join(", "), incident_id.unwrap_or_default()));
                }
                self.carry = vec![Section::new("The linked landing did not go through", body)];
                match self.crew.ticket(&ticket.id)?.state {
                    TicketState::InProgress => self.bounced(&reason),
                    _ => Ok(Continue(())),
                }
            }
        }
    }

    async fn accept(&mut self, ticket: &Ticket) -> Result<Next> {
        self.enter("accept");
        let accepted = self.lane.accept(&ticket.id).await?;
        if !std::mem::replace(&mut self.is_filed, true) {
            // What was learned (ORG-081) and the docs (ORG-114) never stop the ticket.
            match self.crew.file_lessons(Lessons::of(&ticket.id, Trigger::Landed)).await {
                Ok(filed) if !filed.stored.is_empty() => self.enter("librarian"),
                Ok(_) => {}
                Err(error) => LOG.warn(format_args!("{}: nothing is filed about it: {error:#}", ticket.id)),
            }
            match file_follow_up(self.crew, self.lane.ports.workspace_dir.as_deref(), &ticket.id) {
                Ok(docs) if docs.ticket.is_some() && docs.skipped.is_none() => self.enter("docs"),
                Ok(_) => {}
                Err(error) => LOG.warn(format_args!("{}: the docs are not followed: {error:#}", ticket.id)),
            }
        }
        match accepted.problem {
            Some(problem) => stop(problem),
            None => Ok(Continue(())),
        }
    }
}
