// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Interfaces first (`contracts.ts`, ORG-064). When an approved design of an epic names interfaces, a `contract` ticket lands stubs of
//! them, and the tickets of the epic that have not started wait for it; then they can all start at once.
//!
//! Code decides the design, the paths and who waits. The architect only writes the stubs, in the scope of that ticket, and they go
//! through review, tests and the queue like any other change.

use crate::department::{LOG, Office};
use crate::risk::{RiskInput, assess};
use crate::store::By;
use crate::types::*;
use crate::workflow::OrgActor;
use anyhow::Result;
use knox_util::js;
use std::collections::BTreeSet;

/// The files that the interfaces of a design name: the path at the start of each entry. An entry with only a signature names none.
pub fn contract_paths(rfc: &Rfc) -> Vec<String> {
    let path_in = |entry: &String| {
        let path = re!(r"^\s*`?([A-Za-z0-9_.\-/]+\.[A-Za-z0-9]+)`?(?:$|[\s:(])").captures(entry)?.get(1)?.as_str().to_string();
        is_scope_path(&path).then_some(path)
    };
    // The paths are ASCII, so this is the order of JavaScript.
    rfc.interfaces.iter().flatten().filter_map(path_in).collect::<BTreeSet<_>>().into_iter().collect()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Contract {
    pub ticket: Ticket,
    /// The tickets that wait for it since now.
    pub dependents: Vec<String>,
    pub existed: bool,
}

/// Why there is no contract ticket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoContract(pub String);

fn new_ticket(office: &Office, rfc: &Rfc, paths: Vec<String>, epic: &[Ticket], reporter: &str, marker: &str) -> Result<Ticket> {
    let store = &office.store;
    let id = &rfc.id;
    let assignee = match office.first_with_role(OrgRole::Architect) {
        Some(architect) => Some(architect),
        None => office.chart.pick_seat(store, OrgRole::Engineer, &[], &[])?,
    };
    let of_paths =
        assess(&RiskInput { paths: &paths.iter().map(String::as_str).collect::<Vec<_>>(), risky_paths: &office.chart.risky_paths, ..RiskInput::default() });
    let interfaces: Vec<String> = rfc.interfaces.iter().flatten().take(48).map(|interface| format!("- {interface}")).collect();
    let description = format!(
        "{marker} Land the interfaces of {id} as stubs (types, signatures, TODO bodies) so dependent tickets can start in parallel.\n\n{}",
        interfaces.join("\n")
    );
    let mut criteria: Vec<String> = paths.iter().map(|path| js::truncate(&format!("{path} declares the interfaces {id} lists for it"), 500).into()).collect();
    criteria.push("the tree builds and verifies with the stubs in place".into());
    let criterion = |(n, text): (usize, String)| AcceptanceCriterion { id: format!("ac-{}", n + 1), text, met: false, evidence: None };
    let now = store.now();
    Ok(Ticket {
        schema_version: SCHEMA_VERSION,
        id: store.next_id(RowKind::Ticket)?,
        epic_id: rfc.epic_id.clone(),
        kind: TicketType::Contract,
        title: js::truncate(&format!("Interface stubs: {}", rfc.title), 200).into(),
        description: js::truncate(&description, 16_000).into(),
        acceptance: criteria.into_iter().enumerate().map(criterion).collect(),
        // It must not wait behind the tickets that wait for it.
        priority: epic.iter().map(|ticket| ticket.priority).min().unwrap_or(Priority::P2).min(Priority::P2),
        // That of the design, and never less than that of the paths.
        risk: RiskLevel::L1.max(rfc.risk).max(of_paths.level),
        estimate: Some(if paths.len() > 4 { 3 } else { 2 }),
        scope: paths,
        state: TicketState::Intake,
        reporter: reporter.into(),
        assignee: assignee.map(|seat| seat.id().into()),
        deps: Vec::new(),
        blocked_by: None,
        // Where the ticket is that the design is about (ORG-141).
        repo: epic.iter().find(|ticket| Some(&ticket.id) == rfc.ticket_id.as_ref()).and_then(|ticket| ticket.repo.clone()),
        linked: None,
        created_at: now,
        updated_at: now,
    })
}

/// Files the contract ticket of an approved design, or finds it, and makes the tickets of the epic wait that have not started. A second
/// call changes nothing.
pub fn file_contract_ticket(office: &Office, rfc: &Rfc) -> Result<Result<Contract, NoContract>> {
    let store = &office.store;
    let none = |why: String| Ok(Err(NoContract(why)));
    if rfc.epic_id.is_none() {
        return none(format!("{} belongs to no epic", rfc.id));
    }
    if !rfc.is_approved_for(rfc.risk, &*office.env) {
        return none(format!("{} is not approved", rfc.id));
    }
    let mut paths = contract_paths(rfc);
    if paths.is_empty() {
        return none(format!("{} names no interface files", rfc.id));
    }
    let mut epic = store.all::<Ticket>()?;
    epic.retain(|ticket| ticket.epic_id == rfc.epic_id);
    let marker = format!("Contract for {}.", rfc.id);
    let contracts = || epic.iter().filter(|ticket| ticket.kind == TicketType::Contract);
    let mut contract = contracts().find(|ticket| ticket.description.starts_with(&marker)).cloned();
    if contract.is_none() {
        // Two designs that name the same file share the stubs of it.
        let others: Vec<&Ticket> = contracts().filter(|ticket| ticket.state != TicketState::Cancelled).collect();
        let rest: Vec<String> = paths.iter().filter(|path| !others.iter().any(|other| other.scope.contains(path))).cloned().collect();
        if rest.is_empty() {
            contract = others.into_iter().find(|other| paths.iter().any(|path| other.scope.contains(path))).cloned();
        } else {
            paths = rest;
        }
    }
    let Some(manager) = office.first_of(&[OrgRole::EngineeringManager, OrgRole::ProductManager, OrgRole::HeadOfEngineering]) else {
        return none("no manager seat to file the contract ticket".into());
    };
    let existed = contract.is_some();
    let ticket = match contract {
        Some(contract) => contract,
        None => {
            let ticket = new_ticket(office, rfc, paths, &epic, manager.id(), &marker)?;
            let actor = OrgActor::seat(manager.id(), manager.role());
            store.put(&ticket, By::because(manager.id(), &format!("contract for {}", rfc.id)))?;
            let triaged = office.step(&ticket.id, TicketState::Triaged, &actor, "intake → triaged")?;
            office.step(&ticket.id, TicketState::Ready, &actor, &format!("interfaces of {} first", rfc.id)).unwrap_or_else(|error| {
                LOG.info(format_args!("{}: contract ticket not ready ({error:#})", ticket.id));
                triaged
            })
        }
    };
    let mut dependents = Vec::new();
    for waiting in epic {
        use TicketState::*;
        let has_not_started = matches!(waiting.state, Intake | Triaged | NeedsDesign | DesignReview | Ready | Blocked);
        if waiting.id == ticket.id || waiting.kind == TicketType::Contract || !has_not_started || waiting.deps.contains(&ticket.id) {
            continue;
        }
        let mut waiting = Ticket { updated_at: store.now().max(waiting.updated_at), ..waiting };
        waiting.deps.push(ticket.id.clone());
        waiting.deps.truncate(50);
        store.put(&waiting, By::because(manager.id(), &format!("waits for the interface stubs in {}", ticket.id)))?;
        dependents.push(waiting.id);
    }
    dependents.sort_by(|a, b| compare_ids(a, b));
    Ok(Ok(Contract { ticket, dependents, existed }))
}

/// The contract tickets of every approved design of an epic that names interfaces.
pub fn file_epic_contracts(office: &Office, epic_id: &str) -> Result<Vec<Result<Contract, NoContract>>> {
    let mut designs = office.store.in_states::<Rfc>(&["approved"])?;
    designs.retain(|rfc| rfc.epic_id.as_deref() == Some(epic_id) && rfc.interfaces.as_ref().is_some_and(|interfaces| !interfaces.is_empty()));
    designs.sort_by(|a, b| a.created_at.cmp(&b.created_at).then_with(|| compare_ids(&a.id, &b.id)));
    designs.iter().map(|rfc| file_contract_ticket(office, rfc)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::{NoEffects, apply_ceo_action};
    use crate::chart::OrgPreset;
    use crate::testing::{PM, T, TestStore, block_on, epic, office, rfc, strings, ticket};
    use knox_types::protocol::org::OrgCeoAction;

    fn setup() -> (TestStore, Office) {
        let store = TestStore::new();
        let office = office(&store, OrgPreset::Standard);
        store.put(&epic(1), PM).unwrap();
        (store, office)
    }

    fn design(risk: RiskLevel, approved_by: &str) -> Rfc {
        let interfaces = [
            "src/plugins/host.ts: export interface PluginHost { register(p: Plugin): void }",
            "`src/plugins/types.ts` export type Plugin = { name: string }",
            "export function unrelatedSignature(): void",
        ];
        Rfc { risk, interfaces: Some(strings(&interfaces)), approvals: vec![Approval { seat: approved_by.into(), at: T }], ..rfc(1) }
    }

    fn in_epic(n: i64, state: TicketState) -> Ticket {
        let scope = vec![format!("src/plugins/p{n}/**")];
        Ticket { epic_id: Some("EP-1".into()), scope, state, priority: Priority::P1, estimate: Some(2), assignee: Some("engineer-1".into()), ..ticket(n) }
    }

    #[test]
    fn a_path_begins_the_entry() {
        assert_eq!(contract_paths(&design(RiskLevel::L2, "architect")), ["src/plugins/host.ts", "src/plugins/types.ts"]);
        let of = |entries: &[&str]| contract_paths(&Rfc { interfaces: Some(strings(entries)), ..rfc(1) });
        assert_eq!(of(&["../escape.ts: x", "/abs/x.ts: y", "types.d.ts: z"]), ["types.d.ts"]);
        assert!(contract_paths(&rfc(1)).is_empty());
    }

    #[test]
    fn only_an_approved_design_with_files_has_a_contract() {
        let (_store, office) = setup();
        let why = |rfc: Rfc| file_contract_ticket(&office, &rfc).unwrap().unwrap_err().0;
        assert_eq!(why(design(RiskLevel::L2, "head-of-engineering")), "RFC-1 is not approved");
        assert_eq!(why(Rfc { epic_id: None, ..design(RiskLevel::L2, "architect") }), "RFC-1 belongs to no epic");
        let signature = Some(strings(&["export type X = 1"]));
        assert_eq!(why(Rfc { interfaces: signature, ..design(RiskLevel::L2, "architect") }), "RFC-1 names no interface files");
    }

    #[test]
    fn tickets_that_have_not_started_wait_for_the_stubs() {
        let (store, office) = setup();
        for ticket in [in_epic(1, TicketState::Ready), in_epic(2, TicketState::Triaged), in_epic(3, TicketState::InProgress)] {
            store.put(&ticket, PM).unwrap();
        }
        store.put(&Ticket { epic_id: None, ..in_epic(4, TicketState::Ready) }, PM).unwrap();
        let rfc = design(RiskLevel::L2, "architect");
        let contract = file_contract_ticket(&office, &rfc).unwrap().unwrap();
        let ticket = &contract.ticket;
        assert_eq!(
            (ticket.id.as_str(), ticket.kind, ticket.state, ticket.assignee.as_deref()),
            ("KX-5", TicketType::Contract, TicketState::Ready, Some("architect"))
        );
        assert_eq!((ticket.priority, ticket.risk, &ticket.scope), (Priority::P1, RiskLevel::L2, &strings(&["src/plugins/host.ts", "src/plugins/types.ts"])));
        let criteria: Vec<&str> = ticket.acceptance.iter().map(|criterion| criterion.text.as_str()).collect();
        let expected = [
            "src/plugins/host.ts declares the interfaces RFC-1 lists for it",
            "src/plugins/types.ts declares the interfaces RFC-1 lists for it",
            "the tree builds and verifies with the stubs in place",
        ];
        assert_eq!(criteria, expected);
        assert_eq!((contract.dependents, contract.existed), (strings(&["KX-1", "KX-2"]), false));
        assert_eq!([1, 2, 3, 4].map(|n| office.ticket(&format!("KX-{n}")).unwrap().deps.len()), [1, 1, 0, 0]);
        let again = file_contract_ticket(&office, &rfc).unwrap().unwrap();
        assert_eq!((again.ticket.id.as_str(), again.dependents.len(), again.existed), ("KX-5", 0, true));
        // Another design of the same files shares the stubs.
        let other = file_contract_ticket(&office, &Rfc { id: "RFC-2".into(), ..rfc }).unwrap().unwrap();
        assert_eq!((other.ticket.id.as_str(), other.existed), ("KX-5", true));
    }

    #[test]
    fn the_architect_writes_only_stubs_and_the_others_start_after_them() {
        let (store, office) = setup();
        store.put(&in_epic(1, TicketState::Ready), PM).unwrap();
        store.put(&design(RiskLevel::L2, "architect"), PM).unwrap();
        let contract = file_epic_contracts(&office, "EP-1").unwrap().remove(0).unwrap().ticket;
        let architect = office.actor("architect").unwrap();
        let start = |id: &str, actor: &OrgActor| office.step(id, TicketState::InProgress, actor, "start");
        assert!(start("KX-1", &architect).is_err());
        let refused = start("KX-1", &office.actor("engineer-1").unwrap()).unwrap_err();
        assert!(refused.to_string().contains("waiting on KX-2"), "{refused}");
        assert_eq!(start(&contract.id, &architect).unwrap().state, TicketState::InProgress);
    }

    #[test]
    fn the_approval_that_completes_a_design_files_its_contract() {
        let (store, office) = setup();
        store.put(&Ticket { risk: RiskLevel::L3, ..in_epic(1, TicketState::NeedsDesign) }, PM).unwrap();
        store.put(&design(RiskLevel::L3, "architect"), PM).unwrap();
        assert_eq!(file_epic_contracts(&office, "EP-1").unwrap(), [Err(NoContract("RFC-1 is not approved".into()))]);
        let approved = block_on(apply_ceo_action(&office, &NoEffects, OrgCeoAction::ApproveRfc { id: "RFC-1".into() }));
        assert_eq!((approved.error, approved.changed), (None, strings(&["RFC-1", "KX-2", "KX-1"])));
        let contract = office.ticket("KX-2").unwrap();
        assert_eq!((contract.kind, contract.risk, contract.state), (TicketType::Contract, RiskLevel::L3, TicketState::Ready));
        assert_eq!(office.ticket("KX-1").unwrap().deps, ["KX-2"]);
    }
}
