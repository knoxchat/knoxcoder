// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Department of one workspace: its records and rules ([`Office`]) and the trees, memory and recipes that it works with.
//!
//! The running half gives the ports and drives the seats. What needs only records takes the [`Office`].

use crate::chart::{ChartEnv, OrgChart, StaffedSeat};
use crate::hooks::HookSource;
use crate::landing::revert::OnCall;
use crate::memory::OrgMemory;
use crate::ownership::OwnershipMap;
use crate::ports::{OrgLander, OrgVerifier};
use crate::queue::QueueOptions;
use crate::recipes::OrgRecipes;
use crate::rounds::Rounds;
use crate::store::{By, OrgStore};
use crate::trees::TicketTrees;
use crate::types::*;
use crate::workflow::{OrgActor, Step, WorkflowEnv, transition_ticket};
use anyhow::{Context, Result, bail};
use knox_util::js;
use knox_util::log::Logger;
use parking_lot::Mutex;
use std::collections::{BTreeMap, HashMap};
use std::ops::Deref;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Weak};
use tokio::sync::OwnedMutexGuard;

pub(crate) const LOG: Logger = Logger("org");

/// A memo from one seat to another.
#[derive(Clone, Debug)]
pub struct NewMemo<'a> {
    pub from: &'a str,
    pub to: &'a str,
    pub subject: String,
    pub body: String,
    pub links: &'a [String],
}

/// A ticket for the backlog that code files from what a seat proposed.
#[derive(Clone, Debug)]
pub struct NewTicket<'a> {
    pub kind: TicketType,
    pub title: &'a str,
    pub description: &'a str,
    pub acceptance: &'a [String],
    pub scope: &'a [String],
    pub risk: RiskLevel,
    pub reporter: &'a str,
    pub repo: Option<String>,
}

/// Criteria that nobody has met yet.
pub(crate) fn open_criteria<'a>(texts: impl IntoIterator<Item = &'a String>) -> Vec<AcceptanceCriterion> {
    let criterion = |(text, n): (&String, i64)| AcceptanceCriterion { id: format!("ac-{n}"), text: js::truncate(text, 500).into(), met: false, evidence: None };
    texts.into_iter().zip(1..).map(criterion).collect()
}

/// A yes-or-no question to the CEO, and what code does on a yes.
#[derive(Clone, Debug)]
pub struct Proposal<'a> {
    pub from: &'a str,
    pub question: String,
    /// What a yes says and means.
    pub approve: (String, Option<String>),
    /// What a no says and means.
    pub decline: (&'a str, Option<&'a str>),
    /// Whether to say yes, when `from` has an opinion.
    pub advice: Option<bool>,
    /// The tickets that wait for the answer.
    pub blocking: Vec<String>,
    pub effect: DecisionEffect,
}

/// The store, the chart and who owns what (`BoardContext`). A copy shares all of them.
#[derive(Clone)]
pub struct Office {
    pub store: Arc<OrgStore>,
    pub chart: Arc<OrgChart>,
    pub env: Arc<ChartEnv>,
}

impl Office {
    pub fn new(store: Arc<OrgStore>, chart: OrgChart, ownership: OwnershipMap) -> Self {
        let env = Arc::new(ChartEnv::new(&chart, ownership));
        Self { store, chart: Arc::new(chart), env }
    }

    /// The seat with its role, for a step of the workflow.
    pub fn actor(&self, seat: &str) -> Result<OrgActor> {
        Ok(OrgActor::seat(seat, self.chart.staffed_seat(seat)?.role()))
    }

    /// The first agent with this role.
    pub fn first_with_role(&self, role: OrgRole) -> Option<&StaffedSeat> {
        self.chart.seats_with_role(role).next()
    }

    /// Takes a step for a reason that the log keeps.
    pub fn step(&self, ticket: &str, to: TicketState, actor: &OrgActor, reason: &str) -> Result<Ticket> {
        transition_ticket(&self.store, &*self.env, &Step { reason: Some(js::truncate(reason, 1_000)), ..Step::new(ticket, to, actor) })
    }

    /// Takes a step that needs no words in the log.
    pub fn advance(&self, ticket: &str, to: TicketState, actor: &OrgActor) -> Result<Ticket> {
        transition_ticket(&self.store, &*self.env, &Step::new(ticket, to, actor))
    }

    pub fn ticket(&self, id: &str) -> Result<Ticket> {
        self.store.get(id)?.with_context(|| format!("no ticket {id}"))
    }

    /// The ticket, which must be in one of `states` (`mustTicket`).
    pub fn ticket_in(&self, id: &str, states: &[TicketState]) -> Result<Ticket> {
        let ticket = self.ticket(id)?;
        if !states.contains(&ticket.state) {
            let expected: Vec<&str> = states.iter().map(|state| state.as_str()).collect();
            bail!("{id} is {}, expected {}", ticket.state, expected.join(" | "));
        }
        Ok(ticket)
    }

    /// Writes a memo, and cuts what is too long.
    pub fn send(&self, memo: NewMemo, reason: &str) -> Result<Memo> {
        let NewMemo { from, to, subject, body, links } = memo;
        let memo = Memo {
            schema_version: SCHEMA_VERSION,
            id: self.store.next_id(RowKind::Memo)?,
            from: from.into(),
            to: MemoTo::seat(to),
            subject: js::truncate(&subject, 200).into(),
            body: js::truncate(&body, 16_000).into(),
            links: links.iter().take(50).cloned().collect(),
            created_at: self.store.now(),
        };
        self.store.put(&memo, By::because(from, reason))
    }

    /// Files a ticket that waits for a manager, outside of every epic, and cuts what is too long. Only the CEO and the managers set a higher
    /// priority.
    pub fn file_backlog(&self, ticket: NewTicket, reason: &str) -> Result<Ticket> {
        let NewTicket { kind, title, description, acceptance, scope, risk, reporter, repo } = ticket;
        let now = self.store.now();
        let row = Ticket {
            schema_version: SCHEMA_VERSION,
            id: self.store.next_id(RowKind::Ticket)?,
            epic_id: None,
            kind,
            title: js::truncate(title, 200).into(),
            description: js::truncate(description, 16_000).into(),
            acceptance: open_criteria(acceptance.iter().take(10)),
            scope: scope.iter().take(20).cloned().collect(),
            priority: Priority::P2,
            risk,
            estimate: None,
            state: TicketState::Triaged,
            reporter: reporter.into(),
            assignee: None,
            deps: Vec::new(),
            blocked_by: None,
            repo,
            linked: None,
            created_at: now,
            updated_at: now,
        };
        self.store.put(&row, By::because(reporter, reason))
    }

    /// Files a question about an effect, and cuts what is too long.
    pub fn propose(&self, proposal: Proposal, reason: &str) -> Result<DecisionRequest> {
        let Proposal { from, question, approve, decline, advice, blocking, effect } = proposal;
        let option = |id: &str, label: &str, consequence: Option<&str>| {
            let consequence = consequence.map(|text| js::truncate(text, 2_000).to_string());
            DecisionOption { id: id.into(), label: label.into(), consequence }
        };
        let decision = DecisionRequest {
            schema_version: SCHEMA_VERSION,
            id: self.store.next_id(RowKind::Decision)?,
            from: from.into(),
            question: js::truncate(&question, 2_000).into(),
            options: vec![option("approve", &approve.0, approve.1.as_deref()), option("decline", decline.0, decline.1)],
            recommendation: advice.map(|yes| if yes { "approve" } else { "decline" }.into()),
            deadline: None,
            blocking,
            effect: Some(effect),
            state: DecisionState::Open,
            answer: None,
            created_at: self.store.now(),
        };
        self.store.put(&decision, By::because(from, reason))
    }

    /// The first agent with one of these roles, in this order.
    pub fn first_of(&self, roles: &[OrgRole]) -> Option<&StaffedSeat> {
        roles.iter().find_map(|role| self.first_with_role(*role))
    }

    /// Who reviews a change: the owner of its files, or an engineer when nobody owns them; never the author or the assignee.
    /// `None` when there is nobody, also when the only owner wrote it: a person decides then, and not somebody with less say.
    pub fn choose_reviewer(&self, ticket: &Ticket, change: &ChangeRequest) -> Result<Option<&StaffedSeat>> {
        let mut exclude = vec![change.author.as_str()];
        exclude.extend(ticket.assignee.as_deref());
        if ticket.risk == RiskLevel::L0
            && let Some(scout) = self.chart.pick_seat(&self.store, OrgRole::Scout, &exclude, &[])?
        {
            return Ok(Some(scout));
        }
        let paths: Vec<&str> = change.diffstat.keys().map(String::as_str).collect();
        let owners = self.env.owners_of(&paths);
        match owners.iter().find(|owner| !exclude.contains(&owner.as_str())) {
            Some(owner) => self.chart.staffed_seat(owner).map(Some),
            None if !owners.is_empty() => Ok(None),
            None => self.chart.pick_seat(&self.store, OrgRole::Engineer, &exclude, &[]),
        }
    }
}

/// What the Department reads and changes in one repo (ORG-141).
#[derive(Clone)]
pub struct RepoPorts {
    pub lander: Arc<dyn OrgLander>,
    pub verifier: Arc<dyn OrgVerifier>,
    pub trees: Arc<dyn TicketTrees>,
    pub workspace_dir: Option<PathBuf>,
}

/// The Department at work. The running half keeps its seats beside it.
#[derive(Clone)]
pub struct Department {
    pub office: Office,
    /// The repo of the workspace itself.
    pub primary: RepoPorts,
    /// The other repos by id.
    pub repos: BTreeMap<String, RepoPorts>,
    /// Without it, the seats get no section about the past.
    pub memory: Option<Arc<dyn OrgMemory>>,
    pub recipes: Option<Arc<dyn OrgRecipes>>,
    /// Without it, no round is kept.
    pub rounds: Option<Rounds>,
    pub hooks: Option<HookSource>,
    pub queue: QueueOptions,
    /// Without it, a tree that is red after a landing is only recorded.
    pub on_call: Option<Arc<dyn OnCall>>,
}

impl Deref for Department {
    type Target = Office;

    fn deref(&self) -> &Office {
        &self.office
    }
}

impl Department {
    /// One repo as the Department sees it; `None` is that of the workspace (`forRepo`).
    pub fn site<'a>(&'a self, repo: Option<&'a str>) -> Result<Site<'a>> {
        let ports = match repo {
            None => &self.primary,
            Some(id) => self.repos.get(id).with_context(|| format!("no repo {id} in this workspace"))?,
        };
        Ok(Site { department: self, repo, ports })
    }

    /// Every repo, that of the workspace first.
    pub fn sites(&self) -> impl Iterator<Item = Site<'_>> {
        let others = self.repos.iter().map(|(id, ports)| Site { department: self, repo: Some(id), ports });
        std::iter::once(Site { department: self, repo: None, ports: &self.primary }).chain(others)
    }
}

/// A repo with its own landings, journals, queue and lock.
#[derive(Clone, Copy)]
pub struct Site<'a> {
    pub department: &'a Department,
    pub repo: Option<&'a str>,
    pub ports: &'a RepoPorts,
}

impl Deref for Site<'_> {
    type Target = Department;

    fn deref(&self) -> &Department {
        self.department
    }
}

type Trees = HashMap<(PathBuf, Option<String>), Weak<tokio::sync::Mutex<()>>>;

impl Site<'_> {
    /// Waits until nobody else in this process writes to the tree of the user, so that landings and reverts never mix (ORG-111).
    /// It is free when the guard is dropped. Other windows are kept out by the [lease](crate::lease).
    pub async fn lock_tree(&self) -> OwnedMutexGuard<()> {
        static TREES: LazyLock<Mutex<Trees>> = LazyLock::new(Default::default);
        let tree = {
            let mut trees = TREES.lock();
            trees.retain(|_, tree| tree.strong_count() > 0);
            let place = trees.entry((self.store.info.path.clone(), self.repo.map(str::to_string))).or_default();
            place.upgrade().unwrap_or_else(|| {
                let tree = Arc::default();
                *place = Arc::downgrade(&tree);
                tree
            })
        };
        tree.lock_owned().await
    }
}
