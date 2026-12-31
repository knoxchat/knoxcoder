// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Tickets of several repos that land together (`multiRepo.ts`, ORG-141).
//!
//! The first ones that reach `queued` wait for the others. The last one verifies each of them on a copy of its tree, and only when all are
//! green they land in order, each through the queue of its repo. When a later one still goes back, because its tree moved in between, those
//! that landed are taken off their trees again. A new ticket has the work of each, and takes its place in the group.

use super::LandingRecord;
use super::revert::{LandingRef, Reason, RevertCause, RevertJournal};
use crate::department::{Department, LOG, Office};
use crate::queue::Land;
use crate::store::By;
use crate::types::*;
use crate::work;
use crate::workflow::{OrgActor, current_change_request};
use anyhow::Result;
use indexmap::IndexMap;
use knox_util::js;
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Weak};

#[derive(Clone, Debug, PartialEq)]
pub enum LinkedLand {
    /// It lands alone.
    NotLinked,
    /// These are not ready. Empty when another lane has just tried the group.
    Waiting(Vec<String>),
    Landed {
        members: Vec<String>,
        /// Those that landed now.
        lands: IndexMap<String, Land>,
    },
    Bounced {
        members: Vec<String>,
        culprit: String,
        reason: String,
        /// Those that had landed, and are off the tree again.
        reverted: Vec<String>,
        incident_id: Option<String>,
    },
}

/// Why a group stopped.
struct Stopped<'a> {
    members: &'a [String],
    culprit: &'a str,
    reason: &'a str,
}

type Groups = HashMap<(PathBuf, String), Weak<tokio::sync::Mutex<()>>>;

/// Two lanes of a group can arrive in the same moment.
fn turn_of(office: &Office, ticket: &Ticket) -> Arc<tokio::sync::Mutex<()>> {
    static GROUPS: LazyLock<Mutex<Groups>> = LazyLock::new(Default::default);
    let mut group: Vec<&str> = ticket.linked.iter().flatten().map(String::as_str).chain([ticket.id.as_str()]).collect();
    group.sort_unstable();
    group.dedup();
    let mut groups = GROUPS.lock();
    groups.retain(|_, turn| turn.strong_count() > 0);
    let place = groups.entry((office.store.info.path.clone(), group.join("+"))).or_default();
    place.upgrade().unwrap_or_else(|| {
        let turn = Arc::default();
        *place = Arc::downgrade(&turn);
        turn
    })
}

impl Department {
    /// Lands the group of a `queued` ticket (`landLinked`). It goes on to its end when nobody waits for it.
    pub async fn land_linked(&self, ticket_id: &str) -> Result<LinkedLand> {
        let ticket = self.ticket(ticket_id)?;
        if ticket.linked.as_ref().is_none_or(Vec::is_empty) {
            return Ok(LinkedLand::NotLinked);
        }
        let turn = turn_of(self, &ticket);
        let Ok(turn) = turn.clone().try_lock_owned() else {
            let _done = turn.lock().await;
            let is_landed = self.ticket(ticket_id)?.state.is_landed();
            return Ok(match is_landed {
                true => LinkedLand::Landed { members: vec![ticket.id], lands: IndexMap::new() },
                false => LinkedLand::Waiting(Vec::new()),
            });
        };
        let department = self.clone();
        tokio::spawn(async move {
            let _turn = turn;
            land_group(&department, &ticket).await
        })
        .await?
    }
}

/// The tickets of the group that there are.
fn members_of(office: &Office, ticket: &Ticket) -> Result<Vec<Ticket>> {
    let ids: HashSet<&String> = ticket.linked.iter().flatten().chain([&ticket.id]).collect();
    let mut members = Vec::new();
    for id in ids {
        members.extend(office.store.get::<Ticket>(id)?);
    }
    members.sort_by(|a, b| compare_ids(&a.id, &b.id));
    Ok(members)
}

async fn land_group(department: &Department, ticket: &Ticket) -> Result<LinkedLand> {
    let members = members_of(department, ticket)?;
    let ids: Vec<String> = members.iter().map(|member| member.id.clone()).collect();
    let pending: Vec<&Ticket> = members.iter().filter(|member| !member.state.is_landed()).collect();
    let late: Vec<String> = pending.iter().filter(|member| member.state != TicketState::Queued).map(|member| member.id.clone()).collect();
    if !late.is_empty() {
        return Ok(LinkedLand::Waiting(late));
    }
    for member in &pending {
        let site = department.site(member.repo.as_deref())?;
        let refused = match current_change_request(&site.store, &member.id)?.filter(|change| change.read_patch().is_some()) {
            None => Some(("the change request patch is missing or does not match its hash".to_string(), "patch missing".to_string())),
            Some(change) => {
                let tried = site.try_change(member, &change, &format!("linked-{}", member.id)).await?;
                tried.err().map(|reason| (format!("pre-check ({}): {reason}", ids.join(" + ")), reason))
            }
        };
        if let Some((why, reason)) = refused {
            send_back(department, member, &format!("linked landing {why}"));
            return Ok(LinkedLand::Bounced { culprit: member.id.clone(), members: ids, reason, reverted: Vec::new(), incident_id: None });
        }
    }

    let mut lands = IndexMap::new();
    for (index, member) in pending.iter().enumerate() {
        // After an error, such as a stopped run, the ticket is still `queued`, and the next run lands the rest of the group.
        let land = department.site(member.repo.as_deref())?.land(&member.id).await?;
        if land.is_landed() {
            lands.insert(member.id.clone(), land);
            continue;
        }
        let reason = land.reason.or(land.output).unwrap_or_else(|| "it did not land".into());
        // A group never stays half landed.
        let stopped = Stopped { members: &ids, culprit: &member.id, reason: &reason };
        let (reverted, incident_id) = take_back(department, &pending[..index], &stopped).await?;
        return Ok(LinkedLand::Bounced { culprit: member.id.clone(), members: ids, reason, reverted, incident_id });
    }
    Ok(LinkedLand::Landed { members: ids, lands })
}

fn send_back(office: &Office, ticket: &Ticket, reason: &str) {
    let Some(release) = office.first_with_role(OrgRole::Release) else { return };
    let sent = office.actor(release.id()).and_then(|actor| office.step(&ticket.id, TicketState::InProgress, &actor, reason));
    if let Err(error) = sent {
        LOG.warn(format_args!("{}: not sent back: {error:#}", ticket.id));
    }
}

/// Takes the landings of these tickets off their trees, and gives those where that worked, and the first incident.
async fn take_back(department: &Department, landed: &[&Ticket], stopped: &Stopped<'_>) -> Result<(Vec<String>, Option<String>)> {
    let (mut reverted, mut first) = (Vec::new(), None);
    for ticket in landed {
        let taken = take_back_one(department, ticket, stopped).await?;
        let incident = record(department, ticket, stopped, taken.as_ref().map(String::as_str).map_err(String::as_str))?;
        if taken.is_ok() {
            RevertJournal::clear(&department.store, ticket.repo.as_deref())?;
            reverted.push(ticket.id.clone());
        }
        first.get_or_insert(incident.id);
    }
    Ok((reverted, first))
}

/// The checkpoint of the revert, or why there is none.
async fn take_back_one(department: &Department, ticket: &Ticket, stopped: &Stopped<'_>) -> Result<Result<String, String>> {
    let site = department.site(ticket.repo.as_deref())?;
    let no = |why: String| Ok(Err(why));
    let newest = |records: Vec<LandingRecord>| records.into_iter().rfind(|record| record.ticket_id == ticket.id);
    let Some(record) = newest(site.landings().all()) else { return no("no landing record".into()) };
    let _tree = site.lock_tree().await;
    if RevertJournal::exists(&site.store, site.repo) {
        return no("an interrupted revert is not settled yet".into());
    }
    let landing = LandingRef { cr_id: record.cr_id.clone(), ticket_id: ticket.id.clone() };
    let plan = match site.plan_take_back(&[record]).await? {
        Ok(plan) => plan,
        Err(why) => return no(format!("cannot undo: {}", why.reason)),
    };
    let Stopped { members, culprit, reason } = *stopped;
    let reason = Reason {
        label: format!("Knox Department: undo linked landing of {} ({culprit} bounced)", ticket.id),
        tags: vec![format!("ticket:{}", ticket.id)],
        landing,
        cause: RevertCause::Linked { ids: members.to_vec(), culprit: culprit.into(), reason: reason.into() },
    };
    Ok(site.take_back(&plan, reason).await?.map(|journal| journal.checkpoint_id).map_err(|why| why.to_string()))
}

/// The rows of a landing that was undone at a checkpoint, or could not be. Each is written once, so this also completes a revert that was
/// interrupted (ORG-163).
fn record(department: &Department, ticket: &Ticket, stopped: &Stopped, undone: Result<&str, &str>) -> Result<Incident> {
    let Stopped { members, culprit, reason } = *stopped;
    let store = &department.store;
    let sre = department.first_of(&[OrgRole::Sre, OrgRole::Release]).map(|seat| department.actor(seat.id())).transpose()?;
    let actor = sre.as_ref().map_or("release", |sre| sre.seat.as_str());
    let checkpoint = undone.ok();
    let is_same =
        |incident: &Incident| checkpoint.is_some() && incident.revert_checkpoint_id.as_deref() == checkpoint && incident.culprit.as_ref() == Some(&ticket.id);
    let incident = match store.all::<Incident>()?.into_iter().find(is_same) {
        Some(incident) => incident,
        None => {
            let now = store.now();
            let what = match undone {
                Ok(checkpoint) => format!("reverted at checkpoint {checkpoint}"),
                Err(problem) => format!("not reverted: {problem}"),
            };
            let summary = format!("{} ({}): {what}", ticket.id, ticket.repo.as_deref().unwrap_or("primary"));
            let incident = Incident {
                schema_version: SCHEMA_VERSION,
                id: store.next_id(RowKind::Incident)?,
                trigger: js::truncate(&format!("linked landing of {} stopped at {culprit}: {reason}", members.join(" + ")), 2_000).into(),
                severity: IncidentSeverity::Sev3,
                state: if undone.is_ok() { IncidentState::Mitigated } else { IncidentState::Open },
                suspects: members.to_vec(),
                culprit: Some(ticket.id.clone()),
                revert_checkpoint_id: checkpoint.map(str::to_string),
                fix_ticket: None,
                timeline: vec![IncidentEntry { at: now, summary: js::truncate(&summary, 1_000).into(), soul_kind: None }],
                postmortem: None,
                created_at: now,
                updated_at: now,
            };
            store.put(&incident, By::because(actor, "linked landing undone"))?
        }
    };
    if undone.is_err() {
        return Ok(incident);
    }
    if let Some((_, landing)) = work::find_record(department, |record| record.ticket_id == ticket.id) {
        work::landing_reverted(department, &landing.cr_id, &format!("reverted by {}", incident.id));
    }
    if let Some(sre) = &sre {
        let reason = format!("reverted by {}: linked with {culprit}, which bounced", incident.id);
        close(department, &ticket.id, sre, &reason);
    }
    file_redo(department, ticket, &incident.id, culprit)?;
    Ok(incident)
}

/// Cancels a ticket whose landing is off the tree.
pub(super) fn close(office: &Office, ticket_id: &str, actor: &OrgActor, reason: &str) {
    let is_open = office.store.get::<Ticket>(ticket_id).is_ok_and(|ticket| ticket.is_some_and(|ticket| ticket.state != TicketState::Cancelled));
    if is_open && let Err(error) = office.step(ticket_id, TicketState::Cancelled, actor, reason) {
        LOG.warn(format_args!("{ticket_id}: not cancelled after its revert: {error:#}"));
    }
}

/// Writes the rows of a revert that is on the tree and was interrupted before them (`finishLinkedRevert`).
pub(super) fn finish(department: &Department, journal: &RevertJournal) -> Result<()> {
    let RevertCause::Linked { ids, culprit, reason } = &journal.cause else { return Ok(()) };
    let Some(ticket) = department.store.get::<Ticket>(&journal.ticket_id)? else { return Ok(()) };
    record(department, &ticket, &Stopped { members: ids, culprit, reason }, Ok(&journal.checkpoint_id))?;
    Ok(())
}

/// Files a ticket that does the reverted work again, and puts it in the place of the old one.
fn file_redo(office: &Office, ticket: &Ticket, incident_id: &str, culprit: &str) -> Result<()> {
    let store = &office.store;
    let Some(manager) = office.first_of(&[OrgRole::EngineeringManager, OrgRole::ProductManager]) else { return Ok(()) };
    let actor = office.actor(manager.id())?;
    let origin = format!("Redo of {}, reverted by {incident_id} ", ticket.id);
    let mut redo = match store.all::<Ticket>()?.into_iter().find(|ticket| ticket.description.starts_with(&origin)) {
        Some(redo) => redo,
        None => {
            let now = store.now();
            let description = format!("{origin}because the linked {culprit} did not land.\n\n{}", ticket.description);
            let acceptance = ticket.acceptance.iter().map(|criterion| AcceptanceCriterion { met: false, evidence: None, ..criterion.clone() });
            let redo = Ticket {
                id: store.next_id(RowKind::Ticket)?,
                title: js::truncate(&format!("Redo: {}", ticket.title), 200).into(),
                description: js::truncate(&description, 16_000).into(),
                acceptance: acceptance.collect(),
                state: TicketState::Intake,
                reporter: manager.id().into(),
                blocked_by: None,
                created_at: now,
                updated_at: now,
                ..ticket.clone()
            };
            store.put(&redo, By::because(manager.id(), &format!("redo of {} ({incident_id})", ticket.id)))?
        }
    };
    for (from, to) in [(TicketState::Intake, TicketState::Triaged), (TicketState::Triaged, TicketState::Ready)] {
        if redo.state == from {
            match office.step(&redo.id, to, &actor, &format!("{from} → {to}")) {
                Ok(moved) => redo = moved,
                Err(error) => LOG.warn(format_args!("{}: stays in {from}: {error:#}", redo.id)),
            }
        }
    }
    for id in ticket.linked.iter().flatten() {
        let Some(partner) = store.get::<Ticket>(id)?.filter(|partner| partner.linked.iter().flatten().any(|id| *id == ticket.id)) else { continue };
        let linked = partner.linked.iter().flatten().map(|id| if *id == ticket.id { redo.id.clone() } else { id.clone() }).collect();
        let next = Ticket { linked: Some(linked), updated_at: store.now().max(partner.updated_at), ..partner.clone() };
        store.put(&next, By::because(manager.id(), &format!("lands with {} now", redo.id)))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
