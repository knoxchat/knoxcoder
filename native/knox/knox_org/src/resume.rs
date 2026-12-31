// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which epics can go on after an action of the CEO (`resume.ts`). The host starts the run.

use crate::department::Office;
use crate::types::*;
use anyhow::Result;
use knox_types::protocol::org::{OrgActionResult, OrgCeoAction};

/// Whether only a person or the planning moves such a ticket on, so that a run of its epic leaves it alone (`NOT_RESUMED`).
pub fn is_waiting(state: TicketState) -> bool {
    use TicketState::*;
    matches!(state, Done | Cancelled | Intake | Triaged | Blocked | Escalated | Accepted)
}

/// The open epics that `action` lets go on, and in which a ticket can move.
pub fn epics_to_continue(office: &Office, action: &OrgCeoAction, result: &OrgActionResult) -> Result<Vec<String>> {
    if !result.ok || result.changed.is_empty() {
        return Ok(Vec::new());
    }
    let store = &office.store;
    let epic_of = |ticket: &str| anyhow::Ok(store.get::<Ticket>(ticket)?.and_then(|ticket| ticket.epic_id));
    let mut epics = Vec::new();
    match action {
        // Only when nobody else has to approve the design.
        OrgCeoAction::ApproveRfc { id } => {
            epics.extend(store.get::<Rfc>(id)?.filter(|rfc| rfc.is_approved_for(rfc.risk, &*office.env)).and_then(|rfc| rfc.epic_id));
        }
        OrgCeoAction::Resume { .. } => epics.extend(result.changed.iter().filter(|id| id.starts_with("EP-")).cloned()),
        OrgCeoAction::AnswerDecision { id, .. } => {
            for ticket in store.get::<DecisionRequest>(id)?.into_iter().flat_map(|decision| decision.blocking) {
                epics.extend(epic_of(&ticket)?);
            }
        }
        OrgCeoAction::Transition { ticket_id, .. } => epics.extend(epic_of(ticket_id)?),
        OrgCeoAction::SubmitReview { change_request_id, .. } => {
            if let Some(change) = store.get::<ChangeRequest>(change_request_id)? {
                epics.extend(epic_of(&change.ticket_id)?);
            }
        }
        _ => {}
    }
    movable_epics(office, Some(epics))
}

/// Those of `epics`, or of all, that are open and have a ticket which can move now. One whose tickets are all done or cancelled moves, too:
/// only its report is missing, because the run ended before it.
pub fn movable_epics(office: &Office, epics: Option<Vec<String>>) -> Result<Vec<String>> {
    let tickets = office.store.all::<Ticket>()?;
    let can_move = |epic: &str| {
        let states: Vec<TicketState> = tickets.iter().filter(|ticket| ticket.epic_id.as_deref() == Some(epic)).map(|ticket| ticket.state).collect();
        let is_finished = || states.iter().all(|state| matches!(state, TicketState::Done | TicketState::Cancelled));
        states.iter().any(|state| !is_waiting(*state)) || (states.contains(&TicketState::Done) && is_finished())
    };
    let mut open: Vec<String> = office.store.in_states::<Epic>(&["open"])?.into_iter().map(|epic| epic.id).collect();
    open.retain(|id| can_move(id) && epics.as_ref().is_none_or(|epics| epics.contains(id)));
    open.sort_by(|a, b| compare_ids(a, b));
    Ok(open)
}

/// The ready tickets without an epic, the oldest first: no run of an epic takes them.
pub fn backlog_tickets(office: &Office) -> Result<Vec<String>> {
    let mut tickets = office.store.in_states::<Ticket>(&["ready"])?;
    tickets.retain(|ticket| ticket.epic_id.is_none());
    tickets.sort_by_key(|ticket| ticket.created_at);
    Ok(tickets.into_iter().map(|ticket| ticket.id).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::{NoEffects, apply_ceo_action};
    use crate::chart::OrgPreset;
    use crate::testing::{PM, TestStore, block_on, epic, office, rfc, strings, ticket};

    fn setup() -> (TestStore, Office) {
        let store = TestStore::new();
        let office = office(&store, OrgPreset::Standard);
        store.put(&epic(1), PM).unwrap();
        let ticket = Ticket { epic_id: Some("EP-1".into()), state: TicketState::DesignReview, risk: RiskLevel::L3, ..ticket(1) };
        store.put(&ticket, PM).unwrap();
        (store, office)
    }

    /// The epics that go on after an action.
    fn after(office: &Office, action: OrgCeoAction) -> Vec<String> {
        let result = block_on(apply_ceo_action(office, &NoEffects, action.clone()));
        assert_eq!(result.error, None);
        epics_to_continue(office, &action, &result).unwrap()
    }

    fn approve(id: &str) -> OrgCeoAction {
        OrgCeoAction::ApproveRfc { id: id.into() }
    }

    #[test]
    fn the_last_approval_of_a_design_lets_its_epic_go_on() {
        let (store, office) = setup();
        store.put(&rfc(1), PM).unwrap();
        assert_eq!(after(&office, approve("RFC-1")), ["EP-1"]);
        // A second one changes nothing.
        assert!(after(&office, approve("RFC-1")).is_empty());
    }

    #[test]
    fn an_epic_waits_for_the_architect_and_while_it_is_paused() {
        let (store, office) = setup();
        store.put(&Rfc { state: RfcState::InReview, approvals: Vec::new(), ..rfc(1) }, PM).unwrap();
        assert!(after(&office, approve("RFC-1")).is_empty());
        store.put(&rfc(2), PM).unwrap();
        store.put(&Epic { state: EpicState::Paused, ..epic(1) }, PM).unwrap();
        assert!(after(&office, approve("RFC-2")).is_empty());
        assert_eq!(after(&office, OrgCeoAction::Resume { epic_id: Some("EP-1".into()) }), ["EP-1"]);
    }

    #[test]
    fn nothing_goes_on_when_nothing_can_move() {
        let (store, office) = setup();
        store.put(&Ticket { state: TicketState::Escalated, ..office.ticket("KX-1").unwrap() }, PM).unwrap();
        let resume = OrgCeoAction::Resume { epic_id: Some("EP-1".into()) };
        let result = |ok, changed: &[&str]| OrgActionResult { ok, error: None, changed: strings(changed) };
        assert!(epics_to_continue(&office, &resume, &result(true, &["EP-1"])).unwrap().is_empty());
        let accept = OrgCeoAction::Accept { ticket_id: "KX-1".into() };
        store.put(&Ticket { state: TicketState::Ready, ..office.ticket("KX-1").unwrap() }, PM).unwrap();
        assert!(epics_to_continue(&office, &accept, &result(true, &["KX-1"])).unwrap().is_empty());
        assert!(epics_to_continue(&office, &resume, &result(false, &["EP-1"])).unwrap().is_empty());
        assert_eq!(movable_epics(&office, None).unwrap(), ["EP-1"]);
        // The run ended before the report of the epic.
        store.put(&Ticket { state: TicketState::Done, ..office.ticket("KX-1").unwrap() }, PM).unwrap();
        assert_eq!(movable_epics(&office, None).unwrap(), ["EP-1"]);
        store.put(&ticket(2), PM).unwrap();
        assert_eq!(backlog_tickets(&office).unwrap(), ["KX-2"]);
    }
}
