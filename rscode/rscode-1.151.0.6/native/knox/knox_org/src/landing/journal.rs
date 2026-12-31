// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Landings survive a crash (`landingJournal.ts`, ORG-158). A landing writes files and then rows. Before the first file, the queue
//! writes `landing-journal.json` with the text of every file before and after; the journal goes when the rows are there. One that is
//! found at the start of a run is from a process that died, and the bytes on the tree decide:
//!
//! - every file is as the landing wanted it: it was finished, and the rows are written;
//! - every file is as before or as wanted: the wanted ones are put back, and the tickets go back to their authors;
//! - any file is something else, or was not recorded: nothing is touched, and the CEO is told which files and which checkpoint.

use super::{Landings, NewLandedFile, NewLanding, name_for};
use crate::department::{Department, LOG, NewMemo, Office, Site};
use crate::files;
use crate::ports::{FileContents, Written, WrittenFile};
use crate::store::OrgStore;
use crate::types::*;
use crate::work;
use anyhow::{Context, Result};
use indexmap::IndexMap;
use std::cmp::Reverse;
use std::path::PathBuf;

records! {
    pub struct JournalFile { pub path: String, pub before: Option<String>, pub after: Option<String>, pub binary: Option<bool> }
    pub struct JournalChange { pub cr_id: String, pub ticket_id: String, pub files: Vec<JournalFile> }

    pub struct LandingJournal {
        pub version: u32,
        pub checkpoint_id: String,
        pub at: i64,
        pub changes: Vec<JournalChange>,
        /// The checks that allowed the landing.
        pub runs: Vec<SoulOracle>,
    }
}

impl LandingJournal {
    fn file(store: &OrgStore, repo: Option<&str>) -> PathBuf {
        store.dir().join(name_for("landing-journal", repo, ".json"))
    }

    /// To be on the disk before the first change of a file.
    pub fn write(&self, store: &OrgStore, repo: Option<&str>) -> Result<()> {
        files::write_json(&Self::file(store, repo), self)
    }

    pub fn clear(store: &OrgStore, repo: Option<&str>) -> Result<()> {
        files::remove(&Self::file(store, repo))
    }

    /// `None` when there is none or it cannot be read: then nothing can be proved, and [`recover`] sends the tickets back.
    pub fn read(store: &OrgStore, repo: Option<&str>) -> Option<Self> {
        files::read_json::<Self>(&Self::file(store, repo))
            .unwrap_or_else(|error| {
                LOG.warn(format_args!("{error:#}"));
                None
            })
            .filter(|journal| journal.version == 1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// It was on the tree, and has its rows now.
    Finished,
    /// What was written is put back.
    Undone,
    /// A person must look at the files.
    Left,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recovery {
    pub repo: Option<String>,
    pub outcome: Outcome,
    pub tickets: Vec<String>,
    pub reason: String,
}

/// Settles every interrupted landing in every repo. For the start of a run, before it does anything.
pub async fn recover(department: &Department) -> Result<Vec<Recovery>> {
    let mut found = Vec::new();
    for site in department.sites() {
        let _tree = site.lock_tree().await;
        found.extend(recover_site(&site).await?);
    }
    // From an older version, or the file was deleted: nothing can be proved.
    for ticket in department.store.in_states::<Ticket>(&["landing"])? {
        bounce(department, &ticket.id, "the land was interrupted and left no record; check the tree against the workspace checkpoints")?;
        found.push(Recovery { repo: ticket.repo, outcome: Outcome::Left, tickets: vec![ticket.id], reason: "no landing journal".into() });
    }
    for recovery in &found {
        LOG.info(format_args!("interrupted land of {}: {:?} ({})", recovery.tickets.join(", "), recovery.outcome, recovery.reason));
        if recovery.outcome == Outcome::Left
            && let Err(error) = tell_ceo(department, recovery)
        {
            LOG.warn(format_args!("no memo about the interrupted land: {error:#}"));
        }
    }
    Ok(found)
}

/// The same for one repo. The caller has the lock of its tree.
pub async fn recover_site(site: &Site<'_>) -> Result<Option<Recovery>> {
    let Some(journal) = LandingJournal::read(&site.store, site.repo) else { return Ok(None) };
    let tickets: Vec<String> = journal.changes.iter().map(|change| change.ticket_id.clone()).collect();
    // The text after the whole batch, and the one under its first change.
    let mut wanted: IndexMap<&str, JournalFile> = IndexMap::new();
    for file in journal.changes.iter().flat_map(|change| &change.files) {
        let first = wanted.entry(&file.path).or_insert_with(|| file.clone());
        first.after.clone_from(&file.after);
        first.binary = Some(first.binary == Some(true) || file.binary == Some(true));
    }
    let paths: Vec<String> = wanted.keys().map(ToString::to_string).collect();
    site.ports.lander.clean(&paths).await;
    let (mut done, mut undone, mut foreign) = (Vec::new(), Vec::new(), Vec::new());
    for (path, file) in &wanted {
        // The bytes of a file that is no text are compared by their hash.
        let now = site.ports.lander.read_as(path, file.binary == Some(true)).await?;
        if now == file.after {
            done.push(*path);
        } else if now == file.before {
            undone.push(*path);
        } else {
            foreign.push(path.to_string());
        }
    }
    let mut states = Vec::new();
    for ticket in &tickets {
        states.push(site.store.get::<Ticket>(ticket)?.map(|ticket| ticket.state));
    }
    let rows_began = states.iter().flatten().any(|state| state.is_landed());
    // Sent back already, by a write that failed and could not be undone: nobody wants this landing any more.
    let is_void = states.iter().all(|state| state.is_some_and(|state| !state.is_landed() && !matches!(state, TicketState::Landing | TicketState::Queued)));
    if is_void && foreign.is_empty() && done.is_empty() {
        LandingJournal::clear(&site.store, site.repo)?;
        return Ok(None);
    }
    let checkpoint = &journal.checkpoint_id;
    let (outcome, reason) = if !is_void && undone.is_empty() && (foreign.is_empty() || rows_began) {
        finish(site, &journal)?;
        (Outcome::Finished, "every file was written before the interruption".to_string())
    } else if !foreign.is_empty() {
        let foreign = foreign.join(", ");
        for ticket in &tickets {
            let what = "is neither the text before it nor the text it wrote; nothing was touched";
            bounce(site, ticket, &format!("the land was interrupted, and {foreign} {what} (checkpoint {checkpoint})"))?;
        }
        let written = if done.is_empty() { String::new() } else { format!("; written by the land: {}", done.join(", ")) };
        (Outcome::Left, format!("{foreign} changed since; workspace checkpoint {checkpoint} is the tree before the land{written}"))
    } else {
        let written: Vec<&JournalFile> = done.iter().map(|path| &wanted[path]).collect();
        if let Err(why) = put_back(site, checkpoint, &written).await {
            // The journal stays, and the next run tries again.
            let reason = format!("could not undo the half-written land: {why}");
            return Ok(Some(Recovery { repo: site.repo.map(str::to_string), outcome: Outcome::Left, tickets, reason }));
        }
        let (to_author, reason) = match done.len() {
            0 => ("the land was interrupted before it wrote anything".into(), "nothing had been written".to_string()),
            count => (format!("the land was interrupted half way; {count} file(s) were put back"), format!("put back {}", done.join(", "))),
        };
        for ticket in &tickets {
            bounce(site, ticket, &to_author)?;
        }
        (Outcome::Undone, reason)
    };
    LandingJournal::clear(&site.store, site.repo)?;
    Ok(Some(Recovery { repo: site.repo.map(str::to_string), outcome, tickets, reason }))
}

/// Writes these files as they were before the landing. The journal has their texts, and the checkpoint the bytes of the others.
async fn put_back(site: &Site<'_>, checkpoint: &str, files: &[&JournalFile]) -> Written {
    let lander = &site.ports.lander;
    if files.iter().any(|file| file.binary == Some(true)) {
        let written = |file: &&JournalFile| {
            let JournalFile { path, before, after, binary } = (*file).clone();
            WrittenFile { path, before, after, binary: binary == Some(true) }
        };
        return lander.restore(checkpoint, &files.iter().map(written).collect::<Vec<_>>()).await;
    }
    let before: FileContents = files.iter().map(|file| (file.path.clone(), file.before.clone())).collect();
    if before.is_empty() { Ok(()) } else { lander.write(&before.into()).await }
}

/// Writes the rows that a landing writes after its files, but for those that are there.
fn finish(site: &Site, journal: &LandingJournal) -> Result<()> {
    let store = &*site.store;
    let release = site.first_with_role(OrgRole::Release).context("no Release seat to finish the interrupted land")?;
    let actor = site.actor(release.id())?;
    let checkpoint = &journal.checkpoint_id;
    let landings = Landings::of(store, site.repo);
    let recorded: Vec<String> = landings.all().into_iter().filter(|record| record.checkpoint_id == *checkpoint).map(|record| record.cr_id).collect();
    for JournalChange { cr_id, ticket_id, files } in &journal.changes {
        let (Some(ticket), Some(change)) = (store.get::<Ticket>(ticket_id)?, store.get::<ChangeRequest>(cr_id)?) else { continue };
        if !recorded.contains(cr_id) {
            let to_record = |file: &JournalFile| {
                let JournalFile { path, before, after, binary } = file.clone();
                NewLandedFile { path, before, after, binary: binary == Some(true) }
            };
            landings.add(NewLanding {
                cr_id: cr_id.clone(),
                ticket_id: ticket_id.clone(),
                checkpoint_id: checkpoint.clone(),
                at: journal.at,
                batch: journal.changes.iter().map(|change| change.ticket_id.clone()).collect(),
                files: files.iter().map(to_record).collect(),
                work: work::of_landing(store, cr_id, ticket_id, &journal.runs, journal.at)?,
            })?;
        }
        if change.state != ChangeRequestState::Landed {
            let mut oracles = change.oracles.clone();
            oracles.extend(journal.runs.iter().cloned());
            oracles.drain(..oracles.len().saturating_sub(20));
            site.set_change_state(&ChangeRequest { oracles, ..change }, ChangeRequestState::Landed, release.id())?;
        }
        let mut state = ticket.state;
        if state == TicketState::Queued {
            state = site.step(ticket_id, TicketState::Landing, &actor, &format!("checkpoint {checkpoint}"))?.state;
        }
        if state == TicketState::Landing {
            let reason = format!("{cr_id} landed at checkpoint {checkpoint} (finished after an interruption)");
            site.step(ticket_id, TicketState::Landed, &actor, &reason)?;
        }
    }
    Ok(())
}

/// Sends a ticket that was landing back to its author. One that is still `queued` lost nothing: its approval holds, and the queue lands
/// it again.
fn bounce(office: &Office, ticket_id: &str, reason: &str) -> Result<()> {
    let Some(release) = office.first_with_role(OrgRole::Release) else { return Ok(()) };
    if office.store.get::<Ticket>(ticket_id)?.is_none_or(|ticket| ticket.state != TicketState::Landing) {
        return Ok(());
    }
    let mut changes = office.store.all::<ChangeRequest>()?;
    changes.retain(|change| change.ticket_id == ticket_id && !matches!(change.state, ChangeRequestState::Landed | ChangeRequestState::Abandoned));
    if let Some(change) = changes.into_iter().min_by_key(|change| Reverse(change.updated_at)) {
        office.set_change_state(&change, ChangeRequestState::Bounced, release.id())?;
    }
    office.step(ticket_id, TicketState::InProgress, &office.actor(release.id())?, reason)?;
    Ok(())
}

fn tell_ceo(office: &Office, recovery: &Recovery) -> Result<()> {
    let tickets = recovery.tickets.join(", ");
    let place = recovery.repo.as_ref().map(|repo| format!(" in {repo}")).unwrap_or_default();
    let body = format!(
        "Knox stopped while landing {tickets}{place}, and the result could not be settled from the files: {}.\n\nNo file was changed by the recovery. Check these files before continuing the epic.",
        recovery.reason
    );
    let from = office.first_with_role(OrgRole::Release).map_or("head-of-engineering", |release| release.id());
    let memo = NewMemo { from, to: CEO_SEAT_ID, subject: format!("Interrupted land: {tickets}"), body, links: &recovery.tickets };
    office.send(memo, "interrupted land")?;
    Ok(())
}
