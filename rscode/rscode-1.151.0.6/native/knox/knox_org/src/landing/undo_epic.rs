// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The CEO takes a whole epic off the tree (`epicUndo.ts`, ORG-195). Its landings are merged out, the newest first, so what the user edited
//! since stays. All of it is proved on copies before a file changes: a conflict or a red tree stops the undo with nothing written. Each repo
//! has one checkpoint, and each landing an incident.

use super::journal::LandingJournal;
use super::revert::{LandingRef, NotTakenBack, Reason, RevertCause, RevertJournal, TakeBack};
use super::{LandingRecord, LandingStatus, linked};
use crate::department::{Department, Site};
use crate::memory::unique;
use crate::store::By;
use crate::types::*;
use crate::work;
use anyhow::Result;
use knox_util::js;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UndoneEpic {
    /// Why it stopped; `None` when all of the epic is off the tree.
    pub problem: Option<String>,
    /// The tickets whose landings are off the tree.
    pub reverted: Vec<String>,
    pub checkpoints: Vec<String>,
}

impl UndoneEpic {
    fn stopped(problem: impl Into<String>) -> Self {
        Self { problem: Some(problem.into()), ..Self::default() }
    }
}

/// Its work could still land under the undo.
fn is_in_work(state: TicketState) -> bool {
    use TicketState::*;
    matches!(state, Ready | InProgress | InReview | ChangesRequested | Approved | Qa | SecurityReview | Queued | Landing)
}

/// What the undo does in one repo.
struct Plan<'a> {
    site: Site<'a>,
    records: Vec<LandingRecord>,
    undo: TakeBack,
}

impl Department {
    /// Takes every landing of an epic off the tree. It goes on to its end when nobody waits for it.
    pub async fn undo_epic(&self, epic_id: &str) -> Result<UndoneEpic> {
        let (department, epic_id) = (self.clone(), epic_id.to_string());
        tokio::spawn(async move { undo(&department, &epic_id).await }).await?
    }
}

async fn undo(department: &Department, epic_id: &str) -> Result<UndoneEpic> {
    if department.store.get::<Epic>(epic_id)?.is_none() {
        return Ok(UndoneEpic::stopped(format!("no epic {epic_id}")));
    }
    // Nothing lands in any repo until the undo is done.
    let mut trees = Vec::new();
    for site in department.sites() {
        trees.push(site.lock_tree().await);
    }
    let tickets: HashMap<String, Ticket> = department
        .store
        .all::<Ticket>()?
        .into_iter()
        .filter(|ticket| ticket.epic_id.as_deref() == Some(epic_id))
        .map(|ticket| (ticket.id.clone(), ticket))
        .collect();
    let mut busy: Vec<&str> = tickets.values().filter(|ticket| is_in_work(ticket.state)).map(|ticket| ticket.id.as_str()).collect();
    if !busy.is_empty() {
        busy.sort_by(|a, b| compare_ids(a, b));
        let are = if busy.len() == 1 { "is" } else { "are" };
        return Ok(UndoneEpic::stopped(format!("{} {are} still in work; cancel or finish first", busy.join(", "))));
    }
    let plans = match plan(department, epic_id, &tickets).await? {
        Ok(plans) => plans,
        Err(problem) => return Ok(UndoneEpic::stopped(problem)),
    };
    for Plan { site, undo, .. } in &plans {
        let verified = site.verify_take_back(&format!("undo-{epic_id}"), undo).await?;
        if !verified.oracle.as_ref().is_some_and(|oracle| oracle.passed) {
            let state = if verified.oracle.is_some() { "red" } else { "not verifiable" };
            let output = js::slice(&verified.output, -1_500, None);
            return Ok(UndoneEpic::stopped(format!("the tree without {epic_id} is {state}; nothing was changed.\n{output}")));
        }
    }
    let mut done = UndoneEpic::default();
    for plan in plans {
        match take_back(epic_id, &plan).await? {
            Err(why) => return Ok(UndoneEpic { problem: Some(why.to_string()), ..done }),
            Ok(journal) => {
                record(department, &journal)?;
                RevertJournal::clear(&department.store, plan.site.repo)?;
                done.reverted.extend(unique(plan.records.into_iter().map(|record| record.ticket_id)));
                done.checkpoints.push(journal.checkpoint_id);
            }
        }
    }
    Ok(done)
}

/// What to take off each tree, or why that is not possible.
async fn plan<'a>(department: &'a Department, epic_id: &str, tickets: &HashMap<String, Ticket>) -> Result<Result<Vec<Plan<'a>>, String>> {
    let (mut plans, mut known) = (Vec::new(), HashSet::new());
    for site in department.sites() {
        if RevertJournal::exists(&site.store, site.repo) || LandingJournal::read(&site.store, site.repo).is_some() {
            return Ok(Err("an interrupted land or revert is not settled yet; continue the department's work first".into()));
        }
        let mut records = site.landings().all();
        records.retain(|record| tickets.contains_key(&record.ticket_id));
        known.extend(records.iter().map(|record| record.cr_id.clone()));
        records.retain(|record| match &record.work {
            Some(work) => work.status == LandingStatus::Live,
            None => tickets[&record.ticket_id].state != TicketState::Cancelled,
        });
        if records.is_empty() {
            continue;
        }
        match site.plan_take_back(&records).await? {
            Ok(undo) => plans.push(Plan { site, records, undo }),
            Err(why) => return Ok(Err(format!("cannot undo {}: {}. Nothing was changed.", why.path, why.reason))),
        }
    }
    let mut lost = department.store.in_states::<ChangeRequest>(&["landed"])?;
    lost.retain(|change| tickets.contains_key(&change.ticket_id) && !known.contains(&change.id));
    if !lost.is_empty() {
        let lost: Vec<String> = lost.into_iter().map(|change| change.ticket_id).collect();
        return Ok(Err(format!("no landing record for {} any more; restore a checkpoint by hand. Nothing was changed.", lost.join(", "))));
    }
    Ok(if plans.is_empty() { Err(format!("{epic_id} has nothing on the tree")) } else { Ok(plans) })
}

async fn take_back(epic_id: &str, plan: &Plan<'_>) -> Result<Result<RevertJournal, NotTakenBack>> {
    let landings: Vec<LandingRef> =
        plan.records.iter().map(|LandingRecord { cr_id, ticket_id, .. }| LandingRef { cr_id: cr_id.clone(), ticket_id: ticket_id.clone() }).collect();
    let tickets = unique(landings.iter().map(|landing| landing.ticket_id.clone()));
    let reason = Reason {
        label: format!("Knox Department: undo {epic_id} ({})", tickets.join(", ")),
        tags: std::iter::once(format!("epic:{epic_id}")).chain(tickets.iter().map(|ticket| format!("ticket:{ticket}"))).collect(),
        landing: landings.last().cloned().ok_or_else(|| anyhow::anyhow!("no landing of {epic_id}"))?,
        cause: RevertCause::Epic { epic_id: epic_id.into(), landings },
    };
    plan.site.take_back(&plan.undo, reason).await
}

/// The rows of an undo that is on the tree. Each is written once, so this also completes one that was interrupted. The oldest landing is
/// first, and the epic is last.
pub(super) fn record(department: &Department, journal: &RevertJournal) -> Result<()> {
    let RevertCause::Epic { epic_id, landings } = &journal.cause else { return Ok(()) };
    let store = &department.store;
    let sre = department.first_of(&[OrgRole::Sre, OrgRole::Release]).map(|seat| department.actor(seat.id())).transpose()?;
    let checkpoint = &journal.checkpoint_id;
    for LandingRef { cr_id, ticket_id } in landings {
        let is_same = |incident: &Incident| incident.revert_checkpoint_id.as_ref() == Some(checkpoint) && incident.culprit.as_ref() == Some(ticket_id);
        let incident = match store.all::<Incident>()?.into_iter().find(is_same) {
            Some(incident) => incident,
            None => {
                let now = store.now();
                let summary = format!("{ticket_id} ({cr_id}) taken off the tree at checkpoint {checkpoint}");
                // A decision and no failure: nobody writes a postmortem or a fix.
                let postmortem = Postmortem { root_cause: format!("The CEO chose to undo {epic_id}. No defect was reported."), action_items: Vec::new() };
                let incident = Incident {
                    schema_version: SCHEMA_VERSION,
                    id: store.next_id(RowKind::Incident)?,
                    trigger: format!("the CEO undid {epic_id}"),
                    severity: IncidentSeverity::Sev3,
                    state: IncidentState::Resolved,
                    suspects: vec![ticket_id.clone()],
                    culprit: Some(ticket_id.clone()),
                    revert_checkpoint_id: Some(checkpoint.clone()),
                    fix_ticket: None,
                    timeline: vec![IncidentEntry { at: now, summary, soul_kind: None }],
                    postmortem: Some(postmortem),
                    created_at: now,
                    updated_at: now,
                };
                store.put(&incident, By::because(CEO_SEAT_ID, &format!("{epic_id} undone")))?
            }
        };
        work::landing_reverted(department, cr_id, &format!("{epic_id} was undone ({})", incident.id));
        if let Some(sre) = &sre {
            linked::close(department, ticket_id, sre, &format!("reverted by {}: {epic_id} was undone", incident.id));
        }
    }
    if let Some(epic) = store.get::<Epic>(epic_id)?.filter(|epic| epic.state != EpicState::Cancelled) {
        let next = Epic { state: EpicState::Cancelled, updated_at: store.now().max(epic.updated_at), ..epic };
        store.put(&next, By::because(CEO_SEAT_ID, "undone"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
