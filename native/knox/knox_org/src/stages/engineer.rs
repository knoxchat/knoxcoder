// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! An engineer implements a ticket in its checkout (`stages/engineer.ts`, ORG-026). Code verifies the checkout, writes the change request
//! and asks for the review. With a red check the next session of the engineer gets its output, up to a number of sessions.

use crate::budget::enforce_epic_budget;
use crate::changes::{CapturedChange, NewHead};
use crate::crew::{Answer, Lane};
use crate::department::LOG;
use crate::outputs::ChangeSummary;
use crate::ports::{VerifyPurpose, Writes};
use crate::queue::rebase::rebase;
use crate::recipes::{Playbook, playbook_for, short};
use crate::replay::Replay;
use crate::scope_changes;
use crate::session::{Failed, Section};
use crate::trees::TicketTree;
use crate::types::*;
use crate::workflow::{OrgActor, current_change_request};
use anyhow::Result;
use knox_util::js;

const MAX_SESSIONS: usize = 2;

const NO_GIT: &str =
    "It has no git repository, so git commands do not work here. Your change is every file that differs from how you found it; nothing needs to be committed.";

/// What the work of an engineer came to (`EngineerStageResult`).
#[derive(Clone, Debug)]
pub struct Engineered {
    pub ticket: Ticket,
    pub sessions: usize,
    /// The recipe that the first session started from, or whose bytes were taken (ORG-083, ORG-187).
    pub recipe_id: Option<String>,
    pub change_id: Option<String>,
    /// Of the last red check.
    pub output: Option<String>,
    /// Why the change is not in review.
    pub problem: Option<String>,
}

/// The work on one ticket.
struct Work<'a> {
    lane: &'a Lane<'a>,
    seat: String,
    actor: OrgActor,
    ticket: Ticket,
    tree: TicketTree,
    rfcs: Vec<Rfc>,
    playbook: Option<Playbook>,
    /// What the driver tells: contracts, and why the change came back.
    extra: &'a [Section],
    sessions: usize,
    max_sessions: usize,
    has_extra_session: bool,
    reds: usize,
    /// Of the last check, when it was red.
    red: Option<String>,
    /// What was decided about the scope after the last session.
    scope: Option<Section>,
    failed_attempt: Option<Section>,
    attempt: Option<i64>,
    change_id: Option<String>,
}

impl Lane<'_> {
    pub async fn engineer(&self, ticket_id: &str, extra: &[Section]) -> Result<Engineered> {
        let mut ticket = self.ticket_in(ticket_id, &[TicketState::Ready, TicketState::ChangesRequested, TicketState::InProgress])?;
        let Some(seat) = ticket.assignee.clone() else {
            let problem = Some(format!("{ticket_id} has no assignee"));
            return Ok(Engineered { ticket, sessions: 0, recipe_id: None, change_id: None, output: None, problem });
        };
        let actor = self.actor(&seat)?;
        if ticket.state != TicketState::InProgress {
            ticket = self.advance(ticket_id, TicketState::InProgress, &actor)?;
        }
        let mut tree = self.ports.trees.open(&ticket).await?;
        if !tree.reused {
            // ORG-193: the checkout was lost, and its last round is kept.
            match self.last_round(&ticket, &tree).await {
                Ok(restored) => tree = restored.unwrap_or(tree),
                Err(error) => LOG.warn(format_args!("{ticket_id}: last round not restored ({error:#})")),
            }
        }
        let rfcs = self.linked_rfcs(&ticket)?;
        let is_fresh = current_change_request(&self.store, ticket_id)?.is_none();
        let playbook = if is_fresh { playbook_for(self.recipes.as_deref(), &ticket) } else { None };
        let mut work = Work {
            lane: self,
            seat,
            actor,
            ticket,
            tree,
            rfcs,
            playbook,
            extra,
            sessions: 0,
            max_sessions: MAX_SESSIONS,
            has_extra_session: false,
            reds: 0,
            red: None,
            scope: None,
            failed_attempt: None,
            attempt: None,
            change_id: None,
        };
        if work.replay().await? {
            return Ok(work.result(None));
        }
        work.run().await
    }

    /// Puts the last round of the open change request on a checkout that had to be made again.
    async fn last_round(&self, ticket: &Ticket, tree: &TicketTree) -> Result<Option<TicketTree>> {
        let Some(rounds) = &self.rounds else { return Ok(None) };
        let Some(change) = current_change_request(&self.store, &ticket.id)? else { return Ok(None) };
        let Some(last) = rounds.list(&ticket.id).pop().filter(|last| last.cr_id == change.id && change.state != ChangeRequestState::Landed) else {
            return Ok(None);
        };
        let Some(versions) = rounds.versions(&ticket.id, last.n).await else { return Ok(None) };
        let paths: Vec<String> = versions.keys().cloned().collect();
        let current = self.ports.trees.versions(tree, &paths).await?;
        let rebased = rebase(&versions, current.into_iter().map(|(path, version)| (path, version.base)).collect());
        if !rebased.conflicts.is_empty() {
            let paths: Vec<&str> = rebased.conflicts.iter().map(|conflict| conflict.path.as_str()).collect();
            LOG.info(format_args!("{}: round {} no longer fits the tree ({})", ticket.id, last.n, paths.join(", ")));
            return Ok(None);
        }
        let back = self.ports.trees.rebase(tree, &rebased.writes(&versions)).await?;
        LOG.info(format_args!("{}: restored round {} on a new checkout", ticket.id, last.n));
        Ok(Some(back))
    }
}

impl Work<'_> {
    fn result(self, problem: Option<String>) -> Engineered {
        let recipe_id = self.playbook.map(|playbook| playbook.matched.recipe.id);
        Engineered { ticket: self.ticket, sessions: self.sessions, recipe_id, change_id: self.change_id, output: self.red, problem }
    }

    /// Asks for the review of the change that the check passed.
    fn hand_in(&mut self, reason: &str) -> Result<()> {
        self.ticket = self.lane.step(&self.ticket.id, TicketState::InReview, &self.actor, reason)?;
        Ok(())
    }

    fn new_head<'a>(&'a self, change: &'a CapturedChange, oracle: Option<SoulOracle>) -> NewHead<'a> {
        NewHead { ticket: &self.ticket, author: &self.seat, tree: &self.tree, change, oracle, actor: &self.seat, recipe_id: None, attempt: self.attempt }
    }

    /// ORG-187: the same request, verified before, starts from its verified bytes. True when the ticket is in review.
    async fn replay(&mut self) -> Result<bool> {
        let (Some(playbook), id) = (&self.playbook, &self.ticket.id) else { return Ok(false) };
        LOG.info(format_args!("{id}: playbook from recipe {} (score {})", short(&playbook.matched.recipe.id), playbook.matched.score));
        if !self.lane.crew.recipe_replay {
            return Ok(false);
        }
        match self.lane.replay(&self.ticket, &self.tree, &playbook.matched).await? {
            Replay::Applied { recipe_id, change, verify } => {
                let head = NewHead { recipe_id: Some(recipe_id.clone()), ..self.new_head(&change, verify.oracle) };
                let saved = self.lane.put_head(head).await?;
                self.hand_in(&format!("{} ready for review (replayed from recipe {})", saved.id, short(&recipe_id)))?;
                self.change_id = Some(saved.id);
                return Ok(true);
            }
            Replay::Skipped(reason) => LOG.info(format_args!("{id}: recipe replay skipped ({reason})")),
            Replay::Discarded { reason, tree } => {
                LOG.info(format_args!("{id}: recipe replay discarded ({reason})"));
                self.tree = tree;
            }
        }
        Ok(false)
    }

    async fn run(mut self) -> Result<Engineered> {
        while self.sessions < self.max_sessions || self.start_over().await? {
            self.sessions += 1;
            let session = self.session().await?;
            let (ledger_id, failure) = match session {
                Ok(answer) => (answer.ledger_id, None),
                Err(error) => {
                    let row = error.downcast_ref::<Failed>().and_then(|failed| failed.ledger_id.clone());
                    (row, Some(format!("engineer session failed: {error:#}")))
                }
            };
            let trees = &self.lane.ports.trees;
            let change = trees.capture(&self.tree).await?;
            if change.files.is_empty() {
                self.lane.set_ledger_oracle(ledger_id.as_deref(), None)?;
                self.red = None;
                match failure {
                    Some(_) => return Ok(self.result(failure)),
                    None => continue,
                }
            }
            let verified = self.lane.ports.verifier.verify(&self.tree.target(VerifyPurpose::Worktree)).await?;
            // A check that was cut off by the end of the run says nothing about the change.
            self.lane.crew.check_running()?;
            self.lane.set_ledger_oracle(ledger_id.as_deref(), verified.oracle.as_ref())?;
            let saved = self.lane.put_head(self.new_head(&change, verified.oracle.clone())).await?;
            self.change_id = Some(saved.id.clone());
            match verified.oracle {
                Some(oracle) if oracle.passed => {
                    self.hand_in(&format!("{} ready for review", saved.id))?;
                    self.red = None;
                    return Ok(self.result(None));
                }
                Some(_) => {
                    self.reds += 1;
                    self.red = Some(format!("{}\n{}", verified.command.as_deref().unwrap_or("(no command)"), verified.output));
                    LOG.info(format_args!("{}: verify red after session {}", self.ticket.id, self.sessions));
                }
                None => {
                    // Nothing that an engineer writes makes the command run.
                    let first = verified.output.split('\n').next().unwrap_or_default();
                    let problem = format!("the worktree could not be verified: {}", js::truncate(first, 300));
                    self.red = Some(verified.output.clone());
                    return Ok(self.result(Some(problem)));
                }
            }
        }
        let problem = if self.red.is_some() { "the worktree did not verify green" } else { "the engineer made no changes" };
        Ok(self.result(Some(problem.into())))
    }

    /// One session of the engineer, and what is decided about the paths that they asked for.
    async fn session(&mut self) -> Result<Result<Answer<ChangeSummary>>> {
        let lane = self.lane;
        let change = current_change_request(&lane.store, &self.ticket.id)?;
        let refusal = change.as_ref().map(|change| lane.last_refusal(change)).transpose()?.flatten();
        let handoff = lane.latest_handoff(&self.ticket.id)?;
        let mut sections = Vec::new();
        sections
            .extend(refusal.as_ref().filter(|refusal| change.as_ref().is_some_and(|change| change.head_diff_hash == refusal.diff_hash)).map(Review::section));
        sections.extend(self.red.as_ref().map(|output| Section::new("Last verify run (red)", output)));
        sections.extend(self.failed_attempt.clone());
        sections.extend(self.scope.clone());
        sections.extend(self.playbook.as_ref().filter(|_| self.sessions == 1).map(|playbook| playbook.section.clone()));
        sections.extend(self.tree.warning.as_ref().map(|warning| Section::new("Worktree note", warning)));
        // ORG-191: so that nobody spends steps on commands that cannot work here.
        sections.extend((self.tree.source == Some(TreeSource::Checkpoint)).then(|| Section::new("This checkout", NO_GIT)));
        sections.extend_from_slice(self.extra);
        let id = &self.ticket.id;
        let task = match refusal {
            Some(_) => format!("Address the review findings on {id}, then re-run the tests. Finish with your result."),
            None => format!("Implement {id} in this worktree until every acceptance criterion holds, with tests. Finish with your result."),
        };
        let asked = lane.crew.ask::<ChangeSummary>(&self.seat, task, |request| {
            request.ticket = Some(self.ticket.clone());
            request.tree = Some(self.tree.clone());
            request.adrs.clone_from(&self.rfcs);
            request.handoff = handoff;
            request.sections = sections;
        });
        let answer = asked.await?;
        if let Ok(Answer { draft, .. }) = &answer
            && !draft.scope_requests.is_empty()
        {
            let notes = draft.notes.join("\n");
            let reason = if notes.is_empty() { &draft.summary } else { &notes };
            scope_changes::file(lane, &self.ticket, &self.seat, &draft.scope_requests, reason)?;
        }
        // ORG-065: code and a manager decide now, before the work is judged.
        let decided = scope_changes::resolve(lane, Some(&*lane.crew.seats), &self.ticket.id).await?;
        self.ticket = decided.ticket;
        self.scope = decided.section;
        if !decided.approved.is_empty() && !self.has_extra_session {
            // The engineer could not write there yet.
            self.has_extra_session = true;
            self.max_sessions += 1;
        }
        Ok(answer)
    }

    /// ORG-196: a risky ticket that was red twice starts once more from a clean checkout, and not on top of a bad try. The check decides:
    /// only a green one is reviewed. It is paid from the budget of the ticket.
    async fn start_over(&mut self) -> Result<bool> {
        let lane = self.lane;
        let Some(red) = self.red.clone().filter(|_| self.reds >= 2 && self.attempt.is_none() && self.ticket.risk >= RiskLevel::L2) else {
            return Ok(false);
        };
        let change = current_change_request(&lane.store, &self.ticket.id)?;
        if let Some(change) = &change
            && (change.attempt.is_some() || lane.last_refusal(change)?.is_some())
        {
            return Ok(false);
        }
        if enforce_epic_budget(lane, &self.ticket)?.is_some() {
            return Ok(false);
        }
        self.tree = lane.ports.trees.rebase(&self.tree, &Writes::default()).await?;
        self.attempt = Some(2);
        self.max_sessions += MAX_SESSIONS;
        let files: Vec<&str> = change.iter().flat_map(|change| change.diffstat.keys()).map(String::as_str).collect();
        let files = if files.is_empty() { "no files".into() } else { files.join(", ") };
        let body = format!("It touched {files} and stayed red. The checkout is clean again; try another way.\n{red}");
        self.failed_attempt = Some(Section::new("An earlier attempt did not work", body));
        self.red = None;
        LOG.info(format_args!("{}: red twice; starting over from a clean checkout", self.ticket.id));
        Ok(true)
    }
}
