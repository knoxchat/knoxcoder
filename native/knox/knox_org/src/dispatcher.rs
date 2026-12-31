// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Runs many tickets at once (`dispatcher.ts`, ORG-060). Code decides what runs next, and no model is asked.
//!
//! * Each ticket has its own lane, at most as many as there may be checkouts. The most urgent one goes first, then the one that most others
//!   wait for, then the oldest. A ticket waits until its dependencies have landed, and it is not started when one of them stopped.
//! * Tickets whose scopes may meet run one after the other (ORG-063), so they cannot conflict.
//! * A seat has one session at a time. The Department has a share of the sessions, and the pool of the window counts the children of the
//!   chat too. A session takes its seat first, then the share, then the pool, so that no two can wait for each other.
//! * When the run is stopped, each ticket in a lane gets a handoff, and the next run starts from it.

use crate::chart::{Headcount, OrgChart};
use crate::crew::Crew;
use crate::department::LOG;
use crate::drive::{DriveLimits, KILLED, TicketRun};
use crate::handoff::{NewHandoff, write_handoff};
use crate::overlap::scope_overlap;
use crate::session::{SeatRequest, SeatRunner, SeatSession, Stopped};
use crate::types::*;
use anyhow::Result;
use async_trait::async_trait;
use futures::StreamExt;
use futures::future::BoxFuture;
use futures::stream::FuturesUnordered;
use indexmap::{IndexMap, IndexSet};
use knox_tools::subagent::pool::{PriorityGate, WorkKind, WorkRequest};
use knox_types::CancellationToken;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Takes a ticket through its stages.
pub trait Driver: Send + Sync {
    fn drive<'a>(&'a self, crew: &'a Crew, ticket_id: &'a str) -> BoxFuture<'a, TicketRun>;
}

/// The real one: [`Crew::drive`].
impl Driver for DriveLimits {
    fn drive<'a>(&'a self, crew: &'a Crew, ticket_id: &'a str) -> BoxFuture<'a, TicketRun> {
        crew.drive(ticket_id, *self)
    }
}

/// `DispatcherEvent`
#[derive(Clone, Debug)]
pub enum Event {
    Admitted {
        ticket_id: String,
        lane: usize,
    },
    Finished(TicketRun),
    Skipped {
        ticket_id: String,
        reason: String,
    },
    /// It could start, but its scope may meet that of a ticket in a lane. Once for each pair.
    Deferred {
        ticket_id: String,
        behind: String,
        globs: (String, String),
    },
    HandedOver(Handoff),
}

/// How a run works on its tickets.
#[derive(Clone, Default)]
pub struct RunOptions {
    pub limits: DriveLimits,
    /// In place of what the chart says.
    pub headcount: Option<Headcount>,
    /// The pool that the children of the chat use too.
    pub pool: PriorityGate,
    pub on_event: Option<Arc<dyn Fn(&Event) + Send + Sync>>,
    /// In place of the real one, for tests of the order.
    pub driver: Option<Arc<dyn Driver>>,
}

impl RunOptions {
    fn tell(&self, event: Event) {
        if let Some(listener) = &self.on_event {
            listener(&event);
        }
    }
}

/// How the lanes were used.
#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub peak_lanes: usize,
    pub peak_seats: usize,
    /// What each decision took.
    pub ticks: Vec<Duration>,
}

/// `DispatchResult`
#[derive(Clone, Debug, Default)]
pub struct Dispatched {
    pub runs: Vec<TicketRun>,
    /// The tickets that never started, with the reason.
    pub skipped: Vec<(String, String)>,
    pub handoffs: Vec<Handoff>,
    pub stats: Stats,
}

impl Dispatched {
    /// How many tickets are done.
    pub fn finished(&self) -> usize {
        self.runs.iter().filter(|run| run.state == TicketState::Done).count()
    }
}

/// Where a ticket stands among the others; lower goes first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Order {
    rank: i64,
    /// Of what comes after the rank: how many wait for it (negative), its age, its number.
    key: [i64; 3],
}

impl Order {
    pub fn of(ticket: &Ticket, critical: &HashMap<String, i64>) -> Self {
        let waiting = critical.get(&ticket.id).copied().unwrap_or(1);
        Self { rank: ticket.priority as i64, key: [-waiting, ticket.created_at, number_of(&ticket.id)] }
    }
}

fn number_of(ticket_id: &str) -> i64 {
    id_number(ticket_id).unwrap_or(i64::MAX)
}

/// The longest chain of tickets that wait for each one, with itself (`criticalPathLengths`).
pub fn critical_paths<'a>(tickets: impl Iterator<Item = &'a Ticket> + Clone) -> HashMap<String, i64> {
    let mut dependents: HashMap<&str, Vec<&str>> = HashMap::new();
    for ticket in tickets.clone() {
        for dep in &ticket.deps {
            dependents.entry(dep).or_default().push(&ticket.id);
        }
    }
    /// `None` marks a ticket that is being measured: a circle counts nothing.
    fn measure<'a>(id: &'a str, dependents: &HashMap<&str, Vec<&'a str>>, known: &mut HashMap<&'a str, Option<i64>>) -> i64 {
        if let Some(length) = known.get(id) {
            return length.unwrap_or(0);
        }
        known.insert(id, None);
        let longest = dependents.get(id).into_iter().flatten().map(|next| measure(next, dependents, known)).max().unwrap_or(0);
        known.insert(id, Some(longest + 1));
        longest + 1
    }
    let mut known = HashMap::new();
    tickets.map(|ticket| (ticket.id.clone(), measure(&ticket.id, &dependents, &mut known))).collect()
}

/// The seats behind their gates.
struct Gated {
    inner: Arc<dyn SeatRunner>,
    chart: Arc<OrgChart>,
    seats: Mutex<HashMap<String, PriorityGate>>,
    background: PriorityGate,
    share: PriorityGate,
    pool: PriorityGate,
    critical: HashMap<String, i64>,
    cancel: CancellationToken,
    peak: Arc<Mutex<usize>>,
}

#[async_trait]
impl SeatRunner for Gated {
    async fn run(&self, request: SeatRequest) -> Result<SeatSession> {
        let kind = if self.chart.staffed_seat(&request.seat)?.background { WorkKind::Background } else { WorkKind::Seat };
        // What belongs to no ticket is as urgent as the most urgent one.
        let order = request.ticket.as_ref().map(|ticket| Order::of(ticket, &self.critical)).unwrap_or_default();
        let about = request.ticket.as_ref().map_or(request.output.as_str(), |ticket| &ticket.id);
        let key = request.ticket.is_some().then(|| order.key.map(|part| part as f64).to_vec()).unwrap_or_default();
        let work = WorkRequest { kind, rank: order.rank, key, label: format!("{} {about}", request.seat) };
        let seat = self.seats.lock().entry(request.seat.clone()).or_insert_with(|| PriorityGate::new(1)).clone();
        let gates = [Some(&seat), (kind == WorkKind::Background).then_some(&self.background), Some(&self.share), Some(&self.pool)];
        let mut permits = Vec::new();
        for gate in gates.into_iter().flatten() {
            permits.push(gate.acquire(work.clone(), &self.cancel).await.map_err(|_| Stopped)?);
        }
        {
            let mut peak = self.peak.lock();
            *peak = self.share.stats().in_flight.max(*peak);
        }
        self.inner.run(request).await
    }
}

/// The tickets of a run that did not start yet, and what became of the others.
struct Schedule<'a> {
    crew: &'a Crew,
    options: &'a RunOptions,
    tickets: IndexMap<String, Ticket>,
    critical: HashMap<String, i64>,
    pending: IndexSet<String>,
    /// The scopes of the tickets in lanes.
    in_flight: IndexMap<String, Vec<String>>,
    finished: HashMap<String, TicketState>,
    deferred: IndexSet<(String, String)>,
    skipped: IndexMap<String, String>,
}

impl Schedule<'_> {
    /// The state of a dependency; `None` while it is in a lane. Only a ticket of another run is read from the store.
    fn state_of(&self, id: &str) -> Result<Option<TicketState>> {
        if self.in_flight.contains_key(id) {
            return Ok(None);
        }
        let known = self.finished.get(id).copied().or_else(|| self.tickets.get(id).map(|ticket| ticket.state));
        match known {
            Some(state) => Ok(Some(state)),
            None => Ok(self.crew.store.get::<Ticket>(id)?.map(|ticket| ticket.state)),
        }
    }

    /// Why a ticket can never start in this run, or whether it can start now.
    fn verdict(&self, ticket: &Ticket) -> Result<Result<bool, String>> {
        for dep in &ticket.deps {
            let state = self.state_of(dep)?;
            if state.is_some_and(TicketState::is_landed) {
                continue;
            }
            if self.skipped.contains_key(dep) {
                return Ok(Err(format!("dependency {dep} was not started")));
            }
            return Ok(match state {
                Some(state @ (TicketState::Cancelled | TicketState::Escalated | TicketState::Blocked)) if !self.pending.contains(dep) => {
                    Err(format!("dependency {dep} is {state}"))
                }
                _ => Ok(false),
            });
        }
        Ok(Ok(true))
    }

    /// The tickets that can start now, in their order. Those behind a ticket that stopped are skipped.
    fn admissible(&mut self) -> Result<Vec<String>> {
        loop {
            let (mut ready, mut lost) = (Vec::new(), Vec::new());
            for id in &self.pending {
                match self.verdict(&self.tickets[id])? {
                    Ok(true) => ready.push(id.clone()),
                    Ok(false) => {}
                    Err(reason) => lost.push((id.clone(), reason)),
                }
            }
            if lost.is_empty() {
                ready.sort_by_key(|id| Order::of(&self.tickets[id], &self.critical));
                return Ok(ready);
            }
            for (ticket_id, reason) in lost {
                self.pending.shift_remove(&ticket_id);
                self.skipped.insert(ticket_id.clone(), reason.clone());
                self.options.tell(Event::Skipped { ticket_id, reason });
            }
        }
    }

    /// The tickets that get a lane now.
    fn admit(&mut self, max_lanes: usize) -> Result<Vec<String>> {
        let mut admitted = Vec::new();
        for id in self.admissible()? {
            if self.in_flight.len() >= max_lanes || self.crew.cancel.is_cancelled() {
                break;
            }
            let scope = &self.tickets[&id].scope;
            let meets = |(other, theirs): (&String, &Vec<String>)| {
                let (a, b) = scope_overlap(scope, theirs)?;
                Some((other.clone(), (a.to_string(), b.to_string())))
            };
            if let Some((behind, globs)) = self.in_flight.iter().find_map(meets) {
                if self.deferred.insert((id.clone(), behind.clone())) {
                    self.options.tell(Event::Deferred { ticket_id: id, behind, globs });
                }
                continue;
            }
            self.pending.shift_remove(&id);
            self.in_flight.insert(id.clone(), scope.clone());
            self.options.tell(Event::Admitted { ticket_id: id.clone(), lane: self.in_flight.len() });
            admitted.push(id);
        }
        Ok(admitted)
    }
}

impl Crew {
    /// Drives tickets until each is done or stopped (`dispatchTickets`).
    pub async fn dispatch(&self, ticket_ids: &[String], options: &RunOptions) -> Result<Dispatched> {
        let headcount = options.headcount.unwrap_or(self.chart.headcount);
        let mut tickets = IndexMap::new();
        for id in ticket_ids {
            tickets.extend(self.store.get::<Ticket>(id)?.map(|ticket| (id.clone(), ticket)));
        }
        let critical = critical_paths(tickets.values());
        let peak = Arc::new(Mutex::new(0));
        let seats = Gated {
            inner: self.seats.clone(),
            chart: self.chart.clone(),
            seats: Mutex::default(),
            background: PriorityGate::new(headcount.background),
            share: PriorityGate::new(headcount.seats_in_flight),
            pool: options.pool.clone(),
            critical: critical.clone(),
            cancel: self.cancel.clone(),
            peak: peak.clone(),
        };
        let gated = Crew { seats: Arc::new(seats), ..self.clone() };
        let driver = options.driver.clone().unwrap_or_else(|| Arc::new(options.limits));
        let mut schedule = Schedule {
            crew: self,
            options,
            critical,
            pending: tickets.keys().cloned().collect(),
            tickets,
            in_flight: IndexMap::new(),
            finished: HashMap::new(),
            deferred: IndexSet::new(),
            skipped: IndexMap::new(),
        };
        let mut result = Dispatched::default();
        let mut lanes = FuturesUnordered::new();
        loop {
            if !self.cancel.is_cancelled() {
                let started = Instant::now();
                let admitted = match schedule.admit(headcount.worktrees.max(1)) {
                    Err(error) if lanes.is_empty() => return Err(error),
                    // The lanes that are open still come to their end.
                    admitted => admitted.unwrap_or_else(|error| {
                        LOG.warn(format_args!("no ticket gets a lane: {error:#}"));
                        Vec::new()
                    }),
                };
                for id in admitted {
                    let (driver, gated) = (&driver, &gated);
                    lanes.push(async move { driver.drive(gated, &id).await });
                }
                result.stats.ticks.push(started.elapsed());
                result.stats.peak_lanes = result.stats.peak_lanes.max(lanes.len());
            }
            let Some(run) = lanes.next().await else { break };
            schedule.in_flight.shift_remove(&run.id);
            schedule.finished.insert(run.id.clone(), run.state);
            options.tell(Event::Finished(run.clone()));
            if run.is_killed()
                && let Some(handoff) = self.hand_over(&run)
            {
                options.tell(Event::HandedOver(handoff.clone()));
                result.handoffs.push(handoff);
            }
            result.runs.push(run);
        }
        let left = if self.cancel.is_cancelled() { KILLED } else { "dependencies never landed" };
        result.skipped = schedule.skipped.into_iter().chain(schedule.pending.into_iter().map(|id| (id, left.into()))).collect();
        result.stats.peak_seats = *peak.lock();
        result.runs.sort_by_key(|run| number_of(&run.id));
        result.handoffs.sort_by_key(|handoff| number_of(&handoff.ticket_id));
        Ok(result)
    }

    /// Writes down where a ticket stands whose run was stopped.
    fn hand_over(&self, run: &TicketRun) -> Option<Handoff> {
        let progress = run.stages.last().map(|stage| format!("was in the {stage} stage when the run was killed"));
        let handoff = NewHandoff { stages: &run.stages, last_progress: progress.as_deref(), ..NewHandoff::new(&run.id, HandoffReason::Killed) };
        write_handoff(self, &handoff).unwrap_or_else(|error| {
            LOG.warn(format_args!("{} has no handoff: {error:#}", run.id));
            None
        })
    }
}

#[cfg(test)]
mod tests;
