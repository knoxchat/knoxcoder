// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the Department knows from earlier work (ORG-080): facts of the Memory Brain, tagged with the ticket, file, team or role that
//! they are about. A seat gets those of its own scopes first. The search is by words only (contract I-1).
//!
//! Memory is a hint and never a gate (I-14): when it fails, a seat has no section about the past, and nothing stops.

use crate::chart::StaffedSeat;
use crate::outputs::MemoryKind;
use crate::types::{Memo, Ticket};
use anyhow::Result;
use knox_util::{crypto, js};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryHit {
    pub id: String,
    pub title: String,
    pub text: String,
    /// It has one of the scopes that were asked for.
    pub in_scope: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewMemory {
    pub title: String,
    pub content: String,
    pub scopes: Vec<String>,
    /// A category of the Brain; `insight` without one.
    pub category: Option<String>,
}

/// A fact that the undo of a landing closed. The time names this one closure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClosedMemory {
    pub id: String,
    pub closed_at: String,
}

/// The Memory Brain as the Department uses it, in its own session of the project (ORG-182). What takes the id of a change request
/// has no effect a second time.
pub trait OrgMemory: Send + Sync {
    fn recall(&self, query: &str, scopes: &[String], limit: usize) -> Result<Vec<MemoryHit>>;
    /// The id; `None` when it says nothing and was not kept.
    fn write(&self, memory: &NewMemory) -> Result<Option<String>>;
    /// Makes a checkpoint findable by the tickets that landed in it (ORG-183).
    fn index_landing(&self, checkpoint_id: &str, label: &str, files: &[String]) -> Result<()>;
    /// What the author of a landed change was shown, and what it cited (ORG-184).
    fn credit(&self, change_request: &str, injected: &[String], cited: &[String]) -> Result<()>;
    fn withdraw_credit(&self, change_request: &str) -> Result<()>;
    /// A postmortem says that these were misleading.
    fn mark_harmful(&self, change_request: &str, ids: &[String]) -> Result<()>;
    fn titles(&self, ids: &[String]) -> Result<HashMap<String, String>>;
    /// Closes facts whose landings were undone, and gives those that this call closed (ORG-185).
    fn close_state(&self, ids: &[String], dead_tickets: &[String], reason: &str) -> Result<Vec<ClosedMemory>>;
    /// Opens exactly these again, and gives their ids.
    fn reopen_state(&self, rows: &[ClosedMemory], reason: &str) -> Result<Vec<String>>;
    /// A newer fact replaces an older one; false when the older one is trusted more.
    fn supersede(&self, old: &str, new: &str, reason: &str) -> Result<bool>;
    /// The older fact is true again.
    fn unsupersede(&self, old: &str, new: &str, reason: &str) -> Result<bool>;
}

impl MemoryKind {
    /// Whether it is about the code as it is now, so that it falls with its landing.
    pub fn is_state(self) -> bool {
        self == Self::State
    }
}

/// How a seat sees a memory, and cites it.
pub fn token(id: &str) -> String {
    format!("[mem:semantic:{id}]")
}

/// The ids that `text` cites, of those that the seat was `shown`.
pub fn cited(text: &str, shown: &[String]) -> Vec<String> {
    let cited: HashSet<&str> = re!(r"(?i)\[mem:semantic:([A-Za-z0-9_-]+)\]").captures_iter(text).filter_map(|cite| Some(cite.get(1)?.as_str())).collect();
    unique(shown.iter().filter(|id| cited.contains(id.as_str())).cloned())
}

pub(crate) fn unique(texts: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    texts.into_iter().filter(|text| seen.insert(text.clone())).collect()
}

/// The single files that a scope names, at most 12.
pub fn files_in_scope(scope: &[String]) -> impl Iterator<Item = &str> {
    scope.iter().map(String::as_str).filter(|path| !path.contains(['*', '?', '[', ']', '{', '}']) && re!(r"\.[A-Za-z0-9]+$").is_match(path)).take(12)
}

/// What a seat may ask for, the closest first.
pub fn scopes_of(staffed: &StaffedSeat, ticket: Option<&Ticket>) -> Vec<String> {
    let of_ticket = ticket
        .into_iter()
        .flat_map(|ticket| std::iter::once(format!("ticket:{}", ticket.id)).chain(files_in_scope(&ticket.scope).map(|file| format!("file:{file}"))));
    let team = staffed.seat.team.iter().map(|team| format!("team:{team}"));
    let role = [format!("role:{}", staffed.role()), "project".into()];
    unique(of_ticket.chain(team).chain(staffed.seat.memory_scope.iter().cloned()).chain(role))
}

/// The words of a ticket to search with.
pub fn query_of(ticket: &Ticket) -> String {
    let mut parts = vec![ticket.title.as_str()];
    parts.extend(ticket.acceptance.iter().map(|criterion| criterion.text.as_str()));
    parts.push(js::truncate(&ticket.description, 400));
    js::truncate(&parts.join(" "), 1_000).into()
}

/// One memory as a seat sees it.
pub fn line(hit: &MemoryHit) -> String {
    let scoped = if hit.in_scope { "[scoped] " } else { "" };
    let text = re!(r"\s+").replace_all(&hit.text, " ");
    format!("- {} {scoped}{}: {}", token(&hit.id), hit.title, js::truncate(&text, 600))
}

/// The section about the past, and the ids in it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SeatMemory {
    pub text: String,
    pub ids: Vec<String>,
}

/// What a seat should know for a ticket, or for `query` when it has none. `None` when there is nothing or it cannot be read.
pub fn section_for(memory: Option<&dyn OrgMemory>, staffed: &StaffedSeat, ticket: Option<&Ticket>, query: Option<&str>) -> Option<SeatMemory> {
    const LIMIT: usize = 6;
    let query = ticket.map(query_of).or_else(|| query.map(|query| js::truncate(js::trim(query), 1_000).to_string())).filter(|query| !query.is_empty())?;
    let mut hits = match memory?.recall(&query, &scopes_of(staffed, ticket), LIMIT) {
        Ok(hits) => hits,
        Err(error) => {
            crate::department::LOG.warn(format_args!("no memories for {}: {error:#}", staffed.id()));
            return None;
        }
    };
    hits.truncate(LIMIT);
    let text = hits.iter().map(line).collect::<Vec<_>>().join("\n");
    (!hits.is_empty()).then(|| SeatMemory { text, ids: hits.into_iter().map(|hit| hit.id).collect() })
}

/// The session of the Department in the Brain of a project (ORG-182), which is never the chat of the user.
pub fn session_id(workspace_dir: &str) -> String {
    format!("org:{}", &crypto::sha256_hex(workspace_dir)[..32])
}

/// The facts that memos of the Librarian name with their tickets: they were stored without a project before ORG-182.
pub fn filed_in(memos: &[Memo]) -> Vec<(i64, String)> {
    let mut filed = Vec::new();
    for memo in memos {
        let Some(ticket) = re!(r"^Knowledge filed from (KX-\d+) ").captures(&memo.subject).map(|found| found[1].to_string()) else { continue };
        if memo.links.contains(&ticket) {
            let ids = re!(r"(?m)^- memory (\d+) \[").captures_iter(&memo.body).filter_map(|line| line[1].parse().ok());
            filed.extend(ids.map(|id| (id, ticket.clone())));
        }
    }
    filed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chart::OrgPreset;
    use crate::testing::{Brain, chart, memo, strings, ticket};
    use std::sync::atomic::Ordering;

    /// `orgStore.ts` hashed the path with the drive in lower case.
    #[test]
    fn a_folder_of_windows_has_the_records_of_2x() {
        let folder = r"c:\Users\knox\proj";
        assert_eq!(session_id(folder), "org:b4707b419d0396356d95a98dcd706f11");
        assert_eq!(crate::store::project_id(folder), "b4707b419d0396356d95a98dcd706f11");
    }

    #[test]
    fn a_seat_cites_only_what_it_was_shown() {
        let text = "used [mem:semantic:7] and [mem:semantic:99] and [mem:recipe:8]";
        assert_eq!(cited(text, &strings(&["7", "8", "7"])), ["7"]);
    }

    #[test]
    fn a_seat_asks_for_its_closest_scopes_first() {
        let chart = chart(OrgPreset::Standard);
        let mut seat = chart.staffed_seat("engineer-1").unwrap().clone();
        seat.seat.team = Some("core".into());
        seat.seat.memory_scope = strings(&["project", "topic:api"]);
        let ticket = Ticket { scope: strings(&["src/**", "src/a.ts", "Makefile", "b.{ts,js}"]), ..ticket(3) };
        assert_eq!(scopes_of(&seat, Some(&ticket)), ["ticket:KX-3", "file:src/a.ts", "team:core", "project", "topic:api", "role:engineer"]);
    }

    #[test]
    fn a_failing_brain_means_no_section() {
        let chart = chart(OrgPreset::Standard);
        let (seat, brain) = (chart.staffed_seat("engineer-1").unwrap(), Brain::default());
        assert_eq!(section_for(Some(&brain), seat, None, Some("  ")), None);
        assert_eq!(section_for(Some(&brain), seat, Some(&ticket(1)), None), None);
        *brain.hits.lock() = (1..=8).map(|n| MemoryHit { id: n.to_string(), title: "T".into(), text: "a\n  b".into(), in_scope: n == 1 }).collect();
        let section = section_for(Some(&brain), seat, None, Some("login")).unwrap();
        assert_eq!(section.ids, ["1", "2", "3", "4", "5", "6"]);
        assert!(section.text.starts_with("- [mem:semantic:1] [scoped] T: a b\n- [mem:semantic:2] T: a b\n"));
        brain.is_down.store(true, Ordering::Relaxed);
        assert_eq!(section_for(Some(&brain), seat, None, Some("login")), None);
        assert_eq!(section_for(None, seat, None, Some("login")), None);
    }

    #[test]
    fn memos_of_the_librarian_name_what_it_filed() {
        let body = "Facts:\n- memory 12 [file:a.ts] x\n- memory 13 [project] y\nmemory 14 [no]";
        let filed = Memo { links: strings(&["KX-3"]), ..memo(1, "ceo", "Knowledge filed from KX-3 (landed)", body) };
        assert_eq!(filed_in(&[filed.clone(), Memo { links: Vec::new(), ..filed }]), [(12, "KX-3".to_string()), (13, "KX-3".into())]);
        assert_eq!(session_id("/tmp/knox-fixture/project").len(), 36);
    }
}
