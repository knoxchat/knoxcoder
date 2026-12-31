// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a landed ticket, a retro or a postmortem taught goes into the memory of the project (`rituals/librarian.ts`, ORG-081). Code lists
//! what happened to the ticket and what may be cited. An entry of the seat is kept only when the ticket can speak for its scope, it cites
//! something of the list, and it is one fact of a useful length. Without a Librarian, a memory or an answer nothing is filed, and nothing
//! waits for it (contract I-14).

use super::{Dropped, finding_line, known_cites};
use crate::crew::Crew;
use crate::department::{Department, LOG, NewMemo};
use crate::landing::{LandingMemory, LandingStatus};
use crate::memory::{NewMemory, files_in_scope, token};
use crate::outputs::{MemoryEntries, MemoryKind};
use crate::session::Section;
use crate::store::OrgEvent;
use crate::types::*;
use crate::work::{find_record, record_facts};
use crate::workflow::current_change_request;
use anyhow::Result;
use indexmap::{IndexMap, IndexSet};
use knox_util::js;
use std::collections::BTreeSet;

const TEXT_LENGTH: std::ops::RangeInclusive<usize> = 20..=1_000;
const MAX_ENTRIES: usize = 8;

/// What there is to learn from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    Landed,
    Retro,
    Postmortem,
}

impl Trigger {
    fn as_str(self) -> &'static str {
        match self {
            Self::Landed => "landed",
            Self::Retro => "retro",
            Self::Postmortem => "postmortem",
        }
    }

    fn task(self, ticket: &str) -> String {
        const ONE_FACT: &str = "One fact per entry, each with a scope and at least one citation.";
        match self {
            Self::Postmortem => format!(
                "Record what the department must remember from this postmortem on {ticket}: the failure mode, the check that would have caught it, and where it bites. Prefer the owning team's scope (team:<id>) or the files involved. {ONE_FACT}"
            ),
            Self::Retro => format!(
                "Record what the department should remember from this retro on {ticket}: gotchas, decisions, and patterns that will matter again. {ONE_FACT} Skip anything obvious."
            ),
            Self::Landed => format!(
                "Record what the department should remember from {ticket}: gotchas, decisions, and patterns that will matter again. {ONE_FACT} Skip anything obvious. Mark each entry \"state\" (how the code is now; wrong once this change is undone) or \"lesson\" (true even then; cite the review, handoff, or scope decision that showed it). If an entry makes one of the earlier facts untrue, name it in \"supersedes\"."
            ),
        }
    }
}

/// `LibrarianInput`
#[derive(Clone, Debug)]
pub struct Lessons<'a> {
    pub ticket_id: &'a str,
    pub trigger: Trigger,
    pub checkpoint_id: Option<String>,
    pub notes: Vec<Section>,
    /// More that may be cited, such as an incident.
    pub cites: Vec<String>,
}

impl<'a> Lessons<'a> {
    pub fn of(ticket_id: &'a str, trigger: Trigger) -> Self {
        Self { ticket_id, trigger, checkpoint_id: None, notes: Vec::new(), cites: Vec::new() }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stored {
    pub memory: LandingMemory,
    pub text: String,
    pub cites: Vec<String>,
}

/// `LibrarianResult`
#[derive(Clone, Debug, Default)]
pub struct Filed {
    pub stored: Vec<Stored>,
    pub dropped: Vec<Dropped>,
    /// Why nobody was asked.
    pub skipped: Option<String>,
}

/// The scopes that a ticket can speak for (`allowedLibrarianScopes`).
#[derive(Clone, Debug)]
pub struct Scopes {
    ticket: String,
    /// In small letters.
    files: IndexSet<String>,
    teams: IndexSet<String>,
}

impl Scopes {
    pub fn of(department: &Department, ticket: &Ticket, changed: &[String]) -> Self {
        let files = changed.iter().map(String::as_str).chain(files_in_scope(&ticket.scope)).map(str::to_lowercase).collect();
        let paths: Vec<&str> = changed.iter().chain(&ticket.scope).map(String::as_str).collect();
        let teams = department.env.ownership().owners_of(&paths).owners.into_iter().filter_map(|owned| owned.team).collect();
        Self { ticket: ticket.id.clone(), files, teams }
    }

    /// How the memory names this scope; `None` when the ticket cannot speak for it.
    pub fn check(&self, scope: &str) -> Option<String> {
        let scope = js::trim(scope);
        if scope.to_lowercase() == "project" {
            return Some("project".into());
        }
        let (kind, value) = scope.split_once(':')?;
        let value = js::trim(value);
        match kind.to_lowercase().as_str() {
            "ticket" => (value.to_uppercase() == self.ticket).then(|| format!("ticket:{}", self.ticket)),
            "file" => {
                let file = value.strip_prefix("./").unwrap_or(value);
                self.files.contains(&file.to_lowercase()).then(|| format!("file:{file}"))
            }
            "team" => self.teams.contains(value).then(|| format!("team:{value}")),
            "role" => OrgRole::parse(value).map(|role| format!("role:{role}")),
            _ => None,
        }
    }

    fn list(&self) -> String {
        let files = self.files.iter().map(|file| format!("file:{file}"));
        let teams = self.teams.iter().map(|team| format!("team:{team}"));
        let all = [format!("ticket:{}", self.ticket)].into_iter().chain(files).chain(teams).chain(["role:<role>".into(), "project".into()]);
        all.collect::<Vec<_>>().join("\n")
    }
}

/// What happened to a ticket.
#[derive(Default)]
struct Life {
    sections: Vec<Section>,
    cites: IndexSet<String>,
    /// Those of `cites` that show that something happened besides the change itself.
    evidence: IndexSet<String>,
    files: Vec<String>,
}

fn state_in(event: &OrgEvent) -> Option<TicketState> {
    TicketState::parse(event.row.as_ref()?.get("state")?.as_str()?)
}

impl Life {
    fn of(department: &Department, ticket: &Ticket) -> Result<Self> {
        let store = &department.store;
        let mut life = Self { cites: IndexSet::from([ticket.id.clone()]), ..Self::default() };
        if let Some(change) = current_change_request(store, &ticket.id)? {
            life.files = change.diffstat.keys().cloned().collect::<BTreeSet<_>>().into_iter().collect();
            let files = if life.files.is_empty() { "(none)".into() } else { life.files.join(", ") };
            life.cites.insert(change.id.clone());
            life.sections.push(Section::new(format!("Change {}", change.id), format!("Files: {files}")));
            for review in store.all::<Review>()?.iter().filter(|review| review.change_request_id == change.id && !review.findings.is_empty()) {
                life.proves(&review.id);
                let findings: Vec<String> = review.findings.iter().map(finding_line).collect();
                life.sections.push(Section::new(format!("Review {} ({}) by {}", review.id, review.verdict, review.reviewer), findings.join("\n")));
            }
        }
        let history = store.history(RowKind::Ticket, &ticket.id)?;
        let reasons = |state: TicketState| history.iter().filter(move |event| state_in(event) == Some(state)).filter_map(|event| event.reason.as_deref());
        let bounces = reasons(TicketState::InProgress).filter(|reason| re!(r"(?i)bounce|red|conflict|changed on the tree").is_match(reason));
        let bounces: Vec<String> = bounces.map(|reason| format!("- {reason}")).collect();
        if !bounces.is_empty() {
            life.proves(&ticket.id);
            life.sections.push(Section::new("Bounced by the merge queue", bounces.join("\n")));
        }
        for reason in reasons(TicketState::Landed) {
            life.cites.extend(re!(r"checkpoint (\S+)").captures(reason).map(|found| found[1].to_string()));
        }
        let mut gotchas = Vec::new();
        for handoff in store.all::<Handoff>()?.iter().filter(|handoff| handoff.ticket_id == ticket.id && !handoff.gotchas.is_empty()) {
            life.proves(&handoff.id);
            gotchas.extend(handoff.gotchas.iter().map(|gotcha| format!("- {} {gotcha}", handoff.id)));
        }
        let mut scopes = Vec::new();
        for change in store.all::<ScopeChange>()?.iter().filter(|change| change.ticket_id == ticket.id && change.state != ScopeChangeState::Open) {
            life.proves(&change.id);
            let note = change.note.as_ref().filter(|note| !note.is_empty()).map(|note| format!(" ({note})")).unwrap_or_default();
            scopes.push(format!("- {} {}: {}{note}", change.id, change.state, change.paths.join(", ")));
        }
        for (title, lines) in [("Handoff gotchas", gotchas), ("Scope decisions", scopes)] {
            if !lines.is_empty() {
                life.sections.push(Section::new(title, lines.join("\n")));
            }
        }
        Ok(life)
    }

    fn proves(&mut self, id: &str) {
        self.cites.insert(id.into());
        self.evidence.insert(id.into());
    }
}

/// Whether an entry falls with its landing (ORG-185). In doubt it does. A lesson from a landing cites something that happened besides the
/// change, and a retro or a postmortem teaches only lessons.
pub fn entry_kind(trigger: Trigger, asked: Option<MemoryKind>, cites: &[String], evidence: &IndexSet<String>) -> MemoryKind {
    let is_shown = asked == Some(MemoryKind::Lesson) && cites.iter().any(|cite| evidence.contains(cite));
    if trigger != Trigger::Landed || is_shown { MemoryKind::Lesson } else { MemoryKind::State }
}

/// The open facts that earlier landings filed about these files, with their titles.
fn earlier_facts(department: &Department, ticket_id: &str, files: &[String]) -> Result<IndexMap<String, String>> {
    let (Some(memory), Some((site, here))) = (&department.memory, find_record(department, |record| record.ticket_id == ticket_id)) else {
        return Ok(IndexMap::new());
    };
    let scopes: IndexSet<String> = files.iter().map(|file| format!("file:{file}").to_lowercase()).collect();
    let is_about = |fact: &LandingMemory| fact.kind.is_state() && fact.closed.is_none() && scopes.contains(&fact.scope.to_lowercase());
    let earlier = site.landings().all().into_iter().filter(|record| record.seq < here.seq).filter_map(|record| record.work);
    let facts = earlier.filter(|work| work.status == LandingStatus::Live).flat_map(|work| work.memories_made).filter(is_about);
    let ids: IndexSet<String> = facts.map(|fact| fact.id).collect();
    let ids: Vec<String> = ids.iter().skip(ids.len().saturating_sub(20)).cloned().collect();
    if ids.is_empty() {
        return Ok(IndexMap::new());
    }
    let mut titles = memory.titles(&ids)?;
    Ok(ids.into_iter().filter_map(|id| Some((id.clone(), titles.remove(&id)?))).collect())
}

/// How a prompt lists memories.
pub(super) fn memory_lines(memories: &IndexMap<String, String>) -> String {
    memories.iter().map(|(id, title)| format!("- {} {title}", token(id))).collect::<Vec<_>>().join("\n")
}

impl Crew {
    /// Files what a ticket taught.
    pub async fn file_lessons(&self, lessons: Lessons<'_>) -> Result<Filed> {
        let Lessons { ticket_id, trigger, checkpoint_id, notes, cites } = lessons;
        let skipped = |why: String| Ok(Filed { skipped: Some(why), ..Filed::default() });
        let Some(librarian) = self.first_with_role(OrgRole::Librarian) else { return skipped("no Librarian seat".into()) };
        let Some(memory) = &self.memory else { return skipped("no memory to write to".into()) };
        let Some(ticket) = self.store.get::<Ticket>(ticket_id)? else { return skipped(format!("no ticket {ticket_id}")) };
        let mut life = Life::of(self, &ticket)?;
        life.cites.extend(checkpoint_id);
        cites.iter().for_each(|cite| life.proves(cite));
        let mut earlier = IndexMap::new();
        if trigger == Trigger::Landed {
            earlier = earlier_facts(self, ticket_id, &life.files).unwrap_or_else(|error| {
                LOG.warn(format_args!("{ticket_id}: the earlier facts are not known: {error:#}"));
                IndexMap::new()
            });
        }
        let scopes = Scopes::of(self, &ticket, &life.files);
        let mut sections = std::mem::take(&mut life.sections);
        sections.extend(notes);
        if !earlier.is_empty() {
            sections.push(Section::new("Earlier facts about these files", memory_lines(&earlier)));
        }
        sections.push(Section::new("Scopes you may use", scopes.list()));
        sections.push(Section::new("Citations you may use", life.cites.iter().map(String::as_str).collect::<Vec<_>>().join("\n")));
        let asked = self.ask::<MemoryEntries>(librarian.id(), trigger.task(ticket_id), |seat| {
            (seat.ticket, seat.sections, seat.max_steps) = (Some(ticket.clone()), sections, Some(6));
        });
        let entries = match asked.await? {
            Ok(answer) => answer.draft.entries,
            Err(error) => return skipped(format!("librarian session failed: {error:#}")),
        };

        let mut filed = Filed::default();
        for entry in entries.into_iter().take(MAX_ENTRIES * 2) {
            let text = js::trim(&re!(r"\s+").replace_all(&entry.text, " ")).to_string();
            let cites: Vec<String> = known_cites(&entry.cites, &life.cites).into_iter().collect::<IndexSet<_>>().into_iter().collect();
            let scope = scopes.check(&entry.scope);
            let refusal = if filed.stored.len() >= MAX_ENTRIES {
                Some("too many entries".into())
            } else if scope.is_none() {
                Some(format!("scope {} is not one {ticket_id} can speak for", entry.scope))
            } else if cites.is_empty() {
                Some("no citation from the offered list".into())
            } else if !TEXT_LENGTH.contains(&js::len(&text)) {
                Some("not a single fact of a useful length".into())
            } else {
                None
            };
            let (Some(scope), None) = (scope, &refusal) else {
                filed.dropped.push(Dropped::new(text, refusal.unwrap_or_default()));
                continue;
            };
            let of_ticket = format!("ticket:{ticket_id}");
            let new = NewMemory {
                title: js::truncate(&text, 80).into(),
                content: format!("{text}\n\nSources: {}", cites.join(", ")),
                scopes: if scope == of_ticket { vec![scope.clone()] } else { vec![scope.clone(), of_ticket] },
                category: Some(if trigger == Trigger::Retro { "insight" } else { "error_fix" }.into()),
            };
            let written = memory.write(&new).unwrap_or_else(|error| {
                LOG.warn(format_args!("{ticket_id}: a memory is not filed: {error:#}"));
                None
            });
            let Some(id) = written else {
                filed.dropped.push(Dropped::new(text, "the memory gate did not admit it"));
                continue;
            };
            let named = entry.supersedes.as_ref();
            let old = earlier.keys().find(|old| named.is_some_and(|named| *named == token(old) || named == *old)).cloned();
            let replaces = old.filter(|old| {
                let why = format!("{ticket_id}: {}", js::truncate(&text, 120));
                memory.supersede(old, &id, &why).unwrap_or_else(|error| {
                    LOG.warn(format_args!("{ticket_id}: memory {old} is not superseded: {error:#}"));
                    false
                })
            });
            if let Some(old) = &replaces {
                earlier.shift_remove(old);
            }
            let kind = entry_kind(trigger, entry.kind, &cites, &life.evidence);
            filed.stored.push(Stored { memory: LandingMemory { id, kind, scope, replaces, closed: None }, text, cites });
        }
        if trigger == Trigger::Landed {
            let facts: Vec<LandingMemory> = filed.stored.iter().map(|stored| stored.memory.clone()).collect();
            record_facts(self, ticket_id, &facts)?;
        }
        if let Some(manager) = self.first_with_role(OrgRole::EngineeringManager).filter(|_| !filed.stored.is_empty()) {
            let line = |Stored { memory, text, cites }: &Stored| format!("- memory {} [{}] {text} ({})", memory.id, memory.scope, cites.join(", "));
            let body = filed.stored.iter().map(line).collect::<Vec<_>>().join("\n");
            let subject = format!("Knowledge filed from {ticket_id} ({})", trigger.as_str());
            let memo = NewMemo { from: librarian.id(), to: manager.id(), subject, body, links: &[ticket.id.clone()] };
            self.send(memo, "knowledge filed")?;
        }
        Ok(filed)
    }
}
