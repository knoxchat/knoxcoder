// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The section about the Department in the report of self-improvement (`orgReport.ts`, ORG-087): where tickets wait, how long reviews
//! take, how often the merge queue gives a ticket back, and what a landed point costs. All of it is counted from the records.

use crate::chart::{OrgChart, OrgPreset, StaffedSeat, WORKSPACE_ORG_YAML};
use crate::charter::CharterSet;
use crate::department::LOG;
use crate::org_files::OrgFiles;
use crate::scorecard::{Move, Rate, Scorecard, Scorecards, Spend, TrackRecord, percent, round_to};
use crate::store::{OrgStore, store_path};
use crate::types::*;
use anyhow::Result;
use knox_util::{js, redact};
use std::collections::BTreeMap;

/// The spread of some lengths of time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Durations {
    pub n: usize,
    pub total_ms: i64,
    pub median_ms: i64,
    pub p90_ms: i64,
    pub max_ms: i64,
}

impl Durations {
    /// Negative ones, from a clock that was set back, do not count.
    pub fn of(mut lengths: Vec<i64>) -> Self {
        lengths.retain(|length| *length >= 0);
        lengths.sort_unstable();
        let quantile = |tenths: usize| lengths.get((tenths * lengths.len()).div_ceil(10).saturating_sub(1)).copied().unwrap_or_default();
        Self { n: lengths.len(), total_ms: lengths.iter().sum(), median_ms: quantile(5), p90_ms: quantile(9), max_ms: quantile(10) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StateTime {
    pub state: TicketState,
    pub time: Durations,
    /// Tickets that are in it now; their time runs until now.
    pub open: usize,
}

/// The merge queue.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QueueCounts {
    pub entries: usize,
    /// Tickets that it gave back.
    pub bounces: usize,
    pub landed: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OrgReport {
    pub tickets: usize,
    pub landed_tickets: usize,
    pub scorecards: Scorecards,
    /// The states of work, the one that took longest first.
    pub bottlenecks: Vec<StateTime>,
    /// From the request to the verdict.
    pub review_turnaround: Durations,
    pub queue: QueueCounts,
    /// Of the whole Department.
    pub spend: Spend,
}

/// Counts what the records say at `now`. Seats that are not in `seats` have no role.
pub fn compute(record: &TrackRecord, seats: &[StaffedSeat], now: i64) -> OrgReport {
    let scorecards = record.scorecards(seats);
    let mut times: BTreeMap<TicketState, (Vec<i64>, usize)> = BTreeMap::new();
    let (mut turnaround, mut queue) = (Vec::new(), QueueCounts::default());
    for ticket in &record.tickets {
        let moves = record.moves_of(&ticket.id);
        for (at, step) in moves.iter().enumerate() {
            use TicketState::{Approved, Cancelled, ChangesRequested, Done, InReview, Landed, Landing, Queued};
            let next = moves.get(at + 1);
            let after = next.map(|next| next.state);
            queue.entries += usize::from(step.state == Queued);
            queue.bounces += usize::from(after.is_some_and(|after| Move::is_bounce(step.state, after)));
            queue.landed += usize::from(step.state == Landing && after == Some(Landed));
            let length = next.map_or(now, |next| next.at) - step.at;
            if step.state == InReview && matches!(after, Some(Approved | ChangesRequested)) {
                turnaround.push(length);
            }
            if !matches!(step.state, Done | Cancelled) {
                let (lengths, open) = times.entry(step.state).or_default();
                lengths.push(length);
                *open += usize::from(next.is_none());
            }
        }
    }
    let mut bottlenecks: Vec<StateTime> = times.into_iter().map(|(state, (lengths, open))| StateTime { state, time: Durations::of(lengths), open }).collect();
    bottlenecks.sort_by(|a, b| b.time.total_ms.cmp(&a.time.total_ms).then_with(|| js::locale_compare(a.state.as_str(), b.state.as_str())));
    OrgReport {
        tickets: record.tickets.len(),
        landed_tickets: scorecards.outcomes.iter().filter(|outcome| outcome.is_landed).count(),
        spend: Spend::new(record.ledger.iter(), scorecards.outcomes.iter().map(|outcome| outcome.points).sum()),
        scorecards,
        bottlenecks,
        review_turnaround: Durations::of(turnaround),
        queue,
    }
}

/// `58m`, or `2.5d`.
pub fn format_duration(ms: i64) -> String {
    let seconds = ms as f64 / 1_000.0;
    let (minutes, hours) = (seconds / 60.0, seconds / 3_600.0);
    let one_digit = |value: f64| js::number_to_string(round_to(value, 10.0));
    match () {
        () if ms < 1_000 => format!("{ms}ms"),
        () if seconds < 90.0 => format!("{}s", js::round(seconds)),
        () if minutes < 90.0 => format!("{}m", js::round(minutes)),
        () if hours < 48.0 => format!("{}h", one_digit(hours)),
        () => format!("{}d", one_digit(hours / 24.0)),
    }
}

fn card_row(card: &Scorecard) -> String {
    let rate = |rate: Rate| if rate.n > 0 { format!("{} ({}/{})", percent(rate.mean()), rate.k, rate.n) } else { "-".into() };
    let cells = [
        card.name.replace('|', "\\|"),
        card.role.map_or("unknown", OrgRole::as_str).into(),
        card.tickets.to_string(),
        card.spend.sessions.to_string(),
        rate(card.first_pass),
        rate(card.red_oracle),
        rate(card.reopened),
        card.reverts.to_string(),
        rate(card.criteria),
        card.spend.tokens_per_point().map_or("-".into(), |tokens| tokens.to_string()),
    ];
    format!("| {} |", cells.join(" | "))
}

fn cards(title: &str, cards: &[Scorecard]) -> Vec<String> {
    let mut lines = vec![format!("### Scorecards by {title}"), String::new()];
    if cards.is_empty() {
        lines.push("No seat sessions.".into());
    } else {
        lines.push("| Who | Role | Tickets | Sessions | First-pass approve | Red oracle | Reopen | Reverts | AC hit | Tokens / point |".into());
        lines.push("| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |".into());
        lines.extend(cards.iter().map(card_row));
    }
    lines.push(String::new());
    lines
}

impl OrgReport {
    /// The section `## Org`, without secrets (`formatOrgReport`).
    pub fn to_markdown(&self) -> String {
        let Self { tickets, landed_tickets, scorecards, bottlenecks, review_turnaround: review, queue, spend } = self;
        if *tickets == 0 && spend.sessions == 0 {
            return "## Org (Knox Department)\n\nThe org store has no tickets or seat sessions yet.\n".into();
        }
        let usd = |cost: f64| format!(", ${}", js::number_to_string(cost));
        let per_point = spend.tokens_per_point().map_or("n/a (no landed points)".into(), |tokens| format!("{tokens} tokens"));
        let cost_per_point = spend.cost_per_point().map(usd).unwrap_or_default();
        let cost = if spend.cost_usd > 0.0 { usd(spend.cost_usd) } else { String::new() };
        let bounce_rate = if queue.entries > 0 {
            format!(", bounce rate {}", percent(round_to(queue.bounces as f64 / queue.entries as f64, 10_000.0)))
        } else {
            String::new()
        };
        let reviews = if review.n > 0 {
            let [median, p90, max] = [review.median_ms, review.p90_ms, review.max_ms].map(format_duration);
            format!("- Review turnaround (in_review → verdict): {} reviews, median {median}, p90 {p90}, max {max}", review.n)
        } else {
            "- Review turnaround: no completed reviews".into()
        };
        let mut lines = vec![
            "## Org (Knox Department)".into(),
            String::new(),
            format!("- Tickets: {tickets}, landed: {landed_tickets}, seat sessions: {}", spend.sessions),
            format!("- Cost per landed point: {per_point}{cost_per_point} ({} tokens{cost} over {} points)", spend.tokens, spend.points),
            format!("- Merge queue: {} entries, {} bounces, {} landed{bounce_rate}", queue.entries, queue.bounces, queue.landed),
            reviews,
            String::new(),
            "### Bottlenecks (time in state)".into(),
            String::new(),
        ];
        if bottlenecks.is_empty() {
            lines.push("No state history.".into());
        } else {
            lines.push("| State | Total | Stints | Median | p90 | Max | Open now |\n| --- | --- | --- | --- | --- | --- | --- |".into());
            for StateTime { state, time, open } in bottlenecks.iter().take(10) {
                let [total, median, p90, max] = [time.total_ms, time.median_ms, time.p90_ms, time.max_ms].map(format_duration);
                lines.push(format!("| {state} | {total} | {} | {median} | {p90} | {max} | {open} |", time.n));
            }
        }
        lines.push(String::new());
        lines.extend(cards("seat", &scorecards.by_seat));
        lines.extend(cards("role × model", &scorecards.by_role_and_model));
        lines.push("Rates are Beta(1,1)-smoothed means; raw counts in brackets. The implementer owns ticket outcomes.\n".into());
        redact::redact_secrets(&lines.join("\n")).into_owned()
    }
}

/// The seats of the workspace, or of the preset `standard` when its file has a problem. They only name the roles.
fn seats_of(workspace_dir: &str) -> Vec<StaffedSeat> {
    let charters = CharterSet::builtin();
    let text = OrgFiles::new(workspace_dir).read_org_yaml().unwrap_or_else(|error| {
        LOG.warn(format_args!("the report has the roles of the standard preset: {error:#}"));
        None
    });
    let of_text = |text: &str| OrgChart::of_yaml(text, WORKSPACE_ORG_YAML, &charters, OrgPreset::Standard).ok();
    let chart = text.as_deref().and_then(of_text).or_else(|| of_text("version: 1"));
    chart.map(|(chart, _)| chart.seats).unwrap_or_default()
}

/// The section of a workspace; `None` when the Department never worked there. Never makes a store.
pub fn of_workspace(workspace_dir: &str) -> Result<Option<String>> {
    if !store_path(workspace_dir)?.exists() {
        return Ok(None);
    }
    let store = OrgStore::open(workspace_dir)?;
    let report = TrackRecord::load(&store).map(|record| compute(&record, &seats_of(workspace_dir), store.now()));
    store.close();
    report.map(|report| Some(report.to_markdown()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;
    use TicketState::*;

    const MINUTE: i64 = 60_000;

    fn trail(n: i64, steps: &[(TicketState, i64)]) -> (String, Vec<Move>) {
        (format!("KX-{n}"), steps.iter().map(|(state, minute)| moved(minute * MINUTE, "release", *state)).collect())
    }

    fn record() -> TrackRecord {
        use crate::scorecard::tests::{authored, session, verdict};
        let ticket = |n: i64, state: TicketState| {
            let mut ticket = Ticket { state, estimate: Some(3), assignee: Some("engineer-1".into()), ..ticket(n) };
            ticket.acceptance[0].met = state == Done;
            ticket
        };
        let session = |n, seat, ticket, oracle| LedgerEntry { cost_usd: Some(0.02), ..session(n, seat, ticket, "m", oracle, 600) };
        use LedgerOracle::{Fail, Pass};
        TrackRecord {
            tickets: vec![ticket(1, Done), ticket(2, Done), ticket(3, InReview)],
            changes: [1, 2, 3].map(|n| authored(n, "engineer-1")).into(),
            reviews: vec![verdict(1, 1, ReviewVerdict::Approve), verdict(2, 2, ReviewVerdict::RequestChanges), verdict(3, 2, ReviewVerdict::Approve)],
            ledger: vec![
                session(1, "engineer-1", "KX-1", Some(Pass)),
                session(2, "engineer-1", "KX-2", Some(Fail)),
                session(3, "engineer-1", "KX-2", Some(Pass)),
                session(4, "tech-lead", "KX-1", None),
            ],
            incidents: Vec::new(),
            moves: [
                trail(1, &[(Ready, 0), (InProgress, 0), (InReview, 10), (Approved, 20), (Queued, 21), (Landing, 26), (Landed, 27), (Done, 28)]),
                trail(
                    2,
                    &[
                        (Ready, 0),
                        (InProgress, 1),
                        (InReview, 5),
                        (ChangesRequested, 9),
                        (InProgress, 9),
                        (InReview, 12),
                        (Approved, 14),
                        (Queued, 15),
                        (InProgress, 18),
                        (InReview, 20),
                        (Approved, 22),
                        (Queued, 23),
                        (Landing, 24),
                        (Landed, 25),
                        (Done, 30),
                    ],
                ),
                trail(3, &[(Ready, 0), (InProgress, 50), (InReview, 60)]),
            ]
            .into(),
        }
    }

    fn report() -> OrgReport {
        compute(&record(), &chart(OrgPreset::Standard).seats, 100 * MINUTE)
    }

    #[test]
    fn it_says_where_tickets_wait_and_what_a_point_costs() {
        let report = report();
        assert_eq!((report.tickets, report.landed_tickets), (3, 2));
        // 10 + 4 + 2 + 2 minutes, and 40 of the review that is still open.
        let StateTime { state, time, open } = report.bottlenecks[0];
        assert_eq!((state, time.n, time.total_ms, time.max_ms, open), (InReview, 5, 58 * MINUTE, 40 * MINUTE, 1));
        assert!(report.bottlenecks.iter().all(|time| time.state != Done));
        let review = report.review_turnaround;
        assert_eq!((review.n, review.total_ms, review.median_ms, review.max_ms), (4, 18 * MINUTE, 2 * MINUTE, 10 * MINUTE));
        assert_eq!(report.queue, QueueCounts { entries: 3, bounces: 1, landed: 2 });
        assert_eq!(report.spend, Spend { sessions: 4, tokens: 2_400, cost_usd: 0.08, points: 6 });
        assert_eq!((report.spend.tokens_per_point(), report.spend.cost_per_point()), (Some(400), Some(0.013333)));
    }

    #[test]
    fn the_section_is_markdown() {
        let text = report().to_markdown();
        for expected in [
            "## Org (Knox Department)\n\n- Tickets: 3, landed: 2, seat sessions: 4\n",
            "- Cost per landed point: 400 tokens, $0.013333 (2400 tokens, $0.08 over 6 points)\n",
            "- Merge queue: 3 entries, 1 bounces, 2 landed, bounce rate 33.3%\n",
            "- Review turnaround (in_review → verdict): 4 reviews, median 2m, p90 10m, max 10m\n\n### Bottlenecks",
            "| in_review | 58m | 5 | 4m | 40m | 40m | 1 |",
            "| engineer-1 | engineer | 3 | 3 | 50% (1/2) | 40% (1/3) | 25% (0/2) | 0 | 75% (2/2) | 300 |",
            "\n\n### Scorecards by role × model\n\n| Who |",
        ] {
            assert!(text.contains(expected), "{expected}\n---\n{text}");
        }
        assert!(text.ends_with("| tech-lead | 0 | 1 | - | - | - | 0 | - | - |\n\nRates are Beta(1,1)-smoothed means; raw counts in brackets. The implementer owns ticket outcomes.\n"));
        assert!(compute(&TrackRecord::default(), &[], 0).to_markdown().contains("no tickets or seat sessions yet"));
    }

    #[test]
    fn lengths_of_time() {
        assert_eq!(Durations::of(vec![3, 1, 2, -1]), Durations { n: 3, total_ms: 6, median_ms: 2, p90_ms: 3, max_ms: 3 });
        assert_eq!(Durations::of(Vec::new()), Durations::default());
        let texts = [500, 30_000, 30 * MINUTE, 180 * MINUTE, 72 * 60 * MINUTE].map(format_duration);
        assert_eq!(texts, ["500ms", "30s", "30m", "3h", "3d"]);
    }

    #[test]
    fn a_workspace_without_a_department_gets_no_store() {
        let _global = knox_util::testing::GlobalDir::new();
        assert_eq!(of_workspace(WORKSPACE).unwrap(), None);
        assert!(!store_path(WORKSPACE).unwrap().exists());
        let store = OrgStore::open(WORKSPACE).unwrap();
        store.put(&ticket(1), PM).unwrap();
        store.close();
        let text = of_workspace(WORKSPACE).unwrap().unwrap();
        assert!(text.contains("- Tickets: 1, landed: 0") && text.contains("| ready | ") && text.contains(" | 1 |"));
    }
}
