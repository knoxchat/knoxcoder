// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the running half gives to the planning half: sessions of seats, and runs of epics.
//!
//! A session gives a proposal ([`SeatOutput`]), which code checks and records (contract I-2). A session that fails or gives nothing
//! usable is an error, and each caller says what happens then without it.

use crate::outputs::{OutputKind, SeatOutput};
use crate::trees::TicketTree;
use crate::types::{Handoff, Rfc, Ticket};
use anyhow::Result;
use async_trait::async_trait;

/// A titled part of a prompt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    pub title: String,
    pub body: String,
}

impl Section {
    pub fn new(title: impl Into<String>, body: impl Into<String>) -> Self {
        Self { title: title.into(), body: body.into() }
    }
}

/// What a seat is asked to do (`SeatRunRequest`).
#[derive(Clone, Debug)]
pub struct SeatRequest {
    pub seat: String,
    pub task: String,
    pub output: OutputKind,
    pub ticket: Option<Ticket>,
    /// The checkout of the ticket, which is all that the seat may write. Without one it only reads.
    pub tree: Option<TicketTree>,
    pub sections: Vec<Section>,
    pub adrs: Vec<Rfc>,
    /// `None` takes the one that is meant for the seat ([`crate::handoff::carried_handoff`]).
    pub handoff: Option<Handoff>,
    /// `None` recalls what fits the ticket or `memory_query` ([`crate::memory::section_for`]).
    pub memory: Option<String>,
    pub memory_query: Option<String>,
    pub epic_id: Option<String>,
    pub max_steps: Option<u32>,
}

impl SeatRequest {
    pub fn new(seat: impl Into<String>, output: OutputKind, task: impl Into<String>) -> Self {
        Self {
            seat: seat.into(),
            task: task.into(),
            output,
            ticket: None,
            tree: None,
            sections: Vec::new(),
            adrs: Vec::new(),
            handoff: None,
            memory: None,
            memory_query: None,
            epic_id: None,
            max_steps: None,
        }
    }
}

/// A session that ended with an output of the kind that was asked for.
#[derive(Clone, Debug, PartialEq)]
pub struct SeatSession {
    pub output: SeatOutput,
    /// Its row in the ledger.
    pub ledger_id: Option<String>,
}

/// The error of a session that ended because the run was stopped. It says nothing about the work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stopped;

impl std::fmt::Display for Stopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the department run was stopped")
    }
}

impl std::error::Error for Stopped {}

/// A session that ended without something usable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failed {
    pub reason: String,
    /// Its row in the ledger.
    pub ledger_id: Option<String>,
}

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.reason)
    }
}

impl std::error::Error for Failed {}

/// Runs a session to its end. Its error is a [`Stopped`] when it was interrupted; for any other one the caller goes on without an output.
#[async_trait]
pub trait SeatRunner: Send + Sync {
    async fn run(&self, request: SeatRequest) -> Result<SeatSession>;
}

/// How a run that began with a request ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EpicRun {
    /// The request was so small that no epic was made.
    FastPath,
    Epic,
}

/// Notes the id of an epic that begins.
pub type OnEpic<'a> = dyn FnMut(&str) -> Result<()> + Send + 'a;

#[async_trait]
pub trait EpicRunner: Send + Sync {
    /// Drives the tickets of an open epic as far as they go.
    async fn continue_epic(&self, epic_id: &str) -> Result<()>;
    /// Plans and drives an epic for a request of at least risk L1. `on_epic` gets its id before anything is planned; when that fails,
    /// the run must stop.
    async fn run_epic(&self, request: &str, on_epic: &mut OnEpic<'_>) -> Result<EpicRun>;
}
