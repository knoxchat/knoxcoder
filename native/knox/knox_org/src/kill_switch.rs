// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The kill switch (`killSwitch.ts`, ORG-106). **Pause** pauses every open epic and stops every seat; the work stays, and resuming goes
//! on where it stopped. **Stand down** also throws the checkouts of unfinished tickets away: their changes are abandoned, so no
//! approval survives, and they wait until the CEO sends them back. A ticket that is landing is left to the queue, which finishes it
//! or restores the tree.

use crate::board::{NoEffects, apply_ceo_action};
use crate::department::{LOG, NewMemo, Office};
use crate::types::*;
use crate::workflow::{OrgActor, Step, transition_ticket};
use anyhow::Result;
use async_trait::async_trait;
use knox_types::protocol::org::{OrgActionResult, OrgCeoAction};

/// What runs, as the kill switch stops it.
#[async_trait]
pub trait Runs: Send + Sync {
    /// Tells every seat of this window to stop.
    fn abort(&self);
    /// Until they have stopped and their handoffs are written.
    async fn wait(&self) -> Result<()>;
    /// Throws the checkout and the branch of a ticket away, if they are there.
    async fn discard(&self, ticket_id: &str) -> Result<()>;
}

/// The states of a ticket that may have work which has not landed.
const IN_FLIGHT: [&str; 7] = ["in_progress", "changes_requested", "in_review", "approved", "qa", "security_review", "queued"];

pub async fn pause(office: &Office, runs: &dyn Runs) -> OrgActionResult {
    let paused = apply_ceo_action(office, &NoEffects, OrgCeoAction::Pause { epic_id: None }).await;
    runs.abort();
    paused
}

/// Discards one ticket, and adds what it changed.
async fn discard(office: &Office, runs: &dyn Runs, ticket: &Ticket, memo: &Memo, changed: &mut Vec<String>) -> Result<()> {
    let is_open = |change: &ChangeRequest| change.ticket_id == ticket.id && !matches!(change.state, ChangeRequestState::Landed | ChangeRequestState::Abandoned);
    for change in office.store.all::<ChangeRequest>()?.into_iter().filter(is_open) {
        let updated_at = office.store.now().max(change.updated_at);
        let abandoned = ChangeRequest { state: ChangeRequestState::Abandoned, updated_at, ..change };
        office.store.put(&abandoned, crate::store::By::because(CEO_SEAT_ID, "stand down"))?;
        changed.push(abandoned.id);
    }
    runs.discard(&ticket.id).await?;
    let ceo = OrgActor::ceo();
    let step = Step { blocked_by: std::slice::from_ref(&memo.id), reason: Some("stood down"), ..Step::new(&ticket.id, TicketState::Blocked, &ceo) };
    transition_ticket(&office.store, &*office.env, &step)?;
    changed.push(ticket.id.clone());
    Ok(())
}

/// Needs `is_confirmed`, because it deletes work.
pub async fn stand_down(office: &Office, runs: &dyn Runs, is_confirmed: bool) -> Result<OrgActionResult> {
    if !is_confirmed {
        let error = Some("Stand down discards in-flight work; confirm it first.".into());
        return Ok(OrgActionResult { ok: false, error, changed: Vec::new() });
    }
    let mut changed = pause(office, runs).await.changed;
    if let Err(error) = runs.wait().await {
        LOG.warn(format_args!("a run did not stop cleanly: {error:#}"));
    }
    let mut tickets = office.store.in_states::<Ticket>(&IN_FLIGHT)?;
    if tickets.is_empty() {
        return Ok(OrgActionResult { ok: true, error: None, changed });
    }
    tickets.sort_by(|a, b| compare_ids(&a.id, &b.id));
    let ids: Vec<String> = tickets.iter().map(|ticket| ticket.id.clone()).collect();
    let body = format!(
        "The CEO stood the department down. Worktrees discarded and change requests abandoned for: {}. Move a ticket to ready to start it again from the current tree.",
        ids.join(", ")
    );
    let memo = NewMemo { from: CEO_SEAT_ID, to: "head-of-engineering", subject: "Department stood down".into(), body, links: &ids };
    let memo = office.send(memo, "stand down")?;
    changed.push(memo.id.clone());
    let mut errors = Vec::new();
    for ticket in &tickets {
        if let Err(error) = discard(office, runs, ticket, &memo, &mut changed).await {
            errors.push(format!("{}: {error:#}", ticket.id));
        }
    }
    Ok(OrgActionResult { ok: errors.is_empty(), error: (!errors.is_empty()).then(|| errors.join("\n")), changed })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chart::OrgPreset;
    use crate::testing::{PM, TestStore, block_on, epic, office, put_reviewed, ticket};
    use parking_lot::Mutex;

    #[derive(Default)]
    struct Log(Mutex<Vec<String>>);

    #[async_trait]
    impl Runs for Log {
        fn abort(&self) {
            self.0.lock().push("abort".into());
        }

        async fn wait(&self) -> Result<()> {
            self.0.lock().push("wait".into());
            Ok(())
        }

        async fn discard(&self, ticket_id: &str) -> Result<()> {
            self.0.lock().push(format!("discard {ticket_id}"));
            Ok(())
        }
    }

    fn department() -> (TestStore, Office) {
        let store = TestStore::new();
        let office = office(&store, OrgPreset::Standard);
        store.put(&epic(1), PM).unwrap();
        put_reviewed(&office, 1, TicketState::InReview, &["src/a.ts"]);
        store.put(&Ticket { state: TicketState::Landing, ..ticket(2) }, PM).unwrap();
        store.put(&Ticket { state: TicketState::Done, ..ticket(3) }, PM).unwrap();
        (store, office)
    }

    fn state(store: &TestStore, id: &str) -> TicketState {
        store.get::<Ticket>(id).unwrap().unwrap().state
    }

    #[test]
    fn a_pause_stops_the_seats_and_keeps_the_work() {
        let (store, office) = department();
        let runs = Log::default();
        assert_eq!(block_on(pause(&office, &runs)).changed, ["EP-1"]);
        assert_eq!(*runs.0.lock(), ["abort"]);
        assert_eq!(state(&store, "KX-1"), TicketState::InReview);
        assert_eq!(store.get::<ChangeRequest>("CR-1").unwrap().unwrap().state, ChangeRequestState::Open);
    }

    #[test]
    fn standing_down_discards_only_what_is_under_way() {
        let (store, office) = department();
        let runs = Log::default();
        assert!(!block_on(stand_down(&office, &runs, false)).unwrap().ok);
        assert!(runs.0.lock().is_empty());
        let ticket = store.get::<Ticket>("KX-1").unwrap().unwrap();
        store.put(&Ticket { estimate: Some(1), ..ticket }, PM).unwrap();
        let result = block_on(stand_down(&office, &runs, true)).unwrap();
        assert_eq!((result.ok, result.changed), (true, crate::testing::strings(&["EP-1", "MM-1", "CR-1", "KX-1"])));
        assert_eq!(*runs.0.lock(), ["abort", "wait", "discard KX-1"]);
        assert_eq!(store.get::<Epic>("EP-1").unwrap().unwrap().state, EpicState::Paused);
        assert_eq!(store.get::<ChangeRequest>("CR-1").unwrap().unwrap().state, ChangeRequestState::Abandoned);
        assert_eq!([state(&store, "KX-1"), state(&store, "KX-2"), state(&store, "KX-3")], [TicketState::Blocked, TicketState::Landing, TicketState::Done]);
        assert_eq!(store.get::<Memo>("MM-1").unwrap().unwrap().subject, "Department stood down");
        // The CEO can bring it back.
        let back = OrgCeoAction::Transition { ticket_id: "KX-1".into(), to: "ready".into(), reason: None };
        assert_eq!(block_on(apply_ceo_action(&office, &NoEffects, back)).error, None);
        let on_the_board = OrgCeoAction::StandDown { confirm: true };
        assert!(!block_on(apply_ceo_action(&office, &NoEffects, on_the_board)).ok);
    }
}
