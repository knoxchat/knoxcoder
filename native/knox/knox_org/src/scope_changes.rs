// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Requests for paths outside the scope of a ticket (`scopeChanges.ts`, ORG-065).
//!
//! No seat can write outside its scope, so it files a request and goes on inside. After the session the lead who owns the paths decides,
//! or else the Engineering Manager, and never who asked. Code applies the answer under rules that no model can change:
//! - approve: the scope gains the paths, and the risk is assessed again and never falls. When it would become L3, or another ticket at
//!   work holds such paths, it is a split instead;
//! - split: the paths become a ticket of their own;
//! - deny, or no answer: the scope stays as it is.

use crate::charter::OrgAction;
use crate::department::{LOG, Office};
use crate::memory::unique;
use crate::outputs::{OutputKind, ScopeAnswer, ScopeVerdict, SeatOutput};
use crate::overlap::scope_overlap;
use crate::ownership::path_matches;
use crate::risk::{RiskInput, assess};
use crate::session::{SeatRequest, SeatRunner, Section, Stopped};
use crate::store::By;
use crate::types::*;
use crate::workflow::OrgActor;
use anyhow::Result;
use indexmap::IndexMap;
use knox_util::js;
use std::collections::HashMap;

/// The most globs in a ticket.
const MAX_SCOPE: usize = 100;

/// Files a request. `None` when all paths are in the scope or were asked for already.
pub fn file(office: &Office, ticket: &Ticket, from: &str, paths: &[String], reason: &str) -> Result<Option<ScopeChange>> {
    let mut outside = unique(paths.iter().cloned());
    outside.retain(|path| !ticket.scope.iter().any(|glob| path_matches(path, glob)));
    outside.truncate(20);
    let open: Vec<ScopeChange> = office.store.in_states(&["open"])?;
    outside.retain(|path| !open.iter().any(|request| request.ticket_id == ticket.id && request.paths.contains(path)));
    if outside.is_empty() {
        return Ok(None);
    }
    let now = office.store.now();
    let request = ScopeChange {
        schema_version: SCHEMA_VERSION,
        id: office.store.next_id(RowKind::ScopeChange)?,
        ticket_id: ticket.id.clone(),
        from: from.into(),
        paths: outside,
        reason: js::truncate(reason, 4_000).into(),
        state: ScopeChangeState::Open,
        decided_by: None,
        note: None,
        split_ticket_id: None,
        created_at: now,
        updated_at: now,
    };
    office.store.put(&request, By::because(from, "scope change requested")).map(Some)
}

/// Who decides about paths; never who asks for them.
pub fn decider<'a>(office: &'a Office, paths: &[String], from: &str) -> Option<&'a str> {
    let may_decide = |id: &str| {
        let seat = office.chart.seat(id).filter(|seat| seat.seat.holder == Holder::Agent && seat.charter.can(OrgAction::ScopeApprove));
        seat.filter(|seat| seat.id() != from).map(|seat| seat.id())
    };
    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
    let owners = office.env.ownership().owners_of(&paths).owners;
    let owner = owners.iter().find_map(|owner| may_decide(&owner.seat));
    owner.or_else(|| office.chart.seats_with_role(OrgRole::EngineeringManager).find_map(|seat| may_decide(seat.id())))
}

/// What was decided about the open requests of a ticket.
#[derive(Clone, Debug, PartialEq)]
pub struct Resolution {
    pub approved: Vec<ScopeChange>,
    pub split: Vec<ScopeChange>,
    pub denied: Vec<ScopeChange>,
    /// With its new scope.
    pub ticket: Ticket,
    /// For the next session of the author; `None` when there was nothing to decide.
    pub section: Option<Section>,
}

fn decide(office: &Office, request: ScopeChange, state: ScopeChangeState, by: &str, note: Option<&str>, split: Option<String>) -> Result<ScopeChange> {
    let decided = ScopeChange {
        state,
        decided_by: Some(by.into()),
        note: note.map(|note| js::truncate(note, 4_000).into()),
        split_ticket_id: split,
        updated_at: office.store.now().max(request.updated_at),
        ..request
    };
    office.store.put(&decided, By::because(by, &format!("scope change {state}")))
}

fn split_off(office: &Office, ticket: &Ticket, request: &ScopeChange, by: &str) -> Result<Ticket> {
    let store = &office.store;
    let author: Vec<&str> = ticket.assignee.as_deref().into_iter().collect();
    let assignee = office.chart.pick_seat(store, OrgRole::Engineer, &author, &[])?.map(|seat| seat.id().to_string());
    let list = request.paths.join(", ");
    let paths: Vec<&str> = request.paths.iter().map(String::as_str).collect();
    let risk = assess(&RiskInput { text: &request.reason, paths: &paths, risky_paths: &office.chart.risky_paths, ..RiskInput::default() }).level;
    let now = store.now();
    let split = Ticket {
        schema_version: SCHEMA_VERSION,
        id: store.next_id(RowKind::Ticket)?,
        epic_id: ticket.epic_id.clone(),
        kind: if ticket.kind == TicketType::Bug { TicketType::Bug } else { TicketType::Chore },
        title: js::truncate(&format!("{list} (split from {})", ticket.id), 200).into(),
        description: js::truncate(
            &format!("Split from {} by scope change {}.\n\nWhy the paths are needed:\n{}", ticket.id, request.id, request.reason),
            16_000,
        )
        .into(),
        acceptance: vec![AcceptanceCriterion {
            id: "ac-1".into(),
            text: js::truncate(&format!("the change {} needed in {list} is made and tested", ticket.id), 500).into(),
            met: false,
            evidence: None,
        }],
        scope: request.paths.clone(),
        priority: ticket.priority,
        risk,
        estimate: Some(2),
        state: TicketState::Intake,
        reporter: by.into(),
        assignee: assignee.or_else(|| ticket.assignee.clone()),
        deps: Vec::new(),
        blocked_by: None,
        // 2.x left this out, so a ticket that was split off in another repo was worked on in the wrong one.
        repo: ticket.repo.clone(),
        linked: None,
        created_at: now,
        updated_at: now,
    };
    let split = store.put(&split, By::because(by, &format!("split from {} ({})", ticket.id, request.id)))?;
    let Some(manager) = office.first_of(&[OrgRole::EngineeringManager, OrgRole::ProductManager]) else { return Ok(split) };
    let actor = OrgActor::seat(manager.id(), manager.role());
    let triaged = office.step(&split.id, TicketState::Triaged, &actor, "intake → triaged")?;
    let next = if triaged.risk == RiskLevel::L3 { TicketState::NeedsDesign } else { TicketState::Ready };
    Ok(office.step(&split.id, next, &actor, &format!("triaged → {next}")).unwrap_or_else(|error| {
        LOG.info(format_args!("{}: split ticket stays triaged ({error:#})", split.id));
        triaged
    }))
}

/// What a seat answers about requests, by their id. A failed session answers nothing; one that was stopped is an error, because the
/// requests are still open then.
async fn ask(runner: &dyn SeatRunner, seat: &str, ticket: &Ticket, requests: &[ScopeChange]) -> Result<HashMap<String, ScopeVerdict>> {
    let task = format!(
        "Decide each scope-change request on {}: approve (extend the ticket's scope), split (file the work as its own ticket), or deny. Approve only paths the ticket genuinely needs. Finish with your decisions.",
        ticket.id
    );
    let section = |request: &ScopeChange| {
        let reason = if request.reason.is_empty() { "(no reason given)" } else { &request.reason };
        Section::new(format!("{} from {}: {}", request.id, request.from, request.paths.join(", ")), reason)
    };
    let request = SeatRequest {
        ticket: Some(ticket.clone()),
        epic_id: ticket.epic_id.clone(),
        sections: requests.iter().map(section).collect(),
        max_steps: Some(8),
        ..SeatRequest::new(seat, OutputKind::ScopeDecision, task)
    };
    match runner.run(request).await.map(|session| session.output) {
        Ok(SeatOutput::ScopeDecision(answers)) => return Ok(answers.decisions.into_iter().map(|verdict| (verdict.id.clone(), verdict)).collect()),
        Ok(_) => LOG.warn(format_args!("{}: the scope decision session gave another output", ticket.id)),
        Err(error) if error.is::<Stopped>() => return Err(error),
        Err(error) => LOG.warn(format_args!("{}: scope decision session failed ({error:#})", ticket.id)),
    }
    Ok(HashMap::new())
}

/// Decides and applies every open request of a ticket. Without a runner or a seat that may decide, the answer is no, so that the author
/// never waits for nobody.
pub async fn resolve(office: &Office, runner: Option<&dyn SeatRunner>, ticket_id: &str) -> Result<Resolution> {
    let store = &office.store;
    let mut open: Vec<ScopeChange> = store.in_states(&["open"])?;
    open.retain(|request| request.ticket_id == ticket_id);
    open.sort_by(|a, b| a.created_at.cmp(&b.created_at).then_with(|| compare_ids(&a.id, &b.id)));
    let mut resolved = Resolution { approved: Vec::new(), split: Vec::new(), denied: Vec::new(), ticket: office.ticket(ticket_id)?, section: None };
    if open.is_empty() {
        return Ok(resolved);
    }
    let mut by_seat: IndexMap<&str, Vec<ScopeChange>> = IndexMap::new();
    for request in open {
        match decider(office, &request.paths, &request.from) {
            Some(seat) => by_seat.entry(seat).or_default().push(request),
            None => {
                let by = office.first_with_role(OrgRole::HeadOfEngineering).map_or(CEO_SEAT_ID, |seat| seat.id());
                let note = Some("no seat can approve a scope change for these paths");
                resolved.denied.push(decide(office, request, ScopeChangeState::Denied, by, note, None)?);
            }
        }
    }
    let at_work = ["in_progress", "in_review", "changes_requested", "approved", "qa", "queued", "landing"];
    let mut others: Vec<Ticket> = store.in_states(&at_work)?;
    others.retain(|other| other.id != ticket_id);
    for (seat, requests) in by_seat {
        let mut answers = match runner {
            Some(runner) => ask(runner, seat, &resolved.ticket, &requests).await?,
            None => HashMap::new(),
        };
        for request in requests {
            let Some(answer) = answers.remove(&request.id) else {
                let note = Some("no decision was given; the scope stays as it is");
                resolved.denied.push(decide(office, request, ScopeChangeState::Denied, seat, note, None)?);
                continue;
            };
            let because = |why: String| Some(answer.note.iter().chain([&why]).map(String::as_str).collect::<Vec<_>>().join("; "));
            let ticket = &resolved.ticket;
            let note = match answer.decision {
                ScopeAnswer::Deny => {
                    let note = answer.note.as_deref().unwrap_or("no decision was given; the scope stays as it is");
                    resolved.denied.push(decide(office, request, ScopeChangeState::Denied, seat, Some(note), None)?);
                    continue;
                }
                ScopeAnswer::Split => answer.note.clone(),
                ScopeAnswer::Approve => {
                    let scope: Vec<String> = ticket.scope.iter().chain(&request.paths).cloned().collect();
                    let paths: Vec<&str> = scope.iter().map(String::as_str).collect();
                    let risk = assess(&RiskInput { paths: &paths, risky_paths: &office.chart.risky_paths, ..RiskInput::default() }).level.max(ticket.risk);
                    if risk == RiskLevel::L3 && ticket.risk != RiskLevel::L3 {
                        because(format!("approving would make {ticket_id} L3, so the paths get their own ticket"))
                    } else if let Some(other) = others.iter().find(|other| scope_overlap(&request.paths, &other.scope).is_some()) {
                        because(format!("{} is working on overlapping paths, so the paths get their own ticket", other.id))
                    } else if scope.len() > MAX_SCOPE {
                        // 2.x cut the scope here, and told the author that the paths were in it.
                        because(format!("{ticket_id} cannot hold more than {MAX_SCOPE} paths, so the paths get their own ticket"))
                    } else {
                        let reason = format!("scope extended by {}: {}", request.id, request.paths.join(", "));
                        let extended = Ticket { scope, risk, updated_at: store.now().max(ticket.updated_at), ..ticket.clone() };
                        resolved.ticket = store.put(&extended, By::because(seat, &reason))?;
                        resolved.approved.push(decide(office, request, ScopeChangeState::Approved, seat, answer.note.as_deref(), None)?);
                        continue;
                    }
                }
            };
            let split = split_off(office, ticket, &request, seat)?;
            resolved.split.push(decide(office, request, ScopeChangeState::Split, seat, note.as_deref(), Some(split.id))?);
        }
    }
    resolved.section = Some(section(&resolved));
    Ok(resolved)
}

/// Tells the author what was decided.
fn section(resolved: &Resolution) -> Section {
    let line = |request: &ScopeChange, what: String| {
        let by = request.decided_by.as_deref().unwrap_or_default();
        let note = request.note.as_ref().filter(|note| !note.is_empty()).map(|note| format!(" {note}")).unwrap_or_default();
        format!("- {} {}{note}", request.id, what.replace("{by}", by))
    };
    let approved = |request: &ScopeChange| line(request, format!("approved by {{by}}: you may now edit {}.", request.paths.join(", ")));
    let split = |request: &ScopeChange| {
        let (ticket, paths) = (request.split_ticket_id.as_deref().unwrap_or_default(), request.paths.join(", "));
        line(request, format!("split into {ticket} by {{by}}: do not edit {paths}; finish {} without them.", request.ticket_id))
    };
    let denied = |request: &ScopeChange| line(request, "denied by {by}: stay inside the scope.".into());
    let lines = resolved.approved.iter().map(approved).chain(resolved.split.iter().map(split)).chain(resolved.denied.iter().map(denied));
    Section::new("Scope-change decisions", lines.collect::<Vec<_>>().join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chart::OrgPreset;
    use crate::outputs::ScopeAnswers;
    use crate::testing::{PM, Seats, TestStore, block_on, office_of, strings, ticket};

    const YAML: &str = r#"version: 1
teams:
  - { id: core, name: Core, lead: tl-core, owns: ["src/cli/**", "src/server/**"] }
riskyPaths: ["src/auth/**"]
seats:
  - { charter: head-of-engineering }
  - { charter: product-manager }
  - { charter: engineering-manager }
  - { id: tl-core, charter: tech-lead, team: core }
  - { id: engineer, charter: engineer, count: 2, team: core }
  - { charter: qa }
  - { charter: release }
"#;

    fn at_work(n: i64, scope: &str, seat: &str) -> Ticket {
        Ticket { state: TicketState::InProgress, scope: strings(&[scope]), assignee: Some(seat.into()), estimate: Some(2), ..ticket(n) }
    }

    fn setup() -> (TestStore, Office) {
        let store = TestStore::new();
        let office = office_of(&store, OrgPreset::Standard, YAML);
        store.put(&at_work(1, "src/cli/**", "engineer-1"), PM).unwrap();
        (store, office)
    }

    fn ask_for(office: &Office, paths: &[&str]) -> Option<ScopeChange> {
        file(office, &office.ticket("KX-1").unwrap(), "engineer-1", &strings(paths), "flag parsing").unwrap()
    }

    fn answers(verdicts: &[(&str, ScopeAnswer, Option<&str>)]) -> Seats {
        let verdict =
            |(id, decision, note): &(&str, ScopeAnswer, Option<&str>)| ScopeVerdict { id: id.to_string(), decision: *decision, note: note.map(str::to_string) };
        Seats::answering([SeatOutput::ScopeDecision(ScopeAnswers { decisions: verdicts.iter().map(verdict).collect() })])
    }

    fn decide_all(office: &Office, seats: &Seats) -> Resolution {
        block_on(resolve(office, Some(seats), "KX-1")).unwrap()
    }

    #[test]
    fn a_path_is_asked_for_once() {
        let (_store, office) = setup();
        assert_eq!(ask_for(&office, &["src/cli/a.ts"]), None);
        let request = ask_for(&office, &["src/cli/a.ts", "src/server/flags.ts"]).unwrap();
        assert_eq!((request.id.as_str(), request.paths, request.state), ("SC-1", strings(&["src/server/flags.ts"]), ScopeChangeState::Open));
        assert_eq!(ask_for(&office, &["src/server/flags.ts"]), None);
    }

    #[test]
    fn the_lead_of_the_paths_decides_and_never_who_asks() {
        let (_store, office) = setup();
        for (path, from, expected) in [
            ("src/server/x.ts", "engineer-1", "tl-core"),
            ("docs/x.md", "engineer-1", "engineering-manager"),
            ("src/server/x.ts", "tl-core", "engineering-manager"),
        ] {
            assert_eq!(decider(&office, &strings(&[path]), from), Some(expected), "{path} for {from}");
        }
    }

    #[test]
    fn an_approval_extends_the_scope() {
        let (store, office) = setup();
        ask_for(&office, &["src/server/flags.ts"]);
        let seats = answers(&[("SC-1", ScopeAnswer::Approve, None)]);
        let resolved = decide_all(&office, &seats);
        assert_eq!(
            seats.asked.lock().iter().map(|asked| (asked.seat.clone(), asked.output)).collect::<Vec<_>>(),
            [("tl-core".into(), OutputKind::ScopeDecision)]
        );
        assert_eq!(resolved.ticket.scope, ["src/cli/**", "src/server/flags.ts"]);
        assert_eq!(office.ticket("KX-1").unwrap(), resolved.ticket);
        assert_eq!(resolved.section.unwrap().body, "- SC-1 approved by tl-core: you may now edit src/server/flags.ts.");
        let request = store.get::<ScopeChange>("SC-1").unwrap().unwrap();
        assert_eq!((request.state, request.decided_by.as_deref()), (ScopeChangeState::Approved, Some("tl-core")));
    }

    #[test]
    fn risky_paths_become_a_ticket_of_their_own() {
        let (_store, office) = setup();
        ask_for(&office, &["src/auth/session.ts"]);
        let resolved = decide_all(&office, &answers(&[("SC-1", ScopeAnswer::Approve, Some("ok"))]));
        assert!(resolved.approved.is_empty());
        let [request] = &resolved.split[..] else { panic!("one split") };
        assert_eq!(request.note.as_deref(), Some("ok; approving would make KX-1 L3, so the paths get their own ticket"));
        let split = office.ticket(request.split_ticket_id.as_ref().unwrap()).unwrap();
        assert_eq!((split.scope, split.risk, split.state), (strings(&["src/auth/session.ts"]), RiskLevel::L3, TicketState::NeedsDesign));
        assert_eq!((split.reporter.as_str(), split.assignee.as_deref()), ("engineering-manager", Some("engineer-2")));
        assert_eq!(office.ticket("KX-1").unwrap().scope, ["src/cli/**"]);
    }

    #[test]
    fn paths_that_another_ticket_holds_are_split_off() {
        let (store, office) = setup();
        store.put(&at_work(9, "src/server/**", "engineer-2"), PM).unwrap();
        ask_for(&office, &["src/server/flags.ts"]);
        let resolved = decide_all(&office, &answers(&[("SC-1", ScopeAnswer::Approve, None)]));
        assert!(resolved.split[0].note.as_ref().unwrap().starts_with("KX-9 is working on overlapping paths"));
        assert_eq!(office.ticket(resolved.split[0].split_ticket_id.as_ref().unwrap()).unwrap().state, TicketState::Ready);
    }

    #[test]
    fn a_full_scope_takes_no_more_paths() {
        let (store, office) = setup();
        let scope = (0..MAX_SCOPE).map(|n| format!("src/cli/{n}.ts")).collect();
        store.put(&Ticket { scope, ..office.ticket("KX-1").unwrap() }, PM).unwrap();
        ask_for(&office, &["src/server/flags.ts"]);
        let resolved = decide_all(&office, &answers(&[("SC-1", ScopeAnswer::Approve, None)]));
        assert_eq!((resolved.approved.len(), resolved.split.len()), (0, 1));
    }

    #[test]
    fn without_a_clear_yes_the_scope_stays() {
        let (_store, office) = setup();
        let nothing = "no decision was given; the scope stays as it is";
        let denied = |resolved: Resolution| {
            let of = |request: ScopeChange| (request.id, request.note.unwrap());
            resolved.denied.into_iter().map(of).collect::<Vec<_>>()
        };
        ask_for(&office, &["src/server/a.ts"]);
        ask_for(&office, &["src/server/b.ts"]);
        let answer = answers(&[("SC-1", ScopeAnswer::Deny, Some("not this ticket"))]);
        assert_eq!(denied(decide_all(&office, &answer)), [("SC-1".into(), "not this ticket".into()), ("SC-2".into(), nothing.to_string())]);
        // The session fails.
        ask_for(&office, &["src/server/c.ts"]);
        assert_eq!(denied(decide_all(&office, &Seats::default())), [("SC-3".to_string(), nothing.to_string())]);
        // There is nobody to ask.
        ask_for(&office, &["src/server/d.ts"]);
        assert_eq!(denied(block_on(resolve(&office, None, "KX-1")).unwrap()), [("SC-4".to_string(), nothing.to_string())]);
        // The answer is about another request.
        ask_for(&office, &["src/server/e.ts"]);
        assert_eq!(denied(decide_all(&office, &answers(&[("SC-7", ScopeAnswer::Approve, None)]))), [("SC-5".to_string(), nothing.to_string())]);
        assert_eq!(office.ticket("KX-1").unwrap().scope, ["src/cli/**"]);
    }
}
