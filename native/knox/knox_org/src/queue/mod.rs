// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The merge queue (`mergeQueue.ts`, ORG-061): changes that are approved and tested land one after the other, and the tree of the user is
//! green after each. There is one queue for each repo of a store, by priority and then by arrival.
//!
//! For each change:
//!
//! 1. its checkout must still have the approved head;
//! 2. it is [rebased](rebase) on what the tree of the user has now, file by file;
//! 3. the result goes on a [copy](crate::ports::QueueTree) of that tree and is verified there, so a red one costs nothing;
//! 4. exactly the verified contents [land](land), after a checkpoint.
//!
//! Several that wait are verified together (ORG-062). When that is red, bisecting finds the first change that turns the tree red: those
//! before it land, it goes back to its author, and the rest wait again. One that waited behind such a change too often is tried alone.
//!
//! A change goes back to its author (`in_progress`) after a conflict or when its integration is not green, on a checkout that starts from
//! what is on the tree. Nothing is ever applied by half.

mod land;
pub mod rebase;

use crate::changes::CapturedChange;
use crate::department::{Department, LOG, Site};
use crate::hooks;
use crate::landing::revert::OnCallResult;
use crate::policy::is_protected_path;
use crate::ports::{FileContents, OrgLander, QueueTree, VerifyPurpose, VerifyTarget, Writes};
use crate::trees::{FileVersions, TicketTree};
use crate::types::*;
use crate::workflow::{OrgActor, current_change_request};
use anyhow::{Context, Result, anyhow};
use knox_util::js;
use parking_lot::Mutex;
use rebase::{Conflict, Rebased, format_conflicts, rebase};
use std::collections::HashMap;
use std::ops::ControlFlow::{self, Break, Continue};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};
use tokio::sync::oneshot;

/// When the tree of the user is verified after a landing (ORG-111, ORG-113).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PostLandVerify {
    /// After changes of L3.
    #[default]
    Risky,
    Always,
    Never,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueueOptions {
    /// How many changes are verified together, at most 16; 1 is each alone.
    pub batch_size: usize,
    /// How often a ticket can wait behind the change that broke its batch, before it is tried alone.
    pub max_batch_retries: usize,
    pub post_land_verify: PostLandVerify,
}

impl Default for QueueOptions {
    fn default() -> Self {
        Self { batch_size: 4, max_batch_retries: 2, post_land_verify: PostLandVerify::default() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LandOutcome {
    Landed,
    /// It is with its author again.
    Bounced,
    /// Something else is in the way; the ticket is still `queued`.
    NotStarted,
}

/// What became of a ticket in the queue (`LandStageResult`).
#[derive(Clone, Debug, PartialEq)]
pub struct Land {
    pub outcome: LandOutcome,
    pub ticket: Ticket,
    /// Why it did not land.
    pub reason: Option<String>,
    pub checkpoint_id: Option<String>,
    /// Of the verification, or the conflicts.
    pub output: Option<String>,
    /// Files that were merged into a tree that had moved.
    pub rebased: Vec<String>,
    pub conflicts: Vec<Conflict>,
    /// The tickets that landed together, with this one.
    pub batch: Vec<String>,
    /// Every verification for this landing.
    pub oracles: Vec<SoulOracle>,
    /// When the tree was red afterwards.
    pub incident: Option<OnCallResult>,
}

impl Land {
    fn new(outcome: LandOutcome, ticket: Ticket) -> Self {
        Self {
            outcome,
            ticket,
            reason: None,
            checkpoint_id: None,
            output: None,
            rebased: Vec::new(),
            conflicts: Vec::new(),
            batch: Vec::new(),
            oracles: Vec::new(),
            incident: None,
        }
    }

    fn not_started(ticket: &Ticket, reason: impl Into<String>) -> Self {
        Self { reason: Some(reason.into()), ..Self::new(LandOutcome::NotStarted, ticket.clone()) }
    }

    pub fn is_landed(&self) -> bool {
        self.outcome == LandOutcome::Landed
    }
}

/// What a queue has done since the program started, for tests and the bench.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QueueStats {
    /// The tickets in the order in which they were done.
    pub history: Vec<String>,
    pub verifies: usize,
    /// Those of them that looked for the change that broke a batch.
    pub bisect_probes: usize,
    pub landed_batches: Vec<usize>,
    /// Runs of all tests on a copy, for changes of L3 (ORG-113).
    pub canaries: usize,
    pub post_land_verifies: usize,
}

// The queue

struct Entry {
    department: Department,
    repo: Option<String>,
    lander: Arc<dyn OrgLander>,
    ticket_id: String,
    rank: (Priority, u64),
    retries: usize,
    /// It is tried alone, and with all tests.
    is_risky: bool,
    answer: oneshot::Sender<Result<Land>>,
}

#[derive(Default)]
struct State {
    entries: Vec<Entry>,
    is_running: bool,
    arrivals: u64,
    stats: QueueStats,
}

#[derive(Default)]
struct Queue(Mutex<State>);

impl Queue {
    fn of(site: &Site) -> Arc<Self> {
        static QUEUES: LazyLock<Mutex<HashMap<(PathBuf, Option<String>), Arc<Queue>>>> = LazyLock::new(Default::default);
        Arc::clone(QUEUES.lock().entry((site.store.info.path.clone(), site.repo.map(str::to_string))).or_default())
    }

    fn count(&self, count: impl FnOnce(&mut QueueStats)) {
        count(&mut self.0.lock().stats);
    }

    /// The tickets to land next. `None` ends the run of the queue: the next one that arrives starts it again.
    fn pick(&self) -> Option<Vec<Entry>> {
        let mut state = self.0.lock();
        // Nobody waits for them any more: their run was stopped.
        state.entries.retain(|entry| !entry.answer.is_closed());
        state.entries.sort_by_key(|entry| entry.rank);
        let Some(first) = state.entries.first() else {
            state.is_running = false;
            return None;
        };
        let options = first.department.queue;
        let is_alone = first.is_risky || first.retries >= options.max_batch_retries;
        let size = if is_alone { 1 } else { options.batch_size.clamp(1, 16) };
        let lander = first.lander.clone();
        let (mut picked, mut rest) = (Vec::new(), Vec::new());
        for entry in state.entries.drain(..) {
            let fits = picked.is_empty() || !entry.is_risky && std::ptr::addr_eq(Arc::as_ptr(&entry.lander), Arc::as_ptr(&lander));
            if fits && picked.len() < size { picked.push(entry) } else { rest.push(entry) }
        }
        state.entries = rest;
        Some(picked)
    }
}

/// Frees the queue when its run ends in the middle, so that nobody waits for an answer that never comes.
struct Running(Option<Arc<Queue>>);

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(queue) = self.0.take() {
            let mut state = queue.0.lock();
            state.is_running = false;
            state.entries.clear();
        }
    }
}

async fn run(queue: Arc<Queue>) {
    let mut running = Running(Some(queue.clone()));
    loop {
        // Tickets that arrive in the same moment are verified together.
        tokio::task::yield_now().await;
        let Some(picked) = queue.pick() else { break };
        match land_picked(&picked, &queue).await {
            Err(error) => {
                for entry in picked {
                    queue.count(|stats| stats.history.push(entry.ticket_id));
                    entry.answer.send(Err(anyhow!("{error:#}"))).ok();
                }
            }
            Ok(answers) => {
                for (mut entry, answer) in picked.into_iter().zip(answers) {
                    match answer {
                        Some(answer) => {
                            queue.count(|stats| stats.history.push(entry.ticket_id));
                            entry.answer.send(answer).ok();
                        }
                        None => {
                            entry.retries += 1;
                            queue.0.lock().entries.push(entry);
                        }
                    }
                }
            }
        }
    }
    running.0 = None;
}

impl Site<'_> {
    /// Puts a `queued` ticket in the merge queue, and waits until it has landed or goes back to its author (`enqueueLand`). A landing that
    /// has begun ends also when nobody waits for it.
    pub async fn land(&self, ticket_id: &str) -> Result<Land> {
        let ticket = self.ticket_in(ticket_id, &[TicketState::Queued])?;
        let queue = Queue::of(self);
        let (answer, landed) = oneshot::channel();
        {
            let mut state = queue.0.lock();
            state.arrivals += 1;
            let entry = Entry {
                department: self.department.clone(),
                repo: self.repo.map(str::to_string),
                lander: self.ports.lander.clone(),
                ticket_id: ticket.id,
                rank: (ticket.priority, state.arrivals),
                retries: 0,
                is_risky: ticket.risk == RiskLevel::L3,
                answer,
            };
            state.entries.push(entry);
            if !state.is_running {
                state.is_running = true;
                tokio::spawn(run(queue.clone()));
            }
        }
        landed.await.context("the merge queue stopped")?
    }

    /// Verifies a change on a copy of the tree as it is now, without a landing. The error says why it cannot land.
    pub async fn try_change(&self, ticket: &Ticket, change: &ChangeRequest, label: &str) -> Result<Result<(), String>> {
        let place = self.repo.unwrap_or("primary");
        let conflict = |why: String| Ok(Err(format!("does not apply on {place} (conflict: {why})")));
        let trees = &self.ports.trees;
        let tree = trees.open(ticket).await?;
        let versions = trees.versions(&tree, &change.diffstat.keys().cloned().collect::<Vec<_>>()).await;
        if trees.capture(&tree).await?.diff_hash != change.head_diff_hash {
            return conflict(format!("the worktree no longer matches the approved head of {}", change.id));
        }
        let versions = versions?;
        let rebased = rebase_on(self, &versions, &FileContents::new()).await?;
        if !rebased.conflicts.is_empty() {
            let conflicts: Vec<String> = rebased.conflicts.iter().map(|conflict| format!("{}: {}", conflict.path, conflict.reason)).collect();
            return conflict(conflicts.join("; "));
        }
        let copy = self.ports.lander.queue_tree(label).await?;
        let verified = match copy.write(&rebased.writes(&versions)).await {
            Ok(()) => self.ports.verifier.verify(&copy.target()).await,
            Err(error) => Err(error),
        };
        copy.dispose().await;
        let verified = verified?;
        let is_not = match verified.oracle {
            Some(oracle) if oracle.passed => return Ok(Ok(())),
            Some(_) => "red",
            None => "not verified",
        };
        Ok(Err(format!("{place} is {is_not} with it: {}", js::slice(&verified.output, -1_500, None))))
    }

    pub fn queue_stats(&self) -> QueueStats {
        Queue::of(self).0.lock().stats.clone()
    }
}

// One batch

/// A change that may be integrated.
struct Prepared {
    ticket: Ticket,
    change: ChangeRequest,
    tree: TicketTree,
    versions: FileVersions,
}

/// One that fits on the tree and on the changes before it.
struct Integrated {
    entry: usize,
    ticket: Ticket,
    change: ChangeRequest,
    tree: TicketTree,
    versions: FileVersions,
    rebased: Rebased,
}

impl Prepared {
    fn is_binary(&self) -> bool {
        self.versions.values().any(|version| version.is_binary)
    }
}

/// An answer for each entry; one without goes back to the queue.
type Answers = Vec<Option<Result<Land>>>;

/// Sends a change back to its author.
fn bounce(site: &Site, release: &OrgActor, change: &ChangeRequest, reason: String) -> Result<Land> {
    site.set_change_state(change, ChangeRequestState::Bounced, &release.seat)?;
    let ticket = site.step(&change.ticket_id, TicketState::InProgress, release, &reason)?;
    LOG.info(format_args!("{}: bounced ({reason})", change.ticket_id));
    Ok(Land { reason: Some(reason), ..Land::new(LandOutcome::Bounced, ticket) })
}

fn release_actor(site: &Site) -> Result<Option<OrgActor>> {
    site.first_with_role(OrgRole::Release).map(|seat| site.actor(seat.id())).transpose()
}

/// What needs no copy of the tree: the seat, the change and its approved patch, and the checkout with the approved head.
async fn prepare(site: &Site<'_>, ticket_id: &str) -> Result<ControlFlow<Land, Prepared>> {
    let ticket = site.ticket_in(ticket_id, &[TicketState::Queued])?;
    let stop = |reason: &str| Ok(Break(Land::not_started(&ticket, reason)));
    let Some(release) = release_actor(site)? else { return stop("no Release seat") };
    let Some(change) = current_change_request(&site.store, &ticket.id)? else { return stop("no change request") };
    if change.read_patch().is_none() {
        return stop(&format!("{} patch is missing or does not match the approved hash", change.id));
    }
    let trees = &site.ports.trees;
    let tree = trees.open(&ticket).await?;
    let paths: Vec<String> = change.diffstat.keys().cloned().collect();
    // The files before the hash: what lands is then what the hash is about.
    let versions = trees.versions(&tree, &paths).await;
    let CapturedChange { diff_hash, files, .. } = trees.capture(&tree).await?;
    let back = |reason: String| Ok(Break(bounce(site, &release, &change, reason)?));
    if diff_hash != change.head_diff_hash {
        return back(format!("the ticket worktree no longer matches the approved head of {}; re-submit it for review", change.id));
    }
    // ORG-102: whatever the scope says.
    if let Some(path) = files.iter().chain(&paths).find(|path| is_protected_path(path)) {
        return back(format!("{} changes {path}, which only the CEO may change; remove it from the change", change.id));
    }
    let hooks = match &site.hooks {
        Some(load) => load().await,
        None => None,
    };
    if let Err(denied) = hooks::pre_land(hooks.as_deref(), &ticket, &change, &files).await {
        return back(format!("PreLand hook denied the land: {denied}"));
    }
    Ok(Continue(Prepared { versions: versions?, ticket, change, tree }))
}

/// Rebases a change on the tree with the changes before it.
async fn rebase_on(site: &Site<'_>, versions: &FileVersions, ahead: &FileContents) -> Result<Rebased> {
    let mut current = FileContents::new();
    for (path, version) in versions {
        let now = match ahead.get(path) {
            Some(text) => text.clone(),
            None => site.ports.lander.read_as(path, version.is_binary).await?,
        };
        current.insert(path.clone(), now);
    }
    Ok(rebase(versions, current))
}

/// What these changes put on the tree together, the later ones on top.
fn writes_of(batch: &[Integrated]) -> Writes {
    let mut all = Writes::default();
    for change in batch {
        let Writes { texts, bytes, modes } = change.rebased.writes(&change.versions);
        all.texts.extend(texts);
        all.bytes.extend(bytes);
        all.modes.extend(modes);
    }
    all
}

/// What a verification says. The verdict is `oracle`: every one of the `runs` passed.
struct Verdict {
    oracle: Option<SoulOracle>,
    output: String,
    runs: Vec<SoulOracle>,
}

impl Verdict {
    fn is_green(&self) -> bool {
        self.oracle.as_ref().is_some_and(|oracle| oracle.passed)
    }
}

/// Verifies these changes on a copy of the user's tree; one of L3 with all tests, too (ORG-113).
async fn verify(site: &Site<'_>, batch: &[Integrated], queue: &Queue) -> Result<Verdict> {
    queue.count(|stats| stats.verifies += 1);
    let label: Vec<&str> = batch.iter().map(|change| change.change.id.as_str()).collect();
    let tree = site.ports.lander.queue_tree(&label.join("+")).await?;
    let verdict = verify_in(site, batch, &*tree, queue).await;
    tree.dispose().await;
    verdict
}

async fn verify_in(site: &Site<'_>, batch: &[Integrated], tree: &dyn QueueTree, queue: &Queue) -> Result<Verdict> {
    tree.write(&writes_of(batch)).await?;
    let target = tree.target();
    let verified = site.ports.verifier.verify(&target).await?;
    let verdict = Verdict { runs: verified.oracle.iter().cloned().collect(), oracle: verified.oracle, output: verified.output };
    if !verdict.is_green() || batch.iter().all(|change| change.ticket.risk != RiskLevel::L3) {
        return Ok(verdict);
    }
    let tests = site.ports.verifier.verify(&VerifyTarget { purpose: VerifyPurpose::Tests, ..target }).await?;
    queue.count(|stats| stats.canaries += 1);
    let Some(oracle) = tests.oracle else {
        let output = format!("{}\n\nCanary (full tests): not verified. {}", verdict.output, tests.output);
        return Ok(Verdict { oracle: None, output, ..verdict });
    };
    let mut runs = verdict.runs;
    runs.push(oracle.clone());
    if oracle.passed {
        return Ok(Verdict { runs, ..verdict });
    }
    Ok(Verdict { oracle: Some(oracle), output: format!("Canary (full tests) red:\n{}", tests.output), runs })
}

async fn land_picked(entries: &[Entry], queue: &Queue) -> Result<Answers> {
    let first = entries.first().context("an empty batch")?;
    let site = first.department.site(first.repo.as_deref())?;
    // Nobody else writes to the tree of the user until the batch is done.
    let _tree = site.lock_tree().await;
    let mut answers: Answers = entries.iter().map(|_| None).collect();
    let batch = integrate(&site, entries, &mut answers).await?;
    if batch.is_empty() {
        return Ok(answers);
    }
    let release = release_actor(&site)?.context("no Release seat")?;
    let whole = verify(&site, &batch, queue).await?;
    let (green, culprit) = if whole.is_green() { ((batch.len(), Some(whole)), None) } else { find_culprit(&site, &batch, whole, queue).await? };
    let mut is_on_tree = green.0 > 0;
    if let (count, Some(verdict)) = green {
        let landed = land::land(&site, &release, &batch[..count], &verdict, queue, entries).await?;
        for (change, land) in batch.iter().zip(landed) {
            is_on_tree &= land.as_ref().is_some_and(|land| land.is_landed() && land.incident.is_none());
            answers[change.entry] = land.map(Ok);
        }
    }
    if let Some((index, red)) = culprit {
        answers[batch[index].entry] = Some(bounce_culprit(&site, &release, &batch, index, is_on_tree, red).await);
    }
    Ok(answers)
}

/// The changes that fit on the tree together. The others get their answer, or wait for the next batch.
async fn integrate(site: &Site<'_>, entries: &[Entry], answers: &mut Answers) -> Result<Vec<Integrated>> {
    let mut batch: Vec<Integrated> = Vec::new();
    let mut ahead = FileContents::new();
    // Binary files and changes of L3 are never integrated with others.
    let mut is_alone = false;
    for (index, entry) in entries.iter().enumerate() {
        if is_alone {
            break;
        }
        let prepared = match prepare(site, &entry.ticket_id).await {
            Ok(Continue(prepared)) => prepared,
            Ok(Break(land)) => {
                answers[index] = Some(Ok(land));
                continue;
            }
            Err(error) => {
                answers[index] = Some(Err(error));
                continue;
            }
        };
        let must_be_alone = prepared.is_binary() || prepared.ticket.risk == RiskLevel::L3;
        if must_be_alone && !batch.is_empty() {
            continue;
        }
        let Prepared { ticket, change, tree, versions } = prepared;
        let rebased = match rebase_on(site, &versions, &ahead).await {
            Ok(rebased) => rebased,
            Err(error) => {
                answers[index] = Some(Err(error));
                continue;
            }
        };
        let integrated = Integrated { entry: index, ticket, change, tree, versions, rebased };
        if !integrated.rebased.conflicts.is_empty() {
            // Against a change of this batch, it is tried again after that one landed.
            if batch.is_empty() {
                answers[index] = Some(bounce_conflict(site, integrated).await);
            }
            continue;
        }
        ahead.extend(integrated.rebased.files.clone());
        batch.push(integrated);
        is_alone = must_be_alone;
    }
    Ok(batch)
}

async fn bounce_conflict(site: &Site<'_>, change: Integrated) -> Result<Land> {
    site.ports.trees.rebase(&change.tree, &change.rebased.writes(&change.versions)).await?;
    let conflicts = change.rebased.conflicts;
    let paths: Vec<&str> = conflicts.iter().map(|conflict| conflict.path.as_str()).collect();
    let reason = format!("conflict with changes that landed on the tree: {}", paths.join(", "));
    let release = release_actor(site)?.context("no Release seat")?;
    let land = bounce(site, &release, &change.change, reason)?;
    Ok(Land { output: Some(format_conflicts(&conflicts)), conflicts, ..land })
}

/// How many changes from the first on are green together, with what the verification said.
type Green = (usize, Option<Verdict>);

/// Bisects a red batch: the changes before the culprit, and the culprit with the verdict that names it.
async fn find_culprit(site: &Site<'_>, batch: &[Integrated], whole: Verdict, queue: &Queue) -> Result<(Green, Option<(usize, Verdict)>)> {
    // The first `red` changes are red together, and the first `green.0` are green; none is the tree as it is.
    let (mut green, mut red, mut verdict): (Green, usize, Verdict) = ((0, None), batch.len(), whole);
    while red - green.0 > 1 {
        let middle = usize::midpoint(green.0, red);
        queue.count(|stats| stats.bisect_probes += 1);
        let probe = verify(site, &batch[..middle], queue).await?;
        if probe.is_green() { green = (middle, Some(probe)) } else { (red, verdict) = (middle, probe) }
    }
    Ok((green, Some((red - 1, verdict))))
}

/// The author goes on with what was red: the changes before it as well, unless they are on the tree of the user now.
async fn bounce_culprit(site: &Site<'_>, release: &OrgActor, batch: &[Integrated], index: usize, is_on_tree: bool, red: Verdict) -> Result<Land> {
    let culprit = &batch[index];
    let from = if is_on_tree { index } else { 0 };
    if let Err(error) = site.ports.trees.rebase(&culprit.tree, &writes_of(&batch[from..=index])).await {
        LOG.warn(format_args!("{}: its checkout is still the old one: {error:#}", culprit.ticket.id));
    }
    let list = |label: &str, items: Vec<&str>| if items.is_empty() { String::new() } else { format!(" ({label} {})", items.join(", ")) };
    let ahead = batch[..index].iter().map(|change| change.ticket.id.as_str()).collect();
    let moved = culprit.rebased.moved.iter().map(String::as_str).collect();
    let why = if red.oracle.is_some() { "is red" } else { "could not be verified" };
    let reason = format!("the integrated tree {why}{}{}", list("on top of", ahead), list("after rebasing", moved));
    let land = bounce(site, release, &culprit.change, reason)?;
    Ok(Land { output: Some(red.output), rebased: culprit.rebased.moved.clone(), ..land })
}

#[cfg(test)]
mod tests;
