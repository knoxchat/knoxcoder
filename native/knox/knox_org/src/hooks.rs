// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The hooks of the Department (`hooks.ts`, ORG-104), with the protocol of `knox_config::hooks`.
//!
//! Notifications come from the writes of the store, so whoever writes a row starts them, and none can delay or refuse a write. Only
//! `PreLand` can say no: the queue waits for it before it verifies or writes anything. Texts leave without their secrets.

use crate::store::{Observing, OrgStore, PutEvent};
use crate::types::*;
use futures::future::BoxFuture;
use knox_config::hooks::{HookEvent, HookInput, Hooks};
use knox_util::{js, redact};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::sync::Arc;

/// The hooks as they are now: a run takes hours, and the user may change them meanwhile.
pub type HookSource = Arc<dyn Fn() -> BoxFuture<'static, Option<Arc<Hooks>>> + Send + Sync>;

fn clip(text: &str, max: usize) -> Option<String> {
    (!text.is_empty()).then(|| js::truncate(&redact::redact_secrets(text), max).to_string())
}

/// Without the fields that are null, as `JSON.stringify` writes what is undefined.
fn input(key: impl Into<String>, mut org: Value) -> HookInput {
    if let Value::Object(fields) = &mut org {
        fields.retain(|_, value| !value.is_null());
    }
    HookInput { key: Some(key.into()), org: Some(org), ..HookInput::default() }
}

fn row<T: DeserializeOwned>(value: &Value) -> Option<T> {
    serde_json::from_value(value.clone()).ok()
}

fn ticket_events(event: &PutEvent) -> Option<Vec<(HookEvent, HookInput)>> {
    let ticket: Ticket = row(event.row)?;
    let from = event.before.and_then(|before| before["state"].as_str());
    if from == Some(ticket.state.as_str()) {
        return None;
    }
    let org = json!({
        "ticketId": ticket.id, "epicId": ticket.epic_id, "from": from, "to": ticket.state, "risk": ticket.risk, "actor": event.actor,
        "reason": event.reason.and_then(|reason| clip(reason, 1_000)), "scope": ticket.scope,
    });
    let mut events = vec![(HookEvent::TicketTransition, input(ticket.state.as_str(), org))];
    if ticket.state == TicketState::Landed {
        let org = json!({"ticketId": ticket.id, "epicId": ticket.epic_id, "risk": ticket.risk, "actor": event.actor});
        events.push((HookEvent::PostLand, input(ticket.risk.as_str(), org)));
    }
    Some(events)
}

fn decision_event(decision: &DecisionRequest) -> (HookEvent, HookInput) {
    let kind = decision.effect.as_ref().map(|effect| effect.kind);
    let options: Vec<&str> = decision.options.iter().map(|option| option.id.as_str()).collect();
    let org = json!({
        "decisionId": decision.id, "from": decision.from, "question": clip(&decision.question, 2_000), "options": options,
        "blocking": decision.blocking, "effect": kind,
    });
    (HookEvent::DecisionRequested, input(kind.map_or("decision", |kind| kind.as_str()), org))
}

fn review_event(review: &Review) -> (HookEvent, HookInput) {
    let blockers = review.findings.iter().filter(|finding| finding.severity == Severity::Blocker).count();
    let org = json!({
        "reviewId": review.id, "changeRequestId": review.change_request_id, "diffHash": review.diff_hash, "reviewer": review.reviewer,
        "verdict": review.verdict, "findings": review.findings.len(), "blockers": blockers,
    });
    (HookEvent::ReviewSubmitted, input(review.verdict.as_str(), org))
}

/// Of the memos that ask a person for a review ([`crate::human_seats`]).
fn memo_event(memo: &Memo) -> Option<(HookEvent, HookInput)> {
    let kind = re!("^Review (requested|overdue): ").captures(&memo.subject)?;
    let MemoTo::Seat { seat } = &memo.to else { return None };
    let org = json!({"seat": seat, "overdue": &kind[1] == "overdue", "links": memo.links, "subject": clip(&memo.subject, 200)});
    Some((HookEvent::ReviewRequested, input(seat, org)))
}

/// The notifications for a write (`orgHookEventsFor`).
pub fn events_for(event: &PutEvent) -> Vec<(HookEvent, HookInput)> {
    let events = match event.kind {
        RowKind::Ticket => ticket_events(event),
        _ if event.before.is_some() => None,
        RowKind::Decision => row(event.row).map(|decision| vec![decision_event(&decision)]),
        RowKind::Review => row(event.row).map(|review| vec![review_event(&review)]),
        RowKind::Memo => row(event.row).and_then(|memo| Some(vec![memo_event(&memo)?])),
        _ => None,
    };
    events.unwrap_or_default()
}

/// Gives the notifications of each write to `spawn`, which runs their hooks with [`notify`] on its own, until the result is dropped.
pub fn attach(store: &OrgStore, spawn: impl Fn(Vec<(HookEvent, HookInput)>) + Send + Sync + 'static) -> Observing {
    store.observe(move |event| {
        let events = events_for(event);
        if !events.is_empty() {
            spawn(events);
        }
    })
}

/// Runs the hooks for these notifications. What they say changes nothing.
pub async fn notify(hooks: &Hooks, events: Vec<(HookEvent, HookInput)>) {
    for (event, input) in events {
        if hooks.has(event) {
            hooks.run(event, input).await;
        }
    }
}

/// Asks the `PreLand` hooks about a change; the error says which one refused it and why.
pub async fn pre_land(hooks: Option<&Hooks>, ticket: &Ticket, change: &ChangeRequest, files: &[String]) -> Result<(), String> {
    let Some(hooks) = hooks.filter(|hooks| hooks.has(HookEvent::PreLand)) else { return Ok(()) };
    let mut files = files.to_vec();
    files.sort_by(|a, b| js::compare(a, b));
    let org = json!({
        "ticketId": ticket.id, "epicId": ticket.epic_id, "risk": ticket.risk, "type": ticket.kind, "changeRequestId": change.id,
        "author": change.author, "headDiffHash": change.head_diff_hash, "patchPath": change.patch_path, "files": files,
    });
    match hooks.run(HookEvent::PreLand, input(ticket.risk.as_str(), org)).await.denied {
        Some(denied) => Err(format!("{} ({})", denied.reason, denied.command)),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::By;
    use crate::testing::{PM, TestStore, memo, ticket};
    use parking_lot::Mutex;

    fn keys(kind: RowKind, row: &Value, before: Option<&Value>, reason: Option<&str>) -> Vec<(HookEvent, String, Value)> {
        let events = events_for(&PutEvent { kind, row, before, actor: "release", reason });
        events.into_iter().map(|(event, input)| (event, input.key.unwrap(), input.org.unwrap())).collect()
    }

    fn in_state(state: TicketState) -> Value {
        serde_json::to_value(Ticket { state, risk: RiskLevel::L2, ..ticket(1) }).unwrap()
    }

    #[test]
    fn writes_become_notifications_without_secrets() {
        let (ready, landing, landed) = (in_state(TicketState::Ready), in_state(TicketState::Landing), in_state(TicketState::Landed));
        assert!(keys(RowKind::Ticket, &ready, Some(&ready), None).is_empty());
        let events = keys(RowKind::Ticket, &landed, Some(&landing), Some("key=AKIAABCDEFGHIJKLMNOP"));
        assert_eq!(
            events.iter().map(|(event, key, _)| (*event, key.as_str())).collect::<Vec<_>>(),
            [(HookEvent::TicketTransition, "landed"), (HookEvent::PostLand, "L2")]
        );
        assert_eq!((&events[0].2["from"], &events[0].2["to"], &events[0].2["actor"]), (&json!("landing"), &json!("landed"), &json!("release")));
        assert!(!events[0].2.to_string().contains("AKIAABCDEFGHIJKLMNOP") && events[0].2.get("epicId").is_none());

        let decision = json!({
            "schemaVersion": 1, "id": "DR-1", "from": "em", "question": "q", "options": [{"id": "approve", "label": "a"}, {"id": "decline", "label": "b"}],
            "blocking": [], "effect": {"kind": "budget.extend", "ref": "EP-1"}, "state": "open", "createdAt": 1,
        });
        assert_eq!(keys(RowKind::Decision, &decision, None, None)[0].1, "budget.extend");
        assert!(keys(RowKind::Decision, &decision, Some(&decision), None).is_empty());
        let review = json!({
            "schemaVersion": 1, "id": "RV-1", "changeRequestId": "CR-1", "diffHash": "h", "reviewer": "tech-lead", "verdict": "request_changes",
            "findings": [{"file": "a", "severity": "blocker", "message": "m"}], "createdAt": 1,
        });
        let events = keys(RowKind::Review, &review, None, None);
        assert_eq!((events[0].0, events[0].1.as_str(), &events[0].2["blockers"]), (HookEvent::ReviewSubmitted, "request_changes", &json!(1)));
        for (subject, overdue) in [("Review requested: KX-1 CR-1 (abc)", Some(false)), ("Review overdue: KX-1 CR-1", Some(true)), ("Hello", None)] {
            let events = keys(RowKind::Memo, &serde_json::to_value(memo(1, "ui-lead", subject, "b")).unwrap(), None, None);
            assert_eq!(events.first().map(|(_, key, org)| (key.as_str(), org["overdue"].as_bool())), overdue.map(|overdue| ("ui-lead", Some(overdue))));
        }
    }

    #[test]
    fn only_pre_land_can_refuse() {
        let refuse = if cfg!(windows) { "echo CI is red>&2& exit 2" } else { "echo 'CI is red' >&2; exit 2" };
        let hooks = Hooks::parse(&json!({"PreLand": [{"command": refuse, "matcher": "L2|L3"}]}), None);
        let change = serde_json::from_value(json!({
            "schemaVersion": 1, "id": "CR-1", "ticketId": "KX-1", "author": "engineer-1", "branch": "b", "worktree": "/w", "baseCommit": "abcdef1",
            "headDiffHash": "h", "diffstat": {}, "oracles": [], "state": "open", "createdAt": 1, "updatedAt": 1,
        }));
        let (change, mut ticket) = (change.unwrap(), Ticket { risk: RiskLevel::L2, ..ticket(1) });
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let refused = runtime.block_on(pre_land(Some(&hooks), &ticket, &change, &["src/b.ts".into(), "src/a.ts".into()]));
        assert!(refused.unwrap_err().starts_with("CI is red (echo "));
        ticket.risk = RiskLevel::L1;
        assert_eq!(runtime.block_on(pre_land(Some(&hooks), &ticket, &change, &[])), Ok(()));
        assert_eq!(runtime.block_on(pre_land(None, &ticket, &change, &[])), Ok(()));
    }

    #[test]
    fn every_writer_notifies_once() {
        let store = TestStore::new();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&calls);
        let attached = attach(&store, move |events| seen.lock().extend(events.into_iter().map(|(_, input)| input.key.unwrap())));
        store.put(&ticket(1), PM).unwrap();
        store.put(&ticket(1), PM).unwrap();
        store.put(&Ticket { state: TicketState::InProgress, ..ticket(1) }, By::new("engineer-1")).unwrap();
        drop(attached);
        store.put(&Ticket { state: TicketState::InReview, ..ticket(1) }, By::new("engineer-1")).unwrap();
        assert_eq!(*calls.lock(), ["ready", "in_progress"]);
    }
}
