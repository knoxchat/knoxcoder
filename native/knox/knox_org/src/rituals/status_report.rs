// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! One page for the CEO at the end of an epic (`rituals/statusReport.ts`, ORG-031). The facts are of the code: the tickets, what they cost
//! and which decisions are open. The Head of Engineering adds a summary, risks and requests, and without them the page still tells the
//! facts. An epic whose tickets are all done closes.

use crate::crew::Crew;
use crate::department::{NewMemo, Office};
use crate::outputs::StatusReport;
use crate::session::Section;
use crate::store::By;
use crate::types::*;
use anyhow::{Context, Result};
use knox_util::js;
use std::collections::HashSet;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Spend {
    pub sessions: usize,
    pub steps: i64,
    pub tokens_in: i64,
    pub tokens_out: i64,
    /// `None` when no session has a price.
    pub cost_usd: Option<f64>,
    pub wall_ms: i64,
    pub red_oracles: usize,
}

/// `StatusFacts`
#[derive(Clone, Debug)]
pub struct Status {
    pub epic: Epic,
    /// The oldest first.
    pub tickets: Vec<Ticket>,
    pub spend: Spend,
    pub open_decisions: Vec<String>,
}

/// `StatusReportResult`
#[derive(Clone, Debug)]
pub struct Reported {
    pub memo_id: String,
    pub markdown: String,
    pub is_closed: bool,
    /// Whether the Head of Engineering wrote a part.
    pub is_narrated: bool,
}

fn tokens(count: i64) -> String {
    if count >= 10_000 { format!("{}k", js::round(count as f64 / 1000.0)) } else { count.to_string() }
}

impl Status {
    pub fn load(office: &Office, epic_id: &str) -> Result<Self> {
        let store = &office.store;
        let epic = store.get::<Epic>(epic_id)?.with_context(|| format!("no epic {epic_id}"))?;
        let mut tickets = store.all::<Ticket>()?;
        tickets.retain(|ticket| ticket.epic_id.as_deref() == Some(epic_id));
        tickets.sort_by(|a, b| a.created_at.cmp(&b.created_at).then_with(|| compare_ids(&a.id, &b.id)));
        let ids: HashSet<&str> = tickets.iter().map(|ticket| ticket.id.as_str()).collect();
        let mut spend = Spend::default();
        for entry in store.all::<LedgerEntry>()? {
            if entry.epic_id.as_deref() != Some(epic_id) && !entry.ticket_id.as_deref().is_some_and(|ticket| ids.contains(ticket)) {
                continue;
            }
            spend.sessions += 1;
            spend.steps += entry.steps;
            spend.tokens_in += entry.tokens_in;
            spend.tokens_out += entry.tokens_out;
            spend.wall_ms += entry.wall_ms;
            spend.red_oracles += usize::from(entry.oracle == Some(LedgerOracle::Fail));
            if let Some(cost) = entry.cost_usd {
                *spend.cost_usd.get_or_insert(0.0) += cost;
            }
        }
        let mut decisions = store.all::<DecisionRequest>()?;
        decisions.retain(|decision| {
            let is_about_it = decision.blocking.is_empty() || decision.blocking.iter().any(|id| ids.contains(id.as_str()));
            decision.state == DecisionState::Open && is_about_it
        });
        let open_decisions = decisions.iter().map(|decision| format!("{}: {}", decision.id, decision.question)).collect();
        Ok(Self { epic, tickets, spend, open_decisions })
    }

    pub fn is_finished(&self) -> bool {
        !self.tickets.is_empty() && self.tickets.iter().all(|ticket| matches!(ticket.state, TicketState::Done | TicketState::Cancelled))
    }

    /// The page. Without a `narrative` it says that there is none.
    pub fn to_markdown(&self, narrative: Option<&StatusReport>) -> String {
        let Self { epic, tickets, spend, open_decisions } = self;
        let line = |ticket: &Ticket| {
            let assignee = ticket.assignee.as_ref().map(|seat| format!(" (@{seat})")).unwrap_or_default();
            format!("- {} {} — {}{assignee}", ticket.id, ticket.title, ticket.state)
        };
        let part = |title: &str, belongs: fn(TicketState) -> bool| {
            let of_part: Vec<String> = tickets.iter().filter(|ticket| belongs(ticket.state)).map(line).collect();
            let lines = if of_part.is_empty() { "- none".into() } else { of_part.join("\n") };
            (of_part.len(), format!("## {title} ({})\n{lines}", of_part.len()))
        };
        let bullets = |lines: &mut dyn Iterator<Item = &String>, empty: &str| {
            let lines: Vec<String> = lines.map(|line| format!("- {line}")).collect();
            if lines.is_empty() { format!("- {empty}") } else { lines.join("\n") }
        };
        const NO_NARRATIVE: &str = "(No narrative: the Head of Engineering session did not report. Facts below are from the board and ledger.)";
        let summary = narrative.map_or(NO_NARRATIVE, |narrative| &narrative.summary);
        let (risks, asks) = narrative.map(|narrative| (narrative.risks.as_slice(), narrative.asks.as_slice())).unwrap_or_default();
        let (_, done) = part("Done", TicketState::is_landed);
        let (_, in_flight) = part("In flight", |state| !state.is_landed() && state != TicketState::Cancelled);
        let (cancelled_count, cancelled) = part("Cancelled", |state| state == TicketState::Cancelled);
        let cancelled = if cancelled_count > 0 { format!("{cancelled}\n\n") } else { String::new() };
        let cost = spend.cost_usd.map(|cost| format!(", ${}", js::to_fixed(cost, 2))).unwrap_or_default();
        format!(
            "# Status: {} {}\n\n{summary}\n\n{done}\n\n{in_flight}\n\n{cancelled}## Risks\n{}\n\n## Spend\n- {} seat sessions, {} steps, {} tokens in / {} out{cost}, {} s\n- red oracles: {}\n\n## Decisions needed\n{}",
            epic.id,
            epic.title,
            bullets(&mut risks.iter(), "none reported"),
            spend.sessions,
            spend.steps,
            tokens(spend.tokens_in),
            tokens(spend.tokens_out),
            js::round(spend.wall_ms as f64 / 1000.0),
            spend.red_oracles,
            bullets(&mut open_decisions.iter().chain(asks), "none"),
        )
    }
}

impl Crew {
    pub async fn report_status(&self, epic_id: &str) -> Result<Reported> {
        let status = Status::load(self, epic_id)?;
        let author = self.first_with_role(OrgRole::HeadOfEngineering).context("no Head of Engineering seat")?.id();
        let task = format!(
            "Write the status report for {epic_id} for the CEO: a short summary of what was delivered, the real risks, and any decisions you need. Use only the facts given."
        );
        let asked = self.ask::<StatusReport>(author, task, |seat| {
            seat.epic_id = Some(epic_id.into());
            seat.sections = vec![Section::new("Board and ledger", status.to_markdown(None))];
        });
        let narrative = asked.await?.ok().map(|answer| answer.draft);
        let markdown = status.to_markdown(narrative.as_ref());
        let links: Vec<String> = std::iter::once(epic_id.to_string()).chain(status.tickets.iter().map(|ticket| ticket.id.clone())).take(20).collect();
        let subject = format!("Status: {}", status.epic.title);
        let memo = self.send(NewMemo { from: author, to: CEO_SEAT_ID, subject, body: markdown.clone(), links: &links }, "status report")?;
        let is_closed = status.is_finished();
        if is_closed && status.epic.state == EpicState::Open {
            let updated_at = self.store.now().max(status.epic.updated_at);
            self.store.put(&Epic { state: EpicState::Done, updated_at, ..status.epic }, By::because(author, "all tickets done"))?;
        }
        Ok(Reported { memo_id: memo.id, markdown, is_closed, is_narrated: narrative.is_some() })
    }
}
