// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the records say about a file or a request: dossiers for seats (`dossier.ts`, ORG-082), similar past work for planning
//! (`pastWork.ts`, ORG-184), and "why is this here?" for the user (`whyFile.ts`, ORG-194). Words and paths decide, never a model.

use crate::department::{LOG, Office};
use crate::landing::{LandingRecord, LandingStatus, Landings};
use crate::memory::{MemoryHit, OrgMemory, files_in_scope, token};
use crate::ownership::{OwnerSource, path_matches};
use crate::session::Section;
use crate::store::OrgStore;
use crate::types::*;
use anyhow::Result;
use indexmap::IndexSet;
use knox_types::protocol::org::{OrgDecisionRef, OrgFileLanding, OrgIncidentRef, OrgLesson, OrgWhyFile};
use knox_util::{js, redact};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

/// The rows that dossiers are made of.
pub struct Records {
    landed: Vec<ChangeRequest>,
    tickets: HashMap<String, Ticket>,
    incidents: Vec<Incident>,
    rfcs: Vec<Rfc>,
}

impl Records {
    pub fn load(store: &OrgStore) -> Result<Self> {
        Ok(Self {
            landed: store.in_states(&["landed"])?,
            tickets: store.all::<Ticket>()?.into_iter().map(|ticket| (ticket.id.clone(), ticket)).collect(),
            incidents: store.all()?,
            rfcs: store.all()?,
        })
    }
}

/// What is known about one file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Dossier {
    pub path: String,
    pub owners: Vec<String>,
    /// The last five that changed it.
    pub landings: Vec<ChangeRequest>,
    /// Those whose culprit or suspects changed it, or whose trigger names it.
    pub incidents: Vec<Incident>,
    /// Memories about exactly this file.
    pub gotchas: Vec<MemoryHit>,
    /// Approved designs that name the file or its folder.
    pub adrs: Vec<Rfc>,
}

fn names(rfc: &Rfc, file: &str) -> bool {
    let parts = rfc.interfaces.iter().flatten().chain([&rfc.title, &rfc.problem]).chain(&rfc.decision).chain(&rfc.consequences);
    let text = parts.map(String::as_str).collect::<Vec<_>>().join("\n");
    let folder = file.rsplit_once('/').map_or("", |(folder, _)| folder);
    let names_folder = || {
        let folder = format!("{folder}/");
        text.match_indices(&folder).any(|(at, _)| text[..at].chars().next_back().is_none_or(|before| js::is_space(before) || "`'\"(".contains(before)))
    };
    text.contains(file) || (folder.contains('/') && names_folder())
}

impl Dossier {
    pub fn of(office: &Office, file: &str, records: &Records, memory: Option<&dyn OrgMemory>) -> Self {
        let owner = office.env.ownership().owner_of(file);
        let source = if owner.source == OwnerSource::Declared { "declared" } else { "learned" };
        let owners = owner.team.map(|team| format!("team {team}")).into_iter().chain(owner.seat.map(|seat| format!("seat {seat} ({source})")));
        let mut landings: Vec<&ChangeRequest> = records.landed.iter().filter(|change| change.diffstat.contains_key(file)).collect();
        let touched: HashSet<&String> = landings.iter().map(|change| &change.ticket_id).collect();
        landings.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then_with(|| compare_ids(&b.id, &a.id)));
        let is_about_it =
            |incident: &&Incident| incident.culprit.iter().chain(&incident.suspects).any(|ticket| touched.contains(ticket)) || incident.trigger.contains(file);
        let mut incidents: Vec<&Incident> = records.incidents.iter().filter(is_about_it).collect();
        incidents.sort_by_key(|incident| Reverse(incident.created_at));
        let gotchas = memory.map_or_else(Vec::new, |memory| {
            memory.recall(file, &[format!("file:{file}")], 3).unwrap_or_else(|error| {
                LOG.warn(format_args!("no memories about {file}: {error:#}"));
                Vec::new()
            })
        });
        Self {
            path: file.into(),
            owners: owners.collect(),
            landings: landings.into_iter().take(5).cloned().collect(),
            incidents: incidents.into_iter().take(5).cloned().collect(),
            gotchas: gotchas.into_iter().filter(|hit| hit.in_scope).collect(),
            adrs: records.rfcs.iter().filter(|rfc| rfc.state == RfcState::Approved && names(rfc, file)).cloned().collect(),
        }
    }

    /// Whether there is nothing but the owner.
    pub fn is_empty(&self) -> bool {
        self.landings.is_empty() && self.incidents.is_empty() && self.gotchas.is_empty() && self.adrs.is_empty()
    }

    fn text(&self, records: &Records) -> String {
        let mut lines = Vec::new();
        let mut list = |title: &str, items: Vec<String>| {
            if !items.is_empty() {
                lines.push(title.to_string());
                lines.extend(items.into_iter().map(|item| format!("- {item}")));
            }
        };
        let title = |change: &ChangeRequest| records.tickets.get(&change.ticket_id).map_or("", |ticket| &ticket.title);
        list("Last landings:", self.landings.iter().map(|change| format!("{} {} ({})", change.ticket_id, title(change), change.id)).collect());
        list("Past incidents:", self.incidents.iter().map(incident_line).collect());
        let gotcha = |hit: &MemoryHit| format!("{} {}", token(&hit.id), js::truncate(&re!(r"\s+").replace_all(&hit.text, " "), 400));
        list("Known gotchas:", self.gotchas.iter().map(gotcha).collect());
        list("Design records:", self.adrs.iter().map(|rfc| format!("{}{} {}", adr(rfc.adr_number), rfc.id, rfc.title)).collect());
        if !self.owners.is_empty() {
            lines.insert(0, format!("Owners: {}", self.owners.join(", ")));
        }
        lines.join("\n")
    }
}

fn incident_line(incident: &Incident) -> String {
    format!("{} {} {}: {}", incident.id, incident.severity, incident.state, js::truncate(&incident.trigger, 300))
}

fn adr(number: Option<i64>) -> String {
    number.filter(|number| *number != 0).map(|number| format!("ADR-{number} ")).unwrap_or_default()
}

/// The files that a ticket touches, at most ten: those that its scope names, then landed ones that match it, the last landing first.
pub fn ticket_files(scope: &[String], records: &Records) -> Vec<String> {
    const MAX: usize = 10;
    let mut files: IndexSet<String> = files_in_scope(scope).map(str::to_string).collect();
    let globs: Vec<&String> = scope.iter().filter(|glob| glob.contains(['*', '?'])).collect();
    if !globs.is_empty() {
        let mut landed: Vec<&ChangeRequest> = records.landed.iter().collect();
        landed.sort_by_key(|change| Reverse(change.updated_at));
        for change in landed {
            files.extend(change.diffstat.keys().filter(|file| globs.iter().any(|glob| path_matches(file, glob))).cloned());
            if files.len() >= MAX {
                break;
            }
        }
    }
    files.into_iter().take(MAX).collect()
}

/// A part of a prompt about one file, with the ids of the memories in it (ORG-184).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DossierSection {
    pub section: Section,
    pub memories: Vec<String>,
}

/// The dossiers for a session on a ticket, at most five, of the files with a past. A dossier is a hint: when the records cannot be read,
/// there is none.
pub fn sections(office: &Office, ticket: &Ticket, memory: Option<&dyn OrgMemory>) -> Vec<DossierSection> {
    let records = match Records::load(&office.store) {
        Ok(records) => records,
        Err(error) => {
            LOG.warn(format_args!("no dossiers for {}: {error:#}", ticket.id));
            return Vec::new();
        }
    };
    let dossiers = ticket_files(&ticket.scope, &records).into_iter().map(|file| Dossier::of(office, &file, &records, memory));
    let section = |dossier: Dossier| DossierSection {
        section: Section::new(format!("Dossier: {}", dossier.path), dossier.text(&records)),
        memories: dossier.gotchas.into_iter().map(|hit| hit.id).collect(),
    };
    dossiers.filter(|dossier| !dossier.is_empty()).take(5).map(section).collect()
}

/// The words of a text, each once: four characters or more, or two Chinese ones.
fn words(text: &str) -> HashSet<String> {
    re!(r"[\p{L}\p{N}_-]{4,}|[\p{Script=Han}]{2}").find_iter(&text.to_lowercase()).map(|word| word.as_str().to_string()).collect()
}

/// Finished tickets that share two words or more with a request, and the incidents that they caused.
pub fn past_work(office: &Office, request: &str) -> Result<Option<Section>> {
    let asked = words(request);
    if asked.is_empty() {
        return Ok(None);
    }
    let records: HashMap<String, LandingRecord> =
        Landings::of(&office.store, None).all().into_iter().map(|record| (record.ticket_id.clone(), record)).collect();
    let mut similar: Vec<(usize, Ticket)> = Vec::new();
    for ticket in office.store.in_states::<Ticket>(&["landed", "accepted", "done", "cancelled"])? {
        let shared = words(&format!("{} {}", ticket.title, ticket.scope.join(" "))).intersection(&asked).count();
        if shared >= 2 && (ticket.state != TicketState::Cancelled || records.contains_key(&ticket.id)) {
            similar.push((shared, ticket));
        }
    }
    similar.sort_by_key(|(shared, ticket)| (Reverse(*shared), Reverse(ticket.updated_at)));
    similar.truncate(5);
    if similar.is_empty() {
        return Ok(None);
    }
    let caused = |incident: &Incident| incident.culprit.iter().chain(&incident.suspects).any(|id| similar.iter().any(|(_, ticket)| ticket.id == *id));
    let mut incidents: Vec<Incident> = office.store.all::<Incident>()?.into_iter().filter(caused).collect();
    incidents.sort_by_key(|incident| Reverse(incident.created_at));
    let line = |ticket: &Ticket| {
        let status = match records.get(&ticket.id).and_then(|record| record.work.as_ref()).map(|work| work.status) {
            None | Some(LandingStatus::Live) => "",
            Some(LandingStatus::Reverted) => ", reverted",
            Some(LandingStatus::OffTree) => ", no longer on the tree",
        };
        let scope = ticket.scope.iter().take(6).map(String::as_str).collect::<Vec<_>>().join(", ");
        format!("- {} [{}{status}] {} (scope: {scope})", ticket.id, ticket.state, ticket.title)
    };
    let mut lines: Vec<String> = similar.iter().map(|(_, ticket)| line(ticket)).collect();
    if !incidents.is_empty() {
        lines.push("Incidents on it:".into());
        let line = |incident: &Incident| format!("- {} {}: {}", incident.id, incident.severity, js::truncate(&incident.trigger, 300));
        lines.extend(incidents.iter().take(5).map(line));
    }
    Ok(Some(Section::new("Similar past work", lines.join("\n"))))
}

fn redacted(text: &str) -> String {
    redact::redact_secrets(text).into_owned()
}

/// Why a file is as it is: the last twenty landings with their tickets, checks and lessons, and its incidents and decisions.
pub fn why_file(office: &Office, path: &str, repo: Option<&str>, memory: Option<&dyn OrgMemory>) -> Result<OrgWhyFile> {
    let path = path.replace('\\', "/");
    let path = path.strip_prefix("./").unwrap_or(&path);
    let records = Records::load(&office.store)?;
    let mut landed: Vec<LandingRecord> = Landings::of(&office.store, repo).all().into_iter().filter(|record| record.files.contains_key(path)).collect();
    landed.reverse();
    landed.truncate(20);
    let landing = |record: LandingRecord| {
        let ticket = records.tickets.get(&record.ticket_id);
        let work = record.work.as_ref();
        let made = work.map_or(&[][..], |work| &work.memories_made);
        let ids: Vec<String> = made.iter().map(|fact| fact.id.clone()).collect();
        let titles = memory.filter(|_| !ids.is_empty()).map_or_else(HashMap::new, |memory| {
            memory.titles(&ids).unwrap_or_else(|error| {
                LOG.warn(format_args!("what {} taught is not known: {error:#}", record.ticket_id));
                HashMap::new()
            })
        });
        let lesson = |fact: &crate::landing::LandingMemory| {
            let title = titles.get(&fact.id).filter(|title| !title.is_empty())?;
            Some(OrgLesson { kind: fact.kind.to_string(), text: redacted(title), closed: fact.closed.is_some() })
        };
        OrgFileLanding {
            title: redacted(ticket.map_or("", |ticket| &ticket.title)),
            epic_id: work.and_then(|work| work.epic_id.clone()).or_else(|| ticket?.epic_id.clone()),
            status: work.map_or(LandingStatus::Live, |work| work.status).to_string(),
            reason: work.and_then(|work| work.reason.clone()),
            author: work.map(|work| work.author.clone()),
            reviewers: work.map(|work| work.reviewers.clone()).unwrap_or_default(),
            check: work.and_then(|work| work.oracle.as_ref()?.command.clone()),
            recipe_id: work.and_then(|work| Some(work.recipe.as_ref()?.id.clone())),
            learned: made.iter().filter_map(lesson).collect(),
            ticket_id: record.ticket_id,
            change_request_id: record.cr_id,
            checkpoint_id: record.checkpoint_id,
            at: record.at,
        }
    };
    let dossier = Dossier::of(office, path, &records, None);
    let incident = |incident: &Incident| OrgIncidentRef {
        id: incident.id.clone(),
        severity: incident.severity.to_string(),
        trigger: redacted(js::truncate(&incident.trigger, 300)),
    };
    let decision =
        |rfc: &Rfc| OrgDecisionRef { id: rfc.id.clone(), title: redacted(&rfc.title), adr_number: rfc.adr_number.and_then(|number| number.try_into().ok()) };
    Ok(OrgWhyFile {
        path: path.into(),
        landings: landed.into_iter().map(landing).collect(),
        incidents: dossier.incidents.iter().map(incident).collect(),
        decisions: dossier.adrs.iter().map(decision).collect(),
        owners: dossier.owners,
    })
}

/// The answer as Markdown for the editor.
pub fn why_file_markdown(why: &OrgWhyFile) -> String {
    if why.landings.is_empty() {
        return format!("# {}\n\nThe Department has not changed this file.\n", why.path);
    }
    let mut lines = vec![format!("# {}", why.path), String::new()];
    if !why.owners.is_empty() {
        lines.extend([format!("Owners: {}", why.owners.join(", ")), String::new()]);
    }
    for landing in &why.landings {
        let at = js::iso_string(landing.at);
        let epic = landing.epic_id.as_ref().map(|epic| format!(" · {epic}")).unwrap_or_default();
        lines.extend([format!("## {} {}", landing.ticket_id, landing.title), String::new()]);
        lines.push(format!("{} UTC · {}{epic} · checkpoint {}", js::truncate(&at, 16).replace('T', " "), landing.change_request_id, landing.checkpoint_id));
        if landing.status != LandingStatus::Live.as_str() {
            let status = if landing.status == LandingStatus::Reverted.as_str() { "Reverted" } else { "No longer on the tree" };
            let reason = landing.reason.as_ref().filter(|reason| !reason.is_empty()).map(|reason| format!(": {reason}")).unwrap_or_default();
            lines.push(format!("**{status}**{reason}"));
        }
        if let Some(author) = &landing.author {
            let reviewers = if landing.reviewers.is_empty() { String::new() } else { format!(", reviewed by {}", landing.reviewers.join(", ")) };
            let check = landing.check.as_ref().map(|check| format!(", verified by `{check}`")).unwrap_or_default();
            lines.push(format!("By {author}{reviewers}{check}"));
        }
        lines.extend(landing.learned.iter().map(|lesson| {
            let closed = if lesson.closed { " (no longer true)" } else { "" };
            format!("- {}{closed}: {}", lesson.kind, lesson.text)
        }));
        lines.push(String::new());
    }
    if !why.decisions.is_empty() {
        lines.extend(["## Decisions".into(), String::new()]);
        lines.extend(why.decisions.iter().map(|decision| format!("- {}{} {}", adr(decision.adr_number.map(i64::from)), decision.id, decision.title)));
        lines.push(String::new());
    }
    if !why.incidents.is_empty() {
        lines.extend(["## Incidents".into(), String::new()]);
        lines.extend(why.incidents.iter().map(|incident| format!("- {} {}: {}", incident.id, incident.severity, incident.trigger)));
        lines.push(String::new());
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::landing::{Closure, LandingMemory, NewLandedFile, NewLanding};
    use crate::outputs::MemoryKind;
    use crate::store::By;
    use crate::testing::{Brain, PM, T, TestStore, incident, office_of, put_reviewed, rfc, strings, ticket};

    const YAML: &str = r#"version: 1
teams:
  - { id: cli, name: CLI, lead: tl-cli, owns: ["src/cli/**"] }
seats:
  - { charter: head-of-engineering }
  - { charter: product-manager }
  - { charter: engineering-manager }
  - { id: tl-cli, charter: tech-lead, team: cli }
  - { id: engineer, charter: engineer, count: 1, team: cli }
  - { charter: qa }
  - { charter: release }
"#;

    /// Seven landings, of which the last changed another file.
    fn setup() -> (TestStore, Office) {
        let store = TestStore::new();
        let office = office_of(&store, crate::chart::OrgPreset::Standard, YAML);
        for n in 1..=7 {
            let file = if n == 7 { "src/cli/other.ts" } else { "src/cli/parse.ts" };
            let change = put_reviewed(&office, n, TicketState::Done, &[file]);
            store.put(&ChangeRequest { state: ChangeRequestState::Landed, updated_at: T + n * 1_000, ..change }, By::new("release")).unwrap();
        }
        store.put(&incident(1, "KX-3", "npm test red after KX-3 landed"), By::new("sre")).unwrap();
        let interfaces = Some(strings(&["src/cli/parse.ts: export function parse(argv: string[]): Args"]));
        store.put(&Rfc { interfaces, title: "Argument grammar".into(), adr_number: Some(4), ..rfc(1) }, By::new("architect")).unwrap();
        (store, office)
    }

    #[test]
    fn a_dossier_has_all_that_is_known_about_a_file() {
        let (store, office) = setup();
        let brain = Brain::default();
        let hit = |id: &str, in_scope| MemoryHit { id: id.into(), title: "g".into(), text: "argv is mutated;\n copy it first".into(), in_scope };
        *brain.hits.lock() = vec![hit("9", true), hit("10", false)];
        let records = Records::load(&store).unwrap();
        let dossier = Dossier::of(&office, "src/cli/parse.ts", &records, Some(&brain));
        let expected = "Owners: team cli, seat tl-cli (declared)\n\
                        Last landings:\n- KX-6 Ticket 6 (CR-6)\n- KX-5 Ticket 5 (CR-5)\n- KX-4 Ticket 4 (CR-4)\n- KX-3 Ticket 3 (CR-3)\n- KX-2 Ticket 2 (CR-2)\n\
                        Past incidents:\n- IN-1 SEV2 mitigated: npm test red after KX-3 landed\n\
                        Known gotchas:\n- [mem:semantic:9] argv is mutated; copy it first\n\
                        Design records:\n- ADR-4 RFC-1 Argument grammar";
        assert_eq!(dossier.text(&records), expected);
        assert_eq!(*brain.calls.lock(), ["recall src/cli/parse.ts in file:src/cli/parse.ts up to 3"]);
    }

    #[test]
    fn a_design_is_about_the_files_of_its_folder() {
        let about = |text: &str| names(&Rfc { problem: text.into(), ..rfc(1) }, "src/cli/parse.ts");
        assert!(about("see `src/cli/` for it") && about("src/cli/x.ts") && !about("lib/src/cli/x.ts") && !about("src/client"));
        assert!(!names(&Rfc { problem: "src/x.ts".into(), ..rfc(1) }, "src/parse.ts"));
    }

    #[test]
    fn a_ticket_gets_the_dossiers_of_files_with_a_past() {
        let (store, office) = setup();
        let ticket = Ticket { scope: strings(&["src/cli/**", "README.md"]), ..ticket(8) };
        assert_eq!(ticket_files(&ticket.scope, &Records::load(&store).unwrap()), ["README.md", "src/cli/other.ts", "src/cli/parse.ts"]);
        let titles: Vec<String> = sections(&office, &ticket, None).into_iter().map(|section| section.section.title).collect();
        assert_eq!(titles, ["Dossier: src/cli/other.ts", "Dossier: src/cli/parse.ts"]);
    }

    /// Lands ticket 3 with a lesson and a state that its undo closed.
    fn land(office: &Office, status: LandingStatus) {
        let work = crate::work::of_landing(&office.store, "CR-3", "KX-3", &[], T).unwrap();
        let fact = |id: &str, kind, closed| LandingMemory { id: id.into(), kind, scope: "file:a".into(), replaces: None, closed };
        let closed = Some(Closure { at: "x".into(), by: LandingStatus::Reverted });
        let work = work.map(|work| crate::landing::LandingWork {
            status,
            reason: Some("IN-1".into()),
            memories_made: vec![fact("7", MemoryKind::State, closed), fact("8", MemoryKind::Lesson, None)],
            ..work
        });
        let file = NewLandedFile { path: "src/cli/parse.ts".into(), before: Some("a".into()), after: Some("b".into()), binary: false };
        let landing = NewLanding {
            cr_id: "CR-3".into(),
            ticket_id: "KX-3".into(),
            checkpoint_id: "cp-3".into(),
            at: T,
            batch: strings(&["KX-3"]),
            files: vec![file],
            work,
        };
        Landings::of(&office.store, None).add(landing).unwrap();
    }

    #[test]
    fn planning_sees_similar_work_and_how_it_ended() {
        let (store, office) = setup();
        let of = |n, title: &str, state| Ticket { title: title.into(), state, ..ticket(n) };
        store.put(&of(3, "Raise the zorblax ceiling", TicketState::Cancelled), PM).unwrap();
        store.put(&of(4, "Lower the zorblax ceiling", TicketState::Cancelled), PM).unwrap();
        land(&office, LandingStatus::Reverted);
        let section = past_work(&office, "Please raise the zorblax ceiling again").unwrap().unwrap();
        // The other one was cancelled before it landed.
        let expected = "- KX-3 [cancelled, reverted] Raise the zorblax ceiling (scope: src/**)\nIncidents on it:\n- IN-1 SEV2: npm test red after KX-3 landed";
        assert_eq!(section, Section::new("Similar past work", expected));
        assert_eq!(past_work(&office, "Translate the onboarding page").unwrap(), None);
        assert_eq!(past_work(&office, "a b c").unwrap(), None);
        assert_eq!(words("Zorblax ceiling, 登录页面 x"), ["zorblax", "ceiling", "登录页面"].map(str::to_string).into());
    }

    #[test]
    fn a_file_says_why_it_is_as_it_is() {
        let (_store, office) = setup();
        let nothing = why_file(&office, "src/cli/parse.ts", None, None).unwrap();
        assert_eq!(why_file_markdown(&nothing), "# src/cli/parse.ts\n\nThe Department has not changed this file.\n");
        land(&office, LandingStatus::Reverted);
        let why = why_file(&office, "./src\\cli/parse.ts", None, Some(&Brain::default())).unwrap();
        let expected = "# src/cli/parse.ts\n\nOwners: team cli, seat tl-cli (declared)\n\n## KX-3 Ticket 3\n\n\
                        2025-11-24 16:00 UTC · CR-3 · checkpoint cp-3\n**Reverted**: IN-1\nBy engineer-1, reviewed by tech-lead\n\
                        - state (no longer true): Fact 7\n- lesson: Fact 8\n\n\
                        ## Decisions\n\n- ADR-4 RFC-1 Argument grammar\n\n## Incidents\n\n- IN-1 SEV2: npm test red after KX-3 landed\n";
        assert_eq!(why_file_markdown(&why), expected);
        assert!(why_file(&office, "src/none.ts", None, None).unwrap().landings.is_empty());
    }
}
