// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use crate::chart::OrgPreset;
use crate::store::By;
use crate::testing::{PM, T, TestStore, block_on, decision, epic, office, put_reviewed, rfc, session_row, strings, ticket};
use async_trait::async_trait;

fn setup() -> (TestStore, Office) {
    let store = TestStore::new();
    let office = office(&store, OrgPreset::Standard);
    (store, office)
}

/// With one criterion that is met and one that is not.
fn card_ticket(n: i64, state: TicketState) -> Ticket {
    let mut ticket = Ticket { state, assignee: Some("engineer-1".into()), ..ticket(n) };
    ticket.description = "token sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789 leaked".into();
    let evidence = Some(Evidence::Test { name: "a.test.ts".into(), passed: true });
    ticket.acceptance.push(AcceptanceCriterion { id: "ac-2".into(), text: "it has a test".into(), met: true, evidence });
    ticket
}

fn act(office: &Office, action: OrgCeoAction) -> OrgActionResult {
    block_on(apply_ceo_action(office, &NoEffects, action))
}

fn comment(body: &str) -> OrgCeoAction {
    OrgCeoAction::Comment { id: "KX-1".into(), body: body.into() }
}

fn answer(id: &str, option: Option<&str>) -> OrgCeoAction {
    OrgCeoAction::AnswerDecision { id: id.into(), option_id: option.map(str::to_string), text: None }
}

fn state(office: &Office, id: &str) -> TicketState {
    office.ticket(id).unwrap().state
}

fn inbox_of(office: &Office) -> Vec<(String, String)> {
    snapshot(office, &[]).unwrap().inbox.into_iter().map(|item| (item.kind, item.id)).collect()
}

#[test]
fn every_state_has_its_column() {
    for state in TicketState::ALL {
        assert_eq!(OrgBoardColumn::of_state(state.as_str()).is_none(), *state == TicketState::Cancelled, "{state}");
    }
    assert_eq!(OrgBoardColumn::of_state("blocked"), Some(OrgBoardColumn::Triaged));
    assert_eq!(OrgBoardColumn::of_state("qa"), Some(OrgBoardColumn::Approved));
}

#[test]
fn reading_the_board_writes_nothing() {
    let (store, office) = setup();
    let board = snapshot(&office, &strings(&["careful"])).unwrap();
    assert!(board.enabled && board.ok && board.cards.is_empty() && board.inbox.is_empty() && !board.paused);
    assert_eq!((board.preset.as_deref(), board.warnings), (Some("standard"), strings(&["careful"])));
    assert!(board.seats.len() > 4 && board.seats.iter().all(|seat| seat.status == OrgSeatStatus::Idle));
    assert_eq!((board.seq, store.latest_seq().unwrap()), (0, 0));
}

#[test]
fn the_board_shows_cards_seats_epics_and_the_inbox() {
    let (store, office) = setup();
    let budget = Some(Budget { tokens: Some(10_000), ..Budget::default() });
    store.put(&Epic { budget, ..epic(1) }, PM).unwrap();
    let mut change = put_reviewed(&office, 1, TicketState::InProgress, &["src/a.ts"]);
    let in_epic = |ticket: Ticket| Ticket { epic_id: Some("EP-1".into()), ..ticket };
    store.put(&Ticket { priority: Priority::P1, ..in_epic(card_ticket(1, TicketState::InProgress)) }, PM).unwrap();
    let blocked_by = Some(strings(&["DR-1"]));
    store.put(&Ticket { blocked_by, assignee: Some("engineer-2".into()), ..in_epic(card_ticket(2, TicketState::Blocked)) }, PM).unwrap();
    store.put(&card_ticket(3, TicketState::Cancelled), PM).unwrap();
    store.put(&card_ticket(4, TicketState::Landed), PM).unwrap();
    change.oracles[0].passed = false;
    store.put(&change, PM).unwrap();
    let row = LedgerEntry { tokens_out: 50, cost_usd: Some(0.5), ..session_row(1, "engineer-1", Some("KX-1"), 100) };
    store.put(&row, PM).unwrap();
    store.put(&decision(1, &["KX-2"]), PM).unwrap();

    let board = snapshot(&office, &[]).unwrap();
    assert_eq!(board.cards.iter().map(|card| card.id.as_str()).collect::<Vec<_>>(), ["KX-1", "KX-4", "KX-2"]);
    let first = &board.cards[0];
    assert_eq!((first.column, first.oracle, first.ac_met, first.ac_total), (OrgBoardColumn::InProgress, OrgOracleBadge::Fail, 1, 2));
    assert_eq!((first.budget.used_tokens, first.budget.cost_usd), (150, Some(0.5)));
    let blocked = &board.cards[2];
    assert_eq!((blocked.column, blocked.flag.as_deref(), blocked.oracle), (OrgBoardColumn::Triaged, Some("blocked"), OrgOracleBadge::None));
    let seat = |id: &str| board.seats.iter().find(|seat| seat.id == id).unwrap();
    assert_eq!((seat("engineer-1").status, seat("engineer-1").ticket_id.as_deref()), (OrgSeatStatus::Working, Some("KX-1")));
    assert_eq!(seat("engineer-2").status, OrgSeatStatus::Parked);
    let [epic] = &board.epics[..] else { panic!("one epic") };
    assert_eq!((epic.tickets, epic.done, epic.budget.used_tokens, epic.budget.allowance_tokens), (2, 0, 150, Some(10_000)));
    assert_eq!(inbox_of(&office), [("decision".to_string(), "DR-1".to_string()), ("acceptance".into(), "KX-4".into())]);
    assert_eq!(board.seq, u64::try_from(store.latest_seq().unwrap()).unwrap());
    // The events after what the view has seen.
    let news = events_since(&store, 1, Some(2)).unwrap();
    assert_eq!((news.events.len(), news.seq), (2, 3));
    assert_eq!(events_since(&store, i64::try_from(board.seq).unwrap(), None).unwrap().seq, board.seq);
}

#[test]
fn a_detail_has_no_secrets_and_only_moves_that_the_guards_allow() {
    let (store, office) = setup();
    put_reviewed(&office, 1, TicketState::InReview, &["src/a.ts"]);
    store.put(&card_ticket(1, TicketState::InReview), By::new("engineer-1")).unwrap();
    let old = Review { id: "RV-9".into(), diff_hash: "c".repeat(64), created_at: T + 2, ..store.get::<Review>("RV-1").unwrap().unwrap() };
    store.put(&old, By::new("tech-lead")).unwrap();
    let Some(OrgArtifactDetail::Ticket(detail)) = artifact_detail(&office, "KX-1").unwrap() else { panic!("a ticket") };
    assert!(!detail.ticket.description.contains("sk-ant-api03"));
    let reviews: Vec<_> = detail.reviews.iter().map(|review| (review.id.as_str(), review.current)).collect();
    assert_eq!(reviews, [("RV-1", true), ("RV-9", false)]);
    assert!(detail.test_reports[0].current && detail.change_request.unwrap().patch.is_none() && detail.history.is_none());
    let moves = &detail.ceo_transitions;
    assert!(moves.contains(&"cancelled".to_string()) && !moves.iter().any(|to| to == "approved" || to == "blocked"));
    assert_eq!(detail.ticket.acceptance[1].evidence.as_deref(), Some("test a.test.ts: pass"));
    assert_eq!(detail.timeline.iter().map(|event| event.kind.as_str()).collect::<Vec<_>>(), ["ticket", "changeRequest", "ticket"]);
    assert!(artifact_detail(&office, "nope").unwrap().is_none() && artifact_detail(&office, "KX-99").unwrap().is_none());

    let secret = Memo { body: "AKIAABCDEFGHIJKLMNOP".into(), ..crate::testing::memo(1, "qa", "s", "") };
    store.put(&secret, PM).unwrap();
    let Some(OrgArtifactDetail::Artifact(detail)) = artifact_detail(&office, "MM-1").unwrap() else { panic!("a memo") };
    assert_eq!((detail.artifact_kind.as_str(), detail.timeline.len()), ("memo", 1));
    assert!(!detail.row.to_string().contains("AKIAABCDEFGHIJKLMNOP"));
}

#[test]
fn the_ceo_cannot_go_around_the_guards() {
    let (store, office) = setup();
    store.put(&card_ticket(1, TicketState::InReview), PM).unwrap();
    for to in ["approved", "landed", "queued", "blocked", "nonsense"] {
        assert!(!act(&office, OrgCeoAction::Transition { ticket_id: "KX-1".into(), to: to.into(), reason: None }).ok, "{to}");
    }
    assert_eq!(state(&office, "KX-1"), TicketState::InReview);
    let unknown = OrgCeoAction::Reprioritise { ticket_id: "KX-1".into(), priority: "P9".into() };
    assert_eq!(act(&office, unknown).error.as_deref(), Some("unknown priority P9"));
    assert!(!act(&office, OrgCeoAction::Continue).ok);
}

#[test]
fn the_ceo_cancels_sorts_comments_and_pauses() {
    let (store, office) = setup();
    store.put(&epic(1), PM).unwrap();
    store.put(&Ticket { epic_id: Some("EP-1".into()), ..card_ticket(1, TicketState::Ready) }, PM).unwrap();
    let first = OrgCeoAction::Reprioritise { ticket_id: "KX-1".into(), priority: "P0".into() };
    assert_eq!(act(&office, first).changed, ["KX-1"]);
    assert_eq!(office.ticket("KX-1").unwrap().priority, Priority::P0);

    let sent = act(&office, comment("please hurry"));
    let memo = store.get::<Memo>(&sent.changed[0]).unwrap().unwrap();
    assert_eq!((memo.from.as_str(), memo.to.is_seat("engineer-1"), memo.links), ("ceo", true, strings(&["KX-1"])));
    assert!(!act(&office, comment("  ")).ok);

    assert_eq!(act(&office, OrgCeoAction::Pause { epic_id: None }).changed, ["EP-1"]);
    assert!(snapshot(&office, &[]).unwrap().paused);
    assert!(!act(&office, OrgCeoAction::Pause { epic_id: Some("EP-1".into()) }).ok);
    assert!(act(&office, OrgCeoAction::Resume { epic_id: Some("EP-1".into()) }).ok);
    assert!(!snapshot(&office, &[]).unwrap().paused);

    assert!(act(&office, OrgCeoAction::Cancel { ticket_id: "KX-1".into(), reason: None }).ok);
    assert_eq!(state(&office, "KX-1"), TicketState::Cancelled);
    assert_eq!(store.history(RowKind::Ticket, "KX-1").unwrap().last().unwrap().actor, "ceo");
}

#[test]
fn an_answer_frees_only_what_nothing_else_blocks() {
    let (store, office) = setup();
    let blocked = |n, by: &[&str]| Ticket { blocked_by: Some(strings(by)), estimate: Some(2), ..card_ticket(n, TicketState::Blocked) };
    store.put(&blocked(1, &["DR-1"]), PM).unwrap();
    store.put(&blocked(2, &["DR-1", "DR-2"]), PM).unwrap();
    store.put(&decision(1, &["KX-1", "KX-2"]), PM).unwrap();
    store.put(&decision(2, &["KX-2"]), PM).unwrap();
    assert!(!act(&office, answer("DR-1", None)).ok);
    assert!(!act(&office, answer("DR-1", Some("zz"))).ok);
    assert_eq!(act(&office, answer("DR-1", Some("b"))).changed, ["DR-1", "KX-1"]);
    let answered = store.get::<DecisionRequest>("DR-1").unwrap().unwrap();
    assert_eq!((answered.state, answered.answer.unwrap().option_id.as_deref()), (DecisionState::Answered, Some("b")));
    assert_eq!([state(&office, "KX-1"), state(&office, "KX-2")], [TicketState::Ready, TicketState::Blocked]);
    assert!(!act(&office, answer("DR-1", Some("a"))).ok);
}

#[test]
fn the_word_of_the_ceo_is_evidence_only_where_there_is_none() {
    let (store, office) = setup();
    store.put(&card_ticket(1, TicketState::Landed), By::new("release")).unwrap();
    assert!(!ceo_transitions(&office, &office.ticket("KX-1").unwrap()).unwrap().contains(&TicketState::Accepted));
    let accept = || act(&office, OrgCeoAction::Accept { ticket_id: "KX-1".into() });
    assert!(accept().ok);
    let ticket = office.ticket("KX-1").unwrap();
    assert_eq!(ticket.state, TicketState::Done);
    assert!(matches!(ticket.acceptance[0].evidence, Some(Evidence::Ceo { .. })) && matches!(ticket.acceptance[1].evidence, Some(Evidence::Test { .. })));
    assert!(!accept().ok);
}

#[test]
fn an_l3_design_needs_the_ceo_once() {
    let (store, office) = setup();
    store.put(&Rfc { state: RfcState::InReview, approvals: Vec::new(), ..rfc(1) }, PM).unwrap();
    assert_eq!(inbox_of(&office), [("rfc".to_string(), "RFC-1".to_string())]);
    let approve = || act(&office, OrgCeoAction::ApproveRfc { id: "RFC-1".into() });
    assert_eq!((approve().changed, approve().changed), (strings(&["RFC-1"]), Vec::new()));
    assert!(inbox_of(&office).is_empty());
    assert!(act(&office, OrgCeoAction::RejectRfc { id: "RFC-1".into() }).ok);
    assert_eq!(store.get::<Rfc>("RFC-1").unwrap().unwrap().state, RfcState::Rejected);
}

/// Applies charter changes, and fails for those of `broken`.
struct Handlers;

#[async_trait]
impl DecisionEffects for Handlers {
    async fn apply(&self, _: &Office, effect: &DecisionEffect, _: &DecisionRequest) -> Option<anyhow::Result<EffectOutcome>> {
        (effect.kind == DecisionEffectKind::CharterChange).then(|| {
            anyhow::ensure!(effect.target != "broken", "the charter changed since");
            Ok(EffectOutcome { message: "rule added".into(), changed: vec!["qa.md".into()] })
        })
    }
}

#[test]
fn only_an_approval_runs_the_effect_and_a_memo_tells_what_came_of_it() {
    let (store, office) = setup();
    let option = |id: &str| DecisionOption { id: id.into(), label: id.into(), consequence: None };
    let mut n = 0;
    let mut ask = |kind, target: &str, choice: &str| {
        n += 1;
        let effect = Some(DecisionEffect { kind, target: target.into(), data: None });
        let options = vec![option("approve"), option("decline")];
        store.put(&DecisionRequest { effect, options, recommendation: None, ..decision(n, &[]) }, PM).unwrap();
        let result = block_on(apply_ceo_action(&office, &Handlers, answer(&format!("DR-{n}"), Some(choice))));
        let memo = store.all::<Memo>().unwrap().into_iter().find(|memo| memo.links == [format!("DR-{n}")]);
        (result, memo.map(|memo| (memo.to.is_seat("engineering-manager"), memo.subject, memo.body)))
    };
    let charter = DecisionEffectKind::CharterChange;
    assert_eq!(ask(charter, "qa", "decline"), (OrgActionResult { ok: true, error: None, changed: strings(&["DR-1"]) }, None));
    let (result, memo) = ask(charter, "qa", "approve");
    assert_eq!((result.ok, result.error, result.changed), (true, None, strings(&["DR-2", "qa.md"])));
    assert_eq!(memo, Some((true, format!("DR-2 {charter}: applied"), "rule added".into())));
    let (result, memo) = ask(charter, "broken", "approve");
    // The decision stays answered.
    assert!(result.ok && result.error.unwrap().contains("the charter changed since"));
    assert_eq!(memo.unwrap().1, format!("DR-3 {charter}: not applied"));
    let (result, _) = ask(DecisionEffectKind::ReleaseTag, "v2", "approve");
    assert!(result.error.unwrap().contains("no handler for release.tag in this build; nothing was applied"));
    let (result, _) = ask(DecisionEffectKind::BudgetExtend, "EP-9", "approve");
    assert!(result.error.unwrap().contains("the proposal carries no token amount"));
}

#[test]
fn the_ledger_is_summed_up_with_prices_only_where_they_are_known() {
    let (store, office) = setup();
    store.put(&Ticket { epic_id: Some("EP-1".into()), ..ticket(1) }, PM).unwrap();
    store.put(&LedgerEntry { tokens_out: 5, cost_usd: Some(0.25), ..session_row(1, "engineer-1", Some("KX-1"), 10) }, PM).unwrap();
    let red = Some(LedgerOracle::Fail);
    store.put(&LedgerEntry { tokens_out: 5, model: "m2".into(), oracle: red, ..session_row(2, "tech-lead", None, 10) }, PM).unwrap();
    let summary = ledger_summary(&office.store).unwrap();
    let total = &summary.total;
    assert_eq!((total.tokens_in, total.tokens_out, total.cost_usd, total.sessions, total.red_oracles), (20, 10, Some(0.25), 2, 1));
    assert_eq!(summary.by_epic.iter().map(|group| group.key.as_str()).collect::<Vec<_>>(), ["(none)", "EP-1"]);
    assert_eq!(summary.by_model.iter().find(|group| group.key == "m2").unwrap().cost_usd, None);
    assert_eq!(summary.recent.iter().map(|row| (row.id.as_str(), row.at)).collect::<Vec<_>>(), [("LG-2", T + 2), ("LG-1", T + 1)]);
}
