// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! From a PRD to a proposal for a release (`rituals/spec.ts`, ORG-147).
//!
//! Rules read the PRD: a title, numbered requirements, interfaces, non-goals and what success is. The Product Manager must cite the
//! number of a requirement in the ticket that delivers it, and plans once more for those that nobody cites; what is missing then is
//! reported. A ticket that touches an interface gets a design whatever its risk is, so the contracts are there before the code (ORG-064).
//! The epic then goes the usual way, and the docs that follow from it are written too. At the end the CEO reads which ticket, test, design
//! and release each requirement has.

use super::intake::{Hint, Intaken};
use super::planning::{Planned, PlanningInput};
use crate::contracts::file_epic_contracts;
use crate::crew::Crew;
use crate::department::{NewMemo, Office};
use crate::dispatcher::RunOptions;
use crate::epic::{Driven, dependency_order};
use crate::session::Section;
use crate::types::*;
use anyhow::{Result, bail};
use knox_util::js;
use std::collections::HashSet;

const MAX_REQUIREMENTS: usize = 50;
const MAX_INTERFACES: usize = 50;
/// How often the tickets are planned.
const MAX_PLANS: usize = 2;

/// What one item of a list of a PRD is, by the title of its section.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Requirement,
    Interface,
    NonGoal,
    Success,
    Other,
}

impl Part {
    /// The order counts: "API requirements" are interfaces, and "Non-goals" are no goals.
    fn of(section: &str) -> Self {
        if re!(r"(?i)non[- ]?goal|out of scope|not in scope").is_match(section) {
            Self::NonGoal
        } else if re!(r"(?i)interface|api\b|contract|schema|protocol").is_match(section) {
            Self::Interface
        } else if re!(r"(?i)success|acceptance|metric|done when|definition of done").is_match(section) {
            Self::Success
        } else if re!(r"(?i)requirement|feature|scope|user stor|must|capabilit|functional").is_match(section) {
            Self::Requirement
        } else {
            Self::Other
        }
    }
}

/// A product requirements document (`ParsedPrd`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Prd {
    pub title: String,
    /// The requirement at place `n` is `R<n + 1>`.
    pub requirements: Vec<String>,
    pub interfaces: Vec<String>,
    pub non_goals: Vec<String>,
    pub success: Vec<String>,
}

fn id_of(requirement: usize) -> String {
    format!("R{}", requirement + 1)
}

fn has_word(text: &str, word: &str) -> bool {
    js::regex(&format!(r"\b{word}\b")).is_match(text)
}

fn words_of(ticket: &Ticket) -> String {
    let texts = [&ticket.title, &ticket.description].into_iter().chain(ticket.acceptance.iter().map(|criterion| &criterion.text));
    texts.map(String::as_str).collect::<Vec<_>>().join("\n")
}

/// The files and the names that an interface is about, as in `src/api.ts: export function greet(`.
fn tokens_of(interface: &str) -> (Vec<&str>, Vec<&str>) {
    let paths = re!(
        r"(?:^|[\s`(])([A-Za-z0-9_.\-/]+\/[A-Za-z0-9_.\-]+\.[A-Za-z0-9]+|[A-Za-z0-9_\-]+\.(?:ts|tsx|js|py|rs|go|java|kt|swift|c|h|cpp|proto|graphql|sql|json|yaml))\b"
    );
    let names = re!(r"\b(?:function|interface|type|class|struct|fn|def|enum|trait|const)\s+([A-Za-z_]\w{2,})");
    let found = |pattern: &regex::Regex| pattern.captures_iter(interface).filter_map(|token| Some(token.get(1)?.as_str())).collect();
    (found(paths), found(names))
}

impl Prd {
    /// Reads the Markdown. The error says what is missing.
    pub fn parse(markdown: &str) -> Result<Self> {
        let text = re!(r"\r\n?").replace_all(markdown, "\n");
        let mut prd = Self::default();
        let (mut section, mut is_code) = (String::new(), false);
        for line in text.split('\n').map(|line| line.trim_end_matches(js::is_space)) {
            if re!(r"^\s*```").is_match(line) {
                is_code = !is_code;
                continue;
            }
            if is_code {
                if Part::of(&section) == Part::Interface {
                    prd.interfaces.extend(Some(js::trim(line)).filter(|line| !line.is_empty()).map(str::to_string));
                }
                continue;
            }
            if let Some(title) = re!(r"^#\s+(.+)$").captures(line).filter(|_| prd.title.is_empty()) {
                prd.title = js::trim(&title[1]).into();
            } else if let Some(title) = re!(r"^#{2,4}\s+(.+)$").captures(line) {
                section = js::trim(&title[1]).into();
            } else if let Some(item) = re!(r"^\s*(?:[-*+]|\d+[.)])\s+(?:\[[ x]\]\s+)?(.+)$").captures(line) {
                let item = js::trim(&item[1]);
                match Part::of(&section) {
                    Part::NonGoal => prd.non_goals.push(item.into()),
                    Part::Interface => prd.interfaces.push(re!(r"^`([^`]+)`").replace(item, "$1").into()),
                    Part::Success => prd.success.push(item.into()),
                    Part::Requirement if prd.requirements.len() < MAX_REQUIREMENTS => {
                        prd.requirements.push(re!(r"^R\d+[:.)]\s*").replace(item, "").into());
                    }
                    Part::Requirement | Part::Other => {}
                }
            }
        }
        prd.interfaces.truncate(MAX_INTERFACES);
        if prd.title.is_empty() {
            bail!("a PRD starts with a `# Title` heading");
        }
        if prd.requirements.is_empty() {
            bail!("no requirements found (list them under a Requirements, Features, or Scope heading)");
        }
        Ok(prd)
    }

    /// The numbers of the requirements that a ticket cites (`citedRequirements`).
    fn cited_by(&self, ticket: &Ticket) -> Vec<usize> {
        let words = words_of(ticket);
        (0..self.requirements.len()).filter(|requirement| has_word(&words, &id_of(*requirement))).collect()
    }

    /// Whether a ticket changes a file of an interface or speaks of one of its names (`touchesInterface`).
    fn is_touched_by(&self, ticket: &Ticket) -> bool {
        let words = words_of(ticket);
        let is_in =
            |path: &str, scope: &String| scope == path || scope.strip_suffix("**").is_some_and(|folder| folder.ends_with('/') && path.starts_with(folder));
        self.interfaces.iter().any(|interface| {
            let (paths, names) = tokens_of(interface);
            paths.iter().any(|path| ticket.scope.iter().any(|scope| is_in(path, scope))) || names.iter().any(|name| has_word(&words, name))
        })
    }

    /// What the Product Manager plans from (`renderPrdRequirements`).
    fn to_section(&self) -> Section {
        let mut lines: Vec<String> = self.requirements.iter().enumerate().map(|(at, text)| format!("{}: {text}", id_of(at))).collect();
        for (title, items) in [("Interfaces:", &self.interfaces), ("Non-goals (do not build):", &self.non_goals), ("Success criteria:", &self.success)] {
            if !items.is_empty() {
                lines.extend([String::new(), title.into()]);
                lines.extend(items.iter().map(|item| format!("- {item}")));
            }
        }
        Section::new(format!("PRD requirements: {}", self.title), lines.join("\n"))
    }

    fn brief(&self, missing: &[usize]) -> String {
        let ids: Vec<String> = missing.iter().map(|at| id_of(*at)).collect();
        format!(
            "Build the product the PRD \"{}\" describes. Plan tickets for: {}.\n\
             Cite the requirement ids each ticket delivers (for example `R2`) in its title or description; every listed id needs a ticket.\n\
             Put tests with the code they test. Do not build the non-goals.",
            self.title,
            ids.join(", ")
        )
    }
}

/// What the records have for a PRD (`SpecTrace`). Tickets and decisions are named with their state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Trace {
    /// The tickets of each requirement.
    pub tickets: Vec<Vec<(String, TicketState)>>,
    pub rfcs: Vec<Rfc>,
    pub contracts: Vec<String>,
    pub reports: usize,
    pub green_reports: usize,
    pub new_tests: usize,
    pub docs: Vec<(String, TicketState)>,
    pub release: Option<(String, DecisionState)>,
}

impl Trace {
    pub fn load(office: &Office, epic_id: &str, prd: &Prd) -> Result<Self> {
        let named = |ticket: &Ticket| (ticket.id.clone(), ticket.state);
        let (tickets, others): (Vec<Ticket>, Vec<Ticket>) =
            office.store.all::<Ticket>()?.into_iter().partition(|ticket| ticket.epic_id.as_deref() == Some(epic_id));
        let ids: HashSet<&str> = tickets.iter().map(|ticket| ticket.id.as_str()).collect();
        let mut rfcs: Vec<Rfc> = office.store.all()?;
        rfcs.retain(|rfc| rfc.epic_id.as_deref() == Some(epic_id) || rfc.ticket_id.as_deref().is_some_and(|ticket| ids.contains(ticket)));
        let mut reports: Vec<TestReport> = office.store.all()?;
        reports.retain(|report| ids.contains(report.ticket_id.as_str()));
        let follows = |docs: &&Ticket| tickets.iter().any(|ticket| docs.description.contains(&format!("Docs follow-up for {}.", ticket.id)));
        let is_docs = |ticket: &&Ticket| ticket.kind == TicketType::Docs && ticket.epic_id.is_none();
        let has_ticket = |decision: &DecisionRequest| {
            let effect = decision.effect.as_ref().filter(|effect| effect.kind == DecisionEffectKind::ReleaseTag);
            let released = effect.and_then(|effect| effect.data.as_ref()?.get("tickets"));
            released.is_some_and(|released| released.split(',').any(|id| ids.contains(js::trim(id))))
        };
        let releases = office.store.all::<DecisionRequest>()?.into_iter().filter(has_ticket);
        let of_requirement = |at| {
            let delivers = |ticket: &&Ticket| ticket.kind != TicketType::Contract && prd.cited_by(ticket).contains(&at);
            tickets.iter().filter(delivers).map(named).collect()
        };
        Ok(Self {
            tickets: (0..prd.requirements.len()).map(of_requirement).collect(),
            rfcs,
            contracts: tickets.iter().filter(|ticket| ticket.kind == TicketType::Contract).map(|ticket| ticket.id.clone()).collect(),
            reports: reports.len(),
            green_reports: reports.iter().filter(|report| report.passed()).count(),
            new_tests: reports.iter().map(|report| report.new_tests.len()).sum(),
            docs: others.iter().filter(is_docs).filter(follows).map(named).collect(),
            release: releases.max_by_key(|decision| decision.created_at).map(|decision| (decision.id, decision.state)),
        })
    }

    pub fn done(&self) -> usize {
        self.tickets.iter().filter(|tickets| !tickets.is_empty() && tickets.iter().all(|(_, state)| *state == TicketState::Done)).count()
    }

    /// The requirements that no ticket cites.
    pub fn uncovered(&self) -> usize {
        self.tickets.iter().filter(|tickets| tickets.is_empty()).count()
    }

    pub fn to_markdown(&self, epic_id: &str, prd: &Prd) -> String {
        let state = |(id, state): &(String, TicketState)| format!("{id} {state}");
        let requirement = |(at, tickets): (usize, &Vec<(String, TicketState)>)| {
            let by = if tickets.is_empty() { "NO TICKET".into() } else { tickets.iter().map(state).collect::<Vec<_>>().join(", ") };
            format!("- {} {} — {by}", id_of(at), prd.requirements[at])
        };
        let rfc = |rfc: &Rfc| {
            let interfaces = rfc.interfaces.as_ref().map_or(0, Vec::len);
            format!("- {} {}{}", rfc.id, rfc.state, if interfaces > 0 { format!(" ({interfaces} interface(s))") } else { String::new() })
        };
        let or = |lines: Vec<String>, none: &str| if lines.is_empty() { vec![none.to_string()] } else { lines };
        let mut lines = vec![
            format!("# Spec: {} ({epic_id})\n", prd.title),
            format!("{}/{} requirements done, {} without a ticket.\n", self.done(), self.tickets.len(), self.uncovered()),
            "## Requirements".into(),
        ];
        lines.extend(self.tickets.iter().enumerate().map(requirement));
        lines.push("\n## Design".into());
        lines.extend(or(self.rfcs.iter().map(rfc).collect(), "- none"));
        lines.extend((!self.contracts.is_empty()).then(|| format!("- contract tickets: {}", self.contracts.join(", "))));
        lines.push(format!("\n## Tests\n- {}/{} QA reports green, {} new test(s)\n\n## Docs", self.green_reports, self.reports, self.new_tests));
        lines.extend(or(self.docs.iter().map(|docs| format!("- {}", state(docs))).collect(), "- no docs follow-up filed"));
        let release = self.release.as_ref().map_or("- no release proposal".into(), |(id, state)| format!("- {id} {state}"));
        lines.push(format!("\n## Release\n{release}"));
        lines.join("\n")
    }
}

/// `SpecEpicResult`
#[derive(Clone, Debug)]
pub struct Specified {
    pub epic: Epic,
    pub plans: Vec<Planned>,
    pub driven: Driven,
    pub trace: Trace,
    /// The trace, for the CEO.
    pub memo: Memo,
}

impl Crew {
    /// Builds what a PRD asks for. The CEO gets the trace too when the run was stopped, with what was done until then.
    pub async fn run_spec(&self, markdown: &str, prd: &Prd, options: &RunOptions) -> Result<Specified> {
        self.before_run().await?;
        let message = format!("{}\n\n{markdown}", prd.title);
        let hint = Hint { at_least: Some(RiskLevel::L2), ..Hint::default() };
        let Intaken::Epic { epic, risk } = self.intake(js::truncate(&message, 8_000), hint).await? else { bail!("intake did not open an epic") };
        let built = match self.build_spec(&epic, risk.level, prd, options).await {
            Err(error) if !self.cancel.is_cancelled() => return Err(error),
            built => built,
        };
        let trace = Trace::load(self, &epic.id, prd)?;
        let author = self.first_with_role(OrgRole::HeadOfEngineering).map_or("head-of-engineering", |seat| seat.id());
        let tickets = trace.tickets.iter().flatten().map(|(id, _)| id.clone());
        let links: Vec<String> = std::iter::once(epic.id.clone()).chain(tickets).take(20).collect();
        let body = trace.to_markdown(&epic.id, prd);
        let memo = NewMemo { from: author, to: CEO_SEAT_ID, subject: format!("Spec: {}", prd.title), body, links: &links };
        let memo = self.send(memo, "spec traceability")?;
        self.check_running()?;
        let (plans, driven) = built?;
        Ok(Specified { epic, plans, driven, trace, memo })
    }

    async fn build_spec(&self, epic: &Epic, level: RiskLevel, prd: &Prd, options: &RunOptions) -> Result<(Vec<Planned>, Driven)> {
        let needs_design = |ticket: &Ticket| prd.is_touched_by(ticket);
        let mut plans = Vec::new();
        let mut missing: Vec<usize> = (0..prd.requirements.len()).collect();
        while plans.len() < MAX_PLANS && !missing.is_empty() {
            let input = PlanningInput { plan: None, sections: vec![prd.to_section()], brief: Some(prd.brief(&missing)), needs_design: Some(&needs_design) };
            let planned = self.plan(epic, level, input).await?;
            let has_failed = planned.problem.is_some();
            plans.push(planned);
            let covered: HashSet<usize> = self.tickets_of(&epic.id)?.iter().flat_map(|ticket| prd.cited_by(ticket)).collect();
            missing.retain(|requirement| !covered.contains(requirement));
            if has_failed {
                break;
            }
        }
        // The designs first: the contract of an approved one is a ticket that the others wait for.
        self.design_all(&dependency_order(&self.tickets_of(&epic.id)?)).await?;
        file_epic_contracts(self, &epic.id)?;
        let driven = self.drive_epic(&epic.id, dependency_order(&self.tickets_of(&epic.id)?), options).await?;
        self.check_running()?;
        // The docs of what landed are outside of the epic.
        let docs = Trace::load(self, &epic.id, prd)?.docs;
        let docs: Vec<String> = docs.into_iter().filter(|(_, state)| *state == TicketState::Ready).map(|(id, _)| id).collect();
        if !docs.is_empty() {
            self.dispatch(&docs, options).await?;
        }
        Ok((plans, driven))
    }
}

#[cfg(test)]
mod tests;
