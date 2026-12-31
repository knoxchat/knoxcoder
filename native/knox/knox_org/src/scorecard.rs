// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! How each seat, and each role with each model, has done (`scorecard.ts`, ORG-084).
//!
//! Counted from the records; no model judges anyone. A rate is the mean of a Beta distribution with one success and one failure added,
//! so two good tickets are not "100 %"; [`crate::staffing`] draws from the same distribution. The author of the change owns what became
//! of a ticket, and each seat owns the oracles and the cost of its own sessions.

use crate::chart::StaffedSeat;
use crate::store::OrgStore;
use crate::types::*;
use anyhow::Result;
use indexmap::IndexMap;
use knox_util::js;
use std::collections::{BTreeMap, HashMap, HashSet};

/// A ticket got a new state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Move {
    pub at: i64,
    pub actor: String,
    pub state: TicketState,
    pub reason: Option<String>,
}

impl Move {
    /// The merge queue gave the ticket back.
    pub fn is_bounce(before: TicketState, after: TicketState) -> bool {
        matches!(before, TicketState::Queued | TicketState::Landing) && after == TicketState::InProgress
    }
}

/// The records that the numbers come from (`ScorecardData`).
#[derive(Clone, Debug, Default)]
pub struct TrackRecord {
    pub tickets: Vec<Ticket>,
    pub changes: Vec<ChangeRequest>,
    pub reviews: Vec<Review>,
    pub ledger: Vec<LedgerEntry>,
    pub incidents: Vec<Incident>,
    /// Of each ticket, the oldest first. An event that leaves the state as it was is not a move.
    pub moves: HashMap<String, Vec<Move>>,
}

impl TrackRecord {
    pub fn load(store: &OrgStore) -> Result<Self> {
        let mut moves: HashMap<String, Vec<Move>> = HashMap::new();
        store.each_event(Some(RowKind::Ticket), |event| {
            let state = event.row.as_ref().and_then(|row| TicketState::parse(row.get("state")?.as_str()?));
            let Some(state) = state else { return Ok(()) };
            let moves = moves.entry(event.id).or_default();
            if moves.last().is_none_or(|last| last.state != state) {
                moves.push(Move { at: event.at, actor: event.actor, state, reason: event.reason });
            }
            Ok(())
        })?;
        Ok(Self { tickets: store.all()?, changes: store.all()?, reviews: store.all()?, ledger: store.all()?, incidents: store.all()?, moves })
    }

    pub fn moves_of(&self, ticket: &str) -> &[Move] {
        self.moves.get(ticket).map(Vec::as_slice).unwrap_or_default()
    }

    /// What became of each ticket (`ticketOutcomes`).
    pub fn outcomes(&self) -> Vec<Outcome> {
        let culprits: HashSet<&str> = self.incidents.iter().filter_map(|incident| incident.culprit.as_deref()).collect();
        let mut changes: HashMap<&str, Vec<&ChangeRequest>> = HashMap::new();
        self.changes.iter().for_each(|change| changes.entry(&change.ticket_id).or_default().push(change));
        let mut reviews: HashMap<&str, Vec<&Review>> = HashMap::new();
        for review in self.reviews.iter().filter(|review| review.verdict != ReviewVerdict::Comment) {
            reviews.entry(&review.change_request_id).or_default().push(review);
        }
        let mut sessions: HashMap<(&str, &str), Vec<&LedgerEntry>> = HashMap::new();
        for session in &self.ledger {
            if let Some(ticket) = &session.ticket_id {
                sessions.entry((ticket, &session.seat)).or_default().push(session);
            }
        }
        let outcome = |ticket: &Ticket| {
            let changes = changes.get(ticket.id.as_str()).map(Vec::as_slice).unwrap_or_default();
            let last = changes.iter().max_by(|a, b| a.created_at.cmp(&b.created_at).then_with(|| compare_ids(&a.id, &b.id)));
            let author = last.map(|change| &change.author).or(ticket.assignee.as_ref());
            let verdicts = changes.iter().filter_map(|change| reviews.get(change.id.as_str())).flatten();
            let first = verdicts.min_by(|a, b| a.created_at.cmp(&b.created_at).then_with(|| compare_ids(&a.id, &b.id)));
            let sessions = author.and_then(|author| sessions.get(&(ticket.id.as_str(), author.as_str())));
            let moves = self.moves_of(&ticket.id);
            let landed_at = moves.iter().position(|step| step.state.is_landed());
            let is_landed = ticket.state.is_landed() || landed_at.is_some();
            use TicketState::{ChangesRequested, InProgress, InReview, Ready};
            let is_rework = |step: &Move| matches!(step.state, InProgress | ChangesRequested | InReview | Ready);
            Outcome {
                ticket_id: ticket.id.clone(),
                author: author.cloned(),
                model: most_used(sessions.into_iter().flatten().map(|session| session.model.as_str())),
                is_landed,
                first_pass: first.map(|review| review.verdict == ReviewVerdict::Approve),
                bounces: count(moves.windows(2).filter(|pair| Move::is_bounce(pair[0].state, pair[1].state))),
                is_reopened: landed_at.is_some_and(|at| moves[at..].iter().any(is_rework)),
                is_reverted: culprits.contains(ticket.id.as_str()),
                criteria: count(ticket.acceptance.iter()),
                criteria_met: count(ticket.acceptance.iter().filter(|criterion| criterion.met)),
                points: ticket.estimate.filter(|_| is_landed).unwrap_or_default().into(),
            }
        };
        self.tickets.iter().map(outcome).collect()
    }

    /// The cards of the seats of `seats` and of all others that the records name.
    pub fn scorecards(&self, seats: &[StaffedSeat]) -> Scorecards {
        let role_of = |seat: &str| seats.iter().find(|staffed| staffed.id() == seat).map(StaffedSeat::role);
        let outcomes = self.outcomes();
        let mut by_seat: BTreeMap<&str, Work> = BTreeMap::new();
        let mut by_model: BTreeMap<(Option<OrgRole>, &str), Work> = BTreeMap::new();
        for session in &self.ledger {
            by_seat.entry(&session.seat).or_default().sessions.push(session);
            by_model.entry((role_of(&session.seat), &session.model)).or_default().sessions.push(session);
        }
        for outcome in &outcomes {
            let Some(author) = &outcome.author else { continue };
            by_seat.entry(author).or_default().outcomes.push(outcome);
            if let Some(model) = &outcome.model {
                by_model.entry((role_of(author), model)).or_default().outcomes.push(outcome);
            }
        }
        let mut seats: Vec<Scorecard> = by_seat.into_iter().map(|(seat, work)| work.card(seat.into(), role_of(seat), seat)).collect();
        let name = |role: Option<OrgRole>, model: &str| format!("{}×{model}", role.map_or("unknown", OrgRole::as_str));
        let mut models: Vec<Scorecard> = by_model.into_iter().map(|((role, model), work)| work.card(name(role, model), role, model)).collect();
        for cards in [&mut seats, &mut models] {
            cards.sort_by(|a, b| js::locale_compare(&a.key, &b.key));
        }
        Scorecards { by_seat: seats, by_role_and_model: models, outcomes }
    }
}

fn count<T>(items: impl Iterator<Item = T>) -> u32 {
    u32::try_from(items.count()).unwrap_or(u32::MAX)
}

fn most_used<'a>(models: impl Iterator<Item = &'a str>) -> Option<String> {
    let mut uses: IndexMap<&str, usize> = IndexMap::new();
    models.for_each(|model| *uses.entry(model).or_default() += 1);
    let most = uses.into_iter().max_by(|a, b| a.1.cmp(&b.1).then_with(|| js::locale_compare(b.0, a.0)));
    most.map(|(model, _)| model.into())
}

/// `k` of `n`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rate {
    pub k: u32,
    pub n: u32,
}

impl Rate {
    pub fn of<T>(items: &[T], is_success: impl Fn(&T) -> bool) -> Self {
        Self { k: count(items.iter().filter(|item| is_success(item))), n: count(items.iter()) }
    }

    /// The mean of Beta(k + 1, n − k + 1), to four digits.
    pub fn mean(self) -> f64 {
        round_to((f64::from(self.k) + 1.0) / (f64::from(self.n) + 2.0), 10_000.0)
    }
}

/// `66.7%` for 0.6667.
pub(crate) fn percent(share: f64) -> String {
    format!("{}%", js::number_to_string(js::round(share * 1_000.0) / 10.0))
}

/// Rounds to `1 / scale`.
pub(crate) fn round_to(value: f64, scale: f64) -> f64 {
    js::round(value * scale) / scale
}

/// What sessions cost, and the points that were landed for it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Spend {
    pub sessions: u32,
    pub tokens: i64,
    pub cost_usd: f64,
    pub points: i64,
}

impl Spend {
    pub fn new<'a>(sessions: impl Iterator<Item = &'a LedgerEntry>, points: i64) -> Self {
        let mut spend = Self { points, ..Self::default() };
        for session in sessions {
            spend.sessions += 1;
            spend.tokens += session.tokens_in + session.tokens_out;
            spend.cost_usd += session.cost_usd.unwrap_or_default();
        }
        spend.cost_usd = round_to(spend.cost_usd, 1e6);
        spend
    }

    /// `None` when no points were landed.
    pub fn tokens_per_point(&self) -> Option<i64> {
        (self.points > 0).then(|| js::round(self.tokens as f64 / self.points as f64) as i64)
    }

    pub fn cost_per_point(&self) -> Option<f64> {
        (self.points > 0 && self.cost_usd > 0.0).then(|| round_to(self.cost_usd / self.points as f64, 1e6))
    }
}

/// What became of one ticket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub ticket_id: String,
    /// Of the last change, or who has the ticket.
    pub author: Option<String>,
    /// The model of most sessions of the author.
    pub model: Option<String>,
    /// Also when it was reopened after it.
    pub is_landed: bool,
    /// Whether the first verdict was an approval; `None` without a verdict.
    pub first_pass: Option<bool>,
    pub bounces: u32,
    pub is_reopened: bool,
    /// An incident names the ticket as its culprit.
    pub is_reverted: bool,
    pub criteria: u32,
    pub criteria_met: u32,
    /// 0 unless it landed.
    pub points: i64,
}

impl Outcome {
    /// What staffing rewards.
    pub fn is_success(&self) -> bool {
        self.is_landed && self.bounces == 0 && self.first_pass == Some(true) && !self.is_reopened && !self.is_reverted
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Scorecard {
    /// The seat, or `role×model`.
    pub key: String,
    /// The seat or the model.
    pub name: String,
    /// `None` for a seat that the chart does not have.
    pub role: Option<OrgRole>,
    /// Tickets whose change it wrote.
    pub tickets: u32,
    pub first_pass: Rate,
    /// Sessions whose oracle failed, of those with one.
    pub red_oracle: Rate,
    pub reopened: Rate,
    pub reverts: u32,
    pub bounces: u32,
    /// Acceptance criteria that were met, of those of landed tickets.
    pub criteria: Rate,
    pub success: Rate,
    pub spend: Spend,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Scorecards {
    pub by_seat: Vec<Scorecard>,
    pub by_role_and_model: Vec<Scorecard>,
    pub outcomes: Vec<Outcome>,
}

#[derive(Default)]
struct Work<'a> {
    outcomes: Vec<&'a Outcome>,
    sessions: Vec<&'a LedgerEntry>,
}

impl Work<'_> {
    fn card(self, key: String, role: Option<OrgRole>, name: &str) -> Scorecard {
        let Self { outcomes, sessions } = self;
        let landed: Vec<_> = outcomes.iter().filter(|outcome| outcome.is_landed).collect();
        let reviewed: Vec<bool> = outcomes.iter().filter_map(|outcome| outcome.first_pass).collect();
        let judged: Vec<_> = outcomes.iter().filter(|outcome| outcome.is_landed || outcome.first_pass.is_some()).collect();
        let oracles: Vec<_> = sessions.iter().filter_map(|session| session.oracle).filter(|oracle| *oracle != LedgerOracle::Unverified).collect();
        Scorecard {
            key,
            name: name.into(),
            role,
            tickets: count(outcomes.iter()),
            first_pass: Rate::of(&reviewed, |approved| *approved),
            red_oracle: Rate::of(&oracles, |oracle| *oracle == LedgerOracle::Fail),
            reopened: Rate::of(&landed, |outcome| outcome.is_reopened),
            reverts: count(outcomes.iter().filter(|outcome| outcome.is_reverted)),
            bounces: outcomes.iter().map(|outcome| outcome.bounces).sum(),
            criteria: Rate { k: landed.iter().map(|outcome| outcome.criteria_met).sum(), n: landed.iter().map(|outcome| outcome.criteria).sum() },
            success: Rate::of(&judged, |outcome| outcome.is_success()),
            spend: Spend::new(sessions.into_iter(), landed.iter().map(|outcome| outcome.points).sum()),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::chart::OrgPreset;
    use crate::store::By;
    use crate::testing::*;
    use TicketState::*;

    pub fn authored(n: i64, author: &str) -> ChangeRequest {
        ChangeRequest { author: author.into(), created_at: n, ..change(n, &format!("KX-{n}")) }
    }

    pub fn verdict(n: i64, change: i64, verdict: ReviewVerdict) -> Review {
        Review { verdict, created_at: n, ..approval(n, &format!("CR-{change}"), "tech-lead") }
    }

    pub fn session(n: i64, seat: &str, ticket: &str, model: &str, oracle: Option<LedgerOracle>, tokens: i64) -> LedgerEntry {
        LedgerEntry { model: model.into(), oracle, cost_usd: Some(0.01), ..session_row(n, seat, Some(ticket), tokens) }
    }

    fn with_criteria(n: i64, state: TicketState, met: usize, assignee: &str) -> Ticket {
        let criterion = |n: usize| AcceptanceCriterion { id: format!("ac-{n}"), text: "a".into(), met: met >= n, evidence: None };
        Ticket { estimate: Some(2), assignee: Some(assignee.into()), acceptance: vec![criterion(1), criterion(2)], state, ..ticket(n) }
    }

    fn trail(n: i64, states: &[TicketState]) -> (String, Vec<Move>) {
        (format!("KX-{n}"), states.iter().map(|state| moved(T, "release", *state)).collect())
    }

    #[test]
    fn a_rate_never_says_all_or_nothing() {
        assert_eq!([Rate { k: 2, n: 2 }, Rate::default(), Rate { k: 1, n: 1 }].map(Rate::mean), [0.75, 0.5, 0.6667]);
    }

    #[test]
    fn the_author_owns_the_ticket_and_each_seat_its_sessions() {
        use LedgerOracle::{Fail, Pass};
        use ReviewVerdict::{Approve, Comment, RequestChanges};
        let session = |n, seat, ticket, model, oracle| session(n, seat, ticket, model, oracle, 1_000);
        let record = TrackRecord {
            tickets: vec![
                with_criteria(1, Done, 2, "engineer-1"),
                with_criteria(2, Done, 1, "engineer-1"),
                with_criteria(3, InProgress, 0, "engineer-2"),
                with_criteria(4, Done, 2, "engineer-2"),
            ],
            changes: [(1, "engineer-1"), (2, "engineer-1"), (3, "engineer-2"), (4, "engineer-2")].map(|(n, author)| authored(n, author)).into(),
            reviews: [(1, 1, Approve), (2, 2, RequestChanges), (3, 2, Approve), (4, 3, Comment), (5, 4, Approve)]
                .map(|(n, change, given)| verdict(n, change, given))
                .into(),
            ledger: vec![
                session(1, "engineer-1", "KX-1", "model-a", Some(Pass)),
                session(2, "engineer-1", "KX-2", "model-a", Some(Fail)),
                session(3, "engineer-1", "KX-2", "model-a", Some(Pass)),
                session(4, "engineer-2", "KX-3", "model-b", Some(Fail)),
                session(5, "engineer-2", "KX-4", "model-b", Some(Pass)),
                session(6, "tech-lead", "KX-1", "model-a", None),
                session(7, "somebody", "KX-1", "model-a", None),
            ],
            incidents: vec![incident(1, "KX-4", "red")],
            moves: HashMap::from([
                trail(1, &[Ready, InProgress, InReview, Approved, Qa, Queued, Landing, Landed, Done]),
                trail(2, &[Ready, InProgress, InReview, ChangesRequested, InProgress, InReview, Approved, Queued, InProgress, InReview, Queued, Landed, Done]),
                trail(3, &[Ready, InProgress]),
                trail(4, &[Ready, InProgress, Queued, Landed, Accepted, InProgress, Queued, Landed, Done]),
            ]),
        };
        let Scorecards { by_seat, by_role_and_model, outcomes } = record.scorecards(&chart(OrgPreset::Standard).seats);
        let facts: Vec<_> = outcomes.iter().map(|it| (it.ticket_id.as_str(), it.is_success(), it.bounces, it.is_reopened, it.is_reverted)).collect();
        assert_eq!(
            facts,
            [("KX-1", true, 0, false, false), ("KX-2", false, 1, false, false), ("KX-3", false, 0, false, false), ("KX-4", false, 0, true, true)]
        );

        let card = |seat: &str| by_seat.iter().find(|card| card.name == seat).unwrap();
        let first = card("engineer-1");
        assert_eq!((first.role, first.tickets, first.bounces), (Some(OrgRole::Engineer), 2, 1));
        assert_eq!([first.first_pass, first.red_oracle, first.criteria, first.success], [(1, 2), (1, 3), (3, 4), (1, 2)].map(|(k, n)| Rate { k, n }));
        assert_eq!(first.spend, Spend { sessions: 3, tokens: 3_000, cost_usd: 0.03, points: 4 });
        assert_eq!((first.spend.tokens_per_point(), first.spend.cost_per_point()), (Some(750), Some(0.0075)));
        let second = card("engineer-2");
        assert_eq!((second.reverts, second.reopened, second.first_pass), (1, Rate { k: 1, n: 1 }, Rate { k: 1, n: 1 }));
        // A reviewer costs something, but owns no ticket.
        let reviewer = card("tech-lead");
        assert_eq!((reviewer.tickets, reviewer.spend.sessions, reviewer.spend.tokens_per_point()), (0, 1, None));
        let pairs: Vec<_> = by_role_and_model.iter().map(|card| (card.key.as_str(), card.tickets)).collect();
        assert_eq!(pairs, [("engineer×model-a", 2), ("engineer×model-b", 2), ("tech-lead×model-a", 0), ("unknown×model-a", 0)]);
    }

    #[test]
    fn the_whole_log_is_read_past_one_page() {
        let store = TestStore::new();
        for n in 0..5_003 {
            store.put(&Ticket { state: if n % 2 == 0 { InProgress } else { Ready }, updated_at: T + n, ..ticket(1) }, By::new("engineering-manager")).unwrap();
        }
        assert_eq!(TrackRecord::load(&store).unwrap().moves_of("KX-1").len(), 5_003);
    }
}
