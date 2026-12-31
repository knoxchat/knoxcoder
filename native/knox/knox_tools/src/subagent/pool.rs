// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! One budget for all agents of a window (ORG-060; `workPool.ts`, `scheduler.ts`).
//!
//! Children of a chat, the seats of the Department and background runs take their permits from one [`PriorityGate`] of eight. How many
//! children a call runs at once (three by default) and how many seats the Department fills are shares inside it, so together they are
//! never more than eight.
//!
//! The order is fixed: the rank, lower first, then a key, then who came first. So that no request waits for ever behind a stream of
//! better ones, each few permits that go past it make its rank one better. That counts permits, not time, so tests and the bench give
//! the same order each time.
//!
//! Nobody waits while holding a permit, so there is no deadlock: only agents that start no others hold one. Children cannot start
//! children, and seats cannot call `builtin_task`.

use futures::StreamExt;
use futures::stream;
use knox_types::CancellationToken;
use std::cmp::Ordering;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tokio::sync::oneshot;

/// The most children of one call of `builtin_task`.
pub const MAX_FANOUT: usize = 8;
/// The most agents at once.
pub const MAX_CONCURRENCY: usize = 8;
const DEFAULT_CONCURRENCY: usize = 3;
pub const MAX_BACKGROUND: usize = 2;
const AGING_GRANTS: usize = 4;
/// The user waits for a turn of the chat: it goes before every ticket of the Department.
pub const RANK_INTERACTIVE: i64 = -1;

/// Children of one call that run at once: what the call asks for, else `KNOX_SUBAGENT_CONCURRENCY`, else three.
pub fn concurrency(asked: Option<f64>) -> usize {
    let from_env = || std::env::var("KNOX_SUBAGENT_CONCURRENCY").ok()?.trim().parse().ok();
    let count = [asked, from_env()].into_iter().flatten().find(|count: &f64| *count >= 1.0 && count.is_finite());
    count.map_or(DEFAULT_CONCURRENCY, |count| (count as usize).min(MAX_CONCURRENCY))
}

/// Runs `work` on the items, at most `limit` at once. The results are in the order of the items.
pub async fn run_bounded<T, R, F: Future<Output = R>>(items: impl IntoIterator<Item = T>, limit: usize, work: impl Fn(T) -> F) -> Vec<R> {
    let numbered = items.into_iter().enumerate().map(|(index, item)| {
        let work = work(item);
        async move { (index, work.await) }
    });
    let mut results: Vec<(usize, R)> = stream::iter(numbered).buffer_unordered(limit.max(1)).collect().await;
    results.sort_by_key(|(index, _)| *index);
    results.into_iter().map(|(_, result)| result).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkKind {
    Seat,
    Task,
    Explore,
    Background,
}

#[derive(Clone, Debug)]
pub struct WorkRequest {
    pub kind: WorkKind,
    /// Lower runs first; [`RANK_INTERACTIVE`] for the chat.
    pub rank: i64,
    /// Decides inside a rank, such as the critical path and the age of a ticket. Lower first; what is missing is 0.
    pub key: Vec<f64>,
    pub label: String,
}

impl WorkRequest {
    pub fn new(kind: WorkKind, rank: i64, label: impl Into<String>) -> Self {
        Self { kind, rank, key: Vec::new(), label: label.into() }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GateStats {
    pub capacity: usize,
    pub in_flight: usize,
    pub waiting: usize,
    pub seats: usize,
    pub tasks: usize,
    pub explores: usize,
    pub background: usize,
    /// Permits given so far.
    pub granted: usize,
}

impl GateStats {
    fn of(&mut self, kind: WorkKind) -> &mut usize {
        match kind {
            WorkKind::Seat => &mut self.seats,
            WorkKind::Task => &mut self.tasks,
            WorkKind::Explore => &mut self.explores,
            WorkKind::Background => &mut self.background,
        }
    }
}

/// The work was stopped while it waited.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stopped {
    label: String,
}

impl fmt::Display for Stopped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.label.is_empty() {
            write!(f, "{}: ", self.label)?;
        }
        f.write_str("stopped before it started")
    }
}

impl std::error::Error for Stopped {}

struct Waiter {
    request: WorkRequest,
    number: u64,
    /// Permits that went past it.
    passed: usize,
    grant: oneshot::Sender<Permit>,
}

struct State {
    stats: GateStats,
    background_cap: usize,
    aging_grants: usize,
    waiters: Vec<Waiter>,
    requests: u64,
}

impl State {
    fn effective_rank(&self, waiter: &Waiter) -> i64 {
        waiter.request.rank - i64::try_from(waiter.passed / self.aging_grants).unwrap_or(i64::MAX)
    }

    fn order(&self, a: &Waiter, b: &Waiter) -> Ordering {
        let part = |waiter: &Waiter, index| waiter.request.key.get(index).copied().unwrap_or(0.0);
        let keys = || {
            let length = a.request.key.len().max(b.request.key.len());
            (0..length).map(|index| part(a, index).total_cmp(&part(b, index))).find(|order| order.is_ne()).unwrap_or(Ordering::Equal)
        };
        self.effective_rank(a).cmp(&self.effective_rank(b)).then_with(keys).then(a.number.cmp(&b.number))
    }

    /// Takes the next waiter that may run off the queue.
    fn next(&mut self) -> Option<Waiter> {
        if self.stats.in_flight >= self.stats.capacity {
            return None;
        }
        let has_room = self.stats.background < self.background_cap;
        let ready = self.waiters.iter().enumerate().filter(|(_, waiter)| waiter.request.kind != WorkKind::Background || has_room);
        let (index, _) = ready.min_by(|(_, a), (_, b)| self.order(a, b))?;
        let next = self.waiters.remove(index);
        self.waiters.iter_mut().for_each(|waiter| waiter.passed += 1);
        self.stats.in_flight += 1;
        self.stats.granted += 1;
        *self.stats.of(next.request.kind) += 1;
        Some(next)
    }
}

/// Gives permits in the order of their requests' ranks. Clones share the permits.
#[derive(Clone)]
pub struct PriorityGate(Arc<Mutex<State>>);

impl Default for PriorityGate {
    /// The pool of a window.
    fn default() -> Self {
        Self::new(MAX_CONCURRENCY)
    }
}

impl PriorityGate {
    pub fn new(capacity: usize) -> Self {
        Self::with_limits(capacity, MAX_BACKGROUND, AGING_GRANTS)
    }

    /// `background_cap`: the most background runs. `aging_grants`: how many permits make a waiter's rank one better.
    pub fn with_limits(capacity: usize, background_cap: usize, aging_grants: usize) -> Self {
        Self(Arc::new(Mutex::new(State {
            stats: GateStats { capacity: capacity.max(1), ..GateStats::default() },
            background_cap,
            aging_grants: aging_grants.max(1),
            waiters: Vec::new(),
            requests: 0,
        })))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set_capacity(&self, capacity: usize) {
        self.state().stats.capacity = capacity.max(1);
        self.pump();
    }

    pub fn stats(&self) -> GateStats {
        let state = self.state();
        GateStats { waiting: state.waiters.len(), ..state.stats }
    }

    /// Waits for a permit, which ends when it is dropped. Dropping the future leaves the queue.
    pub async fn acquire(&self, request: WorkRequest, cancel: &CancellationToken) -> Result<Permit, Stopped> {
        let stopped = Stopped { label: request.label.clone() };
        if cancel.is_cancelled() {
            return Err(stopped);
        }
        let (grant, granted) = oneshot::channel();
        let place = {
            let mut state = self.state();
            state.requests += 1;
            let number = state.requests;
            state.waiters.push(Waiter { request, number, passed: 0, grant });
            Place { gate: self, number }
        };
        self.pump();
        let permit = tokio::select! {
            biased;
            permit = granted => permit.map_err(|_| stopped),
            () = cancel.cancelled() => Err(stopped),
        };
        drop(place);
        permit
    }

    fn pump(&self) {
        loop {
            let Some(next) = self.state().next() else { return };
            let permit = Permit { gate: self.clone(), kind: next.request.kind };
            // Nobody waits any more: the permit comes back, and the next one gets it.
            drop(next.grant.send(permit));
        }
    }
}

/// A place in the queue, which is given up when the wait ends.
struct Place<'a> {
    gate: &'a PriorityGate,
    number: u64,
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        self.gate.state().waiters.retain(|waiter| waiter.number != self.number);
    }
}

/// The right to run one agent.
#[must_use = "dropping it gives the permit back"]
pub struct Permit {
    gate: PriorityGate,
    kind: WorkKind,
}

impl Drop for Permit {
    fn drop(&mut self) {
        {
            let mut state = self.gate.state();
            state.stats.in_flight -= 1;
            *state.stats.of(self.kind) -= 1;
        }
        self.gate.pump();
    }
}

#[cfg(test)]
mod tests;
