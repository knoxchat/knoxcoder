// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the Department's tools do (`orgTools.ts`, ORG-022). A call runs as the seat of its session, never as whoever its arguments name,
//! and the charter and the guards of the workflow check every action.
//!
//! Whatever the arguments say, no tool sets or lowers a risk level, ticks an acceptance criterion, writes a review, a test report or a
//! change request, or lands a ticket. Code does these from diffs and test runs.

use crate::chart::StaffedSeat;
use crate::charter::{Charter, OrgAction};
use crate::department::Office;
use crate::policy::assert_action;
use crate::risk::{RiskInput, assess};
use crate::sanitize::sanitize_text;
use crate::scope_changes;
use crate::store::By;
use crate::types::*;
use crate::workflow::{OrgActor, Step, WorkflowEnv, transition_ticket};
use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use knox_config::tool_names as tool;
use knox_tools::context::{SeatTools, ToolContext};
use knox_tools::registry;
use knox_tools::tool::{Args, text};
use knox_types::{ContextItem, Tool};
use knox_util::js;
use serde_json::Value;

/// The tools that a charter is offered. What it may do with them is checked at each call.
fn names(charter: &Charter) -> Vec<&'static str> {
    let mut names = vec![tool::ORG_TICKET, tool::ORG_MEMO];
    if !charter.readonly || charter.can(OrgAction::ScopeRequest) {
        names.push(tool::ORG_HANDOFF);
    }
    if charter.can(OrgAction::DecisionOpen) {
        names.push(tool::ORG_DECISION);
    }
    names.push(tool::ORG_BOARD);
    names
}

/// The tools of one session.
pub struct OrgTools {
    pub office: Office,
    pub staffed: StaffedSeat,
    /// The ticket that the session works on.
    pub ticket_id: Option<String>,
}

#[async_trait]
impl SeatTools for OrgTools {
    async fn run(&self, tool_name: &str, args: Args, _cx: &ToolContext) -> Result<Vec<ContextItem>> {
        self.call(tool_name, &args)
    }
}

impl OrgTools {
    pub fn definitions(&self) -> Vec<Tool> {
        let names = names(&self.staffed.charter);
        registry::ORG.iter().filter(|tool| names.contains(&tool.name())).map(|tool| tool.definition()).collect()
    }

    /// One call as the seat of the session.
    pub fn call(&self, tool_name: &str, args: &Args) -> Result<Vec<ContextItem>> {
        ensure!(names(self.charter()).contains(&tool_name), "{tool_name} is not available to seat {}", self.seat());
        match tool_name {
            tool::ORG_TICKET => match text(args, "action") {
                Some("create") => self.create(args),
                Some("update") => self.update(args),
                Some("transition") => self.transition(args),
                Some("comment") => self.comment(args),
                Some("scope_request") => self.request_scope(args),
                Some("get") => Ok(item("Ticket", &detail(&self.ticket(args)?))),
                _ => bail!("action must be create, update, transition, comment, scope_request, or get"),
            },
            tool::ORG_MEMO => self.memo(args),
            tool::ORG_HANDOFF => self.handoff(args),
            tool::ORG_DECISION => self.decision(args),
            tool::ORG_BOARD => self.board(args),
            _ => bail!("unknown org tool {tool_name}"),
        }
    }

    fn seat(&self) -> &str {
        self.staffed.id()
    }

    fn charter(&self) -> &Charter {
        &self.staffed.charter
    }

    fn assert(&self, action: OrgAction) -> Result<()> {
        assert_action(self.seat(), self.charter(), action)
    }

    fn put<T: Row>(&self, row: &T, reason: &str) -> Result<T> {
        self.office.store.put(row, By::because(self.seat(), reason))
    }

    fn ticket(&self, args: &Args) -> Result<Ticket> {
        let id = text(args, "ticket_id").or(self.ticket_id.as_deref()).context("ticket_id is required (this session has no ticket)")?;
        self.office.ticket(id)
    }

    fn risk(&self, title: &str, description: &str, scope: &[String]) -> RiskLevel {
        let paths: Vec<&str> = scope.iter().map(String::as_str).collect();
        let text = format!("{title}\n{description}");
        assess(&RiskInput { text: &text, paths: &paths, risky_paths: &self.office.chart.risky_paths, ..RiskInput::default() }).level
    }

    fn priority(&self, args: &Args) -> Result<Option<Priority>> {
        let priority = one_of(args, "priority", Priority::TEXTS, Priority::parse)?;
        let is_high = matches!(priority, Some(Priority::P0 | Priority::P1));
        ensure!(!is_high || self.charter().can(OrgAction::TicketPriorityHigh), "only the Head of Engineering or the CEO sets P0 / P1");
        Ok(priority)
    }

    // Tickets

    fn create(&self, args: &Args) -> Result<Vec<ContextItem>> {
        if !self.charter().can(OrgAction::TicketCreate) {
            ensure!(!self.charter().can(OrgAction::ScopeRequest), "Engineers do not file tickets; use action scope_request to ask your tech lead");
            self.assert(OrgAction::TicketCreate)?;
        }
        let store = &self.office.store;
        let title = text(args, "title").context("title is required")?;
        let description = text(args, "description").unwrap_or_default();
        let acceptance = list(args, "acceptance")?.unwrap_or_default();
        let scope = list(args, "scope")?.unwrap_or_default();
        let priority = self.priority(args)?.unwrap_or(Priority::P2);
        let deps = list(args, "deps")?.unwrap_or_default();
        for dep in &deps {
            ensure!(store.get::<Ticket>(dep)?.is_some(), "unknown dependency {dep}");
        }
        let kind = one_of(args, "type", TicketType::TEXTS, TicketType::parse)?.unwrap_or(TicketType::Feature);
        let now = store.now();
        let ticket = Ticket {
            schema_version: SCHEMA_VERSION,
            id: store.next_id(RowKind::Ticket)?,
            epic_id: text(args, "epic_id").map(str::to_string),
            kind,
            title: js::truncate(title, 200).into(),
            description: js::truncate(description, 16_000).into(),
            acceptance: criteria(acceptance.iter().take(50), 1),
            risk: self.risk(title, description, &scope),
            scope: scope.into_iter().take(100).collect(),
            priority,
            estimate: None,
            state: TicketState::Intake,
            reporter: self.seat().into(),
            assignee: None,
            deps,
            blocked_by: None,
            repo: None,
            linked: None,
            created_at: now,
            updated_at: now,
        };
        let saved = self.put(&ticket, "ticket created")?;
        Ok(item(format!("Created {}", saved.id), &format!("Created {}", line(&saved))))
    }

    fn update(&self, args: &Args) -> Result<Vec<ContextItem>> {
        let ticket = self.ticket(args)?;
        let is_frozen = ticket.state.is_landed() || matches!(ticket.state, TicketState::Landing | TicketState::Cancelled);
        ensure!(!is_frozen, "{} is {}; file a follow-up ticket instead", ticket.id, ticket.state);
        if ["title", "description", "acceptance", "scope", "priority", "estimate", "deps"].iter().any(|key| args.contains_key(*key)) {
            self.assert(OrgAction::TicketEdit)?;
        }
        let mut next = ticket.clone();
        let mut changed = Vec::new();
        if let Some(title) = text(args, "title") {
            next.title = js::truncate(title, 200).into();
            changed.push("title");
        }
        if let Some(description) = args.get("description").and_then(Value::as_str) {
            next.description = js::truncate(description, 16_000).into();
            changed.push("description");
        }
        if let Some(added) = list(args, "acceptance")?.filter(|added| !added.is_empty()) {
            // Only added: the ids stay, and nothing is ticked here.
            let known = next.acceptance.len();
            let fresh = added.iter().filter(|text| !next.acceptance.iter().any(|criterion| criterion.text == **text));
            let fresh = criteria(fresh, known + 1);
            next.acceptance.extend(fresh);
            next.acceptance.truncate(50);
            changed.push("acceptance");
        }
        if let Some(scope) = list(args, "scope")? {
            next.scope = scope.into_iter().take(100).collect();
            changed.push("scope");
        }
        if let Some(priority) = self.priority(args)? {
            next.priority = priority;
            changed.push("priority");
        }
        if let Some(estimate) = args.get("estimate") {
            let points = number(estimate).filter(|points| [1.0, 2.0, 3.0, 5.0, 8.0, 13.0].contains(points));
            next.estimate = Some(points.context("estimate must be 1, 2, 3, 5, 8, or 13")? as u8);
            changed.push("estimate");
        }
        if let Some(deps) = list(args, "deps")? {
            ensure!(!deps.contains(&ticket.id), "a ticket cannot depend on itself");
            next.deps = deps.into_iter().take(50).collect();
            changed.push("deps");
        }
        if let Some(assignee) = text(args, "assignee") {
            self.assert(OrgAction::TicketAssign)?;
            let role = self.office.env.role_of(assignee).with_context(|| format!("unknown seat {assignee}"))?;
            let implements = matches!(role, OrgRole::Engineer | OrgRole::Sre | OrgRole::Writer | OrgRole::Qa);
            ensure!(implements, "seat {assignee} ({role}) does not implement tickets");
            next.assignee = Some(assignee.into());
            changed.push("assignee");
        }
        ensure!(!changed.is_empty(), "nothing to update");
        next.risk = ticket.risk.max(self.risk(&next.title, &next.description, &next.scope));
        next.updated_at = self.office.store.now().max(ticket.updated_at);
        let changed = changed.join(", ");
        let saved = self.put(&next, &format!("update {changed}"))?;
        Ok(item(format!("Updated {}", saved.id), &format!("Updated {changed}: {}", line(&saved))))
    }

    fn transition(&self, args: &Args) -> Result<Vec<ContextItem>> {
        let ticket = self.ticket(args)?;
        let to = one_of(args, "to", TicketState::TEXTS, TicketState::parse)?.context("to is required")?;
        let is_set_by_code = matches!(to, TicketState::Intake | TicketState::Landing | TicketState::Landed);
        ensure!(!is_set_by_code, "{to} is set by the department runtime, not by a tool");
        let blocked_by = list(args, "blocked_by")?.unwrap_or_default();
        for id in &blocked_by {
            ensure!(artifact_kind_of(id).is_some(), "blocked_by: {id} is not an artifact id");
        }
        let actor = OrgActor::seat(self.seat(), self.staffed.role());
        let step = Step { blocked_by: &blocked_by, reason: text(args, "text"), ..Step::new(&ticket.id, to, &actor) };
        let saved = transition_ticket(&self.office.store, &*self.office.env, &step)?;
        Ok(item(format!("{} → {}", saved.id, saved.state), &format!("{}: {} → {}", ticket.id, ticket.state, saved.state)))
    }

    fn comment(&self, args: &Args) -> Result<Vec<ContextItem>> {
        let ticket = self.ticket(args)?;
        let body = text(args, "text").context("text is required")?;
        let to = ticket.assignee.as_ref().unwrap_or(&ticket.reporter);
        let memo = self.send(MemoTo::seat(to), &format!("Comment on {}", ticket.id), body, vec![ticket.id.clone()])?;
        Ok(item(format!("Commented on {}", ticket.id), &format!("{} to {to}", memo.id)))
    }

    fn request_scope(&self, args: &Args) -> Result<Vec<ContextItem>> {
        self.assert(OrgAction::ScopeRequest)?;
        let ticket = self.ticket(args)?;
        let paths = list(args, "paths")?.unwrap_or_default();
        ensure!(!paths.is_empty(), "paths is required");
        if let Some(bad) = paths.iter().find(|path| !is_scope_path(path)) {
            bail!("not a workspace-relative path: {bad}");
        }
        if let Some(assignee) = ticket.assignee.as_ref().filter(|assignee| *assignee != self.seat()) {
            bail!("only the assignee ({assignee}) asks to extend {}", ticket.id);
        }
        let reason = text(args, "text").unwrap_or("(none given)");
        let Some(request) = scope_changes::file(&self.office, &ticket, self.seat(), &paths, reason)? else {
            return Ok(item(format!("Scope of {}", ticket.id), "Those paths are already in scope, or already requested."));
        };
        let asked: Vec<&str> = paths.iter().map(String::as_str).collect();
        let owners = self.office.env.owners_of(&asked);
        let lead = owners.iter().find(|owner| self.office.env.role_of(owner) == Some(OrgRole::TechLead)).unwrap_or(&ticket.reporter);
        let subject = format!("Scope change request {} on {}", request.id, ticket.id);
        let body = format!("Paths: {}\nReason: {reason}", request.paths.join(", "));
        let memo = self.send(MemoTo::seat(lead), &subject, &body, vec![ticket.id.clone(), request.id.clone()])?;
        let text = format!(
            "{} filed ({} to {lead}). It is decided when this session ends. Do not edit those paths until the scope is extended; keep working inside \
             scope.",
            request.id, memo.id
        );
        Ok(item(format!("Scope change requested on {}", ticket.id), &text))
    }

    // Memos, handoffs, decisions and the board

    fn send(&self, to: MemoTo, subject: &str, body: &str, links: Vec<String>) -> Result<Memo> {
        let memo = Memo {
            schema_version: SCHEMA_VERSION,
            id: self.office.store.next_id(RowKind::Memo)?,
            from: self.seat().into(),
            to,
            subject: js::truncate(subject, 200).into(),
            body: js::truncate(body, 16_000).into(),
            links: links.into_iter().take(20).collect(),
            created_at: self.office.store.now(),
        };
        self.put(&memo, "memo")
    }

    fn memo(&self, args: &Args) -> Result<Vec<ContextItem>> {
        let (Some(subject), Some(body)) = (text(args, "subject"), args.get("body").and_then(Value::as_str)) else { bail!("subject and body are required") };
        let to = match (text(args, "to_seat"), text(args, "to_team")) {
            (Some(CEO_SEAT_ID), None) => bail!("seats reach the CEO only through a decision request"),
            (Some(seat), None) => {
                ensure!(self.office.env.role_of(seat).is_some(), "unknown seat {seat}");
                MemoTo::seat(seat)
            }
            (None, Some(team)) => {
                ensure!(self.office.chart.teams.iter().any(|known| known.id == team), "unknown team {team}");
                MemoTo::Team { team: team.into() }
            }
            _ => bail!("give exactly one of to_seat or to_team"),
        };
        let mut links = list(args, "links")?.unwrap_or_default();
        links.retain(|link| artifact_kind_of(link).is_some());
        let memo = self.send(to, subject, body, links)?;
        Ok(item(format!("Memo {}", memo.id), &format!("{} sent.", memo.id)))
    }

    fn handoff(&self, args: &Args) -> Result<Vec<ContextItem>> {
        let ticket = self.ticket(args)?;
        let works_on_it = ticket.assignee.as_deref() == Some(self.seat()) || self.ticket_id.as_ref() == Some(&ticket.id);
        ensure!(works_on_it, "only a seat working {} can hand it off", ticket.id);
        let (Some(state_of_work), Some(next_step)) = (text(args, "state_of_work"), text(args, "next_step")) else {
            bail!("state_of_work and next_step are required")
        };
        let to = text(args, "to_seat");
        if let Some(seat) = to {
            ensure!(self.office.env.role_of(seat).is_some(), "unknown seat {seat}");
        }
        // Only the dispatcher writes that a run was killed.
        let reasons: Vec<&str> = HandoffReason::TEXTS.iter().copied().filter(|reason| *reason != HandoffReason::Killed.as_str()).collect();
        let reason = one_of(args, "reason", &reasons, HandoffReason::parse)?.unwrap_or(HandoffReason::EndOfShift);
        let handoff = Handoff {
            schema_version: SCHEMA_VERSION,
            id: self.office.store.next_id(RowKind::Handoff)?,
            ticket_id: ticket.id.clone(),
            from: self.seat().into(),
            to: to.map(str::to_string),
            reason,
            state_of_work: js::truncate(state_of_work, 8_000).into(),
            next_step: js::truncate(next_step, 2_000).into(),
            gotchas: list(args, "gotchas")?.unwrap_or_default().iter().take(20).map(|gotcha| js::truncate(gotcha, 1_000).to_string()).collect(),
            workspace_checkpoint_id: None,
            round: None,
            created_at: self.office.store.now(),
        };
        let saved = self.put(&handoff, "handoff")?;
        Ok(item(format!("Handoff {}", saved.id), &format!("{} written for {}.", saved.id, ticket.id)))
    }

    fn decision(&self, args: &Args) -> Result<Vec<ContextItem>> {
        self.assert(OrgAction::DecisionOpen)?;
        let question = text(args, "question").context("question is required")?;
        let options = args.get("options").and_then(Value::as_array).into_iter().flatten().enumerate().map(|(at, option)| decision_option(at, option));
        let mut blocking = list(args, "blocking")?.unwrap_or_default();
        blocking.retain(|id| artifact_kind_of(id) == Some(RowKind::Ticket));
        let decision = DecisionRequest {
            schema_version: SCHEMA_VERSION,
            id: self.office.store.next_id(RowKind::Decision)?,
            from: self.seat().into(),
            question: js::truncate(question, 2_000).into(),
            options: options.collect(),
            recommendation: text(args, "recommendation").map(str::to_string),
            deadline: None,
            blocking,
            effect: None,
            state: DecisionState::Open,
            answer: None,
            created_at: self.office.store.now(),
        };
        let saved = self.put(&decision, "decision requested")?;
        Ok(item(format!("Decision {}", saved.id), &format!("{} is in the CEO inbox.", saved.id)))
    }

    fn board(&self, args: &Args) -> Result<Vec<ContextItem>> {
        let limit = args.get("limit").and_then(number).filter(|limit| *limit != 0.0).unwrap_or(50.0).clamp(1.0, 200.0) as usize;
        let store = &self.office.store;
        if let Some(query) = text(args, "query") {
            let hits = store.search(query, Some(&[RowKind::Ticket, RowKind::Memo, RowKind::Rfc, RowKind::Handoff]), Some(limit))?;
            let found: Vec<String> = hits.iter().map(|hit| format!("{} ({})", hit.id, hit.kind)).collect();
            return Ok(item("Board search", if found.is_empty() { "No matches.".into() } else { found.join("\n") }.as_str()));
        }
        let states = list(args, "states")?;
        let are_known = states.iter().flatten().all(|state| TicketState::parse(state).is_some());
        ensure!(are_known, "states must be one of: {}", TicketState::TEXTS.join(", "));
        let (assignee, epic) = (text(args, "assignee"), text(args, "epic_id"));
        let rows = match &states {
            Some(states) => store.in_states::<Ticket>(&states.iter().map(String::as_str).collect::<Vec<_>>())?,
            None => store.all::<Ticket>()?,
        };
        let is_shown =
            |ticket: &&Ticket| (assignee.is_none() || ticket.assignee.as_deref() == assignee) && (epic.is_none() || ticket.epic_id.as_deref() == epic);
        let shown: Vec<String> = rows.iter().filter(is_shown).take(limit).map(line).collect();
        Ok(item("Board", if shown.is_empty() { "No tickets.".into() } else { shown.join("\n") }.as_str()))
    }
}

/// A result. It has text of other seats, so it is cleaned like the data of a prompt (ORG-103).
fn item(description: impl Into<String>, content: &str) -> Vec<ContextItem> {
    vec![ContextItem::new("Org", description, sanitize_text(content))]
}

fn line(ticket: &Ticket) -> String {
    let assignee = ticket.assignee.as_ref().map(|seat| format!(" @{seat}")).unwrap_or_default();
    format!("{} [{}] {} {}{assignee} {}", ticket.id, ticket.state, ticket.priority, ticket.risk, ticket.title)
}

fn detail(ticket: &Ticket) -> String {
    let or_none = |text: String, none: &str| if text.is_empty() { none.to_string() } else { text };
    let acceptance = ticket.acceptance.iter().map(|criterion| format!("- [{}] {} {}", if criterion.met { 'x' } else { ' ' }, criterion.id, criterion.text));
    let mut text = line(ticket);
    if !ticket.description.is_empty() {
        text += &format!("\n{}", ticket.description);
    }
    text += &format!("\nAcceptance:\n{}", or_none(acceptance.collect::<Vec<_>>().join("\n"), "- (none)"));
    text += &format!("\nScope: {}", or_none(ticket.scope.join(", "), "(none)"));
    if !ticket.deps.is_empty() {
        text += &format!("\nDeps: {}", ticket.deps.join(", "));
    }
    if let Some(blocked_by) = ticket.blocked_by.as_ref().filter(|ids| !ids.is_empty()) {
        text += &format!("\nBlocked by: {}", blocked_by.join(", "));
    }
    text
}

fn criteria<'a>(texts: impl Iterator<Item = &'a String>, first: usize) -> Vec<AcceptanceCriterion> {
    let criterion = |(at, text): (usize, &String)| AcceptanceCriterion {
        id: format!("ac-{}", first + at),
        text: js::truncate(text, 500).into(),
        met: false,
        evidence: None,
    };
    texts.enumerate().map(criterion).collect()
}

fn decision_option(at: usize, option: &Value) -> DecisionOption {
    let id = option["id"].as_str().filter(|id| re!(r"^[a-z0-9][a-z0-9-]{0,31}$").is_match(id));
    let id = id.map_or_else(|| format!("option-{}", at + 1), str::to_string);
    let label = option["label"].as_str().or(option.as_str()).map(js::trim).filter(|label| !label.is_empty()).unwrap_or(&id);
    DecisionOption { label: js::truncate(label, 200).into(), consequence: option["consequence"].as_str().map(|text| js::truncate(text, 2_000).into()), id }
}

// Arguments

/// A list of texts, also as one text with a line or a comma between them.
fn list(args: &Args, key: &str) -> Result<Option<Vec<String>>> {
    let texts: Vec<String> = match args.get(key) {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(text)) => text.split(['\n', ',']).map(|line| js::trim(&re!(r"^\s*(?:[-*]|\d+[.)])\s*").replace(line, "")).to_string()).collect(),
        Some(Value::Array(texts)) => texts.iter().filter_map(Value::as_str).map(|text| js::trim(text).to_string()).collect(),
        Some(_) => bail!("{key} must be a list of strings"),
    };
    Ok(Some(texts.into_iter().filter(|text| !text.is_empty()).collect()))
}

fn one_of<T>(args: &Args, key: &str, allowed: &[&str], parse: fn(&str) -> Option<T>) -> Result<Option<T>> {
    let Some(given) = text(args, key) else { return Ok(None) };
    match parse(given).filter(|_| allowed.contains(&given)) {
        Some(value) => Ok(Some(value)),
        None => bail!("{key} must be one of: {}", allowed.join(", ")),
    }
}

/// A number, also as a text.
fn number(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| js::trim(value.as_str()?).parse().ok()).filter(|number| number.is_finite())
}

#[cfg(test)]
mod tests;
