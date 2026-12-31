// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Another seat reviews the change (`stages/review.ts`, ORG-027). Code chooses who ([`crate::department::Office::choose_reviewer`]), and
//! never the author. The verdict is about the head that the session started with: when that moved meanwhile, there is none.

use super::{command_of, patch_section};
use crate::crew::Lane;
use crate::human_seats::request_review;
use crate::outputs::ReviewDraft;
use crate::session::Section;
use crate::store::By;
use crate::types::*;
use crate::workflow::current_change_request;
use anyhow::Result;
use knox_util::js;
use std::collections::HashSet;

const MAX_DIFF: usize = 20_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WhoReviews {
    /// A model.
    Agent(String),
    /// ORG-145: a person holds the seat. The ticket waits for them.
    Person(String),
}

/// What a review came to (`ReviewStageResult`).
#[derive(Clone, Debug)]
pub struct Reviewed {
    pub ticket: Ticket,
    pub reviewer: Option<WhoReviews>,
    pub review_id: Option<String>,
    /// Why the review decided nothing.
    pub problem: Option<String>,
}

impl Lane<'_> {
    pub async fn review(&self, ticket_id: &str) -> Result<Reviewed> {
        let ticket = self.ticket_in(ticket_id, &[TicketState::InReview])?;
        let undecided = |reviewer: Option<&str>, problem: String| {
            Ok(Reviewed { ticket: ticket.clone(), reviewer: reviewer.map(|seat| WhoReviews::Agent(seat.into())), review_id: None, problem: Some(problem) })
        };
        let Some(change) = current_change_request(&self.store, ticket_id)? else { return undecided(None, "no change request to review".into()) };
        let Some(seat) = self.choose_reviewer(&ticket, &change)? else {
            return undecided(None, "no eligible reviewer (owner is the author); escalate".into());
        };
        if seat.is_human() {
            request_review(self, &ticket, &change, seat)?;
            return Ok(Reviewed { ticket, reviewer: Some(WhoReviews::Person(seat.id().into())), review_id: None, problem: None });
        }
        let reviewer = seat.id();
        let Some(patch) = change.read_patch() else {
            return undecided(None, format!("{} patch is missing or does not match its hash", change.id));
        };
        let tree = self.ports.trees.open(&ticket).await?;
        let mut sections = vec![patch_section(&change, &patch, MAX_DIFF)];
        sections.extend(self.since_last_review(ticket_id, &change).await?);
        sections.push(Section::new("Ownership", self.owners_of(&change)));
        let oracles = change.oracles.iter().map(|oracle| format!("{} {}{}", oracle.kind, if oracle.passed { "pass" } else { "fail" }, command_of(oracle)));
        let oracles: Vec<String> = oracles.collect();
        sections.push(Section::new("Oracle on the worktree", if oracles.is_empty() { "(none)".into() } else { oracles.join("\n") }));
        let task = format!(
            "Review {} for {ticket_id}. The worktree holds the change; read the files you need. Approve only if no blocker or major finding remains.",
            change.id
        );
        let rfcs = self.linked_rfcs(&ticket)?;
        let asked = self.crew.ask::<ReviewDraft>(reviewer, task, |request| {
            (request.ticket, request.tree) = (Some(ticket.clone()), Some(tree));
            (request.adrs, request.sections) = (rfcs, sections);
        });
        let draft = match asked.await? {
            Ok(answer) => answer.draft,
            Err(error) => return undecided(Some(reviewer), format!("review session failed: {error:#}")),
        };
        if self.has_moved(&change)? {
            return undecided(Some(reviewer), "the diff changed during review; review discarded".into());
        }
        let review = Review {
            schema_version: SCHEMA_VERSION,
            id: self.store.next_id(RowKind::Review)?,
            change_request_id: change.id.clone(),
            diff_hash: change.head_diff_hash.clone(),
            reviewer: reviewer.into(),
            verdict: draft.verdict,
            findings: draft.findings,
            created_at: self.store.now(),
        };
        let review = self.store.put(&review, By::because(reviewer, &format!("review {}", draft.verdict)))?;
        let (state, to) = match draft.verdict {
            ReviewVerdict::Approve => (ChangeRequestState::Approved, TicketState::Approved),
            ReviewVerdict::RequestChanges => (ChangeRequestState::ChangesRequested, TicketState::ChangesRequested),
            ReviewVerdict::Comment => {
                let problem = "the reviewer commented without a verdict".to_string();
                return Ok(Reviewed { review_id: Some(review.id), ..undecided(Some(reviewer), problem)? });
            }
        };
        self.set_change_state(&change, state, reviewer)?;
        let ticket = self.advance(ticket_id, to, &self.actor(reviewer)?)?;
        Ok(Reviewed { ticket, reviewer: Some(WhoReviews::Agent(reviewer.into())), review_id: Some(review.id), problem: None })
    }

    /// Whether the change request has another head than this copy of it.
    pub(super) fn has_moved(&self, change: &ChangeRequest) -> Result<bool> {
        let now = current_change_request(&self.store, &change.ticket_id)?;
        Ok(now.is_some_and(|now| now.head_diff_hash != change.head_diff_hash))
    }

    fn owners_of(&self, change: &ChangeRequest) -> String {
        let owner_of = |path: &String| {
            let owner = self.env.ownership().owner_of(path);
            let Some(seat) = &owner.seat else { return format!("{path}: unowned") };
            let matched = owner.matched.as_ref().map(|matched| format!(", {matched}")).unwrap_or_default();
            format!("{path}: {seat} ({}{matched})", owner.source)
        };
        change.diffstat.keys().map(owner_of).collect::<Vec<_>>().join("\n")
    }

    /// ORG-193: what is new since the last head of this change request that anybody reviewed.
    async fn since_last_review(&self, ticket_id: &str, change: &ChangeRequest) -> Result<Option<Section>> {
        let (Some(rounds), Some(round)) = (&self.rounds, change.round) else { return Ok(None) };
        let reviews = self.store.all::<Review>()?.into_iter().filter(|review| review.change_request_id == change.id);
        let reviewed: HashSet<String> = reviews.map(|review| review.diff_hash).collect();
        let before = rounds.list(ticket_id).into_iter().rfind(|earlier| earlier.n < round && reviewed.contains(&earlier.diff_hash));
        let Some(before) = before else { return Ok(None) };
        let Some(diff) = rounds.diff(ticket_id, before.n, round).await else { return Ok(None) };
        let body = match js::len(&diff) {
            0 => "(no difference)".into(),
            length if length > MAX_DIFF => format!("{}\n… [cut]", js::truncate(&diff, MAX_DIFF)),
            _ => diff,
        };
        Ok(Some(Section::new(format!("Since the last review (round {} to {round})", before.n), body)))
    }
}
