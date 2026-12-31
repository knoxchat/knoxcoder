// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What let a regression through (`rituals/postmortem.ts`, ORG-112). It is about the system and names roles, never who did it. Code
//! numbers the facts: `T1…` is the time line of the incident, `P1…` the way of the change through its reviews and tests. The SRE names the
//! cause and proposes work, and code keeps what cites a fact. When there is no answer, the postmortem says what code knows.
//!
//! The incident is resolved when the ticket with the fix has landed.

use super::librarian::{Filed, Lessons, Trigger, memory_lines};
use super::{Dropped, known_cites};
use crate::crew::Crew;
use crate::department::{Department, LOG, NewMemo, NewTicket};
use crate::memory::cited;
use crate::outputs;
use crate::session::Section;
use crate::store::By;
use crate::types::*;
use crate::work::find_record;
use crate::workflow::WorkflowEnv;
use anyhow::Result;
use indexmap::{IndexMap, IndexSet};
use knox_util::js;

const MAX_FACTS: usize = 120;
const MAX_ITEMS: usize = 5;
const MAX_TIMELINE: usize = 500;

/// Something that code knows and a seat may cite.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fact {
    pub id: String,
    pub text: String,
}

/// `PostmortemResult`
#[derive(Clone, Debug, Default)]
pub struct Written {
    pub incident: Option<Incident>,
    pub facts: Vec<Fact>,
    pub action_items: Vec<Ticket>,
    pub dropped: Vec<Dropped>,
    pub memo_id: Option<String>,
    pub lessons: Option<Filed>,
    /// Why there is none now.
    pub skipped: Option<String>,
}

fn color(passed: bool) -> &'static str {
    if passed { "green" } else { "red" }
}

/// What a postmortem may cite (`postmortemFacts`).
pub fn facts_of(department: &Department, incident: &Incident) -> Result<Vec<Fact>> {
    let store = &department.store;
    let mut pipeline = Vec::new();
    if let Some(culprit) = incident.culprit.as_ref().map(|id| store.get::<Ticket>(id)).transpose()?.flatten() {
        let Ticket { id, kind, risk, priority, scope, .. } = &culprit;
        pipeline.push(format!("{id} was {kind}, risk {risk}, priority {priority}, scope {}", scope.join(", ")));
        let mut changes = store.all::<ChangeRequest>()?;
        changes.retain(|change| change.ticket_id == *id);
        let mut reviews = store.all::<Review>()?;
        reviews.retain(|review| changes.iter().any(|change| change.id == review.change_request_id));
        reviews.sort_by_key(|review| review.created_at);
        for Review { change_request_id, reviewer, verdict, findings, .. } in &reviews {
            let role = department.env.role_of(reviewer).map(OrgRole::as_str).unwrap_or(if reviewer == CEO_SEAT_ID { "CEO" } else { "seat" });
            let worst = findings.iter().map(|finding| finding.severity.as_str()).min().map(|worst| format!(" (worst {worst})")).unwrap_or_default();
            pipeline.push(format!("review of {change_request_id} by the {role}: {verdict}, {} finding(s){worst}", findings.len()));
        }
        let mut reports = store.all::<TestReport>()?;
        reports.retain(|report| report.ticket_id == *id);
        reports.sort_by_key(|report| report.created_at);
        for report in &reports {
            let runs: Vec<String> = report.runs.iter().map(|run| format!("{} {}", run.command, color(run.oracle.passed))).collect();
            let runs = if runs.is_empty() { "no runs".into() } else { runs.join("; ") };
            let tests: Vec<&str> = report.new_tests.iter().take(5).map(String::as_str).collect();
            let tests = if tests.is_empty() { "none".into() } else { tests.join(", ") };
            pipeline.push(format!("QA report {}: {runs}; new tests: {tests}", report.id));
        }
        if let Some(landed) = changes.iter().find(|change| change.state == ChangeRequestState::Landed) {
            let oracle = |oracle: &SoulOracle| {
                let command = oracle.command.as_ref().filter(|command| !command.is_empty()).map(|command| format!(" ({command})")).unwrap_or_default();
                format!("{}{command} {}", oracle.kind, color(oracle.passed))
            };
            let oracles: Vec<String> = landed.oracles.iter().map(oracle).collect();
            let oracles = if oracles.is_empty() { "none".into() } else { oracles.join("; ") };
            pipeline.push(format!("{} oracles at land: {oracles}", landed.id));
        }
    }
    if let Some(fix) = incident.fix_ticket.as_ref().map(|id| store.get::<Ticket>(id)).transpose()?.flatten() {
        pipeline.push(format!("fix ticket {} is {}", fix.id, fix.state));
    }
    let numbered = |prefix: char, texts: Vec<String>| texts.into_iter().zip(1..).map(move |(text, n): (_, usize)| Fact { id: format!("{prefix}{n}"), text });
    let timeline = incident.timeline.iter().map(|step| step.summary.clone()).collect();
    Ok(numbered('T', timeline).chain(numbered('P', pipeline)).take(MAX_FACTS).collect())
}

impl Written {
    fn document(&self, incident: &Incident, summary: &str, root_cause: &str, factors: &[String]) -> String {
        let list = |lines: Vec<String>, empty: &str| {
            let lines: Vec<String> = lines.iter().map(|line| format!("- {line}")).collect();
            if lines.is_empty() { empty.to_string() } else { lines.join("\n") }
        };
        let facts = |prefix: char| self.facts.iter().filter(|fact| fact.id.starts_with(prefix)).map(|fact| format!("{} {}", fact.id, fact.text)).collect();
        let fix = incident.fix_ticket.iter().map(|fix| format!("{fix} re-land the reverted work with a regression test"));
        let items: Vec<String> = fix.chain(self.action_items.iter().map(|ticket| format!("{} {}", ticket.id, ticket.title))).collect();
        let items = if items.is_empty() { String::new() } else { format!("{}\n", list(items, "")) };
        let timeline: Vec<String> = facts('T');
        let timeline = if timeline.is_empty() { String::new() } else { format!("{}\n", list(timeline, "")) };
        format!(
            "# Postmortem {} ({})\n\n{summary}\n\n## Impact\n{}\n\n## Timeline\n{timeline}\n## How the change got through\n{}\n\n## Root cause\n{root_cause}\n\n## Contributing factors\n{}\n\n## Action items\n{items}\n_Blameless: this describes what the system allowed, not who did it._",
            incident.id,
            incident.severity,
            incident.trigger,
            list(facts('P'), "- (no pipeline record)"),
            list(factors.to_vec(), "- none cited"),
        )
    }
}

fn with_step(incident: &Incident, at: i64, summary: String) -> Vec<IncidentEntry> {
    let mut timeline = incident.timeline.clone();
    timeline.push(IncidentEntry { at, soul_kind: None, summary });
    timeline.drain(..timeline.len().saturating_sub(MAX_TIMELINE));
    timeline
}

impl Crew {
    /// Writes the postmortem of a mitigated incident, once.
    pub async fn write_postmortem(&self, incident_id: &str) -> Result<Written> {
        let skipped = |incident, why: String| Ok(Written { incident, skipped: Some(why), ..Written::default() });
        let Some(incident) = self.store.get::<Incident>(incident_id)? else { return skipped(None, format!("no incident {incident_id}")) };
        if incident.state == IncidentState::Open {
            return skipped(Some(incident), format!("{incident_id} is not mitigated yet"));
        }
        if incident.postmortem.is_some() {
            return skipped(Some(incident), format!("{incident_id} already has a postmortem"));
        }
        let Some(author) = self.first_of(&[OrgRole::Sre, OrgRole::EngineeringManager]) else {
            return skipped(Some(incident), "no SRE or Engineering Manager seat".into());
        };
        let author = author.id();
        let mut result = Written { facts: facts_of(self, &incident)?, ..Written::default() };
        let ids: IndexSet<String> = result.facts.iter().map(|fact| fact.id.clone()).collect();
        let culprit = incident.culprit.as_ref().and_then(|culprit| find_record(self, |record| record.ticket_id == *culprit)).map(|(_, record)| record);
        let used = culprit.as_ref().and_then(|record| record.work.as_ref()).map(|work| work.memories_used.cited.as_slice()).unwrap_or_default();
        let used = self.titles_of(used);
        let facts: Vec<String> = result.facts.iter().map(|fact| format!("{}: {}", fact.id, fact.text)).collect();
        let mut sections = vec![
            Section::new("Incident", format!("{incident_id} {}: {}", incident.severity, incident.trigger)),
            Section::new("Facts you may cite", facts.join("\n")),
        ];
        let mut task = format!(
            "Write the blameless postmortem for {incident_id}. Explain what in the system let the regression reach the user's tree (tests, review focus, gates), never who. Cite fact ids for every factor and action item. Action items must change the system (a test, a check, a rule), with checkable acceptance and workspace-relative scope."
        );
        if !used.is_empty() {
            sections.push(Section::new("Memories the change was made with", memory_lines(&used)));
            task.push_str(" If a listed memory was wrong and misled the change, include its token in the root cause.");
        }
        let session = self.ask::<outputs::Postmortem>(author, task, |seat| (seat.sections, seat.max_steps) = (sections, Some(6))).await?;
        let failure = session.as_ref().err().map(|error| format!(" ({error:#})")).unwrap_or_default();
        let known_cause = match &incident.culprit {
            Some(culprit) => format!("Bisect named {culprit} as the landing that turned the tree red; the analysis session did not complete{failure}."),
            None => "Not established.".into(),
        };
        let draft = match session {
            Ok(answer) => answer.draft,
            Err(_) => outputs::Postmortem {
                summary: format!("Incident {incident_id} was mitigated by reverting {}.", incident.culprit.as_deref().unwrap_or("a landing")),
                root_cause: known_cause.clone(),
                contributing_factors: Vec::new(),
                action_items: Vec::new(),
            },
        };
        if let (Some(culprit), Some(memory)) = (&culprit, &self.memory) {
            // ORG-184: a landing that was undone loses only its credit. A memory does harm when the postmortem names it.
            let factors: Vec<&str> = draft.contributing_factors.iter().map(|factor| factor.text.as_str()).collect();
            let shown: Vec<String> = used.keys().cloned().collect();
            let misleading = cited(&format!("{}\n{}", draft.root_cause, factors.join("\n")), &shown);
            if !misleading.is_empty()
                && let Err(error) = memory.mark_harmful(&culprit.cr_id, &misleading)
            {
                LOG.warn(format_args!("{incident_id}: its misleading memories are not marked: {error:#}"));
            }
        }
        let mut factors = Vec::new();
        for factor in &draft.contributing_factors {
            match known_cites(&factor.cites, &ids).join(", ") {
                cites if cites.is_empty() => result.dropped.push(Dropped::new(&factor.text, "cites no fact")),
                cites => factors.push(format!("{} ({cites})", js::trim(&re!(r"\s+").replace_all(&factor.text, " ")))),
            }
        }
        let source =
            Source { from: format!("Postmortem action item for {incident_id}"), reason: format!("postmortem {incident_id}"), author, missing: "cites no fact" };
        let repo = incident.culprit.as_ref().map(|id| self.store.get::<Ticket>(id)).transpose()?.flatten().and_then(|ticket| ticket.repo);
        result.action_items = self.file_action_items(&source, &draft.action_items, &ids, repo.as_deref(), &mut result.dropped)?;

        let root_cause = Some(js::trim(&draft.root_cause)).filter(|cause| !cause.is_empty()).unwrap_or(&known_cause);
        let document = result.document(&incident, &draft.summary, root_cause, &factors);
        let items: Vec<String> = incident.fix_ticket.iter().cloned().chain(result.action_items.iter().map(|ticket| ticket.id.clone())).collect();
        let now = self.store.now();
        let next = Incident {
            postmortem: Some(Postmortem { root_cause: js::truncate(root_cause, 8_000).into(), action_items: items.clone() }),
            timeline: with_step(&incident, now, format!("postmortem written ({} action item(s))", items.len())),
            updated_at: now.max(incident.updated_at),
            ..incident.clone()
        };
        let saved = self.store.put(&next, By::because(author, "postmortem"))?;
        let links: Vec<String> = [incident_id.to_string()].into_iter().chain(incident.culprit.clone()).chain(items).take(20).collect();
        let memo = NewMemo { from: author, to: CEO_SEAT_ID, subject: format!("Postmortem {incident_id}"), body: document.clone(), links: &links };
        result.memo_id = Some(self.send(memo, "postmortem")?.id);
        result.incident = Some(self.resolve_incident(&saved)?.unwrap_or(saved));
        if let Some(culprit) = &incident.culprit {
            let lessons = Lessons {
                checkpoint_id: incident.revert_checkpoint_id.clone(),
                notes: vec![Section::new(format!("Postmortem {incident_id}"), js::truncate(&document, 8_000))],
                cites: vec![incident_id.into()],
                ..Lessons::of(culprit, Trigger::Postmortem)
            };
            match self.file_lessons(lessons).await {
                Ok(filed) => result.lessons = Some(filed),
                Err(error) => LOG.warn(format_args!("{incident_id}: its lesson is not filed: {error:#}")),
            }
        }
        Ok(result)
    }

    fn titles_of(&self, ids: &[String]) -> IndexMap<String, String> {
        let Some(memory) = self.memory.as_ref().filter(|_| !ids.is_empty()) else { return IndexMap::new() };
        match memory.titles(ids) {
            Ok(mut titles) => ids.iter().filter_map(|id| Some((id.clone(), titles.remove(id)?))).collect(),
            Err(error) => {
                LOG.warn(format_args!("the memories of a landing are not known: {error:#}"));
                IndexMap::new()
            }
        }
    }

    /// Tickets for the backlog from what a seat proposed in a retro or a postmortem, when it cites one of `ids`.
    pub(super) fn file_action_items(
        &self,
        source: &Source,
        items: &[outputs::ActionItem],
        ids: &IndexSet<String>,
        repo: Option<&str>,
        dropped: &mut Vec<Dropped>,
    ) -> Result<Vec<Ticket>> {
        let mut tickets = Vec::new();
        for item in items.iter().take(MAX_ITEMS) {
            let cites = known_cites(&item.cites, ids);
            if cites.is_empty() {
                dropped.push(Dropped::new(&item.title, source.missing));
                continue;
            }
            if !item.scope.iter().all(|path| is_scope_path(path)) {
                dropped.push(Dropped::new(&item.title, "scope is not workspace-relative"));
                continue;
            }
            let description = format!("{} ({}).\n\n{}", source.from, cites.join(", "), item.description);
            let ticket = NewTicket {
                kind: TicketType::Chore,
                title: &item.title,
                description: &description,
                acceptance: &item.acceptance,
                scope: &item.scope,
                risk: RiskLevel::L1,
                reporter: source.author,
                repo: repo.map(str::to_string),
            };
            tickets.push(self.file_backlog(ticket, &source.reason)?);
        }
        Ok(tickets)
    }

    /// Resolves an incident that is mitigated, has its postmortem, and whose fix has landed.
    fn resolve_incident(&self, incident: &Incident) -> Result<Option<Incident>> {
        if incident.state != IncidentState::Mitigated || incident.postmortem.is_none() {
            return Ok(None);
        }
        if let Some(fix) = &incident.fix_ticket
            && !self.store.get::<Ticket>(fix)?.is_some_and(|fix| fix.state.is_landed())
        {
            return Ok(None);
        }
        let actor = self.first_of(&[OrgRole::Sre, OrgRole::EngineeringManager]).map_or(CEO_SEAT_ID, |seat| seat.id());
        let now = self.store.now();
        let why = incident.fix_ticket.as_ref().map_or_else(|| "resolved".into(), |fix| format!("resolved: {fix} landed"));
        let next =
            Incident { state: IncidentState::Resolved, timeline: with_step(incident, now, why), updated_at: now.max(incident.updated_at), ..incident.clone() };
        self.store.put(&next, By::because(actor, "incident resolved")).map(Some)
    }

    /// Resolves the incidents whose fix has landed meanwhile, and gives their ids.
    pub fn resolve_incidents(&self) -> Result<Vec<String>> {
        let mut resolved = Vec::new();
        for incident in self.store.all::<Incident>()? {
            resolved.extend(self.resolve_incident(&incident)?.map(|incident| incident.id));
        }
        Ok(resolved)
    }
}

/// Where action items come from.
pub(super) struct Source<'a> {
    /// The first words of their description.
    pub from: String,
    pub reason: String,
    pub author: &'a str,
    /// Why one without a citation is dropped.
    pub missing: &'a str,
}
