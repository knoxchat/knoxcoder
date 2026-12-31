// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the tests of this crate share: a store in an empty `~/.knoxcoder` of the thread, and plain rows.

mod memory;
pub mod model;
pub mod project;
pub mod replay;

pub use memory::{Files, MemoryTrees, UserTree};

use crate::changes::NewHead;
use crate::chart::{BuildOptions, OrgChart, OrgPreset};
use crate::charter::CharterSet;
use crate::crew::Crew;
use crate::department::{Department, Office, RepoPorts};
use crate::memory::{ClosedMemory, MemoryHit, NewMemory, OrgMemory};
use crate::outputs::SeatOutput;
use crate::ownership::OwnershipMap;
use crate::queue::{Land, QueueOptions};
use crate::scorecard::Move;
use crate::session::{SeatRequest, SeatRunner, SeatSession};
use crate::store::{By, MIGRATIONS, OrgStore};
use crate::trees::TicketTree;
use crate::types::*;
use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use futures::future::join_all;
use indexmap::IndexMap;
use knox_types::CancellationToken;
use knox_util::crypto;
use knox_util::testing::GlobalDir;
use parking_lot::Mutex;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::ops::Deref;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

pub const T: i64 = 1_764_000_000_000;
pub const WORKSPACE: &str = "/tmp/knox-fixture/project";
pub const PM: By = By { actor: "product-manager-1", reason: None };

/// A store whose clock starts at [`T`] and moves one millisecond with each reading.
pub struct TestStore {
    store: Arc<OrgStore>,
    pub clock: Arc<AtomicI64>,
    _global: GlobalDir,
}

impl TestStore {
    pub fn new() -> Self {
        let global = GlobalDir::new();
        let clock = Arc::new(AtomicI64::new(T));
        Self { store: open(&clock), clock, _global: global }
    }

    /// Closes the store and opens it again.
    pub fn reopen(&mut self) {
        self.store.close();
        self.store = open(&self.clock);
    }

    pub fn shared(&self) -> Arc<OrgStore> {
        Arc::clone(&self.store)
    }
}

impl Deref for TestStore {
    type Target = OrgStore;

    fn deref(&self) -> &OrgStore {
        &self.store
    }
}

pub fn open(clock: &Arc<AtomicI64>) -> Arc<OrgStore> {
    open_at(WORKSPACE, clock)
}

fn open_at(workspace: &str, clock: &Arc<AtomicI64>) -> Arc<OrgStore> {
    let clock = Arc::clone(clock);
    let now = Box::new(move || clock.fetch_add(1, Ordering::Relaxed) + 1);
    Arc::new(OrgStore::open_with(workspace, now, MIGRATIONS).unwrap())
}

/// The store of a workspace in the `~/.knoxcoder` that this thread has now.
pub fn store_of(workspace: &std::path::Path) -> Arc<OrgStore> {
    open_at(&workspace.to_string_lossy(), &Arc::new(AtomicI64::new(T)))
}

pub fn ticket(n: i64) -> Ticket {
    Ticket {
        schema_version: SCHEMA_VERSION,
        id: format!("KX-{n}"),
        epic_id: None,
        kind: TicketType::Feature,
        title: format!("Ticket {n}"),
        description: String::new(),
        acceptance: vec![AcceptanceCriterion { id: "ac-1".into(), text: "it works".into(), met: false, evidence: None }],
        scope: vec!["src/**".into()],
        priority: Priority::P2,
        risk: RiskLevel::L1,
        estimate: None,
        state: TicketState::Ready,
        reporter: "product-manager-1".into(),
        assignee: None,
        deps: Vec::new(),
        blocked_by: None,
        repo: None,
        linked: None,
        created_at: T,
        updated_at: T + n,
    }
}

pub fn epic(n: i64) -> Epic {
    Epic {
        schema_version: SCHEMA_VERSION,
        id: format!("EP-{n}"),
        title: format!("Epic {n}"),
        intent: "Make failures visible to scripts.".into(),
        success_metric: None,
        budget: None,
        state: EpicState::Open,
        created_at: T,
        updated_at: T,
    }
}

pub fn memo(n: i64, to: &str, subject: &str, body: &str) -> Memo {
    Memo {
        schema_version: SCHEMA_VERSION,
        id: format!("MM-{n}"),
        from: "tech-lead-1".into(),
        to: MemoTo::seat(to),
        subject: subject.into(),
        body: body.into(),
        links: Vec::new(),
        created_at: T,
    }
}

/// The chart of a preset without an `org.yaml`.
pub fn chart(preset: OrgPreset) -> OrgChart {
    OrgChart::build(None, &CharterSet::builtin().staffed_from(preset), &BuildOptions { preset: Some(preset), source: None }).unwrap().0
}

pub fn chart_of(preset: OrgPreset, yaml: &str) -> OrgChart {
    OrgChart::of_yaml(yaml, "org.yaml", &CharterSet::builtin(), preset).unwrap().0
}

/// A Department with this chart.
pub fn office_with(store: &TestStore, chart: OrgChart) -> Office {
    let ownership = OwnershipMap::new(&chart.teams, &[]);
    Office::new(store.shared(), chart, ownership)
}

/// A Department with the `org.yaml` that `yaml` is.
pub fn office_of(store: &TestStore, preset: OrgPreset, yaml: &str) -> Office {
    office_with(store, chart_of(preset, yaml))
}

pub fn rfc(n: i64) -> Rfc {
    Rfc {
        schema_version: SCHEMA_VERSION,
        id: format!("RFC-{n}"),
        epic_id: Some("EP-1".into()),
        ticket_id: None,
        title: format!("Design {n}"),
        author: "tech-lead".into(),
        risk: RiskLevel::L3,
        problem: "Plugins need a host.".into(),
        options: vec![RfcOption { title: "Typed host".into(), summary: "An object".into() }],
        decision: Some("Typed host".into()),
        consequences: None,
        interfaces: None,
        state: RfcState::Approved,
        approvals: vec![Approval { seat: "architect".into(), at: T }],
        adr_number: None,
        superseded_by: None,
        created_at: T,
        updated_at: T,
    }
}

pub fn decision(n: i64, blocking: &[&str]) -> DecisionRequest {
    let option = |id: &str| DecisionOption { id: id.into(), label: id.to_uppercase(), consequence: None };
    DecisionRequest {
        schema_version: SCHEMA_VERSION,
        id: format!("DR-{n}"),
        from: "engineering-manager".into(),
        question: "Which API?".into(),
        options: vec![option("a"), option("b")],
        recommendation: Some("a".into()),
        deadline: None,
        blocking: strings(blocking),
        effect: None,
        state: DecisionState::Open,
        answer: None,
        created_at: T,
    }
}

pub fn incident(n: i64, culprit: &str, trigger: &str) -> Incident {
    Incident {
        schema_version: SCHEMA_VERSION,
        id: format!("IN-{n}"),
        trigger: trigger.into(),
        severity: IncidentSeverity::Sev2,
        state: IncidentState::Mitigated,
        suspects: strings(&[culprit]),
        culprit: Some(culprit.into()),
        revert_checkpoint_id: None,
        fix_ticket: None,
        timeline: Vec::new(),
        postmortem: None,
        created_at: T,
        updated_at: T,
    }
}

pub fn session_row(n: i64, seat: &str, ticket: Option<&str>, tokens: i64) -> LedgerEntry {
    LedgerEntry {
        schema_version: SCHEMA_VERSION,
        id: format!("LG-{n}"),
        seat: seat.into(),
        ticket_id: ticket.map(str::to_string),
        epic_id: None,
        model: "m1".into(),
        tokens_in: tokens,
        tokens_out: 0,
        cost_usd: None,
        wall_ms: 1,
        steps: 1,
        oracle: None,
        memory: None,
        at: T + n,
    }
}

pub fn moved(at: i64, actor: &str, state: TicketState) -> Move {
    Move { at, actor: actor.into(), state, reason: None }
}

/// Seats that answer with what is in the queue, and fail when it is empty.
#[derive(Default)]
pub struct Seats {
    pub answers: Mutex<VecDeque<SeatOutput>>,
    pub asked: Mutex<Vec<SeatRequest>>,
}

impl Seats {
    pub fn answering(answers: impl IntoIterator<Item = SeatOutput>) -> Self {
        Self { answers: Mutex::new(answers.into_iter().collect()), asked: Mutex::default() }
    }
}

#[async_trait]
impl SeatRunner for Seats {
    async fn run(&self, request: SeatRequest) -> Result<SeatSession> {
        self.asked.lock().push(request);
        let output = self.answers.lock().pop_front().context("model down")?;
        Ok(SeatSession { output, ledger_id: None })
    }
}

pub fn strings(texts: &[&str]) -> Vec<String> {
    texts.iter().map(ToString::to_string).collect()
}

/// A Brain that remembers what it was told.
#[derive(Default)]
pub struct Brain {
    /// The time at which each fact was closed.
    pub facts: Mutex<IndexMap<String, Option<String>>>,
    pub calls: Mutex<Vec<String>>,
    pub hits: Mutex<Vec<MemoryHit>>,
    pub is_down: AtomicBool,
}

impl Brain {
    fn call(&self, what: String) -> Result<()> {
        ensure!(!self.is_down.load(Ordering::Relaxed), "db locked");
        self.calls.lock().push(what);
        Ok(())
    }

    /// The facts that are open.
    pub fn open(&self) -> Vec<String> {
        self.facts.lock().iter().filter(|(_, closed)| closed.is_none()).map(|(id, _)| id.clone()).collect()
    }

    fn change(&self, id: &str, from: impl FnOnce(&Option<String>) -> bool, to: Option<String>) -> bool {
        let mut facts = self.facts.lock();
        let Some(closed) = facts.get_mut(id).filter(|closed| from(closed)) else { return false };
        *closed = to;
        true
    }
}

impl OrgMemory for Brain {
    fn recall(&self, query: &str, scopes: &[String], limit: usize) -> Result<Vec<MemoryHit>> {
        self.call(format!("recall {query} in {} up to {limit}", scopes.join(" ")))?;
        Ok(self.hits.lock().clone())
    }

    fn write(&self, memory: &NewMemory) -> Result<Option<String>> {
        self.call(format!("write {}", memory.title))?;
        let mut facts = self.facts.lock();
        let id = (facts.len() + 1).to_string();
        facts.insert(id.clone(), None);
        Ok(Some(id))
    }

    fn index_landing(&self, checkpoint_id: &str, label: &str, files: &[String]) -> Result<()> {
        self.call(format!("index {checkpoint_id} {label}: {}", files.join(" ")))
    }

    fn credit(&self, change_request: &str, injected: &[String], cited: &[String]) -> Result<()> {
        self.call(format!("credit {change_request} {injected:?} {cited:?}"))
    }

    fn withdraw_credit(&self, change_request: &str) -> Result<()> {
        self.call(format!("withdraw {change_request}"))
    }

    fn mark_harmful(&self, change_request: &str, ids: &[String]) -> Result<()> {
        self.call(format!("harmful {change_request} {ids:?}"))
    }

    fn titles(&self, ids: &[String]) -> Result<HashMap<String, String>> {
        Ok(ids.iter().map(|id| (id.clone(), format!("Fact {id}"))).collect())
    }

    fn close_state(&self, ids: &[String], dead_tickets: &[String], reason: &str) -> Result<Vec<ClosedMemory>> {
        self.call(format!("close {ids:?} of {dead_tickets:?}: {reason}"))?;
        let at = self.calls.lock().len().to_string();
        let closed = ids.iter().filter(|id| self.change(id, Option::is_none, Some(at.clone())));
        Ok(closed.map(|id| ClosedMemory { id: id.clone(), closed_at: at.clone() }).collect())
    }

    fn reopen_state(&self, rows: &[ClosedMemory], reason: &str) -> Result<Vec<String>> {
        self.call(format!("reopen {}: {reason}", rows.len()))?;
        let opened = rows.iter().filter(|row| self.change(&row.id, |closed| closed.as_ref() == Some(&row.closed_at), None));
        Ok(opened.map(|row| row.id.clone()).collect())
    }

    fn supersede(&self, old: &str, new: &str, _reason: &str) -> Result<bool> {
        self.call(format!("supersede {old} {new}"))?;
        Ok(self.change(old, Option::is_none, Some(format!("by {new}"))))
    }

    fn unsupersede(&self, old: &str, new: &str, _reason: &str) -> Result<bool> {
        self.call(format!("unsupersede {old} {new}"))?;
        Ok(self.change(old, |closed| *closed == Some(format!("by {new}")), None))
    }
}

/// One with a single repo and nothing else.
pub fn department_of(office: Office, primary: RepoPorts) -> Department {
    Department {
        office,
        primary,
        repos: BTreeMap::new(),
        memory: None,
        recipes: None,
        rounds: None,
        hooks: None,
        queue: QueueOptions::default(),
        on_call: None,
    }
}

/// These seats at work in a Department, and nothing else that a crew may have.
pub fn crew_of(department: &Department, seats: Arc<dyn SeatRunner>) -> Crew {
    Crew {
        department: department.clone(),
        seats,
        cancel: CancellationToken::new(),
        gate: None,
        auditor: None,
        recipe_replay: false,
        workspace: None,
        git_host: None,
    }
}

/// A Department of the standard preset with one repo in memory.
pub struct TestDepartment {
    pub department: Department,
    pub tree: Arc<UserTree>,
    pub trees: Arc<MemoryTrees>,
    pub brain: Arc<Brain>,
    /// It also has the time.
    pub records: TestStore,
}

impl TestDepartment {
    pub fn new() -> Self {
        Self::with(chart(OrgPreset::Standard))
    }

    pub fn with(chart: OrgChart) -> Self {
        let store = TestStore::new();
        let (tree, brain) = (Arc::new(UserTree::default()), Arc::new(Brain::default()));
        let trees = Arc::new(MemoryTrees::new(&tree));
        let ports = RepoPorts { lander: tree.clone(), verifier: tree.clone(), trees: trees.clone(), workspace_dir: None };
        let department = Department { memory: Some(brain.clone()), ..department_of(office_with(&store, chart), ports) };
        Self { department, tree, trees, brain, records: store }
    }

    /// A queued ticket that writes these files.
    pub async fn queued(&self, ticket: Ticket, files: &[(&str, &str)]) {
        let id = ticket.id.clone();
        queue_ticket(self, ticket, |_| files.iter().for_each(|(path, text)| self.trees.set(&id, path, Some(text)))).await;
    }

    pub async fn land_all(&self, tickets: &[i64]) -> Vec<Land> {
        let site = self.site(None).unwrap();
        let ids: Vec<String> = tickets.iter().map(|n| format!("KX-{n}")).collect();
        join_all(ids.iter().map(|id| site.land(id))).await.into_iter().map(Result::unwrap).collect()
    }

    pub async fn land_one(&self) -> Land {
        self.land_all(&[1]).await.remove(0)
    }

    /// Another repo, with its trees.
    pub fn add_repo(&mut self, id: &str) -> (Arc<UserTree>, Arc<MemoryTrees>) {
        let tree = Arc::new(UserTree::default());
        let trees = Arc::new(MemoryTrees::new(&tree));
        let ports = RepoPorts { lander: tree.clone(), verifier: tree.clone(), trees: trees.clone(), workspace_dir: None };
        self.department.repos.insert(id.into(), ports);
        (tree, trees)
    }
}

impl Deref for TestDepartment {
    type Target = Department;

    fn deref(&self) -> &Department {
        &self.department
    }
}

pub fn office(store: &TestStore, preset: OrgPreset) -> Office {
    office_with(store, chart(preset))
}

/// Puts a ticket in `queued`, whose checkout has what `edit` did, approved and tested.
pub async fn queue_ticket(department: &Department, ticket: Ticket, edit: impl FnOnce(&TicketTree)) -> ChangeRequest {
    let ticket = Ticket { state: TicketState::Queued, assignee: Some("engineer-1".into()), ..ticket };
    department.store.put(&ticket, PM).unwrap();
    edit(&department.site(ticket.repo.as_deref()).unwrap().ports.trees.open(&ticket).await.unwrap());
    new_head(department, &ticket.id).await
}

/// Makes what is in the checkout of a ticket its head, approved and tested.
pub async fn new_head(department: &Department, ticket_id: &str) -> ChangeRequest {
    let ticket = department.store.get::<Ticket>(ticket_id).unwrap().unwrap();
    let site = department.site(ticket.repo.as_deref()).unwrap();
    let trees = &site.ports.trees;
    let tree = trees.open(&ticket).await.unwrap();
    let change = trees.capture(&tree).await.unwrap();
    let head = NewHead {
        ticket: &ticket,
        author: "engineer-1",
        tree: &tree,
        change: &change,
        oracle: Some(green()),
        actor: "engineer-1",
        recipe_id: None,
        attempt: None,
    };
    let change = site.put_head(head).await.unwrap();
    let n = ticket.id[3..].parse().unwrap();
    let hash = &change.head_diff_hash;
    site.store.put(&Review { diff_hash: hash.clone(), ..approval(n, &change.id, "tech-lead") }, By::new("tech-lead")).unwrap();
    if ticket.risk == RiskLevel::L3 {
        site.store.put(&Review { diff_hash: hash.clone(), ..approval(n + 100, &change.id, "security") }, By::new("security")).unwrap();
    }
    site.store.put(&TestReport { diff_hash: Some(hash.clone()), ..test_report(n, &ticket.id, &change.id) }, By::new("qa")).unwrap();
    change
}

/// The hash of the head of [`change`] `n`.
fn head(n: i64) -> String {
    crypto::sha256_hex(format!("head {n}"))
}

pub fn green() -> SoulOracle {
    SoulOracle { kind: OracleKind::Test, passed: true, command: Some("npm test".into()), signature: None }
}

/// An open change of the first engineer, with a green oracle.
pub fn change(n: i64, ticket_id: &str) -> ChangeRequest {
    ChangeRequest {
        schema_version: SCHEMA_VERSION,
        id: format!("CR-{n}"),
        ticket_id: ticket_id.into(),
        author: "engineer-1".into(),
        branch: format!("knox/{ticket_id}"),
        worktree: format!("/tmp/knox-fixture/{ticket_id}"),
        base_commit: "abcdef1".into(),
        source: None,
        head_diff_hash: head(n),
        diffstat: IndexMap::new(),
        patch_path: None,
        oracles: vec![green()],
        recipe_id: None,
        round: None,
        attempt: None,
        state: ChangeRequestState::Open,
        created_at: T + n,
        updated_at: T + n,
    }
}

/// An approval of the head of the change with the same number.
pub fn approval(n: i64, change_id: &str, reviewer: &str) -> Review {
    Review {
        schema_version: SCHEMA_VERSION,
        id: format!("RV-{n}"),
        change_request_id: change_id.into(),
        diff_hash: head(n),
        reviewer: reviewer.into(),
        verdict: ReviewVerdict::Approve,
        findings: Vec::new(),
        created_at: T + n,
    }
}

/// A green report about the head of the change with the same number.
pub fn test_report(n: i64, ticket_id: &str, change_id: &str) -> TestReport {
    TestReport {
        schema_version: SCHEMA_VERSION,
        id: format!("TR-{n}"),
        ticket_id: ticket_id.into(),
        change_request_id: Some(change_id.into()),
        diff_hash: Some(head(n)),
        seat: "qa".into(),
        runs: vec![TestRun { command: "npm test".into(), oracle: green(), duration_ms: None }],
        new_tests: vec!["test.js".into()],
        rejected: None,
        coverage_delta: None,
        created_at: T + n,
    }
}

/// A ticket and its change with everything that a landing needs: a green oracle, an approval and a test report of the head.
pub fn put_reviewed(office: &Office, n: i64, state: TicketState, files: &[&str]) -> ChangeRequest {
    let ticket = Ticket { state, assignee: Some("engineer-1".into()), updated_at: T + n, ..ticket(n) };
    let diffstat = files.iter().map(|file| (file.to_string(), Diffstat { added: 1, removed: 1 })).collect();
    let change = ChangeRequest { diffstat, ..change(n, &ticket.id) };
    office.store.put(&ticket, PM).unwrap();
    office.store.put(&change, By::new("engineer-1")).unwrap();
    office.store.put(&approval(n, &change.id, "tech-lead"), By::new("tech-lead")).unwrap();
    office.store.put(&test_report(n, &ticket.id, &change.id), By::new("qa")).unwrap();
    change
}

pub fn block_on<T>(work: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(work)
}
