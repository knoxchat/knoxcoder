// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a landing owes the Memory Brain and the recipes, and what its undo takes back (`work.ts` and `workReconcile.ts`, ORG-183 to
//! ORG-186; `docs/knox/department-contract.md`, I-13).
//!
//! Every step has an effect only once and is kept with the landing, so the next run finishes what a crash cut short. None of it is a
//! gate (contract I-14): when the Brain fails, steps stay open and no ticket stops.

use crate::department::{Department, LOG, Site};
use crate::landing::journal::LandingJournal;
use crate::landing::revert::RevertJournal;
use crate::landing::*;
use crate::memory::{self, ClosedMemory, OrgMemory};
use crate::recipes::{Captured, RecipeCapture};
use crate::store::OrgStore;
use crate::types::*;
use anyhow::Result;
use indexmap::IndexMap;
use knox_util::{crypto, js};
use std::collections::{HashMap, HashSet};

/// What the store knows about a landing, for its record. `None` when a row is missing.
pub fn of_landing(store: &OrgStore, cr_id: &str, ticket_id: &str, runs: &[SoulOracle], at: i64) -> Result<Option<LandingWork>> {
    let (Some(change), Some(ticket)) = (store.get::<ChangeRequest>(cr_id)?, store.get::<Ticket>(ticket_id)?) else { return Ok(None) };
    let approves =
        |review: &Review| review.change_request_id == change.id && review.verdict == ReviewVerdict::Approve && review.diff_hash == change.head_diff_hash;
    let reviewers = store.all::<Review>()?.into_iter().filter(approves).map(|review| review.reviewer);
    let sessions: Vec<LedgerMemory> =
        store.all::<LedgerEntry>()?.into_iter().filter(|row| row.ticket_id.as_ref() == Some(&ticket.id)).filter_map(|row| row.memory).collect();
    let used = MemoriesUsed {
        injected: memory::unique(sessions.iter().flat_map(|session| session.injected.iter().cloned())),
        cited: memory::unique(sessions.iter().flat_map(|session| session.cited.iter().cloned())),
    };
    Ok(Some(LandingWork {
        epic_id: ticket.epic_id,
        author: change.author,
        reviewers: memory::unique(reviewers),
        base: change.base_commit,
        oracle: runs.last().map(|oracle| WorkOracle { kind: oracle.kind, command: oracle.command.clone(), at }),
        memories_used: used,
        memories_made: Vec::new(),
        recipe: change.recipe_id.map(|id| RecipeUse { id, how: RecipeOrigin::Replayed }),
        status: LandingStatus::Live,
        reason: None,
        steps: WorkSteps::default(),
    }))
}

/// The newest record that matches, in whichever repo.
pub fn find_record<'a>(department: &'a Department, matches: impl Fn(&LandingRecord) -> bool) -> Option<(Site<'a>, LandingRecord)> {
    department.sites().find_map(|site| Some((site, site.landings().all().into_iter().rfind(|record| matches(record))?)))
}

/// The tickets with no landing left on the tree: what they said about the code is not true any more.
pub fn dead_tickets(department: &Department) -> Vec<String> {
    let mut is_live: IndexMap<String, bool> = IndexMap::new();
    for record in department.sites().flat_map(|site| site.landings().all()) {
        let live = record.is_live();
        *is_live.entry(record.ticket_id).or_default() |= live;
    }
    is_live.into_iter().filter(|(_, live)| !live).map(|(ticket, _)| ticket).collect()
}

/// The open facts from landings that are on the tree.
fn standing_facts(department: &Department) -> HashSet<String> {
    let works = department.sites().flat_map(|site| site.landings().all()).filter_map(|record| record.work);
    let facts = works.filter(|work| work.status == LandingStatus::Live).flat_map(|work| work.memories_made);
    facts.filter(|fact| fact.closed.is_none()).map(|fact| fact.id).collect()
}

/// Steps that nobody waits for: a failure is for the log, and the next run tries again.
fn attempt(site: &Site, cr_id: &str, step: &str, work: impl FnOnce() -> Result<()>) -> bool {
    is_done(site, cr_id, step, work())
}

fn is_done(site: &Site, cr_id: &str, step: &str, done: Result<()>) -> bool {
    done.inspect_err(|error| {
        LOG.warn(format_args!("{cr_id}{}: {step} is still open: {error:#}", site.repo.map(|repo| format!(" in {repo}")).unwrap_or_default()))
    })
    .is_ok()
}

impl Site<'_> {
    pub fn landings(&self) -> Landings {
        Landings::of(&self.store, self.repo)
    }

    /// Changes the work of a record as it is on the disk; the caller's copy when the record is gone.
    fn change_work(&self, record: &LandingRecord, change: impl FnOnce(&mut LandingWork)) -> Result<LandingRecord> {
        let updated = self.landings().update(record, |record| {
            if let Some(work) = &mut record.work {
                change(work);
            }
        })?;
        Ok(updated.unwrap_or_else(|| record.clone()))
    }

    /// Does what the landing still owes: the entry in the tree of checkpoints, the credit of the memories, the recipe.
    pub async fn settle_landing(&self, record: &LandingRecord) -> Result<LandingRecord> {
        let mut record = record.clone();
        let Some(work) = record.work.clone().filter(|work| work.status == LandingStatus::Live) else { return Ok(record) };
        let cr_id = record.cr_id.clone();
        if let Some(memory) = &self.memory {
            if work.steps.indexed != Some(true) {
                attempt(self, &cr_id, "its entry in the memory tree", || {
                    self.index(&**memory, &record)?;
                    record = self.change_work(&record, |work| work.steps.indexed = Some(true))?;
                    Ok(())
                });
            }
            if work.steps.credited != Some(true) {
                attempt(self, &cr_id, "the credit of its memories", || {
                    memory.credit(&cr_id, &work.memories_used.injected, &work.memories_used.cited)?;
                    record = self.change_work(&record, |work| work.steps.credited = Some(true))?;
                    Ok(())
                });
            }
        }
        if work.steps.recipe.is_none() && self.repo.is_none() && self.recipes.is_some() {
            record = self.capture_recipe(record, &work).await?;
        }
        Ok(record)
    }

    /// One entry for the checkpoint, which the whole batch shares.
    fn index(&self, memory: &dyn OrgMemory, record: &LandingRecord) -> Result<()> {
        let batch: Vec<LandingRecord> = self.landings().all().into_iter().filter(|other| other.checkpoint_id == record.checkpoint_id).collect();
        let mut titles = Vec::new();
        for id in memory::unique(batch.iter().map(|record| record.ticket_id.clone())) {
            let title = self.store.get::<Ticket>(&id)?.map(|ticket| ticket.title).unwrap_or_default();
            titles.push(js::trim(&format!("{id} {title}")).to_string());
        }
        let files = memory::unique(batch.iter().flat_map(LandingRecord::paths).map(str::to_string));
        memory.index_landing(&record.checkpoint_id, &titles.join("; "), &files)
    }

    async fn capture_recipe(&self, record: LandingRecord, work: &LandingWork) -> Result<LandingRecord> {
        let Some(recipes) = &self.recipes else { return Ok(record) };
        let is_partial = record.files.values().any(|file| file.omitted == Some(true));
        let Some(oracle) = work.oracle.as_ref().filter(|_| work.recipe.is_none() && !is_partial) else {
            return self.change_work(&record, |work| work.steps.recipe = Some(RecipeStep::Done));
        };
        let Some(ticket) = self.store.get::<Ticket>(&record.ticket_id)? else { return Ok(record) };
        let record = self.change_work(&record, |work| work.steps.recipe = Some(RecipeStep::Started))?;
        let landing = RecipeCapture {
            intent: &memory::query_of(&ticket),
            checkpoint_id: &record.checkpoint_id,
            files: record.files.iter().map(|(path, file)| (path.as_str(), file.before.as_deref(), file.after.as_deref())).collect(),
            oracle: SoulOracle { kind: oracle.kind, passed: true, command: oracle.command.clone(), signature: None },
        };
        let recipe = match recipes.capture(&landing).await {
            Ok(Captured::Recipe(recipe)) => {
                LOG.info(format_args!("{}: recipe {} ({})", record.cr_id, recipe.how, js::truncate(&recipe.id, 12)));
                Some(recipe)
            }
            Ok(Captured::Skipped(why)) => {
                LOG.info(format_args!("{}: no recipe ({why})", record.cr_id));
                None
            }
            Err(error) => {
                LOG.warn(format_args!("{}: no recipe ({error:#})", record.cr_id));
                return Ok(record);
            }
        };
        self.change_work(&record, |work| {
            work.steps.recipe = Some(RecipeStep::Done);
            work.recipe = recipe.or(work.recipe.take());
        })
    }

    /// Closes the facts of a landing that is off the tree. An older fact that one of them replaced is true again, unless its own
    /// landing is gone, too.
    fn close_facts(&self, record: &LandingRecord, by: LandingStatus, reason: &str) -> Result<()> {
        let made: Vec<&LandingMemory> = record.work.iter().flat_map(|work| &work.memories_made).filter(|fact| fact.kind.is_state()).collect();
        if made.is_empty() {
            return Ok(());
        }
        let Some(memory) = &self.memory else { anyhow::bail!("there is no memory") };
        let ids: Vec<String> = made.iter().map(|fact| fact.id.clone()).collect();
        let closed: HashMap<String, String> =
            memory.close_state(&ids, &dead_tickets(self), reason)?.into_iter().map(|closed| (closed.id, closed.closed_at)).collect();
        if closed.is_empty() {
            return Ok(());
        }
        let standing = standing_facts(self);
        for fact in made.iter().filter(|fact| closed.contains_key(&fact.id)) {
            if let Some(older) = fact.replaces.as_ref().filter(|older| standing.contains(*older)) {
                attempt(self, &record.cr_id, "an older fact", || memory.unsupersede(older, &fact.id, reason).map(drop));
            }
        }
        self.change_work(record, |work| {
            for fact in work.memories_made.iter_mut().filter(|fact| fact.kind.is_state()) {
                if let Some(at) = closed.get(&fact.id) {
                    fact.closed = Some(Closure { at: at.clone(), by });
                }
            }
        })?;
        Ok(())
    }

    /// Takes back what an undone landing gave. The Brain may have gone back to an older state since, so this runs again each time.
    pub fn settle_undone(&self, record: &LandingRecord) -> Result<()> {
        let Some(work) = record.work.as_ref().filter(|work| work.status != LandingStatus::Live) else { return Ok(()) };
        let reason = work.reason.as_deref().unwrap_or(work.status.as_str());
        let are_closed = attempt(self, &record.cr_id, "closing its facts", || self.close_facts(record, work.status, reason));
        if work.status != LandingStatus::Reverted || work.steps.undone == Some(true) {
            return Ok(());
        }
        let is_withdrawn = attempt(self, &record.cr_id, "taking its credit back", || {
            if let Some(memory) = &self.memory {
                memory.withdraw_credit(&record.cr_id)?;
            }
            if let (Some(recipes), Some(recipe)) = (&self.recipes, &work.recipe) {
                recipes.undo(recipe)?;
            }
            Ok(())
        });
        if are_closed && is_withdrawn {
            self.change_work(record, |work| work.steps.undone = Some(true))?;
        }
        Ok(())
    }

    /// Compares the records with the files, and marks the landings that the user took off the tree or brought back.
    async fn follow_tree(&self, followed: &mut Followed) -> Result<()> {
        // What a crash left half done is not what the user chose.
        if RevertJournal::exists(&self.store, self.repo) || LandingJournal::read(&self.store, self.repo).is_some() {
            return Ok(());
        }
        let records = self.landings().all();
        let status = |record: &LandingRecord| record.work.as_ref().map(|work| work.status).filter(|status| *status != LandingStatus::Reverted);
        if records.iter().all(|record| status(record).is_none()) {
            return Ok(());
        }
        let mut hashes = HashMap::new();
        for path in paths_of(&records) {
            let text = self.ports.lander.read(&path).await?;
            hashes.insert(path, text.map(|text| crypto::sha256_hex(&text)));
        }
        let standing = tree_standing(&records, &hashes);
        for record in &records {
            match (status(record), standing.get(record.cr_id.as_str())) {
                (Some(LandingStatus::Live), Some(Standing::Gone)) => {
                    self.change_work(record, |work| {
                        work.status = LandingStatus::OffTree;
                        work.reason = Some("a checkpoint from before this landing was restored".into());
                    })?;
                    LOG.info(format_args!("{}: no longer on the tree (a checkpoint was restored); what it recorded about the code is closed", record.cr_id));
                    followed.off_tree.push(record.cr_id.clone());
                }
                (Some(LandingStatus::OffTree), Some(Standing::There)) => {
                    self.bring_back(record)?;
                    LOG.info(format_args!("{}: back on the tree", record.cr_id));
                    followed.back_on_tree.push(record.cr_id.clone());
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Opens the facts again that went with the landing.
    fn bring_back(&self, record: &LandingRecord) -> Result<()> {
        let facts = || record.work.iter().flat_map(|work| &work.memories_made);
        let went = |fact: &LandingMemory| fact.closed.as_ref().filter(|closed| closed.by == LandingStatus::OffTree).map(|closed| closed.at.clone());
        let rows: Vec<ClosedMemory> = facts().filter_map(|fact| Some(ClosedMemory { id: fact.id.clone(), closed_at: went(fact)? })).collect();
        if !rows.is_empty() {
            let Some(memory) = &self.memory else { return Ok(()) };
            let reason = format!("{} is back on the tree", record.cr_id);
            let opened = memory.reopen_state(&rows, &reason)?;
            for fact in facts().filter(|fact| opened.contains(&fact.id)) {
                if let Some(older) = &fact.replaces {
                    attempt(self, &record.cr_id, "an older fact", || memory.supersede(older, &fact.id, &reason).map(drop));
                }
            }
        }
        self.change_work(record, |work| {
            work.status = LandingStatus::Live;
            work.reason = None;
            for fact in &mut work.memories_made {
                fact.closed.take_if(|closed| closed.by == LandingStatus::OffTree);
            }
        })?;
        Ok(())
    }
}

/// The Department reverted this landing. What fails is tried again by the next run.
pub fn landing_reverted(department: &Department, cr_id: &str, reason: &str) {
    let Some((site, record)) = find_record(department, |record| record.cr_id == cr_id && record.work.is_some()) else { return };
    attempt(&site, cr_id, "correcting its memory", || {
        let record = site.change_work(&record, |work| {
            if work.status != LandingStatus::Reverted {
                work.status = LandingStatus::Reverted;
                work.reason = Some(js::truncate(reason, 500).into());
            }
        })?;
        site.settle_undone(&record)
    });
}

/// Keeps the facts that the Librarian filed from a landing. When it was undone meanwhile, they close at once.
pub fn record_facts(department: &Department, ticket_id: &str, facts: &[LandingMemory]) -> Result<()> {
    let Some((site, record)) = find_record(department, |record| record.ticket_id == ticket_id).filter(|(_, record)| record.work.is_some()) else {
        return Ok(());
    };
    let record = site.change_work(&record, |work| {
        for fact in facts {
            if !work.memories_made.iter().any(|known| known.id == fact.id) {
                work.memories_made.push(fact.clone());
            }
        }
        work.steps.librarian = Some(true);
    })?;
    site.settle_undone(&record)
}

/// Where the tree stands to one landing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// Every file that it changed is as before it.
    Gone,
    /// No file is, and at least one is known to have it.
    There,
    Unknown,
}

/// Looks for the hash of each file in its history: before and after the first landing, before and after the second, and so on. A hash
/// that is not there is the user's own edit and says nothing. One that is there twice counts as the later one, so that in doubt a
/// landing stays live.
pub fn tree_standing<'a>(records: &'a [LandingRecord], hashes: &HashMap<String, Option<String>>) -> HashMap<&'a str, Standing> {
    let mut in_order: Vec<&LandingRecord> = records.iter().collect();
    in_order.sort_by_key(|record| record.seq);
    let mut histories: HashMap<&str, Vec<(Option<&str>, Option<&str>)>> = HashMap::new();
    for record in in_order {
        for (path, file) in &record.files {
            let states = histories.entry(path).or_default();
            states.extend([(None, file.before_sha.as_deref()), (Some(record.cr_id.as_str()), file.after_sha.as_deref())]);
        }
    }
    let standing_of = |record: &LandingRecord| {
        let (mut gone, mut there, mut changed) = (0, 0, 0);
        for (path, _) in record.files.iter().filter(|(_, file)| file.before_sha != file.after_sha) {
            changed += 1;
            let states = &histories[path.as_str()];
            let now = hashes.get(path).and_then(Option::as_deref);
            let landed = states.iter().position(|(cr_id, _)| *cr_id == Some(record.cr_id.as_str()));
            match states.iter().rposition(|(_, sha)| *sha == now) {
                Some(at) if Some(at) < landed => gone += 1,
                Some(_) => there += 1,
                None => {}
            }
        }
        match (gone, there) {
            (gone, _) if gone > 0 && gone == changed => Standing::Gone,
            (0, there) if there > 0 => Standing::There,
            _ => Standing::Unknown,
        }
    };
    records.iter().map(|record| (record.cr_id.as_str(), standing_of(record))).collect()
}

/// What [`reconcile`] found, by change request.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Followed {
    pub off_tree: Vec<String>,
    pub back_on_tree: Vec<String>,
}

/// Brings the Brain in line with the tree: follows checkpoints that the user restored, and finishes steps that a crash cut short. For
/// the start of a run and after a restore. It lands nothing again, and it cannot stop a run.
pub async fn reconcile(department: &Department) -> Followed {
    let mut followed = Followed::default();
    for site in department.sites() {
        let _tree = site.lock_tree().await;
        if let Err(error) = site.follow_tree(&mut followed).await {
            LOG.warn(format_args!("work records not checked against the tree: {error:#}"));
        }
    }
    // After all repos: a ticket is dead only when it is off every tree.
    for site in department.sites() {
        for record in site.landings().all() {
            let settled = if record.is_live() { site.settle_landing(&record).await.map(drop) } else { site.settle_undone(&record) };
            is_done(&site, &record.cr_id, "a step", settled);
        }
    }
    followed
}

/// The newest landings, at most five in a repo, from which the Librarian has filed nothing yet. The running half does it at the start
/// of a run.
pub fn not_filed(site: &Site) -> Result<Vec<LandingRecord>> {
    let mut open = Vec::new();
    for record in site.landings().all() {
        let is_open = record.work.as_ref().is_some_and(|work| work.status == LandingStatus::Live && work.steps.librarian != Some(true));
        if is_open {
            open.push(record);
        }
    }
    open.drain(..open.len().saturating_sub(5));
    let mut landed = Vec::new();
    for record in open {
        if site.store.get::<Ticket>(&record.ticket_id)?.is_some_and(|ticket| ticket.state.is_landed()) {
            landed.push(record);
        }
    }
    Ok(landed)
}

#[cfg(test)]
mod tests;
