// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Puts verified changes on the tree of the user (contract I-5): all of their files or none, under one checkpoint. What is about to be
//! written is in the [journal](crate::landing::journal) first, so that the next start finishes or undoes a landing that a crash cut short.

use super::{Entry, Integrated, Land, LandOutcome, PostLandVerify, Queue, Verdict, bounce, writes_of};
use crate::department::{LOG, Site};
use crate::landing::journal::{self, JournalChange, JournalFile, LandingJournal};
use crate::landing::revert::{RedTreeReport, RedTreeSource, RevertJournal};
use crate::landing::{LandingRecord, NewLandedFile, NewLanding};
use crate::ports::{FileContents, WrittenFile, is_binary_token};
use crate::types::*;
use crate::work;
use crate::workflow::{OrgActor, TransitionRequest, check_transition, load_workflow_facts};
use anyhow::Result;
use indexmap::IndexMap;
use std::collections::HashSet;

/// How often a batch is integrated again because the user changed the files under it.
const MAX_TREE_MOVES: usize = 3;
/// How many verifications a change request keeps.
const MAX_ORACLES: usize = 20;

/// An answer for each change; one without is integrated again.
type Lands = Vec<Option<Land>>;

/// What each file of these changes was under the first of them, and what it is after the last.
fn written_files(batch: &[Integrated]) -> Vec<WrittenFile> {
    let mut files: IndexMap<&String, WrittenFile> = IndexMap::new();
    for change in batch {
        for file in files_of(change) {
            let Some(path) = change.versions.get_key_value(&file.path).map(|(path, _)| path) else { continue };
            let first = files.entry(path).or_insert_with(|| file.clone());
            first.after = file.after;
            first.binary |= file.binary;
        }
    }
    files.into_values().collect()
}

/// Every file of a change, before it and after it.
fn files_of(change: &Integrated) -> Vec<WrittenFile> {
    let text = |files: &FileContents, path: &String| files.get(path).cloned().flatten();
    let file = |(path, version): (&String, &crate::trees::FileVersion)| {
        let before = text(&change.rebased.current, path);
        let binary = version.is_binary || before.as_deref().is_some_and(is_binary_token);
        WrittenFile { path: path.clone(), after: text(&change.rebased.files, path), before, binary }
    };
    change.versions.iter().map(file).collect()
}

/// A file that is no longer what the changes were integrated with.
async fn moved_path(site: &Site<'_>, files: &[WrittenFile]) -> Result<Option<String>> {
    for file in files {
        if site.ports.lander.read_as(&file.path, file.binary).await? != file.before {
            return Ok(Some(file.path.clone()));
        }
    }
    Ok(None)
}

fn refuse_all(batch: &[Integrated], reason: &str) -> Lands {
    batch.iter().map(|change| Some(Land::not_started(&change.ticket, reason))).collect()
}

fn with_runs(oracles: &[SoulOracle], runs: &[SoulOracle]) -> Vec<SoulOracle> {
    let all: Vec<SoulOracle> = oracles.iter().chain(runs).cloned().collect();
    all[all.len().saturating_sub(MAX_ORACLES)..].to_vec()
}

/// Lands these changes, which are green together. The caller has the lock of the tree.
pub(super) async fn land(site: &Site<'_>, release: &OrgActor, batch: &[Integrated], verdict: &Verdict, queue: &Queue, entries: &[Entry]) -> Result<Lands> {
    // ORG-163: not over a revert that is half done. The start of a run settles it.
    if RevertJournal::exists(&site.store, site.repo) {
        return Ok(refuse_all(batch, "an interrupted revert is not settled yet; not landing over it"));
    }
    if LandingJournal::read(&site.store, site.repo).is_some() {
        journal::recover_site(site).await?;
        if LandingJournal::read(&site.store, site.repo).is_some() {
            return Ok(refuse_all(batch, "an interrupted land could not be settled; not landing over it"));
        }
    }
    // Every rule first, so that a batch does not land by half. The one that is refused stops, and the others go again.
    let refused = batch.iter().map(|change| why_not(site, release, change)).collect::<Result<Lands>>()?;
    if refused.iter().any(Option::is_some) {
        return Ok(refused);
    }
    let files = written_files(batch);
    // The user saved a file meanwhile. That is not the fault of the author, but it must end at some time.
    if let Some(path) = moved_path(site, &files).await? {
        let reason = format!("{path} kept changing on the tree while landing; re-queue after review");
        let answer = |change: &Integrated| {
            let is_last = entries[change.entry].retries >= MAX_TREE_MOVES;
            is_last.then(|| bounce(site, release, &change.change, reason.clone())).transpose()
        };
        return batch.iter().map(answer).collect();
    }
    let tickets: Vec<String> = batch.iter().map(|change| change.ticket.id.clone()).collect();
    let changes: Vec<&str> = batch.iter().map(|change| change.change.id.as_str()).collect();
    let paths: Vec<String> = files.iter().map(|file| file.path.clone()).collect();
    let tags = batch.iter().flat_map(|Integrated { ticket, change, .. }| {
        let epic = ticket.epic_id.as_ref().map(|epic| format!("epic:{epic}"));
        [format!("ticket:{}", ticket.id), format!("cr:{}", change.id)].into_iter().chain(epic)
    });
    let label = format!("Knox Department: land {} ({})", changes.join(", "), tickets.join(", "));
    let checkpoint = match site.ports.lander.checkpoint(&label, &paths, &tags.collect::<Vec<_>>()).await {
        Ok(checkpoint) => checkpoint,
        Err(problem) => return Ok(refuse_all(batch, &format!("{problem}; not landing"))),
    };

    let journal_file = |file: WrittenFile| {
        let WrittenFile { path, before, after, binary } = file;
        JournalFile { path, before, after, binary: binary.then_some(true) }
    };
    let journal_change = |change: &Integrated| JournalChange {
        cr_id: change.change.id.clone(),
        ticket_id: change.ticket.id.clone(),
        files: files_of(change).into_iter().map(journal_file).collect(),
    };
    let journal = LandingJournal {
        version: 1,
        checkpoint_id: checkpoint.clone(),
        at: site.store.now(),
        changes: batch.iter().map(journal_change).collect(),
        runs: verdict.runs.clone(),
    };
    journal.write(&site.store, site.repo)?;
    for ticket in &tickets {
        site.step(ticket, TicketState::Landing, release, &format!("checkpoint {checkpoint}"))?;
    }
    if let Some(land) = write(site, batch, &files, &checkpoint).await? {
        let (reason, is_undone) = land;
        let bounced = batch.iter().map(|change| {
            let land = bounce(site, release, &change.change, reason.clone())?;
            Ok(Some(Land { checkpoint_id: Some(checkpoint.clone()), ..land }))
        });
        let bounced = bounced.collect::<Result<Lands>>()?;
        if is_undone {
            LandingJournal::clear(&site.store, site.repo)?;
        }
        return Ok(bounced);
    }
    queue.count(|stats| stats.landed_batches.push(batch.len()));

    let (mut lands, mut records) = (Vec::new(), Vec::new());
    for change in batch {
        records.extend(record(site, change, &checkpoint, &tickets, verdict));
        lands.push(finish(site, release, change, &checkpoint, &tickets, verdict)?);
    }
    LandingJournal::clear(&site.store, site.repo)?;
    verify_after(site, release, batch, &records, &mut lands, queue).await?;
    // ORG-183: after the check of the tree, so that a landing which it took back earns nothing.
    let landed: HashSet<String> = records.into_iter().map(|record| record.cr_id).collect();
    for record in site.landings().all().into_iter().filter(|record| landed.contains(&record.cr_id)) {
        if let Err(error) = site.settle_landing(&record).await {
            LOG.warn(format_args!("{}: what its landing owes is still open: {error:#}", record.cr_id));
        }
    }
    Ok(lands.into_iter().map(Some).collect())
}

/// The rule that forbids this landing, if any.
fn why_not(site: &Site, release: &OrgActor, change: &Integrated) -> Result<Option<Land>> {
    let ticket = site.ticket(&change.ticket.id)?;
    let facts = load_workflow_facts(&site.store, ticket, &*site.env)?;
    let verdict = check_transition(&facts, &TransitionRequest { to: TicketState::Landing, actor: release, blocked_by: &[] });
    Ok(verdict.err().map(|reason| Land::not_started(&facts.ticket, reason)))
}

/// Writes the files. When that fails, why, and whether the tree is as it was.
async fn write(site: &Site<'_>, batch: &[Integrated], files: &[WrittenFile], checkpoint: &str) -> Result<Option<(String, bool)>> {
    let lander = &site.ports.lander;
    // The last look: a checkpoint takes time.
    if let Some(path) = moved_path(site, files).await? {
        return Ok(Some((format!("{path} changed on the tree during the land; re-queue after review"), true)));
    }
    let Err(why) = lander.write(&writes_of(batch)).await else { return Ok(None) };
    let (restored, is_undone) = match lander.restore(checkpoint, files).await {
        Ok(()) => (format!("restored checkpoint {checkpoint}"), true),
        Err(problem) => (format!("RESTORE FAILED: {problem}"), false),
    };
    Ok(Some((format!("could not write the change to the tree ({why}); {restored}"), is_undone)))
}

/// ORG-111: without the record, on-call cannot undo the landing, but it is one.
fn record(site: &Site, change: &Integrated, checkpoint: &str, tickets: &[String], verdict: &Verdict) -> Option<LandingRecord> {
    let (cr_id, ticket_id, at) = (&change.change.id, &change.ticket.id, site.store.now());
    let work = work::of_landing(&site.store, cr_id, ticket_id, &verdict.runs, at);
    let work = work.inspect_err(|error| LOG.warn(format_args!("{cr_id}: its landing is recorded without its work: {error:#}"))).ok().flatten();
    let landed = |file: WrittenFile| {
        let WrittenFile { path, before, after, binary } = file;
        NewLandedFile { path, before, after, binary }
    };
    let landing = NewLanding {
        cr_id: cr_id.clone(),
        ticket_id: ticket_id.clone(),
        checkpoint_id: checkpoint.into(),
        at,
        batch: tickets.to_vec(),
        files: files_of(change).into_iter().map(landed).collect(),
        work,
    };
    let added = site.landings().add(landing);
    added.inspect_err(|error| LOG.warn(format_args!("{cr_id}: landing record not written ({error:#}); on-call cannot revert it"))).ok()
}

/// The rows of a change that is on the tree.
fn finish(site: &Site, release: &OrgActor, change: &Integrated, checkpoint: &str, tickets: &[String], verdict: &Verdict) -> Result<Land> {
    let Integrated { change, ticket, rebased, .. } = change;
    let oracles = with_runs(&change.oracles, &verdict.runs);
    site.set_change_state(&ChangeRequest { oracles, ..change.clone() }, ChangeRequestState::Landed, &release.seat)?;
    let list = |label: &str, items: &[String], least: usize| if items.len() < least { String::new() } else { format!(" {label} {}", items.join(", ")) };
    let moved = list("(rebased", &rebased.moved, 1);
    let end = if moved.is_empty() { "" } else { ")" };
    let reason = format!("{} landed at checkpoint {checkpoint}{}{moved}{end}", change.id, list("in batch", tickets, 2));
    let ticket = site.step(&ticket.id, TicketState::Landed, release, &reason)?;
    LOG.info(format_args!("{}: {reason}", ticket.id));
    Ok(Land {
        checkpoint_id: Some(checkpoint.into()),
        output: Some(verdict.output.clone()),
        rebased: rebased.moved.clone(),
        batch: tickets.to_vec(),
        oracles: verdict.runs.clone(),
        ..Land::new(LandOutcome::Landed, ticket)
    })
}

/// Verifies the tree of the user after the landing (ORG-111, ORG-113). A red one is for on-call, at once and under the same lock; one that
/// could not be verified is not red (contract I-2).
async fn verify_after(site: &Site<'_>, release: &OrgActor, batch: &[Integrated], records: &[LandingRecord], lands: &mut [Land], queue: &Queue) -> Result<()> {
    let is_wanted = match site.queue.post_land_verify {
        PostLandVerify::Never => false,
        PostLandVerify::Always => true,
        PostLandVerify::Risky => batch.iter().any(|change| change.ticket.risk == RiskLevel::L3),
    };
    if !is_wanted {
        return Ok(());
    }
    queue.count(|stats| stats.post_land_verifies += 1);
    let tickets: Vec<&str> = batch.iter().map(|change| change.ticket.id.as_str()).collect();
    let tickets = tickets.join(", ");
    let verified = match site.ports.verifier.verify(&site.ports.lander.target()).await {
        Ok(verified) => verified,
        // The landing stands; the run was stopped.
        Err(error) => {
            LOG.warn(format_args!("no verify after landing {tickets}: {error:#}"));
            return Ok(());
        }
    };
    let at = site.store.now();
    for record in records {
        if let Err(error) = site.landings().set_post_land(record, verified.oracle.as_ref(), at) {
            LOG.warn(format_args!("{}: the verify after its landing is not recorded: {error:#}", record.cr_id));
        }
    }
    let Some(oracle) = verified.oracle else {
        let output = knox_util::js::truncate(&verified.output, 200);
        LOG.info(format_args!("post-land verify after {tickets}: not verified ({output})"));
        return Ok(());
    };
    for (change, land) in batch.iter().zip(lands.iter_mut()) {
        if let Some(change) = site.store.get::<ChangeRequest>(&change.change.id)? {
            let oracles = with_runs(&change.oracles, std::slice::from_ref(&oracle));
            site.set_change_state(&ChangeRequest { oracles, ..change.clone() }, change.state, &release.seat)?;
        }
        land.oracles.push(oracle.clone());
    }
    let (false, Some(on_call), Some(last)) = (oracle.passed, &site.on_call, batch.last()) else { return Ok(()) };
    let command = oracle.command.clone().or(verified.command).unwrap_or_else(|| "verify".into());
    let report = RedTreeReport {
        trigger: format!("the user's tree is red after landing {tickets} ({command})"),
        source: RedTreeSource::PostLand,
        output: Some(verified.output),
        oracle: Some(oracle),
        after_ticket: Some(last.ticket.id.clone()),
    };
    match on_call.respond(site, report).await {
        Ok(incident) => lands.iter_mut().for_each(|land| land.incident = Some(incident.clone())),
        Err(error) => LOG.warn(format_args!("on-call failed: {error:#}")),
    }
    Ok(())
}
