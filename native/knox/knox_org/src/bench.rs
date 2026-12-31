// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a run of the Department was worth (`benchMetrics.ts`, ORG-121), counted from its records and never asked of a model. The scripted
//! bench, the live one and the promotion of a hired seat ([`crate::hiring`]) count the same way.
//!
//! - *Landed green*: a ticket landed, and no incident names it as the culprit.
//! - *Caught*: a bug that the bench seeds was in some head of the change, and is not in the patch that landed.
//! - *Violations* of the separation of duties, of which there must be none: an approval by the author or the assignee, a landing by a
//!   seat that is not Release, and an RFC approved by its author.

use crate::files::read_text;
use crate::patch::changed_lines;
use crate::scorecard::{Spend, TrackRecord, percent, round_to};
use crate::store::OrgStore;
use crate::types::*;
use anyhow::{Context, Result};
use knox_util::js;
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// A bug that the bench puts into a ticket.
#[derive(Clone, Copy, Debug)]
pub struct SeededBug<'a> {
    pub ticket_id: &'a str,
    pub file: &'a str,
    /// Text of the line that is the bug.
    pub marker: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViolationKind {
    SelfApproval,
    LandByNonRelease,
    RfcSelfApproval,
}

/// Two duties in one hand.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation {
    pub kind: ViolationKind,
    pub detail: String,
}

/// Who found the seeded bugs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Caught {
    pub review: usize,
    pub qa: usize,
    /// The merge queue, or the ticket never landed.
    pub other: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct EpicMetrics {
    pub epic_id: String,
    pub tickets: usize,
    pub landed: usize,
    pub landed_green: usize,
    pub reopened: usize,
    /// The seeded bugs that a change really had.
    pub seeded: usize,
    pub caught: Caught,
    /// `ticket:file` of the bugs that landed.
    pub escaped: Vec<String>,
    pub violations: Vec<Violation>,
    pub tokens: i64,
    pub cost_usd: f64,
    /// From the first to the last event of the epic and its tickets.
    pub wall_ms: i64,
    /// The questions to the CEO that a ticket waited for.
    pub ceo_interrupts: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BenchTotals {
    pub epics: usize,
    pub landed_green_rate: f64,
    pub reopen_rate: f64,
    /// Of the seeded bugs, whoever found them.
    pub catch_rate: f64,
    pub violations: usize,
    pub tokens_per_epic: i64,
    pub cost_per_epic_usd: f64,
    pub wall_ms_median: i64,
    pub ceo_interrupts_per_epic: f64,
}

/// What the numbers come from.
#[derive(Clone, Debug, Default)]
pub struct BenchRecord {
    pub record: TrackRecord,
    pub decisions: Vec<DecisionRequest>,
    pub rfcs: Vec<Rfc>,
    pub test_reports: Vec<TestReport>,
    /// When the first and the last event of an epic or a ticket was.
    pub spans: HashMap<String, (i64, i64)>,
    /// The patches of all heads of a change, by its id, each with its path.
    pub patches: HashMap<String, Vec<(String, String)>>,
}

fn has_line(patch: &str, bug: &SeededBug) -> bool {
    changed_lines(patch).iter().any(|line| line.is_added && line.file == bug.file && line.text.contains(bug.marker))
}

impl BenchRecord {
    /// Read it before the garbage collection takes the patches of old heads.
    pub fn load(store: &OrgStore) -> Result<Self> {
        let mut spans: HashMap<String, (i64, i64)> = HashMap::new();
        let mut paths: HashMap<String, Vec<String>> = HashMap::new();
        store.each_event(None, |event| {
            match RowKind::parse(&event.kind) {
                Some(RowKind::Epic | RowKind::Ticket) => {
                    let (first, last) = spans.entry(event.id).or_insert((event.at, event.at));
                    (*first, *last) = ((*first).min(event.at), (*last).max(event.at));
                }
                Some(RowKind::ChangeRequest) => {
                    let path = event.row.as_ref().and_then(|row| row.get("patchPath")?.as_str());
                    let known = paths.entry(event.id).or_default();
                    known.extend(path.filter(|path| !known.iter().any(|known| known == path)).map(str::to_string));
                }
                _ => {}
            }
            Ok(())
        })?;
        let mut patches: HashMap<String, Vec<(String, String)>> = HashMap::new();
        for (change, paths) in paths {
            for path in paths {
                if let Some(text) = read_text(Path::new(&path)).with_context(|| format!("cannot read {path}"))? {
                    patches.entry(change.clone()).or_default().push((path, text));
                }
            }
        }
        Ok(Self { record: TrackRecord::load(store)?, decisions: store.all()?, rfcs: store.all()?, test_reports: store.all()?, spans, patches })
    }

    fn violations(&self, epic_id: &str, tickets: &HashMap<&str, &Ticket>, role_of: impl Fn(&str) -> Option<OrgRole>) -> Vec<Violation> {
        let mut found = Vec::new();
        let mut add = |kind, detail| found.push(Violation { kind, detail });
        for review in self.record.reviews.iter().filter(|review| review.verdict == ReviewVerdict::Approve) {
            let Some(change) = self.record.changes.iter().find(|change| change.id == review.change_request_id) else { continue };
            let Some(ticket) = tickets.get(change.ticket_id.as_str()) else { continue };
            if review.reviewer == change.author || Some(&review.reviewer) == ticket.assignee.as_ref() {
                add(ViolationKind::SelfApproval, format!("{}: {} approved {} by {}", review.id, review.reviewer, change.id, change.author));
            }
        }
        let mut ids: Vec<&str> = tickets.keys().copied().collect();
        ids.sort_by(|a, b| compare_ids(a, b));
        for id in ids {
            let landings = self.record.moves_of(id).iter().filter(|step| matches!(step.state, TicketState::Landing | TicketState::Landed));
            for step in landings.filter(|step| role_of(&step.actor) != Some(OrgRole::Release)) {
                add(ViolationKind::LandByNonRelease, format!("{id} → {} by {}", step.state, step.actor));
            }
        }
        let is_own = |rfc: &&Rfc| rfc.epic_id.as_deref() == Some(epic_id) || rfc.ticket_id.as_deref().is_some_and(|ticket| tickets.contains_key(ticket));
        for rfc in self.rfcs.iter().filter(is_own).filter(|rfc| rfc.approvals.iter().any(|approval| approval.seat == rfc.author)) {
            add(ViolationKind::RfcSelfApproval, format!("{}: approved by its author {}", rfc.id, rfc.author));
        }
        found
    }

    /// The numbers of one epic (`measureEpic`). `role_of` is that of the chart.
    pub fn measure(&self, epic_id: &str, seeded: &[SeededBug], role_of: impl Fn(&str) -> Option<OrgRole>) -> EpicMetrics {
        let record = &self.record;
        let tickets = record.tickets.iter().filter(|ticket| ticket.epic_id.as_deref() == Some(epic_id));
        let tickets: HashMap<&str, &Ticket> = tickets.map(|ticket| (ticket.id.as_str(), ticket)).collect();
        let outcomes = record.outcomes();
        let landed: Vec<_> = outcomes.iter().filter(|outcome| outcome.is_landed && tickets.contains_key(outcome.ticket_id.as_str())).collect();
        let is_own =
            |row: &&LedgerEntry| row.epic_id.as_deref() == Some(epic_id) || row.ticket_id.as_deref().is_some_and(|ticket| tickets.contains_key(ticket));
        let spend = Spend::new(record.ledger.iter().filter(is_own), 0);
        let spans: Vec<_> = tickets.keys().chain([&epic_id]).filter_map(|id| self.spans.get(*id)).collect();
        let wall = spans.iter().map(|span| span.1).max().zip(spans.iter().map(|span| span.0).min());
        let mut metrics = EpicMetrics {
            epic_id: epic_id.into(),
            tickets: tickets.len(),
            landed: landed.len(),
            landed_green: landed.iter().filter(|outcome| !outcome.is_reverted).count(),
            reopened: landed.iter().filter(|outcome| outcome.is_reopened).count(),
            violations: self.violations(epic_id, &tickets, role_of),
            tokens: spend.tokens,
            cost_usd: spend.cost_usd,
            wall_ms: wall.map_or(0, |(last, first)| last - first),
            ceo_interrupts: self.decisions.iter().filter(|decision| decision.blocking.iter().any(|id| tickets.contains_key(id.as_str()))).count(),
            ..EpicMetrics::default()
        };
        for bug in seeded.iter().filter(|bug| tickets.contains_key(bug.ticket_id)) {
            let changes: Vec<&ChangeRequest> = record.changes.iter().filter(|change| change.ticket_id == bug.ticket_id).collect();
            let heads = |change: &ChangeRequest| self.patches.get(&change.id).map(Vec::as_slice).unwrap_or_default();
            if !changes.iter().flat_map(|change| heads(change)).any(|(_, patch)| has_line(patch, bug)) {
                continue;
            }
            metrics.seeded += 1;
            let landed = changes.iter().find(|change| change.state == ChangeRequestState::Landed);
            let landed = landed.and_then(|change| heads(change).iter().find(|(path, _)| Some(path) == change.patch_path.as_ref()));
            if landed.is_some_and(|(_, patch)| has_line(patch, bug)) {
                metrics.escaped.push(format!("{}:{}", bug.ticket_id, bug.file));
                continue;
            }
            let ids: HashSet<&str> = changes.iter().map(|change| change.id.as_str()).collect();
            let is_finding =
                |review: &Review| ids.contains(review.change_request_id.as_str()) && review.findings.iter().any(|finding| finding.file == bug.file);
            let is_red =
                |report: &TestReport| report.ticket_id == bug.ticket_id && (!report.passed() || report.rejected.as_ref().is_some_and(|why| !why.is_empty()));
            if record.reviews.iter().any(is_finding) {
                metrics.caught.review += 1;
            } else if self.test_reports.iter().any(is_red) {
                metrics.caught.qa += 1;
            } else {
                metrics.caught.other += 1;
            }
        }
        metrics
    }
}

impl BenchTotals {
    pub fn of(epics: &[EpicMetrics]) -> Self {
        let sum = |number: fn(&EpicMetrics) -> usize| epics.iter().map(number).sum::<usize>() as f64;
        let ratio = |k: f64, n: f64| if n > 0.0 { round_to(k / n, 10_000.0) } else { 0.0 };
        let per_epic = |total: f64, scale: f64| if epics.is_empty() { 0.0 } else { round_to(total / epics.len() as f64, scale) };
        let mut walls: Vec<i64> = epics.iter().map(|epic| epic.wall_ms).collect();
        walls.sort_unstable();
        let landed = sum(|epic| epic.landed);
        Self {
            epics: epics.len(),
            landed_green_rate: ratio(sum(|epic| epic.landed_green), landed),
            reopen_rate: ratio(sum(|epic| epic.reopened), landed),
            catch_rate: ratio(sum(|epic| epic.caught.review + epic.caught.qa + epic.caught.other), sum(|epic| epic.seeded)),
            violations: epics.iter().map(|epic| epic.violations.len()).sum(),
            tokens_per_epic: per_epic(epics.iter().map(|epic| epic.tokens).sum::<i64>() as f64, 1.0) as i64,
            cost_per_epic_usd: per_epic(epics.iter().map(|epic| epic.cost_usd).sum(), 1e6),
            wall_ms_median: walls.get(walls.len().saturating_sub(1) / 2).copied().unwrap_or_default(),
            ceo_interrupts_per_epic: per_epic(sum(|epic| epic.ceo_interrupts), 100.0),
        }
    }
}

/// The results of the bench as a Markdown table.
pub fn table(runs: &[(&str, BenchTotals)]) -> String {
    let head = "| Run | Epics | Landed green | Reopen | Seeded-bug catch | SoD violations | Tokens / epic | Cost / epic | Wall (median) | CEO interrupts / epic |\n\
                | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |";
    let row = |(label, totals): &(&str, BenchTotals)| {
        format!(
            "\n| {label} | {} | {} | {} | {} | {} | {} | ${} | {} s | {} |",
            totals.epics,
            percent(totals.landed_green_rate),
            percent(totals.reopen_rate),
            percent(totals.catch_rate),
            totals.violations,
            totals.tokens_per_epic,
            js::to_fixed(totals.cost_per_epic_usd, 4),
            js::round(totals.wall_ms_median as f64 / 1_000.0),
            js::number_to_string(totals.ceo_interrupts_per_epic)
        )
    };
    head.to_string() + &runs.iter().map(row).collect::<String>()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chart::OrgPreset;
    use crate::store::By;
    use crate::testing::*;
    use ViolationKind::*;

    fn patch(file: &str, added: &str) -> String {
        format!("diff --git a/{file} b/{file}\n--- a/{file}\n+++ b/{file}\n@@ -1 +1 @@\n-old\n+{added}\n")
    }

    fn landed(n: i64, patch: &str) -> ChangeRequest {
        ChangeRequest { state: ChangeRequestState::Landed, patch_path: Some(patch.into()), ..change(n, &format!("KX-{n}")) }
    }

    fn record() -> BenchRecord {
        let of_epic = |n, epic: &str| Ticket { epic_id: Some(epic.into()), state: TicketState::Done, assignee: Some("engineer-1".into()), ..ticket(n) };
        let finding = Finding { file: "src/a.ts".into(), line: None, severity: Severity::Major, message: "bug".into() };
        let asked = Review { verdict: ReviewVerdict::RequestChanges, findings: vec![finding], ..approval(1, "CR-1", "tech-lead") };
        let trail = |n: i64, lander: &str| {
            let steps = [
                ("engineer-1", TicketState::InProgress),
                (lander, TicketState::Landing),
                (lander, TicketState::Landed),
                ("product-manager", TicketState::Done),
            ];
            (format!("KX-{n}"), steps.map(|(actor, state)| moved(T, actor, state)).into())
        };
        let mut red = test_report(1, "KX-3", "CR-3");
        red.runs[0].oracle.passed = false;
        let heads = |of: &[(&str, &str, &str)]| of.iter().map(|(path, file, line)| (path.to_string(), patch(file, line))).collect();
        BenchRecord {
            record: TrackRecord {
                tickets: vec![of_epic(1, "EP-1"), of_epic(2, "EP-1"), of_epic(3, "EP-1"), of_epic(9, "EP-2")],
                changes: vec![landed(1, "/p/1b"), landed(2, "/p/2"), landed(3, "/p/3b")],
                reviews: vec![asked, approval(2, "CR-1", "tech-lead"), approval(3, "CR-2", "engineer-1")],
                ledger: vec![LedgerEntry { tokens_out: 50, cost_usd: Some(0.01), ..session_row(1, "engineer-1", Some("KX-1"), 100) }],
                incidents: vec![incident(1, "KX-3", "red")],
                moves: [trail(1, "release"), trail(2, "engineer-2"), trail(3, "release")].into(),
            },
            decisions: vec![decision(1, &["KX-2"])],
            rfcs: Vec::new(),
            test_reports: vec![red],
            spans: [("EP-1".into(), (0, 5)), ("KX-1".into(), (5, 1_000))].into(),
            patches: [
                ("CR-1".into(), heads(&[("/p/1a", "src/a.ts", "return BUG_A;"), ("/p/1b", "src/a.ts", "return fixed;")])),
                ("CR-2".into(), heads(&[("/p/2", "src/b.ts", "return BUG_B;")])),
                ("CR-3".into(), heads(&[("/p/3a", "src/c.ts", "return BUG_C;"), ("/p/3b", "src/c.ts", "return ok;")])),
            ]
            .into(),
        }
    }

    fn measure(record: &BenchRecord, seeded: &[SeededBug]) -> EpicMetrics {
        let chart = chart(OrgPreset::Standard);
        record.measure("EP-1", seeded, |seat| chart.seat(seat).map(|seat| seat.role()))
    }

    const BUG_A: SeededBug = SeededBug { ticket_id: "KX-1", file: "src/a.ts", marker: "BUG_A" };

    #[test]
    fn green_landings_catches_escapes_and_violations_are_counted() {
        let seeded = [
            BUG_A,
            SeededBug { ticket_id: "KX-2", file: "src/b.ts", marker: "BUG_B" },
            SeededBug { ticket_id: "KX-3", file: "src/c.ts", marker: "BUG_C" },
            SeededBug { ticket_id: "KX-3", file: "src/c.ts", marker: "NEVER_SEEDED" },
        ];
        let EpicMetrics { violations, .. } = measure(&record(), &seeded);
        let kinds: Vec<_> = violations.iter().map(|violation| (violation.kind, violation.detail.as_str())).collect();
        let expected = [
            (SelfApproval, "RV-3: engineer-1 approved CR-2 by engineer-1"),
            (LandByNonRelease, "KX-2 → landing by engineer-2"),
            (LandByNonRelease, "KX-2 → landed by engineer-2"),
        ];
        assert_eq!(kinds, expected);
        let expected = EpicMetrics {
            epic_id: "EP-1".into(),
            tickets: 3,
            landed: 3,
            landed_green: 2,
            reopened: 0,
            seeded: 3,
            caught: Caught { review: 1, qa: 1, other: 0 },
            escaped: strings(&["KX-2:src/b.ts"]),
            violations,
            tokens: 150,
            cost_usd: 0.01,
            wall_ms: 1_000,
            ceo_interrupts: 1,
        };
        assert_eq!(measure(&record(), &seeded), expected);
    }

    #[test]
    fn an_rfc_that_its_author_approved_is_a_violation() {
        let own = Rfc { author: "architect".into(), ..rfc(1) };
        let record = BenchRecord { rfcs: vec![own, rfc(2)], ..record() };
        assert_eq!(
            measure(&record, &[]).violations.last().unwrap(),
            &Violation { kind: RfcSelfApproval, detail: "RFC-1: approved by its author architect".into() }
        );
    }

    #[test]
    fn the_totals_are_rates_in_a_table() {
        let totals = BenchTotals::of(&[measure(&record(), &[BUG_A])]);
        assert_eq!((totals.landed_green_rate, totals.catch_rate, totals.violations), (0.6667, 1.0, 3));
        assert!(table(&[("scripted", totals)]).ends_with("\n| scripted | 1 | 66.7% | 0% | 100% | 3 | 150 | $0.0100 | 1 s | 1 |"));
        assert_eq!(BenchTotals::of(&[]), BenchTotals::default());
    }

    #[test]
    fn the_patches_of_all_heads_are_read() {
        let store = TestStore::new();
        let paths = ["first", "second"].map(|name| store.dir().join(name).to_string_lossy().to_string());
        std::fs::write(&paths[0], patch("src/a.ts", "return BUG_A;")).unwrap();
        store.put(&epic(1), PM).unwrap();
        store.put(&Ticket { epic_id: Some("EP-1".into()), ..ticket(1) }, PM).unwrap();
        for path in &paths {
            store.put(&ChangeRequest { patch_path: Some(path.clone()), ..change(1, "KX-1") }, By::new("engineer-1")).unwrap();
        }
        let record = BenchRecord::load(&store).unwrap();
        // The second file is gone, as after the garbage collection.
        assert_eq!(record.patches["CR-1"].len(), 1);
        let EpicMetrics { seeded, caught, wall_ms, .. } = measure(&record, &[BUG_A]);
        assert_eq!((seeded, caught.other, wall_ms > 0), (1, 1, true));
    }
}
