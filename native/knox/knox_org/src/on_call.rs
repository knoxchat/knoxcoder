// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! On-call (ORG-111): a red check of the user's tree opens an incident, and the tree gets back to green.
//!
//! Code takes every step, and the SRE only tells the story. The suspects are the last landings. Copies of the tree without some of them
//! find the culprit, and its landing alone is taken back once a copy without it is green. Later landings and what the user edited since
//! stay, which they would not with the checkpoint of the landing. The culprit is cancelled, and a fix is filed for its author.
//!
//! No evidence is never a pass: a copy that cannot be verified ends the search, and an incident whose tree is not verified afterwards
//! stays open.

use crate::department::{LOG, NewMemo, Office, Site, open_criteria};
use crate::landing::revert::*;
use crate::landing::{Bisected, LandingRecord, Probe, bisect};
use crate::memory::unique;
use crate::outputs::{OutputKind, SeatOutput};
use crate::session::{SeatRequest, SeatRunner, Section};
use crate::store::By;
use crate::types::*;
use crate::work;
use crate::workflow::OrgActor;
use anyhow::{Result, bail};
use async_trait::async_trait;
use knox_util::js;
use parking_lot::Mutex;
use std::collections::HashSet;
use std::sync::Arc;

pub const MAX_SUSPECTS: usize = 8;
const MAX_OUTPUT: usize = 3_000;

fn tail(output: Option<&str>) -> String {
    let output = output.unwrap_or_default();
    if js::len(output) <= MAX_OUTPUT { output.into() } else { format!("…{}", js::slice(output, -(MAX_OUTPUT as isize), None)) }
}

fn entry(at: i64, summary: &str, soul_kind: Option<&str>) -> IncidentEntry {
    let summary = re!(r"\s+").replace_all(summary, " ");
    IncidentEntry { at, summary: js::truncate(&summary, 1_000).into(), soul_kind: soul_kind.map(str::to_string) }
}

fn verdict_of(oracle: Option<&SoulOracle>) -> (Probe, Option<&'static str>) {
    match oracle {
        None => (Probe::Unknown, None),
        Some(oracle) if oracle.passed => (Probe::Green, Some("oracle_pass")),
        Some(_) => (Probe::Red, Some("oracle_fail")),
    }
}

/// The SRE, and who acts in its place when nobody has the role.
pub struct Sre {
    /// Tells the story of an incident. Nothing waits for it.
    pub seats: Arc<dyn SeatRunner>,
}

#[async_trait]
impl OnCall for Sre {
    async fn respond(&self, site: &Site<'_>, report: RedTreeReport) -> Result<OnCallResult> {
        if RevertJournal::exists(&site.store, site.repo) {
            let reason = "an interrupted revert is not settled yet; continue the department's work first";
            return Ok(no_incident(OnCallOutcome::Inconclusive, 0, reason));
        }
        let suspects = suspects(site)?;
        let mut probes = 0;
        if report.source == RedTreeSource::UserBuild {
            if suspects.is_empty() {
                return Ok(no_incident(OnCallOutcome::NoSuspects, 0, "no department landing since the last incident"));
            }
            probes = 1;
            let reason = match probe(site, "oncall-repro", &TakeBack::default()).await.0 {
                Probe::Red => None,
                Probe::Green => Some("the department's verify command is green on the tree as it is"),
                Probe::Unknown => Some("the tree could not be verified"),
            };
            if let Some(reason) = reason {
                return Ok(no_incident(OnCallOutcome::NotReproduced, probes, reason));
            }
        }
        let incident = open_incident(site, &report, &suspects)?;
        Case { sre: self, site, report, incident, probes, actor: actor(site) }.solve(suspects).await
    }

    async fn finish_revert(&self, site: &Site<'_>, journal: &RevertJournal) -> Result<()> {
        let RevertCause::Oncall { incident_id, report, probes } = &journal.cause else { bail!("{} was not reverted by on-call", journal.ticket_id) };
        // Without its incident there is nothing to complete.
        let Some(mut incident) = site.store.get::<Incident>(incident_id)? else { return Ok(()) };
        incident.culprit = Some(journal.ticket_id.clone());
        let paths: Vec<String> = journal.files.iter().map(|file| file.path.clone()).collect();
        let record = site.landings().all().into_iter().find(|record| record.cr_id == journal.cr_id);
        let reverted = Reverted {
            change_id: journal.cr_id.clone(),
            ticket_id: journal.ticket_id.clone(),
            files: record.map_or_else(|| paths.clone(), |record| record.paths().map(str::to_string).collect()),
            paths,
            checkpoint_id: journal.checkpoint_id.clone(),
        };
        Case { sre: self, site, report: report.clone(), incident, probes: *probes, actor: actor(site) }.record(&reverted).await.map(drop)
    }
}

impl Sre {
    /// A red tree was seen outside of the queue (`reportRedTree`). Nothing lands until it is dealt with.
    pub async fn report(&self, site: &Site<'_>, report: RedTreeReport) -> Result<OnCallResult> {
        let _tree = site.lock_tree().await;
        self.respond(site, report).await
    }
}

fn no_incident(outcome: OnCallOutcome, probes: usize, reason: &str) -> OnCallResult {
    OnCallResult { incident: None, outcome, culprit: None, fix_ticket: None, probes, reason: Some(reason.into()) }
}

fn actor(office: &Office) -> String {
    office.first_of(&[OrgRole::Sre, OrgRole::HeadOfEngineering]).map_or(CEO_SEAT_ID, |seat| seat.id()).into()
}

/// The landings that an incident may blame, the oldest first: the last ones on this tree since on-call took one back.
pub fn suspects(site: &Site<'_>) -> Result<Vec<LandingRecord>> {
    let mut since = 0;
    let mut reverted = HashSet::new();
    for incident in site.store.all::<Incident>()? {
        let (Some(_), Some(culprit)) = (&incident.revert_checkpoint_id, incident.culprit) else { continue };
        let is_here = site.store.get::<Ticket>(&culprit).ok().flatten().is_none_or(|ticket| ticket.repo.as_deref() == site.repo);
        if incident.state != IncidentState::Open && is_here {
            since = since.max(incident.updated_at);
        }
        reverted.insert(culprit);
    }
    let mut suspects = site.landings().all();
    suspects.retain(|record| {
        let is_there = || site.store.get::<Ticket>(&record.ticket_id).ok().flatten().is_some_and(|ticket| ticket.state != TicketState::Cancelled);
        record.at > since && !reverted.contains(&record.ticket_id) && is_there()
    });
    suspects.drain(..suspects.len().saturating_sub(MAX_SUSPECTS));
    Ok(suspects)
}

fn severity(office: &Office, suspects: &[LandingRecord]) -> IncidentSeverity {
    let is_grave = |record: &LandingRecord| {
        let ticket = office.store.get::<Ticket>(&record.ticket_id).ok().flatten();
        ticket.is_some_and(|ticket| ticket.risk == RiskLevel::L3 || ticket.priority == Priority::P0)
    };
    match suspects {
        [] => IncidentSeverity::Sev3,
        _ if suspects.iter().any(is_grave) => IncidentSeverity::Sev1,
        _ => IncidentSeverity::Sev2,
    }
}

/// Opens an incident, or joins the one that is open.
fn open_incident(site: &Site<'_>, report: &RedTreeReport, suspects: &[LandingRecord]) -> Result<Incident> {
    let now = site.store.now();
    let who = if report.source == RedTreeSource::PostLand { "Post-land verify" } else { "User build" };
    let after = report.after_ticket.as_ref().map(|ticket| format!(" after {ticket}")).unwrap_or_default();
    let first = entry(now, &format!("{who} red{after}: {}", report.trigger), Some("oracle_fail"));
    let new = suspects.iter().map(|record| record.ticket_id.clone());
    let open = site.store.in_states::<Incident>(&[IncidentState::Open.as_str()])?.into_iter().max_by_key(|incident| incident.created_at);
    let (incident, reason) = match open {
        Some(mut incident) => {
            let mut all: Vec<String> = unique(incident.suspects.drain(..).chain(new));
            all.drain(..all.len().saturating_sub(50));
            incident.suspects = all;
            incident.timeline.push(first);
            (incident, "red tree again")
        }
        None => {
            let incident = Incident {
                schema_version: SCHEMA_VERSION,
                id: site.store.next_id(RowKind::Incident)?,
                trigger: js::truncate(&report.trigger, 2_000).into(),
                severity: severity(site, suspects),
                state: IncidentState::Open,
                suspects: new.collect(),
                culprit: None,
                revert_checkpoint_id: None,
                fix_ticket: None,
                timeline: vec![first],
                postmortem: None,
                created_at: now,
                updated_at: now,
            };
            (incident, "incident opened")
        }
    };
    let incident = save(site, incident, &actor(site), reason)?;
    LOG.info(format_args!("{}: {} opened ({} suspect landings)", incident.id, incident.severity, suspects.len()));
    Ok(incident)
}

fn save(office: &Office, mut incident: Incident, actor: &str, reason: &str) -> Result<Incident> {
    incident.timeline.drain(..incident.timeline.len().saturating_sub(500));
    incident.updated_at = incident.updated_at.max(office.store.now());
    office.store.put(&incident, By::because(actor, reason))
}

/// Checks a copy of the tree. One that could not be verified says why instead.
async fn probe(site: &Site<'_>, label: &str, tree: &TakeBack) -> (Probe, Option<&'static str>) {
    match site.verify_take_back(label, tree).await {
        Ok(verified) => verdict_of(verified.oracle.as_ref()),
        Err(error) => {
            LOG.warn(format_args!("{label} could not be verified: {error:#}"));
            (Probe::Unknown, None)
        }
    }
}

/// A landing that is off the tree again.
struct Reverted {
    change_id: String,
    ticket_id: String,
    /// What the landing changed.
    files: Vec<String>,
    /// What the revert wrote.
    paths: Vec<String>,
    checkpoint_id: String,
}

/// An incident that on-call works on.
struct Case<'a> {
    sre: &'a Sre,
    site: &'a Site<'a>,
    report: RedTreeReport,
    incident: Incident,
    probes: usize,
    actor: String,
}

impl Case<'_> {
    fn note(&mut self, summary: &str, soul_kind: Option<&str>) {
        self.incident.timeline.push(entry(self.site.store.now(), summary, soul_kind));
    }

    fn save(&mut self, reason: &str) -> Result<()> {
        self.incident = save(self.site, self.incident.clone(), &self.actor, reason)?;
        Ok(())
    }

    /// Nothing was reverted, and the CEO hears why.
    fn give_up(mut self, outcome: OnCallOutcome, reason: String) -> Result<OnCallResult> {
        self.note(&reason, None);
        self.save(outcome.as_str())?;
        let Incident { id, trigger, suspects, .. } = &self.incident;
        let links = unique(std::iter::once(id.clone()).chain(suspects.iter().cloned()));
        let body = format!("{trigger}\n\n{reason}\n\n{}", tail(self.report.output.as_deref()));
        self.tell_ceo(format!("{id}: {}", outcome.as_str().replace('_', " ")), body, &links)?;
        LOG.info(format_args!("{id}: {outcome} ({reason})"));
        let culprit = self.incident.culprit.clone();
        Ok(OnCallResult { culprit, outcome, probes: self.probes, fix_ticket: None, reason: Some(reason), incident: Some(self.incident) })
    }

    fn tell_ceo(&self, subject: String, body: String, links: &[String]) -> Result<()> {
        let links = &links[..links.len().min(20)];
        self.site.send(NewMemo { from: &self.actor, to: CEO_SEAT_ID, subject, body, links }, "incident").map(drop)
    }

    /// Finds the culprit among the suspects, takes its landing back, and files a fix.
    async fn solve(mut self, suspects: Vec<LandingRecord>) -> Result<OnCallResult> {
        if self.site.first_with_role(OrgRole::Sre).is_none() {
            return self.give_up(OnCallOutcome::NoSre, "no SRE seat in this org; the CEO decides what to revert".into());
        }
        if suspects.is_empty() {
            let reason = "no department landing since the last incident; not caused by the department's changes";
            return self.give_up(OnCallOutcome::NoSuspects, reason.into());
        }
        let culprit = match self.search(&suspects).await? {
            Bisected::Culprit(index) => &suspects[index],
            Bisected::NotLandings => {
                let reason = format!("still red with all {} suspect landings undone; the cause is not a department landing", suspects.len());
                return self.give_up(OnCallOutcome::NotLandings, reason);
            }
            Bisected::Inconclusive(reason) => return self.give_up(OnCallOutcome::Inconclusive, reason),
        };
        let LandingRecord { cr_id, ticket_id, .. } = culprit;
        self.incident.culprit = Some(ticket_id.clone());
        self.note(&format!("bisect: {ticket_id} ({cr_id}) turns the tree red"), None);
        self.save("culprit found")?;

        let id = self.incident.id.clone();
        let plan = match self.site.plan_take_back(std::slice::from_ref(culprit)).await? {
            Ok(plan) => plan,
            Err(why) => return self.give_up(OnCallOutcome::RevertRefused, format!("cannot undo {cr_id}: {}", why.reason)),
        };
        self.probes += 1;
        let why = match probe(self.site, &format!("{id}-revert"), &plan).await.0 {
            Probe::Green => None,
            Probe::Red => Some("still red (a later landing depends on it)"),
            Probe::Unknown => Some("not verifiable"),
        };
        if let Some(why) = why {
            return self.give_up(OnCallOutcome::RevertRefused, format!("undoing {cr_id} alone is {why}; nothing reverted"));
        }
        let report = RedTreeReport { output: self.report.output.as_deref().map(|output| tail(Some(output))), oracle: None, ..self.report.clone() };
        let reason = Reason {
            label: format!("Knox Department: {id} revert {cr_id} ({ticket_id})"),
            tags: vec![format!("incident:{id}"), format!("ticket:{ticket_id}")],
            landing: LandingRef { cr_id: cr_id.clone(), ticket_id: ticket_id.clone() },
            cause: RevertCause::Oncall { incident_id: id, report, probes: self.probes },
        };
        let journal = match self.site.take_back(&plan, reason).await? {
            Ok(journal) => journal,
            Err(NotTakenBack::Moved(path)) => {
                return self.give_up(OnCallOutcome::RevertRefused, format!("{path} changed on the tree during the bisect; run on-call again"));
            }
            Err(why) => return self.give_up(OnCallOutcome::RevertRefused, why.to_string()),
        };
        let reverted = Reverted {
            change_id: cr_id.clone(),
            ticket_id: ticket_id.clone(),
            files: culprit.paths().map(str::to_string).collect(),
            paths: plan.files.keys().cloned().collect(),
            checkpoint_id: journal.checkpoint_id,
        };
        let site = self.site;
        let result = self.record(&reverted).await?;
        RevertJournal::clear(&site.store, site.repo)?;
        Ok(result)
    }

    /// Checks copies of the tree that have only the first of the suspects.
    async fn search(&mut self, suspects: &[LandingRecord]) -> Result<Bisected> {
        let (site, count) = (self.site, suspects.len());
        let notes = Mutex::new(Vec::new());
        let label = format!("{}-p", self.incident.id);
        let (notes_of, label) = (&notes, &label);
        let check = |k: usize| async move {
            let (found, note, soul_kind) = match site.plan_take_back(&suspects[k..]).await? {
                Err(why) => (Probe::Unknown, format!("probe {k}/{count}: cannot undo ({})", why.reason), None),
                Ok(tree) => {
                    let (found, soul_kind) = probe(site, &format!("{label}{k}"), &tree).await;
                    let says = match found {
                        Probe::Green => "green",
                        Probe::Red => "red",
                        Probe::Unknown => "unknown",
                    };
                    (found, format!("probe: first {k} of {count} landings applied → {says}"), soul_kind)
                }
            };
            notes_of.lock().push(entry(site.store.now(), &note, soul_kind));
            Ok(found)
        };
        let (found, probes) = bisect(count, check).await?;
        self.probes += probes;
        self.incident.timeline.extend(notes.into_inner());
        Ok(found)
    }

    /// The revert is on the tree, and its rows follow. Each is written once, so this also completes a run that died between them (ORG-163).
    async fn record(mut self, reverted: &Reverted) -> Result<OnCallResult> {
        let Reverted { change_id, ticket_id, checkpoint_id, .. } = reverted;
        let site = self.site;
        if self.incident.revert_checkpoint_id.as_ref() != Some(checkpoint_id) {
            let after = site.ports.verifier.verify(&site.ports.lander.target()).await?;
            let (found, soul_kind) = verdict_of(after.oracle.as_ref());
            let (says, state, reason) = match found {
                Probe::Green => ("green", IncidentState::Mitigated, "mitigated"),
                Probe::Red => ("red", IncidentState::Open, "reverted, not green"),
                Probe::Unknown => ("not verified", IncidentState::Open, "reverted, not green"),
            };
            self.incident.state = state;
            self.incident.revert_checkpoint_id = Some(checkpoint_id.clone());
            self.note(&format!("reverted {change_id} ({}) at checkpoint {checkpoint_id}", reverted.paths.join(", ")), None);
            self.note(&format!("user tree after the revert: {says}"), soul_kind);
            self.save(reason)?;
        }
        let id = self.incident.id.clone();
        work::landing_reverted(site, change_id, &format!("reverted by {id}"));

        let culprit = site.store.get::<Ticket>(ticket_id)?;
        if let (Some(sre), Some(culprit)) = (site.first_with_role(OrgRole::Sre), &culprit)
            && culprit.state != TicketState::Cancelled
        {
            let sre = OrgActor::seat(sre.id(), sre.role());
            let reason = format!("reverted by {id} at checkpoint {checkpoint_id}");
            if let Err(error) = site.step(ticket_id, TicketState::Cancelled, &sre, &reason) {
                LOG.warn(format_args!("{ticket_id} is reverted and not cancelled: {error:#}"));
            }
        }
        let fix = self.fix(culprit.as_ref(), reverted)?;
        if let Some(fix) = fix.as_ref().filter(|fix| self.incident.fix_ticket.as_ref() != Some(&fix.id)) {
            self.incident.fix_ticket = Some(fix.id.clone());
            let assignee = fix.assignee.as_ref().map(|seat| format!(", {seat}")).unwrap_or_default();
            self.note(&format!("fix ticket {} filed ({}{assignee})", fix.id, fix.state), None);
            self.save("fix ticket filed")?;
        }

        // With this memo on record, everything is.
        let subject = format!("{id}: reverted {ticket_id}");
        if !site.store.all::<Memo>()?.iter().any(|memo| memo.subject == subject) {
            if let Some(story) = self.story(reverted).await {
                self.note(&format!("SRE: {story}"), None);
                self.save("sre notes")?;
            }
            let after = self.incident.timeline.iter().find(|entry| entry.summary.starts_with("user tree after the revert"));
            let fixed_by = fix.as_ref().map_or("No fix ticket filed.".into(), |fix| format!("Fix ticket: {} ({}).", fix.id, fix.state));
            let body = [
                self.incident.trigger.clone(),
                format!("Culprit: {ticket_id} ({change_id}), found in {} verify runs.", self.probes),
                format!(
                    "Reverted at checkpoint {checkpoint_id} (restore it to undo the revert). {}.",
                    after.map(|entry| entry.summary.as_str()).unwrap_or_default()
                ),
                fixed_by,
            ];
            let links: Vec<String> = [id.clone(), ticket_id.clone()].into_iter().chain(fix.iter().map(|fix| fix.id.clone())).collect();
            self.tell_ceo(subject, body.join("\n"), &links)?;
        }
        let fix_note = fix.as_ref().map(|fix| format!("; fix {}", fix.id)).unwrap_or_default();
        LOG.info(format_args!("{id}: reverted {ticket_id} at {checkpoint_id}{fix_note}"));
        let is_green = self.incident.state != IncidentState::Open;
        Ok(OnCallResult {
            outcome: if is_green { OnCallOutcome::Reverted } else { OnCallOutcome::RevertUnverified },
            culprit: Some(ticket_id.clone()),
            fix_ticket: fix,
            probes: self.probes,
            reason: None,
            incident: Some(self.incident),
        })
    }

    /// The ticket that lands the change again without what broke the tree; there may be one already.
    fn fix(&self, culprit: Option<&Ticket>, reverted: &Reverted) -> Result<Option<Ticket>> {
        let (site, incident, Reverted { change_id, ticket_id, checkpoint_id, .. }) = (self.site, &self.incident, reverted);
        let title = format!("Re-land {ticket_id} without the regression ({})", incident.id);
        let title = js::truncate(&title, 200);
        let is_fix = |ticket: &Ticket| Some(&ticket.id) == incident.fix_ticket.as_ref() || ticket.title == title;
        if let Some(fix) = site.store.all::<Ticket>()?.into_iter().find(is_fix) {
            return Ok(Some(fix));
        }
        let Some(culprit) = culprit else { return Ok(None) };
        let output = Some(tail(self.report.output.as_deref())).filter(|output| !output.is_empty()).unwrap_or_else(|| "(none)".into());
        let (id, trigger, was, wanted) = (&incident.id, &incident.trigger, &culprit.title, &culprit.description);
        let description = format!(
            "{id} reverted {ticket_id} ({change_id}) at checkpoint {checkpoint_id}: {trigger}\n\nRed output:\n{output}\n\nOriginal ticket: {was}\n{wanted}"
        );
        let proof = format!("A new test reproduces the {id} regression and passes; the verify command is green");
        let acceptance = open_criteria(culprit.acceptance.iter().take(9).map(|criterion| &criterion.text).chain([&proof]));
        let author = site.store.get::<ChangeRequest>(change_id)?.map(|change| change.author).or_else(|| culprit.assignee.clone());
        let assignee = site.chart.pick_seat(&site.store, OrgRole::Engineer, &[], &author.as_deref().into_iter().collect::<Vec<_>>())?;
        let now = site.store.now();
        let fix = Ticket {
            schema_version: SCHEMA_VERSION,
            id: site.store.next_id(RowKind::Ticket)?,
            epic_id: culprit.epic_id.clone(),
            kind: TicketType::Bug,
            title: title.into(),
            description: js::truncate(&description, 16_000).into(),
            acceptance,
            scope: unique(culprit.scope.iter().chain(&reverted.files).cloned()).into_iter().take(100).collect(),
            priority: culprit.priority.min(Priority::P1),
            risk: culprit.risk,
            estimate: Some(culprit.estimate.unwrap_or(3)),
            state: TicketState::Triaged,
            reporter: self.actor.clone(),
            assignee: assignee.map(|seat| seat.id().into()),
            deps: Vec::new(),
            blocked_by: None,
            repo: culprit.repo.clone(),
            linked: None,
            created_at: now,
            updated_at: now,
        };
        let reason = format!("fix for {id}");
        let fix = site.store.put(&fix, By::because(&self.actor, &reason))?;
        // A fix of L3 waits for a design of its own.
        let (Some(manager), Some(_)) = (site.first_with_role(OrgRole::EngineeringManager), &fix.assignee) else { return Ok(Some(fix)) };
        let manager = OrgActor::seat(manager.id(), manager.role());
        Ok(Some(site.step(&fix.id, TicketState::Ready, &manager, &reason).unwrap_or(fix)))
    }

    /// What the SRE says about it, when there is one that answers.
    async fn story(&self, reverted: &Reverted) -> Option<String> {
        let sre = self.site.first_with_role(OrgRole::Sre)?;
        let Reverted { change_id, ticket_id, .. } = reverted;
        let id = &self.incident.id;
        let task = format!(
            "Incident {id}: code bisected the red tree to {ticket_id} and reverted it. In two or three sentences, state the impact and the most likely mechanism of the regression, from the output and the diff. Do not assign blame to a person or seat."
        );
        let output = Some(tail(self.report.output.as_deref())).filter(|output| !output.is_empty()).unwrap_or_else(|| "(none)".into());
        let patch = self.site.store.get::<ChangeRequest>(change_id).ok().flatten().and_then(|change| change.read_patch());
        let patch = patch.unwrap_or_else(|| "(patch unavailable)".into());
        let timeline: Vec<String> = self.incident.timeline.iter().map(|entry| format!("- {}", entry.summary)).collect();
        let mut request = SeatRequest::new(sre.id(), OutputKind::Incident, task);
        request.sections = vec![
            Section::new("Red output", output),
            Section::new(format!("Diff of {change_id}"), js::truncate(&patch, 12_000)),
            Section::new("Timeline", timeline.join("\n")),
        ];
        request.max_steps = Some(4);
        let report = match self.sre.seats.run(request).await {
            Ok(session) => match session.output {
                SeatOutput::Incident(report) => report,
                _ => return None,
            },
            Err(error) => {
                LOG.info(format_args!("{id}: no story of the SRE: {error:#}"));
                return None;
            }
        };
        let cause = report.root_cause.filter(|cause| !cause.is_empty()).map(|cause| format!(" Root cause: {cause}")).unwrap_or_default();
        Some(js::truncate(&format!("{}{cause}", report.summary), 900).into())
    }
}

#[cfg(test)]
mod tests;
