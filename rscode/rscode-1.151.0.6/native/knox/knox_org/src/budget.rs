// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Budgets of epics (`budget.ts`, ORG-102). Before each stage, code compares the ledger with the budget. When it is used up, the ticket
//! waits, and the CEO is asked once for the epic: a yes adds half of it again and frees all tickets that wait for this decision. No text
//! of a ticket or memo can spend more.

use crate::department::{LOG, Office, Proposal};
use crate::store::By;
use crate::types::*;
use crate::workflow::{OrgActor, Step, transition_ticket};
use anyhow::Result;
use indexmap::IndexMap;
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EpicSpend {
    pub tokens: i64,
    pub budget: Option<i64>,
}

/// What the ledger says about these epics and their tickets.
pub(crate) fn spent<'a>(epics: &HashSet<&str>, tickets: &[Ticket], ledger: impl Iterator<Item = &'a LedgerEntry>) -> i64 {
    let is_own = |epic: &Option<String>| epic.as_deref().is_some_and(|epic| epics.contains(epic));
    let tickets: HashSet<&str> = tickets.iter().filter(|ticket| is_own(&ticket.epic_id)).map(|ticket| ticket.id.as_str()).collect();
    let rows = ledger.filter(|row| is_own(&row.epic_id) || row.ticket_id.as_deref().is_some_and(|ticket| tickets.contains(ticket)));
    rows.map(|row| row.tokens_in + row.tokens_out).sum()
}

/// What the ledger says about an epic and its tickets.
pub fn epic_spend(office: &Office, epic_id: &str) -> Result<EpicSpend> {
    let store = &office.store;
    let budget = store.get::<Epic>(epic_id)?.and_then(|epic| epic.budget).and_then(|budget| budget.tokens);
    let tokens = spent(&HashSet::from([epic_id]), &store.all()?, store.all()?.iter());
    Ok(EpicSpend { tokens, budget })
}

/// How much a raise adds to a budget: half of it.
pub(crate) fn half_again(budget: i64) -> i64 {
    (budget / 2 + budget % 2).max(1)
}

/// The effect that adds tokens to the budget of an epic or a roadmap.
pub(crate) fn more_tokens(target: &str, tokens: i64) -> DecisionEffect {
    let data = IndexMap::from([("tokens".into(), tokens.to_string())]);
    DecisionEffect { kind: DecisionEffectKind::BudgetExtend, target: target.into(), data: Some(data) }
}

/// A ticket that waits because its epic has no budget left.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parked {
    /// `None` when nobody is there to ask.
    pub decision_id: Option<String>,
    pub reason: String,
}

/// Parks the ticket when its epic has used up its budget; `None` when it may go on.
pub fn enforce_epic_budget(office: &Office, ticket: &Ticket) -> Result<Option<Parked>> {
    let store = &office.store;
    let Some(epic_id) = &ticket.epic_id else { return Ok(None) };
    let EpicSpend { tokens, budget } = epic_spend(office, epic_id)?;
    let Some(budget) = budget.filter(|budget| *budget > 0 && tokens >= *budget) else { return Ok(None) };
    let reason = format!("{epic_id} spent {tokens} of its {budget}-token budget");
    let Some(manager) = office.first_of(&[OrgRole::EngineeringManager, OrgRole::HeadOfEngineering]) else {
        return Ok(Some(Parked { decision_id: None, reason }));
    };
    let is_about_it = |decision: &DecisionRequest| {
        decision.effect.as_ref().is_some_and(|effect| effect.kind == DecisionEffectKind::BudgetExtend && effect.target == *epic_id)
    };
    let decision = match store.in_states::<DecisionRequest>(&["open"])?.into_iter().find(is_about_it) {
        Some(open) if open.blocking.contains(&ticket.id) => open,
        Some(mut open) => {
            open.blocking.push(ticket.id.clone());
            open.blocking.truncate(50);
            store.put(&open, By::because(manager.id(), &format!("budget parks {}", ticket.id)))?
        }
        None => {
            let extra = half_again(budget);
            let proposal = Proposal {
                from: manager.id(),
                question: format!("Budget: {reason}. Raise it by {extra} tokens and continue?"),
                approve: (format!("Raise by {extra} tokens"), Some("Parked tickets go back to ready.".into())),
                decline: ("Keep the budget", Some("Tickets stay parked; cancel or re-scope them from the board.")),
                advice: None,
                blocking: vec![ticket.id.clone()],
                effect: more_tokens(epic_id, extra),
            };
            office.propose(proposal, &reason)?
        }
    };
    if ticket.state != TicketState::Blocked {
        let actor = OrgActor::seat(manager.id(), manager.role());
        let step = Step { blocked_by: std::slice::from_ref(&decision.id), reason: Some(&reason), ..Step::new(&ticket.id, TicketState::Blocked, &actor) };
        if let Err(error) = transition_ticket(store, &*office.env, &step) {
            LOG.info(format_args!("{} is not blocked: {error:#}", ticket.id));
        }
    }
    Ok(Some(Parked { decision_id: Some(decision.id), reason }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::{NoEffects, apply_ceo_action};
    use crate::chart::OrgPreset;
    use crate::testing::{PM, TestStore, block_on, epic, office, session_row, strings, ticket};
    use knox_types::protocol::org::OrgCeoAction;

    #[test]
    fn one_decision_raises_a_used_up_budget_for_all_that_wait() {
        let store = TestStore::new();
        let office = office(&store, OrgPreset::Standard);
        store.put(&Epic { budget: Some(Budget { tokens: Some(1_000), ..Budget::default() }), ..epic(1) }, PM).unwrap();
        let in_epic = |n, state| Ticket { epic_id: Some("EP-1".into()), state, estimate: Some(1), assignee: Some("engineer-1".into()), ..ticket(n) };
        store.put(&in_epic(1, TicketState::InProgress), PM).unwrap();
        store.put(&in_epic(2, TicketState::Ready), PM).unwrap();
        let enforce = |id: &str| enforce_epic_budget(&office, &office.ticket(id).unwrap()).unwrap();
        assert_eq!(enforce("KX-1"), None);
        store.put(&session_row(1, "engineer-1", Some("KX-1"), 1_050), PM).unwrap();
        let parked = Parked { decision_id: Some("DR-1".into()), reason: "EP-1 spent 1050 of its 1000-token budget".into() };
        assert_eq!([enforce("KX-1"), enforce("KX-2")], [Some(parked.clone()), Some(parked)]);
        let decision = store.get::<DecisionRequest>("DR-1").unwrap().unwrap();
        let effect = decision.effect.unwrap();
        assert_eq!((decision.blocking, effect.kind, effect.target.as_str()), (strings(&["KX-1", "KX-2"]), DecisionEffectKind::BudgetExtend, "EP-1"));
        assert_eq!(effect.data.unwrap()["tokens"], "500");
        let waiting = office.ticket("KX-1").unwrap();
        assert_eq!((waiting.state, waiting.blocked_by), (TicketState::Blocked, Some(strings(&["DR-1"]))));

        let approve = OrgCeoAction::AnswerDecision { id: "DR-1".into(), option_id: Some("approve".into()), text: None };
        assert_eq!(block_on(apply_ceo_action(&office, &NoEffects, approve)).error, None);
        assert_eq!(epic_spend(&office, "EP-1").unwrap(), EpicSpend { tokens: 1_050, budget: Some(1_500) });
        assert_eq!(office.ticket("KX-1").unwrap().state, TicketState::Ready);
        assert_eq!(enforce("KX-1"), None);
    }
}
