// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Handoffs that code writes (`handoff.ts`, ORG-060, ORG-066). When a session ends before its work does, the next one starts from what is
//! on record: the state, the head, the last check, the last tools. No model invents any of it.

use crate::chart::StaffedSeat;
use crate::department::Office;
use crate::store::{By, OrgStore};
use crate::types::*;
use crate::workflow::current_change_request;
use anyhow::Result;
use knox_util::js;

#[derive(Clone, Debug)]
pub struct NewHandoff<'a> {
    pub ticket_id: &'a str,
    pub reason: HandoffReason,
    /// Whose session ended; without one the assignee, then the manager.
    pub from: Option<&'a str>,
    pub to: Option<&'a str>,
    /// The stages of this run, in order.
    pub stages: &'a [String],
    /// What the seat did last.
    pub last_progress: Option<&'a str>,
    /// More facts, such as why the change bounced.
    pub gotchas: &'a [String],
}

impl<'a> NewHandoff<'a> {
    pub fn new(ticket_id: &'a str, reason: HandoffReason) -> Self {
        Self { ticket_id, reason, from: None, to: None, stages: &[], last_progress: None, gotchas: &[] }
    }
}

fn next_step(ticket: &Ticket) -> String {
    use TicketState::*;
    let step = match ticket.state {
        Ready => "Start implementing in the ticket worktree.",
        InProgress => "Continue in the ticket worktree: re-run the verify command, then open the change request for review.",
        ChangesRequested => "Address the open review findings, re-verify, and send the change back to review.",
        InReview => "Review the current change request head.",
        Approved => "Run QA on the approved head.",
        Qa => "Finish the QA test report on the current head.",
        SecurityReview => "Finish the security review of the current head.",
        Queued => "Land through the merge queue.",
        Landing => "Check the user's tree against the land checkpoint before retrying the land.",
        Landed => "Run PM acceptance against the criteria.",
        state => return format!("Pick {} up from {state}.", ticket.id),
    };
    step.into()
}

fn describe_change(change: &ChangeRequest) -> String {
    let round = change.round.filter(|round| *round != 0).map(|round| format!(" (round {round})")).unwrap_or_default();
    let files = change.diffstat.keys().map(String::as_str).collect::<Vec<_>>().join(", ");
    let last = change.oracles.last();
    let verdict = last.map_or("none", |oracle| if oracle.passed { "green" } else { "red" });
    let command = last.and_then(|oracle| oracle.command.as_ref()).map(|command| format!(" ({command})")).unwrap_or_default();
    format!(
        "Change request {} ({}) head {}{round} touches {}; last oracle {verdict}{command}.",
        change.id,
        change.state,
        js::truncate(&change.head_diff_hash, 12),
        if files.is_empty() { "no files" } else { &files }
    )
}

/// Writes a handoff from the records; `None` when the ticket is gone or nobody can write it.
pub fn write_handoff(office: &Office, input: &NewHandoff) -> Result<Option<Handoff>> {
    let store = &office.store;
    let Some(ticket) = store.get::<Ticket>(input.ticket_id)? else { return Ok(None) };
    let manager = || office.first_of(&[OrgRole::EngineeringManager, OrgRole::HeadOfEngineering]).map(StaffedSeat::id);
    let Some(from) = input.from.or(ticket.assignee.as_deref()).or_else(manager) else { return Ok(None) };
    let change = current_change_request(store, &ticket.id)?;
    let mut state = vec![
        format!("{} \"{}\" is {} (stopped: {}).", ticket.id, ticket.title, ticket.state, input.reason),
        change.as_ref().map_or_else(|| "No change request yet.".into(), describe_change),
    ];
    if !input.stages.is_empty() {
        state.push(format!("Stages this run: {}.", input.stages.join(" → ")));
    }
    state.extend(input.last_progress.filter(|progress| !progress.is_empty()).map(|progress| format!("Last activity: {progress}")));
    let open: Vec<String> =
        ticket.acceptance.iter().filter(|criterion| !criterion.met).map(|criterion| format!("- {} {}", criterion.id, criterion.text)).collect();
    state.push(if open.is_empty() { "Every criterion is ticked.".into() } else { format!("Open criteria:\n{}", open.join("\n")) });
    let handoff = Handoff {
        schema_version: SCHEMA_VERSION,
        id: store.next_id(RowKind::Handoff)?,
        ticket_id: ticket.id.clone(),
        from: from.into(),
        to: input.to.map(str::to_string),
        reason: input.reason,
        state_of_work: js::truncate(&state.join("\n"), 8_000).into(),
        next_step: js::truncate(&next_step(&ticket), 2_000).into(),
        gotchas: input.gotchas.iter().take(20).map(|gotcha| js::truncate(gotcha, 1_000).to_string()).collect(),
        workspace_checkpoint_id: None,
        round: change.and_then(|change| change.round).filter(|round| *round != 0),
        created_at: store.now(),
    };
    store.put(&handoff, By::because(from, &format!("handoff ({})", input.reason))).map(Some)
}

/// How the loop of a session ended, as far as a handoff depends on it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SessionEnd {
    DoomLoop,
    MaxSteps,
    #[default]
    Other,
}

/// Why a session that ended hands its work over; `None` when it ended as it should. At 80 % of its tokens it does, so that a seat does
/// not spend more than it has.
pub fn handoff_reason(end: SessionEnd, tokens: i64, budget: Option<i64>, compactions: u32, is_ok: bool) -> Option<HandoffReason> {
    match end {
        SessionEnd::DoomLoop => Some(HandoffReason::DoomLoop),
        SessionEnd::MaxSteps => Some(HandoffReason::MaxSteps),
        SessionEnd::Other if budget.is_some_and(|budget| budget > 0 && tokens.saturating_mul(5) >= budget.saturating_mul(4)) => Some(HandoffReason::Budget),
        SessionEnd::Other => (compactions >= 2 || (compactions == 1 && !is_ok)).then_some(HandoffReason::Compaction),
    }
}

/// What the next session of a seat on a ticket starts from: the newest handoff from or to the seat, unless the seat had a session since.
pub fn carried_handoff(store: &OrgStore, ticket_id: &str, seat_id: &str) -> Result<Option<Handoff>> {
    let handoffs = store.all::<Handoff>()?.into_iter();
    let own = handoffs.filter(|handoff| handoff.ticket_id == ticket_id && (handoff.from == seat_id || handoff.to.as_deref() == Some(seat_id)));
    let Some(newest) = own.max_by(|a, b| a.created_at.cmp(&b.created_at).then_with(|| compare_ids(&a.id, &b.id))) else { return Ok(None) };
    let sessions = store.all::<LedgerEntry>()?.into_iter().filter(|row| row.ticket_id.as_deref() == Some(ticket_id) && row.seat == seat_id);
    let last = sessions.map(|row| row.at).max().unwrap_or(0);
    Ok(Some(newest).filter(|newest| newest.created_at >= last))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chart::OrgPreset;
    use crate::testing::{PM, TestStore, office, put_reviewed, strings, ticket};
    use serde_json::json;

    #[test]
    fn a_session_hands_over_when_it_did_not_choose_to_stop() {
        use HandoffReason::*;
        for (end, tokens, budget, compactions, is_ok, reason) in [
            (SessionEnd::DoomLoop, 0, Some(1_000), 0, true, Some(DoomLoop)),
            (SessionEnd::MaxSteps, 0, Some(1_000), 0, true, Some(MaxSteps)),
            (SessionEnd::Other, 800, Some(1_000), 0, true, Some(Budget)),
            (SessionEnd::Other, 799, Some(1_000), 0, true, None),
            (SessionEnd::Other, 0, None, 2, true, Some(Compaction)),
            (SessionEnd::Other, 0, None, 1, false, Some(Compaction)),
            (SessionEnd::Other, 0, None, 1, true, None),
            (SessionEnd::Other, 5_000_000, None, 0, true, None),
        ] {
            assert_eq!(handoff_reason(end, tokens, budget, compactions, is_ok), reason, "{end:?} {tokens} {compactions} {is_ok}");
        }
    }

    #[test]
    fn a_handoff_says_what_is_on_record() {
        let store = TestStore::new();
        let office = office(&store, OrgPreset::Standard);
        put_reviewed(&office, 1, TicketState::InProgress, &["src/a.ts", "src/b.ts"]);
        let stages = strings(&["engineer", "review"]);
        let input = NewHandoff { stages: &stages, last_progress: Some("40 steps"), gotchas: &stages, ..NewHandoff::new("KX-1", HandoffReason::MaxSteps) };
        let handoff = write_handoff(&office, &input).unwrap().unwrap();
        let head = &store.get::<ChangeRequest>("CR-1").unwrap().unwrap().head_diff_hash[..12];
        let expected = format!(
            "KX-1 \"Ticket 1\" is in_progress (stopped: max_steps).\nChange request CR-1 (open) head {head} touches src/a.ts, src/b.ts; last oracle green (npm test).\n\
             Stages this run: engineer → review.\nLast activity: 40 steps\nOpen criteria:\n- ac-1 it works"
        );
        assert_eq!((handoff.state_of_work.as_str(), handoff.from.as_str()), (expected.as_str(), "engineer-1"));
        assert!(write_handoff(&office, &NewHandoff::new("KX-9", HandoffReason::Killed)).unwrap().is_none());
        store.put(&ticket(2), PM).unwrap();
        let handoff = write_handoff(&office, &NewHandoff::new("KX-2", HandoffReason::Killed)).unwrap().unwrap();
        assert_eq!((handoff.from.as_str(), handoff.next_step.as_str()), ("engineering-manager", "Start implementing in the ticket worktree."));
    }

    #[test]
    fn only_the_next_session_of_the_seat_gets_it() {
        let store = TestStore::new();
        let office = office(&store, OrgPreset::Standard);
        store.put(&ticket(1), PM).unwrap();
        let input = NewHandoff { from: Some("engineer-1"), ..NewHandoff::new("KX-1", HandoffReason::Budget) };
        let handoff = write_handoff(&office, &input).unwrap().unwrap();
        assert_eq!(carried_handoff(&store, "KX-1", "engineer-1").unwrap(), Some(handoff));
        assert_eq!(carried_handoff(&store, "KX-1", "tech-lead").unwrap(), None);
        let session = json!({
            "schemaVersion": 1, "id": "LG-1", "seat": "engineer-1", "ticketId": "KX-1", "model": "m", "tokensIn": 1, "tokensOut": 1, "wallMs": 1, "steps": 1,
            "at": store.now(),
        });
        store.put_raw(RowKind::Ledger, &session, PM).unwrap();
        assert_eq!(carried_handoff(&store, "KX-1", "engineer-1").unwrap(), None);
    }
}
