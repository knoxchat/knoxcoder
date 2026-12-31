// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The records of the Department (ORG-002): epics, tickets, design records, change requests, reviews, test reports, memos,
//! decisions, handoffs, incidents, scope changes, roadmaps, ledger rows, seats and teams.
//!
//! - [`parse_row`] is the only way in: the store uses it on every write and every read. States and enums are closed sets, and a
//!   row of another schema version is refused.
//! - Only rules about one row are here (a criterion marked met needs passing evidence, the author of an RFC cannot approve it,
//!   paths stay inside the workspace). Rules between rows are the guards of [`crate::workflow`].
//! - Missing evidence means "not verified", never "passed" (contract I-2).

mod shapes;
#[cfg(test)]
mod tests;

pub(crate) use shapes::team_id;
pub use shapes::{ParsedRow, estimate_points, is_scope_path, is_slug, parse_row, scope_path, seat_id};

use indexmap::IndexMap;
use knox_util::js;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::fmt;

/// An enum that is a fixed text in JSON.
macro_rules! texts {
    ($($(#[$meta:meta])* $name:ident { $($(#[$inner:meta])* $variant:ident = $text:literal),* $(,)? })*) => {$(
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum $name { $($(#[$inner])* $variant),* }

        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$variant),*];
            pub const TEXTS: &'static [&'static str] = &[$($text),*];

            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text),* }
            }

            pub fn parse(text: &str) -> Option<Self> {
                match text { $($text => Some(Self::$variant),)* _ => None }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.pad(self.as_str())
            }
        }

        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let text = std::borrow::Cow::<str>::deserialize(deserializer)?;
                Self::parse(&text).ok_or_else(|| serde::de::Error::unknown_variant(&text, Self::TEXTS))
            }
        }
    )*};
}
pub(crate) use texts;

/// A record of the store: camelCase in JSON, and a missing field is left out.
macro_rules! records {
    ($($(#[$meta:meta])* pub struct $name:ident { $($(#[$inner:meta])* pub $field:ident: $type:ty),* $(,)? })*) => {$(
        #[serde_with::skip_serializing_none]
        #[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        $(#[$meta])*
        pub struct $name { $($(#[$inner])* pub $field: $type),* }
    )*};
}
pub(crate) use records;

/// The person who owns the product. Never a staffed seat.
pub const CEO_SEAT_ID: &str = "ceo";

/// Of every kind of row. To raise one, add a migration to the store.
pub const SCHEMA_VERSION: u32 = 1;

texts! {
    /// Every kind of row. The first fourteen are artifacts with an id such as `KX-12`; seats and teams have a name.
    RowKind {
        Epic = "epic",
        Ticket = "ticket",
        Rfc = "rfc",
        ChangeRequest = "changeRequest",
        Review = "review",
        TestReport = "testReport",
        Memo = "memo",
        Decision = "decision",
        Handoff = "handoff",
        Incident = "incident",
        Standup = "standup",
        Ledger = "ledger",
        ScopeChange = "scopeChange",
        Roadmap = "roadmap",
        Seat = "seat",
        Team = "team",
    }

    OrgRole {
        HeadOfEngineering = "head-of-engineering",
        ProductManager = "product-manager",
        Architect = "architect",
        EngineeringManager = "engineering-manager",
        TechLead = "tech-lead",
        Engineer = "engineer",
        Qa = "qa",
        Security = "security",
        Release = "release",
        Sre = "sre",
        Writer = "writer",
        Librarian = "librarian",
        Scout = "scout",
    }

    /// Follows easy, medium and hard of the task router.
    SeatTier { Low = "low", Mid = "mid", Top = "top" }
    RiskLevel { L0 = "L0", L1 = "L1", L2 = "L2", L3 = "L3" }
    Priority { P0 = "P0", P1 = "P1", P2 = "P2", P3 = "P3" }

    TicketType {
        Feature = "feature",
        Bug = "bug",
        Chore = "chore",
        Spike = "spike",
        Test = "test",
        Docs = "docs",
        Incident = "incident",
        Contract = "contract",
    }

    /// The life of a ticket.
    TicketState {
        Intake = "intake",
        Triaged = "triaged",
        NeedsDesign = "needs_design",
        DesignReview = "design_review",
        Ready = "ready",
        InProgress = "in_progress",
        InReview = "in_review",
        ChangesRequested = "changes_requested",
        Approved = "approved",
        Qa = "qa",
        SecurityReview = "security_review",
        Queued = "queued",
        Landing = "landing",
        Landed = "landed",
        Accepted = "accepted",
        Done = "done",
        Blocked = "blocked",
        Cancelled = "cancelled",
        Escalated = "escalated",
    }

    EpicState { Open = "open", Paused = "paused", Done = "done", Cancelled = "cancelled" }
    RfcState { Draft = "draft", InReview = "in_review", Approved = "approved", Rejected = "rejected", Superseded = "superseded" }
    ChangeRequestState {
        Open = "open",
        ChangesRequested = "changes_requested",
        Approved = "approved",
        Queued = "queued",
        Landed = "landed",
        Bounced = "bounced",
        Abandoned = "abandoned",
    }
    /// What `baseCommit` is (ORG-190).
    TreeSource { Git = "git", Checkpoint = "checkpoint" }
    Severity { Blocker = "blocker", Major = "major", Minor = "minor", Nit = "nit" }
    ReviewVerdict { Approve = "approve", RequestChanges = "request_changes", Comment = "comment" }
    DecisionState { Open = "open", Answered = "answered", Expired = "expired", Withdrawn = "withdrawn" }
    /// What a decision proposes.
    DecisionEffectKind {
        SkillPromote = "skill.promote",
        CharterChange = "charter.change",
        ReleaseTag = "release.tag",
        SeatHire = "seat.hire",
        OrgChange = "org.change",
        BudgetExtend = "budget.extend",
        RoadmapAdopt = "roadmap.adopt",
        PrMirror = "pr.mirror",
    }
    HandoffReason {
        Reassign = "reassign",
        Budget = "budget",
        MaxSteps = "max_steps",
        DoomLoop = "doom_loop",
        Compaction = "compaction",
        EndOfShift = "end_of_shift",
        Paused = "paused",
        /// The run was killed (jobs panel, stand down). Written by the dispatcher, not by a seat.
        Killed = "killed",
    }
    ScopeChangeState { Open = "open", Approved = "approved", Split = "split", Denied = "denied" }
    IncidentSeverity { Sev1 = "SEV1", Sev2 = "SEV2", Sev3 = "SEV3" }
    IncidentState { Open = "open", Mitigated = "mitigated", Resolved = "resolved" }
    OracleKind { Build = "build", Test = "test", Lsp = "lsp", User = "user" }
    LedgerOracle { Pass = "pass", Fail = "fail", Unverified = "unverified" }
    /// A person can hold a seat (ORG-145).
    Holder { Agent = "agent", Human = "human" }
    SeatStatus { Idle = "idle", Working = "working", Waiting = "waiting", Parked = "parked" }
    RoadmapState { Draft = "draft", Active = "active", Paused = "paused", Done = "done", Cancelled = "cancelled" }
    /// Intake sent the item down the fast path, so there is no epic: the CEO runs it as a chat turn.
    ItemSkipped { FastPath = "fast_path", Cancelled = "cancelled" }
}

// Ids

impl RowKind {
    /// What the ids of an artifact start with; `None` for seats and teams.
    pub fn prefix(self) -> Option<&'static str> {
        Some(match self {
            Self::Epic => "EP",
            Self::Ticket => "KX",
            Self::Rfc => "RFC",
            Self::ChangeRequest => "CR",
            Self::Review => "RV",
            Self::TestReport => "TR",
            Self::Memo => "MM",
            Self::Decision => "DR",
            Self::Handoff => "HO",
            Self::Incident => "IN",
            Self::Standup => "SU",
            Self::Ledger => "LG",
            Self::ScopeChange => "SC",
            Self::Roadmap => "RM",
            Self::Seat | Self::Team => return None,
        })
    }
}

/// The number of an id is from 1 to 999999999.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IdOutOfRange(pub i64);

impl fmt::Display for IdOutOfRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "org id number out of range: {}", self.0)
    }
}

impl std::error::Error for IdOutOfRange {}

/// `KX-12` for ticket 12; an error for seats and teams, which have no numbers.
pub fn format_id(kind: RowKind, n: i64) -> Result<String, IdOutOfRange> {
    match kind.prefix() {
        Some(prefix) if (1..=999_999_999).contains(&n) => Ok(format!("{prefix}-{n}")),
        _ => Err(IdOutOfRange(n)),
    }
}

/// The number of an id: 12 of `KX-12`.
pub fn id_number(id: &str) -> Option<i64> {
    let digits = id.rsplit_once('-')?.1;
    let is_number = (1..=9).contains(&digits.len()) && !digits.starts_with('0') && digits.bytes().all(|digit| digit.is_ascii_digit());
    if is_number { digits.parse().ok() } else { None }
}

/// The kind that an artifact id names.
pub fn artifact_kind_of(id: &str) -> Option<RowKind> {
    id_number(id)?;
    let prefix = id.rsplit_once('-')?.0;
    RowKind::ALL.iter().copied().find(|kind| kind.prefix() == Some(prefix))
}

/// `a.localeCompare(b, undefined, { numeric: true })` for two ids of one kind: `CR-9` before `CR-10`.
pub fn compare_ids(a: &str, b: &str) -> std::cmp::Ordering {
    match (artifact_kind_of(a), artifact_kind_of(b)) {
        (Some(x), Some(y)) if x == y => id_number(a).cmp(&id_number(b)),
        _ => js::locale_compare(a, b),
    }
}

impl TicketState {
    /// Its change is on the tree of the user.
    pub fn is_landed(self) -> bool {
        matches!(self, Self::Landed | Self::Accepted | Self::Done)
    }
}

// Evidence

records! {
    /// What a build, a test run, the language server or the user said (`SoulOracle`).
    pub struct SoulOracle {
        pub kind: OracleKind,
        pub passed: bool,
        /// The command of a build or a test run.
        pub command: Option<String>,
        /// Of the failure, when it is known.
        pub signature: Option<String>,
    }
}

impl SoulOracle {
    /// `oracleKindForCommand`.
    pub fn kind_of(command: &str) -> OracleKind {
        if re!(r"(?i)\b(test|tests|pytest|vitest|jest|mocha|nextest|go\s+test|ctest|rspec|phpunit)\b").is_match(command) {
            OracleKind::Test
        } else {
            OracleKind::Build
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Evidence {
    Oracle { oracle: SoulOracle },
    Test { name: String, passed: bool },
    Ceo { at: i64 },
}

impl Evidence {
    /// Whether it shows a pass. A failing oracle is evidence, but not of a pass.
    pub fn passes(&self) -> bool {
        match self {
            Self::Oracle { oracle } => oracle.passed,
            Self::Test { passed, .. } => *passed,
            Self::Ceo { .. } => true,
        }
    }
}

records! {
    pub struct AcceptanceCriterion { pub id: String, pub text: String, pub met: bool, pub evidence: Option<Evidence> }

    #[derive(Default)]
    pub struct Budget { pub tokens: Option<i64>, pub cost_usd: Option<f64> }
}

impl AcceptanceCriterion {
    pub fn has_passing_evidence(&self) -> bool {
        self.met && self.evidence.as_ref().is_some_and(Evidence::passes)
    }
}

// Rows

records! {
    pub struct Epic {
        pub schema_version: u32,
        pub id: String,
        pub title: String,
        /// What the CEO asked for, quoted.
        pub intent: String,
        pub success_metric: Option<String>,
        pub budget: Option<Budget>,
        pub state: EpicState,
        pub created_at: i64,
        pub updated_at: i64,
    }

    pub struct Ticket {
        pub schema_version: u32,
        pub id: String,
        pub epic_id: Option<String>,
        #[serde(rename = "type")]
        pub kind: TicketType,
        pub title: String,
        pub description: String,
        pub acceptance: Vec<AcceptanceCriterion>,
        pub scope: Vec<String>,
        pub priority: Priority,
        pub risk: RiskLevel,
        /// Story points: 1, 2, 3, 5, 8 or 13.
        pub estimate: Option<u8>,
        pub state: TicketState,
        pub reporter: String,
        pub assignee: Option<String>,
        pub deps: Vec<String>,
        pub blocked_by: Option<Vec<String>>,
        /// The repo that the scope is relative to (ORG-141); `None` is the primary one.
        pub repo: Option<String>,
        /// Tickets in other repos that land together with this one (ORG-141).
        pub linked: Option<Vec<String>>,
        pub created_at: i64,
        pub updated_at: i64,
    }

    pub struct Approval { pub seat: String, pub at: i64 }
    pub struct RfcOption { pub title: String, pub summary: String }

    /// A design record. An approved one is also an ADR (`adr_number`).
    pub struct Rfc {
        pub schema_version: u32,
        pub id: String,
        pub epic_id: Option<String>,
        pub ticket_id: Option<String>,
        pub title: String,
        pub author: String,
        pub risk: RiskLevel,
        pub problem: String,
        pub options: Vec<RfcOption>,
        pub decision: Option<String>,
        pub consequences: Option<String>,
        /// Signatures of interfaces, or paths of files with their stubs.
        pub interfaces: Option<Vec<String>>,
        pub state: RfcState,
        pub approvals: Vec<Approval>,
        pub adr_number: Option<i64>,
        pub superseded_by: Option<String>,
        pub created_at: i64,
        pub updated_at: i64,
    }

    #[derive(Copy, Default)]
    pub struct Diffstat { pub added: i64, pub removed: i64 }

    /// A ticket's patch from its worktree: a pull request that stays on this machine.
    pub struct ChangeRequest {
        pub schema_version: u32,
        pub id: String,
        pub ticket_id: String,
        pub author: String,
        pub branch: String,
        pub worktree: String,
        pub base_commit: String,
        /// `None` is a git commit.
        pub source: Option<TreeSource>,
        /// SHA-256 of the patch. A review is about one head (contract I-5).
        pub head_diff_hash: String,
        pub diffstat: IndexMap<String, Diffstat>,
        pub patch_path: Option<String>,
        pub oracles: Vec<SoulOracle>,
        /// The verified recipe that the change is a replay of (ORG-187).
        pub recipe_id: Option<String>,
        /// The round that this head is (ORG-193).
        pub round: Option<i64>,
        /// 2 after the ticket was started over (ORG-196).
        pub attempt: Option<i64>,
        pub state: ChangeRequestState,
        pub created_at: i64,
        pub updated_at: i64,
    }

    pub struct Finding { pub file: String, pub line: Option<i64>, pub severity: Severity, pub message: String }

    pub struct Review {
        pub schema_version: u32,
        pub id: String,
        pub change_request_id: String,
        /// The head that was read. A new head voids the verdict.
        pub diff_hash: String,
        pub reviewer: String,
        pub verdict: ReviewVerdict,
        pub findings: Vec<Finding>,
        pub created_at: i64,
    }

    pub struct TestRun { pub command: String, pub oracle: SoulOracle, pub duration_ms: Option<i64> }

    pub struct TestReport {
        pub schema_version: u32,
        pub id: String,
        pub ticket_id: String,
        pub change_request_id: Option<String>,
        /// The head that was tested. A report without one (from before ORG-028) satisfies no guard.
        pub diff_hash: Option<String>,
        pub seat: String,
        pub runs: Vec<TestRun>,
        pub new_tests: Vec<String>,
        /// Why QA rejected the change. It can only send the change back, never make a red run pass (contract I-2).
        pub rejected: Option<Vec<String>>,
        pub coverage_delta: Option<f64>,
        pub created_at: i64,
    }

    pub struct Memo {
        pub schema_version: u32,
        pub id: String,
        pub from: String,
        pub to: MemoTo,
        pub subject: String,
        pub body: String,
        pub links: Vec<String>,
        pub created_at: i64,
    }

    pub struct DecisionOption { pub id: String, pub label: String, pub consequence: Option<String> }

    /// A proposal that code applies when the answer is the option `approve`, never otherwise. `target` and `data` are the
    /// input of the handler that `kind` names, and the CEO sees them with the question.
    pub struct DecisionEffect {
        pub kind: DecisionEffectKind,
        #[serde(rename = "ref")]
        pub target: String,
        pub data: Option<IndexMap<String, String>>,
    }
    pub struct DecisionAnswer { pub option_id: Option<String>, pub text: Option<String>, pub at: i64 }

    /// A question that only the CEO can answer.
    pub struct DecisionRequest {
        pub schema_version: u32,
        pub id: String,
        pub from: String,
        pub question: String,
        pub options: Vec<DecisionOption>,
        pub recommendation: Option<String>,
        pub deadline: Option<i64>,
        pub blocking: Vec<String>,
        pub effect: Option<DecisionEffect>,
        pub state: DecisionState,
        pub answer: Option<DecisionAnswer>,
        pub created_at: i64,
    }

    pub struct Handoff {
        pub schema_version: u32,
        pub id: String,
        pub ticket_id: String,
        pub from: String,
        pub to: Option<String>,
        pub reason: HandoffReason,
        pub state_of_work: String,
        pub next_step: String,
        pub gotchas: Vec<String>,
        pub workspace_checkpoint_id: Option<String>,
        /// The round that the work stopped at (ORG-193).
        pub round: Option<i64>,
        pub created_at: i64,
    }

    /// An implementer needs paths outside the ticket (ORG-065). Writes there stay denied until a manager decides, once.
    pub struct ScopeChange {
        pub schema_version: u32,
        pub id: String,
        pub ticket_id: String,
        pub from: String,
        pub paths: Vec<String>,
        pub reason: String,
        pub state: ScopeChangeState,
        pub decided_by: Option<String>,
        pub note: Option<String>,
        /// The ticket that a split filed.
        pub split_ticket_id: Option<String>,
        pub created_at: i64,
        pub updated_at: i64,
    }

    pub struct IncidentEntry { pub at: i64, pub summary: String, pub soul_kind: Option<String> }
    pub struct Postmortem { pub root_cause: String, pub action_items: Vec<String> }

    pub struct Incident {
        pub schema_version: u32,
        pub id: String,
        pub trigger: String,
        pub severity: IncidentSeverity,
        pub state: IncidentState,
        pub suspects: Vec<String>,
        pub culprit: Option<String>,
        pub revert_checkpoint_id: Option<String>,
        /// The ticket that does the reverted work again (ORG-111).
        pub fix_ticket: Option<String>,
        pub timeline: Vec<IncidentEntry>,
        pub postmortem: Option<Postmortem>,
        pub created_at: i64,
        pub updated_at: i64,
    }

    /// Made from the ledger and the events, never written freely.
    pub struct StandupEntry {
        pub schema_version: u32,
        pub id: String,
        pub seat: String,
        pub at: i64,
        pub done: Vec<String>,
        pub next: Vec<String>,
        pub blockers: Vec<String>,
    }

    /// The memories that a session was shown, and those that its result cites (ORG-184).
    #[derive(Default)]
    pub struct LedgerMemory { pub injected: Vec<String>, pub cited: Vec<String> }

    /// What a session cost (contract I-8).
    pub struct LedgerEntry {
        pub schema_version: u32,
        pub id: String,
        pub seat: String,
        pub ticket_id: Option<String>,
        pub epic_id: Option<String>,
        pub model: String,
        pub tokens_in: i64,
        pub tokens_out: i64,
        pub cost_usd: Option<f64>,
        pub wall_ms: i64,
        pub steps: i64,
        pub oracle: Option<LedgerOracle>,
        pub memory: Option<LedgerMemory>,
        pub at: i64,
    }

    pub struct Seat {
        pub schema_version: u32,
        pub id: String,
        pub role: OrgRole,
        pub team: Option<String>,
        pub tier: SeatTier,
        /// The title of a model; `None` is the default of the tier.
        pub model: Option<String>,
        pub holder: Holder,
        pub budget_tokens: Option<i64>,
        pub memory_scope: Vec<String>,
        pub status: SeatStatus,
    }

    pub struct Team {
        pub schema_version: u32,
        pub id: String,
        pub name: String,
        pub lead: Option<String>,
        pub owned_paths: Vec<String>,
        pub seats: Vec<String>,
    }

    pub struct Period { pub start: i64, pub end: i64 }
    pub struct Milestone { pub id: String, pub title: String, pub due: Option<i64> }

    /// One future epic: `intent` is the request that intake gets, and `epic_id` is set when the scheduler starts it.
    pub struct RoadmapItem {
        pub id: String,
        pub milestone: String,
        pub title: String,
        pub intent: String,
        pub deps: Vec<String>,
        pub epic_id: Option<String>,
        pub skipped: Option<ItemSkipped>,
    }

    /// The CEO's goal for a period as milestones and items (ORG-140). It runs only after the CEO adopted it.
    pub struct Roadmap {
        pub schema_version: u32,
        pub id: String,
        pub title: String,
        /// Quoted.
        pub goal: String,
        pub period: Period,
        /// A cap over every epic that the roadmap started.
        pub budget: Option<Budget>,
        pub milestones: Vec<Milestone>,
        pub items: Vec<RoadmapItem>,
        pub state: RoadmapState,
        pub author: String,
        pub last_weekly_report_at: Option<i64>,
        pub created_at: i64,
        pub updated_at: i64,
    }
}

impl TestReport {
    /// At least one run, and every run passed (`testReportPassed`).
    pub fn passed(&self) -> bool {
        !self.runs.is_empty() && self.runs.iter().all(|run| run.oracle.passed)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum MemoTo {
    Seat { seat: String },
    Team { team: String },
}

impl MemoTo {
    pub fn seat(id: impl Into<String>) -> Self {
        Self::Seat { seat: id.into() }
    }

    pub fn is_seat(&self, id: &str) -> bool {
        matches!(self, Self::Seat { seat } if seat == id)
    }
}

/// A row of the store.
pub trait Row: Serialize + DeserializeOwned + Clone + Send + Sync + 'static {
    const KIND: RowKind;

    fn id(&self) -> &str;
}

macro_rules! rows {
    ($($type:ident = $kind:ident),*) => {$(impl Row for $type {
        const KIND: RowKind = RowKind::$kind;

        fn id(&self) -> &str { &self.id }
    })*};
}
rows!(
    Epic = Epic,
    Ticket = Ticket,
    Rfc = Rfc,
    ChangeRequest = ChangeRequest,
    Review = Review,
    TestReport = TestReport,
    Memo = Memo,
    DecisionRequest = Decision,
    Handoff = Handoff,
    Incident = Incident,
    StandupEntry = Standup,
    LedgerEntry = Ledger,
    ScopeChange = ScopeChange,
    Roadmap = Roadmap,
    Seat = Seat,
    Team = Team
);
