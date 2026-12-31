// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! People with seats (`humanSeats.ts`, ORG-145): `holder: human` in org.yaml, such as a tech lead who owns `src/auth/**`.
//!
//! The rules pick a reviewer as always. When that is a person, no model runs: the ticket waits in review, a memo asks for the review, and
//! another one reminds of it when the time of the seat (`slaHours`, 24 without one) is over. The review comes from the view under the
//! rules of a seat: only who was picked, never the author, bound to the head that was read, and the guards move the ticket.
//!
//! On this machine the user of the view acts as the seat.

use crate::chart::StaffedSeat;
use crate::department::{NewMemo, Office};
use crate::store::By;
use crate::types::*;
use crate::workflow::current_change_request;
use anyhow::{Context, Result, ensure};
use knox_util::js;

const HOUR: i64 = 3_600_000;

impl StaffedSeat {
    pub fn is_human(&self) -> bool {
        self.seat.holder == Holder::Human
    }
}

pub fn sla_hours(seat: &StaffedSeat) -> i64 {
    seat.sla_hours.unwrap_or(24)
}

/// A ticket whose review is up to a person.
#[derive(Clone, Debug)]
pub struct PendingReview<'a> {
    pub ticket: Ticket,
    pub change_request: ChangeRequest,
    pub seat: &'a StaffedSeat,
    /// When this head went into review.
    pub since: i64,
}

/// The reviews that wait for people, the longest first.
pub fn pending_reviews(office: &Office) -> Result<Vec<PendingReview<'_>>> {
    if !office.chart.seats.iter().any(StaffedSeat::is_human) {
        return Ok(Vec::new());
    }
    let mut pending = Vec::new();
    for ticket in office.store.in_states::<Ticket>(&["in_review"])? {
        let Some(change_request) = current_change_request(&office.store, &ticket.id)? else { continue };
        if let Some(seat) = office.choose_reviewer(&ticket, &change_request)?.filter(|seat| seat.is_human()) {
            let since = ticket.updated_at.max(change_request.updated_at);
            pending.push(PendingReview { ticket, change_request, seat, since });
        }
    }
    pending.sort_by_key(|review| review.since);
    Ok(pending)
}

fn sender(office: &Office) -> &str {
    office.first_of(&[OrgRole::EngineeringManager, OrgRole::HeadOfEngineering]).map_or("engineering-manager", StaffedSeat::id)
}

/// Asks a person for a review, once for each head.
pub fn request_review(office: &Office, ticket: &Ticket, change: &ChangeRequest, seat: &StaffedSeat) -> Result<Option<Memo>> {
    let subject = format!("Review requested: {} {} ({})", ticket.id, change.id, js::truncate(&change.head_diff_hash, 12));
    if office.store.all::<Memo>()?.iter().any(|memo| memo.subject == subject && memo.to.is_seat(seat.id())) {
        return Ok(None);
    }
    let body = format!(
        "{} changed {} file(s) for {} \"{}\". You own these paths, so the review is yours. Review it in the Department inbox; the ticket waits for you (SLA {} h).",
        change.author,
        change.diffstat.len(),
        ticket.id,
        ticket.title,
        sla_hours(seat)
    );
    let links = [ticket.id.clone(), change.id.clone()];
    office.send(NewMemo { from: sender(office), to: seat.id(), subject, body, links: &links }, "human review requested").map(Some)
}

/// Reminds the people whose time is over, once in each such time.
pub fn remind(office: &Office) -> Result<Vec<Memo>> {
    let pending = pending_reviews(office)?;
    if pending.is_empty() {
        return Ok(Vec::new());
    }
    let (now, memos) = (office.store.now(), office.store.all::<Memo>()?);
    let mut sent = Vec::new();
    for PendingReview { ticket, change_request: change, seat, since } in pending {
        let (waited, sla) = (now - since, sla_hours(seat) * HOUR);
        let prefix = format!("Review overdue: {} ", ticket.id);
        let reminders = memos.iter().filter(|memo| memo.subject.starts_with(&prefix) && memo.to.is_seat(seat.id()));
        let last = reminders.map(|memo| memo.created_at).max();
        if waited < sla || last.is_some_and(|last| now - last < sla && last >= since) {
            continue;
        }
        let hours = waited / HOUR;
        let body =
            format!("{} \"{}\" has waited {hours} h for your review (SLA {} h). Review it in the Department inbox.", ticket.id, ticket.title, sla_hours(seat));
        let subject = format!("{prefix}{} waiting {hours} h", change.id);
        let links = [ticket.id, change.id];
        sent.push(office.send(NewMemo { from: sender(office), to: seat.id(), subject, body, links: &links }, "review SLA reminder")?);
    }
    Ok(sent)
}

/// A review from the view.
#[derive(Clone, Debug)]
pub struct HumanReview {
    pub seat: String,
    pub change_request_id: String,
    /// The head that the person read.
    pub diff_hash: String,
    pub verdict: ReviewVerdict,
    /// Becomes a finding when changes are asked for without one.
    pub summary: Option<String>,
    pub findings: Vec<Finding>,
}

/// Records the review of a person, and moves the ticket. Gives what changed.
pub fn submit_review(office: &Office, input: HumanReview) -> Result<Vec<String>> {
    let store = &office.store;
    let id = &input.change_request_id;
    let seat = office.chart.seat(&input.seat).filter(|seat| seat.is_human()).with_context(|| format!("{} is not a seat a person holds", input.seat))?;
    let change = store.get::<ChangeRequest>(id)?.with_context(|| format!("no change request {id}"))?;
    let ticket = store.get::<Ticket>(&change.ticket_id)?.filter(|ticket| ticket.state == TicketState::InReview);
    let ticket = ticket.with_context(|| format!("{} is not in review", change.ticket_id))?;
    let is_current = current_change_request(store, &ticket.id)?.is_some_and(|current| current.id == change.id);
    ensure!(is_current && change.head_diff_hash == input.diff_hash, "the change moved since you read it; reload and review the new head");
    ensure!(change.author != input.seat, "the author cannot review their own change");
    let picked = office.choose_reviewer(&ticket, &change)?.map_or("nobody", StaffedSeat::id);
    ensure!(picked == input.seat, "the review rule picks {picked} for {id}, not {}", input.seat);
    let mut findings = input.findings;
    findings.truncate(200);
    if input.verdict == ReviewVerdict::RequestChanges && findings.is_empty() {
        let summary = input.summary.as_deref().map(js::trim).filter(|summary| !summary.is_empty()).context("say what needs to change")?;
        let file = change.diffstat.keys().next().or(ticket.scope.first()).cloned().unwrap_or_default();
        findings.push(Finding { file, line: None, severity: Severity::Major, message: js::truncate(summary, 4_000).into() });
    }
    let review = Review {
        schema_version: SCHEMA_VERSION,
        id: store.next_id(RowKind::Review)?,
        change_request_id: change.id.clone(),
        diff_hash: change.head_diff_hash.clone(),
        reviewer: input.seat.clone(),
        verdict: input.verdict,
        findings,
        created_at: store.now(),
    };
    let review = store.put(&review, By::because(&input.seat, &format!("review {} (person)", input.verdict)))?;
    let (change_state, ticket_state) = match input.verdict {
        ReviewVerdict::Comment => return Ok(vec![review.id]),
        ReviewVerdict::Approve => (ChangeRequestState::Approved, TicketState::Approved),
        ReviewVerdict::RequestChanges => (ChangeRequestState::ChangesRequested, TicketState::ChangesRequested),
    };
    office.set_change_state(&change, change_state, &input.seat)?;
    let actor = crate::workflow::OrgActor::seat(seat.id(), seat.role());
    office.step(&ticket.id, ticket_state, &actor, &format!("in_review → {ticket_state}"))?;
    Ok(vec![review.id, change.id, ticket.id])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::{NoEffects, apply_ceo_action, snapshot};
    use crate::chart::OrgPreset;
    use crate::testing::{PM, TestStore, block_on, epic, office_of, put_reviewed, strings};
    use knox_types::protocol::org::{OrgActionResult, OrgCeoAction, OrgFinding};
    use std::sync::atomic::Ordering;

    const YAML: &str = r#"version: 1
teams:
  - { id: core, name: Core, lead: tech-lead, owns: ["**"] }
  - { id: ui, name: UI, lead: ui-lead, owns: ["src/ui/**"] }
seats:
  - { id: head-of-engineering, charter: head-of-engineering }
  - { id: engineering-manager, charter: engineering-manager, team: core }
  - { id: tech-lead, charter: tech-lead, team: core }
  - { id: ui-lead, charter: tech-lead, team: ui, holder: human, slaHours: 4 }
  - { id: engineer, charter: engineer, team: core, count: 2 }
  - { id: qa, charter: qa, team: core }
  - { id: release, charter: release }
"#;

    /// A change of the paths of `ui-lead`, which is in review without one.
    fn setup() -> (TestStore, Office) {
        let store = TestStore::new();
        let office = office_of(&store, OrgPreset::Standard, YAML);
        store.put(&epic(1), PM).unwrap();
        put_reviewed(&office, 1, TicketState::InReview, &["src/ui/button.ts"]);
        store.remove(RowKind::Review, "RV-1", PM).unwrap();
        store.put(&Ticket { epic_id: Some("EP-1".into()), ..office.ticket("KX-1").unwrap() }, PM).unwrap();
        (store, office)
    }

    fn review(office: &Office, seat: &str, hash: &str, verdict: &str, summary: Option<&str>, severity: Option<&str>) -> (OrgActionResult, OrgCeoAction) {
        let finding = |severity: &str| OrgFinding { file: "src/ui/button.ts".into(), severity: severity.into(), message: "no".into(), ..OrgFinding::default() };
        let action = OrgCeoAction::SubmitReview {
            seat: seat.into(),
            change_request_id: "CR-1".into(),
            diff_hash: hash.into(),
            verdict: verdict.into(),
            summary: summary.map(str::to_string),
            findings: severity.map(|severity| vec![finding(severity)]),
        };
        (block_on(apply_ceo_action(office, &NoEffects, action.clone())), action)
    }

    #[test]
    fn a_person_is_asked_once_for_each_head_and_reminded_when_late() {
        let (store, office) = setup();
        let pending = pending_reviews(&office).unwrap().remove(0);
        let ask = || request_review(&office, &pending.ticket, &pending.change_request, pending.seat).unwrap();
        let memo = ask().unwrap();
        let hash = &pending.change_request.head_diff_hash[..12];
        assert_eq!((memo.to.is_seat("ui-lead"), memo.subject), (true, format!("Review requested: KX-1 CR-1 ({hash})")));
        assert!(memo.body.starts_with("engineer-1 changed 1 file(s) for KX-1 \"Ticket 1\".") && memo.body.ends_with("(SLA 4 h)."));
        assert_eq!(ask(), None);
        let item = snapshot(&office, &[]).unwrap().inbox.remove(0);
        assert_eq!((item.kind.as_str(), item.seat.as_deref(), item.blocking), ("review", Some("ui-lead"), strings(&["KX-1"])));
        assert_eq!(item.deadline, Some(item.created_at + 4 * HOUR));

        let at = |hours: i64| {
            store.clock.store(pending.since + hours * HOUR, Ordering::Relaxed);
            remind(&office).unwrap().into_iter().map(|memo| memo.subject).collect::<Vec<_>>()
        };
        assert!(at(3).is_empty());
        assert_eq!(at(5), ["Review overdue: KX-1 CR-1 waiting 5 h"]);
        assert!(at(5).is_empty());
        assert_eq!(at(10), ["Review overdue: KX-1 CR-1 waiting 10 h"]);
    }

    #[test]
    fn a_person_reviews_under_the_rules_of_a_seat() {
        let (store, office) = setup();
        let head = pending_reviews(&office).unwrap()[0].change_request.head_diff_hash.clone();
        for (seat, hash, verdict, severity, expected) in [
            ("tech-lead", head.as_str(), "approve", None, "tech-lead is not a seat a person holds"),
            ("ui-lead", &"0".repeat(64), "approve", None, "the change moved since you read it"),
            ("ui-lead", &head, "request_changes", None, "say what needs to change"),
            ("ui-lead", &head, "approve", Some("blocker"), "approve"),
            ("ui-lead", &head, "shrug", None, "unknown verdict shrug"),
        ] {
            let error = review(&office, seat, hash, verdict, None, severity).0.error.unwrap();
            assert!(error.contains(expected), "{error}");
        }
        assert!(store.all::<Review>().unwrap().is_empty());

        let (result, action) = review(&office, "ui-lead", &head, "request_changes", Some("Capitalise it: Save"), None);
        assert_eq!((result.ok, result.changed.as_slice()), (true, &strings(&["RV-3", "CR-1", "KX-1"])[..]));
        let stored = store.get::<Review>("RV-3").unwrap().unwrap();
        assert_eq!((stored.findings[0].file.as_str(), stored.findings[0].message.as_str()), ("src/ui/button.ts", "Capitalise it: Save"));
        assert_eq!(office.ticket("KX-1").unwrap().state, TicketState::ChangesRequested);
        assert_eq!(crate::resume::epics_to_continue(&office, &action, &result).unwrap(), ["EP-1"]);

        // The engineer writes a new head, and the review of the old one does not count for it.
        let (change, new) = (store.get::<ChangeRequest>("CR-1").unwrap().unwrap(), "f".repeat(64));
        store.put(&ChangeRequest { head_diff_hash: new.clone(), state: ChangeRequestState::Open, ..change }, PM).unwrap();
        store.put(&Ticket { state: TicketState::InReview, ..office.ticket("KX-1").unwrap() }, PM).unwrap();
        assert!(review(&office, "ui-lead", &head, "approve", None, None).0.error.unwrap().contains("moved"));
        assert!(review(&office, "ui-lead", &new, "approve", None, None).0.ok);
        assert_eq!(office.ticket("KX-1").unwrap().state, TicketState::Approved);
        assert!(pending_reviews(&office).unwrap().is_empty());
    }
}
