// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which model a session of a seat runs on (`staffing.ts`, ORG-085). Code decides, in this order:
//!
//! 1. The user pinned a model for the seat, or for its role.
//! 2. A draw among the models of the tier, by how often each succeeded in that role ([`crate::scorecard`]). So the better one is chosen
//!    more often, and a new one still gets its chance.
//! 3. Without models in `org.yaml`, the model of the chat.
//!
//! A hard ticket goes to the top tier. A ticket that was red twice goes one tier up, and a model that was red twice on it is left out
//! while there is another. When most of the budget of the epic is spent, nothing moves up.

use crate::chart::{Models, StaffedSeat};
use crate::department::Office;
use crate::scorecard::{Rate, Scorecard, TrackRecord};
use crate::types::*;
use anyhow::Result;
use indexmap::IndexMap;
use knox_brain::thompson::{Rng, sample_beta};
use knox_util::js;
use parking_lot::Mutex;
use std::collections::HashSet;
use std::sync::Arc;

/// So many red sessions on a ticket move it up, and leave a model out.
const MANY_RED: usize = 2;
/// A ticket with so many points is hard.
const HARD_POINTS: u8 = 8;
/// The share of the budget of an epic after which nothing moves up.
const BUDGET_TIGHT: f64 = 0.8;
/// A long run learns as it goes, without reading the store for each session.
const REFRESH_MS: i64 = 30_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TierChoice {
    pub tier: SeatTier,
    pub reasons: Vec<String>,
}

/// The tier for a session (`staffingTier`).
pub fn choose_tier(seat: SeatTier, ticket: Option<&Ticket>, red_sessions: usize, is_budget_tight: bool) -> TierChoice {
    if is_budget_tight {
        return TierChoice { tier: seat, reasons: vec!["epic budget past 80%: no promotion".into()] };
    }
    let mut choice = TierChoice { tier: seat, reasons: Vec::new() };
    let is_l3 = ticket.is_some_and(|ticket| ticket.risk == RiskLevel::L3);
    let points = ticket.and_then(|ticket| ticket.estimate).unwrap_or_default();
    if (is_l3 || points >= HARD_POINTS) && choice.tier != SeatTier::Top {
        choice.tier = SeatTier::Top;
        choice.reasons.push(if is_l3 { "L3 ticket: senior tier".into() } else { format!("{points} points: senior tier") });
    }
    if red_sessions >= MANY_RED && choice.tier != SeatTier::Top {
        choice.tier = if choice.tier == SeatTier::Low { SeatTier::Mid } else { SeatTier::Top };
        choice.reasons.push(format!("{red_sessions} red sessions on this ticket: one tier up"));
    }
    choice
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelChoice {
    /// The title of a model; `None` is the model of the chat.
    pub model: Option<String>,
    pub tier: SeatTier,
    pub reason: String,
}

/// The model for a session of `staffed`. `left_out` are models that were red on the ticket.
pub fn choose_model(staffed: &StaffedSeat, models: &Models, tier: TierChoice, cards: &[Scorecard], left_out: &[String], rng: &mut dyn Rng) -> ModelChoice {
    let TierChoice { tier, reasons } = tier;
    let choice = |model: Option<&str>, reason: String| ModelChoice { model: model.map(str::to_string), tier, reason };
    let role = staffed.role();
    if let Some(model) = &staffed.seat.model {
        return choice(Some(model), format!("seat {} pins {model}", staffed.id()));
    }
    if let Some(model) = models.pins.get(&role) {
        return choice(Some(model), format!("role {role} pins {model}"));
    }
    // The list of the tier, or of the nearest lower one that has any.
    let lists = SeatTier::ALL.iter().rev().filter(|lower| **lower <= tier).map(|lower| models.of_tier(*lower));
    let Some(candidates) = lists.into_iter().find(|list| !list.is_empty()) else {
        return choice(None, "no models configured for the tier: chat model".into());
    };
    let (dropped, kept): (Vec<&str>, Vec<&str>) = candidates.iter().map(String::as_str).partition(|model| left_out.iter().any(|name| name == model));
    let mut why = reasons;
    if !dropped.is_empty() && !kept.is_empty() {
        why.push(format!("demoted {} for this ticket", dropped.join(", ")));
    }
    let pool = if kept.is_empty() { dropped } else { kept };
    let because = |first: String| [&[first], why.as_slice()].concat().join("; ");
    if let [model] = pool[..] {
        return choice(Some(model), because(format!("{tier} tier")));
    }
    let mut best: Option<(&str, f64)> = None;
    for model in &pool {
        let key = format!("{role}×{model}");
        let Rate { k, n } = cards.iter().find(|card| card.key == key).map(|card| card.success).unwrap_or_default();
        let draw = sample_beta(f64::from(k) + 1.0, f64::from(n - k) + 1.0, rng);
        if best.is_none_or(|(_, best)| draw > best) {
            best = Some((*model, draw));
        }
    }
    let (model, draw) = best.unzip();
    let draw = js::to_fixed(draw.unwrap_or_default(), 3);
    choice(model, because(format!("{tier} tier, Thompson draw {draw} over {}", pool.join(", "))))
}

/// The red sessions on a ticket, and the models that were red on it too often.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RedHistory {
    pub sessions: usize,
    pub models: Vec<String>,
}

pub fn red_history(ledger: &[LedgerEntry], ticket_id: &str) -> RedHistory {
    let is_red = |row: &&LedgerEntry| row.ticket_id.as_deref() == Some(ticket_id) && row.oracle == Some(LedgerOracle::Fail);
    let mut models: IndexMap<&str, usize> = IndexMap::new();
    ledger.iter().filter(is_red).for_each(|row| *models.entry(&row.model).or_default() += 1);
    let sessions = models.values().sum();
    RedHistory { sessions, models: models.into_iter().filter(|(_, red)| *red >= MANY_RED).map(|(model, _)| model.into()).collect() }
}

struct Seen {
    at: i64,
    cards: Vec<Scorecard>,
    ledger: Vec<LedgerEntry>,
}

/// Staffing of a running Department (`createStaffing`).
pub struct Staffing {
    office: Office,
    rng: Mutex<Box<dyn Rng + Send>>,
    seen: Mutex<Option<Arc<Seen>>>,
}

impl Staffing {
    pub fn new(office: Office, rng: impl Rng + Send + 'static) -> Self {
        Self { office, rng: Mutex::new(Box::new(rng)), seen: Mutex::default() }
    }

    fn seen(&self) -> Result<Arc<Seen>> {
        let mut seen = self.seen.lock();
        let at = self.office.store.now();
        if let Some(seen) = seen.as_ref().filter(|seen| at - seen.at <= REFRESH_MS) {
            return Ok(Arc::clone(seen));
        }
        let record = TrackRecord::load(&self.office.store)?;
        let cards = record.scorecards(&self.office.chart.seats).by_role_and_model;
        Ok(Arc::clone(seen.insert(Arc::new(Seen { at, cards, ledger: record.ledger }))))
    }

    /// Whether 80 % of the budget of the epic are spent.
    fn is_budget_tight(&self, epic_id: &str, ledger: &[LedgerEntry]) -> Result<bool> {
        let budget = self.office.store.get::<Epic>(epic_id)?.and_then(|epic| epic.budget).and_then(|budget| budget.tokens);
        let Some(budget) = budget.filter(|budget| *budget > 0) else { return Ok(false) };
        let spent = crate::budget::spent(&HashSet::from([epic_id]), &[], ledger.iter());
        Ok(spent as f64 >= BUDGET_TIGHT * budget as f64)
    }

    pub fn decide(&self, staffed: &StaffedSeat, ticket: Option<&Ticket>) -> Result<ModelChoice> {
        let models = &self.office.chart.models;
        let has_models = !models.pins.is_empty() || SeatTier::ALL.iter().any(|tier| !models.of_tier(*tier).is_empty());
        if staffed.seat.model.is_some() || !has_models {
            let tier = TierChoice { tier: staffed.seat.tier, reasons: Vec::new() };
            return Ok(choose_model(staffed, models, tier, &[], &[], &mut **self.rng.lock()));
        }
        let seen = self.seen()?;
        let red = ticket.map(|ticket| red_history(&seen.ledger, &ticket.id)).unwrap_or_default();
        let is_tight = match ticket.and_then(|ticket| ticket.epic_id.as_deref()) {
            Some(epic) => self.is_budget_tight(epic, &seen.ledger)?,
            None => false,
        };
        let tier = choose_tier(staffed.seat.tier, ticket, red.sessions, is_tight);
        Ok(choose_model(staffed, models, tier, &seen.cards, &red.models, &mut **self.rng.lock()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chart::OrgPreset;
    use crate::scorecard::Spend;
    use crate::store::By;
    use crate::testing::*;
    use knox_brain::thompson::Seeded;
    use std::sync::atomic::Ordering;

    fn engineer(model: Option<&str>) -> StaffedSeat {
        let mut staffed = chart(OrgPreset::Standard).seats.into_iter().find(|seat| seat.role() == OrgRole::Engineer).unwrap();
        staffed.seat.model = model.map(str::to_string);
        staffed
    }

    fn models(low: &[&str], mid: &[&str], top: &[&str]) -> Models {
        Models { low: strings(low), mid: strings(mid), top: strings(top), pins: IndexMap::new() }
    }

    fn usual() -> Models {
        models(&["haiku"], &["sonnet-a", "sonnet-b"], &["opus"])
    }

    fn card(model: &str, k: u32, n: u32) -> Scorecard {
        let none = Rate::default();
        Scorecard {
            key: format!("engineer×{model}"),
            name: model.into(),
            role: Some(OrgRole::Engineer),
            tickets: n,
            first_pass: none,
            red_oracle: none,
            reopened: none,
            reverts: 0,
            bounces: 0,
            criteria: none,
            success: Rate { k, n },
            spend: Spend::default(),
        }
    }

    fn of(tier: SeatTier) -> TierChoice {
        TierChoice { tier, reasons: Vec::new() }
    }

    #[test]
    fn hard_and_red_tickets_move_up_unless_the_budget_is_tight() {
        use SeatTier::{Low, Mid, Top};
        let hard = Ticket { risk: RiskLevel::L3, ..ticket(1) };
        let big = |points| Ticket { estimate: Some(points), ..ticket(1) };
        assert_eq!(choose_tier(Mid, None, 0, false), of(Mid));
        let cases = [
            (Low, &hard, 0, false, Top),
            (Mid, &big(8), 0, false, Top),
            (Mid, &big(5), 0, false, Mid),
            (Top, &big(1), 5, false, Top),
            (Low, &hard, 3, true, Low),
        ];
        for (seat, ticket, red, is_tight, expected) in cases {
            assert_eq!(choose_tier(seat, Some(ticket), red, is_tight).tier, expected, "{seat} {red} {is_tight}");
        }
        assert_eq!(choose_tier(Low, Some(&big(2)), 2, false), TierChoice { tier: Mid, reasons: strings(&["2 red sessions on this ticket: one tier up"]) });
        assert_eq!(choose_tier(Mid, Some(&hard), 2, false).reasons, ["L3 ticket: senior tier"]);
    }

    #[test]
    fn a_pin_of_the_seat_comes_before_one_of_the_role() {
        let pinned = Models { pins: [(OrgRole::Engineer, "role-pin".to_string())].into(), ..usual() };
        let choose = |seat: Option<&str>| choose_model(&engineer(seat), &pinned, of(SeatTier::Mid), &[], &[], &mut Seeded::new(1));
        assert_eq!(choose(Some("pinned")).model.as_deref(), Some("pinned"));
        let by_role = choose(None);
        assert_eq!((by_role.model.as_deref(), by_role.reason.as_str()), (Some("role-pin"), "role engineer pins role-pin"));
    }

    #[test]
    fn the_better_model_is_chosen_more_often_and_new_ones_are_tried() {
        let mut rng = Seeded::new(7);
        let mut wins_of_a = |cards: &[Scorecard], draws: usize| {
            let choose = |_: &usize| choose_model(&engineer(None), &usual(), of(SeatTier::Mid), cards, &[], &mut rng).model.unwrap() == "sonnet-a";
            (0..draws).filter(choose).count()
        };
        assert!(wins_of_a(&[card("sonnet-a", 18, 20), card("sonnet-b", 4, 20)], 400) > 360);
        assert!((51..150).contains(&wins_of_a(&[], 200)));
    }

    #[test]
    fn a_model_that_was_red_on_the_ticket_is_left_out_while_there_is_another() {
        let mut rng = Seeded::new(1);
        for _ in 0..20 {
            let choice = choose_model(&engineer(None), &usual(), of(SeatTier::Mid), &[card("sonnet-a", 20, 20)], &strings(&["sonnet-a"]), &mut rng);
            assert_eq!((choice.model.as_deref(), choice.reason.as_str()), (Some("sonnet-b"), "mid tier; demoted sonnet-a for this ticket"));
        }
        let only = choose_model(&engineer(None), &models(&[], &["only"], &[]), of(SeatTier::Mid), &[], &strings(&["only"]), &mut rng);
        assert_eq!((only.model.as_deref(), only.reason.as_str()), (Some("only"), "mid tier"));
    }

    #[test]
    fn a_tier_without_models_takes_a_lower_one_and_then_the_chat_model() {
        let choose = |models: Models| choose_model(&engineer(None), &models, of(SeatTier::Top), &[], &[], &mut Seeded::new(1));
        assert_eq!(choose(models(&["haiku"], &[], &[])).model.as_deref(), Some("haiku"));
        assert_eq!(choose(models(&[], &[], &[])).model, None);
    }

    fn red(n: i64, model: &str, ticket: &str) -> LedgerEntry {
        LedgerEntry { model: model.into(), oracle: Some(LedgerOracle::Fail), ..session_row(n, "engineer-1", Some(ticket), 10) }
    }

    #[test]
    fn red_sessions_are_counted_per_ticket_and_model() {
        let green = LedgerEntry { oracle: Some(LedgerOracle::Pass), ..red(4, "a", "KX-1") };
        let ledger = [red(1, "a", "KX-1"), red(2, "a", "KX-1"), red(3, "b", "KX-1"), green, red(5, "a", "KX-2")];
        assert_eq!(red_history(&ledger, "KX-1"), RedHistory { sessions: 3, models: strings(&["a"]) });
    }

    #[test]
    fn a_running_department_learns_every_half_minute() {
        let store = TestStore::new();
        let office = office_of(&store, OrgPreset::Standard, "version: 1\nmodels: { mid: [a, b], top: [c] }\n");
        let engineer = office.first_with_role(OrgRole::Engineer).unwrap().clone();
        store.put(&Epic { budget: Some(Budget { tokens: Some(100), cost_usd: None }), ..epic(1) }, PM).unwrap();
        let ticket = Ticket { epic_id: Some("EP-1".into()), ..ticket(1) };
        let staffing = Staffing::new(office, Seeded::new(3));
        assert!(staffing.decide(&engineer, Some(&ticket)).unwrap().reason.starts_with("mid tier, Thompson draw 0."));
        for n in 1..=2 {
            store.put(&LedgerEntry { epic_id: Some("EP-1".into()), ..red(n, "a", "KX-1") }, By::new("engineer-1")).unwrap();
        }
        assert_eq!(staffing.decide(&engineer, Some(&ticket)).unwrap().tier, SeatTier::Mid);
        store.clock.fetch_add(REFRESH_MS, Ordering::Relaxed);
        let moved = staffing.decide(&engineer, Some(&ticket)).unwrap();
        assert_eq!((moved.model.as_deref(), moved.reason.as_str()), (Some("c"), "top tier; 2 red sessions on this ticket: one tier up"));
        store.put(&LedgerEntry { epic_id: Some("EP-1".into()), ..red(3, "b", "KX-1") }, By::new("engineer-1")).unwrap();
        store.put(&LedgerEntry { epic_id: Some("EP-1".into()), tokens_out: 60, ..red(4, "b", "KX-1") }, By::new("engineer-1")).unwrap();
        store.clock.fetch_add(REFRESH_MS, Ordering::Relaxed);
        let tight = staffing.decide(&engineer, Some(&ticket)).unwrap();
        assert_eq!((tight.tier, tight.reason.contains("no promotion")), (SeatTier::Mid, true));
    }
}
