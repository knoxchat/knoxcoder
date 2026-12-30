// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Knox Department as its view sees it (`protocol/org.ts`, ORG-040). The UI only reads: a CEO action goes back to the
//! core as an [`OrgCeoAction`], and the same workflow guards a seat has decide it (contract I-2).

use crate::checkpoint::data;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Board columns, left to right.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrgBoardColumn {
    #[default]
    Triaged,
    NeedsDesign,
    Ready,
    InProgress,
    InReview,
    Approved,
    Queued,
    Landed,
    Done,
}

impl OrgBoardColumn {
    pub const ALL: [Self; 9] =
        [Self::Triaged, Self::NeedsDesign, Self::Ready, Self::InProgress, Self::InReview, Self::Approved, Self::Queued, Self::Landed, Self::Done];

    /// The column a ticket state shows in; `None` = off the board (`orgColumnOf`).
    pub fn of_state(state: &str) -> Option<Self> {
        Some(match state {
            "intake" | "triaged" | "blocked" | "escalated" => Self::Triaged,
            "needs_design" | "design_review" => Self::NeedsDesign,
            "ready" => Self::Ready,
            "in_progress" | "changes_requested" => Self::InProgress,
            "in_review" => Self::InReview,
            "approved" | "qa" | "security_review" => Self::Approved,
            "queued" | "landing" => Self::Queued,
            "landed" | "accepted" => Self::Landed,
            "done" => Self::Done,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OrgOracleBadge {
    Pass,
    Fail,
    Unverified,
    #[default]
    None,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OrgSeatStatus {
    #[default]
    Idle,
    Working,
    Waiting,
    Parked,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OrgHolder {
    #[default]
    Agent,
    Human,
}

data! {
    /// Tokens spent, the allowance when there is one, and the price when the models have prices.
    pub struct OrgBudgetBar { pub used_tokens: u64, pub allowance_tokens: Option<u64>, pub cost_usd: Option<f64> }

    pub struct OrgBoardCard {
        pub id: String,
        pub title: String,
        #[serde(rename = "type")]
        pub kind: String,
        pub state: String,
        pub column: OrgBoardColumn,
        pub priority: String,
        pub risk: String,
        pub estimate: Option<f64>,
        pub assignee: Option<String>,
        /// The swimlane: team of the assignee, or of the owning path.
        pub team: Option<String>,
        pub epic_id: Option<String>,
        pub budget: OrgBudgetBar,
        pub oracle: OrgOracleBadge,
        pub ac_met: u32,
        pub ac_total: u32,
        /// `blocked`, `escalated` or `changes_requested`.
        pub flag: Option<String>,
        pub updated_at: i64,
    }

    pub struct OrgBoardSeat {
        pub id: String,
        pub role: String,
        pub team: Option<String>,
        pub tier: String,
        pub holder: OrgHolder,
        pub status: OrgSeatStatus,
        pub ticket_id: Option<String>,
        pub model: Option<String>,
        pub on_demand: bool,
        pub background: bool,
    }
    pub struct OrgBoardTeam { pub id: String, pub name: String, pub lead: Option<String> }
    pub struct OrgBoardEpic { pub id: String, pub title: String, pub state: String, pub budget: OrgBudgetBar, pub tickets: u32, pub done: u32 }

    pub struct OrgDecisionOption { pub id: String, pub label: String, pub consequence: Option<String> }
    pub struct OrgInboxItem {
        pub id: String,
        /// `decision`, `rfc`, `budget`, `acceptance` or `review`.
        pub kind: String,
        pub title: String,
        pub from: String,
        pub options: Option<Vec<OrgDecisionOption>>,
        pub recommendation: Option<String>,
        pub blocking: Vec<String>,
        pub deadline: Option<i64>,
        pub created_at: i64,
        /// ORG-145: for `review`, the seat a person holds and the head they review.
        pub seat: Option<String>,
        pub change_request_id: Option<String>,
        pub diff_hash: Option<String>,
    }

    pub struct OrgBoardSnapshot {
        /// `knoxchat.org.enabled`; when off, the rest is empty.
        pub enabled: bool,
        /// A workspace folder is open and the org loaded.
        pub ok: bool,
        pub error: Option<String>,
        pub preset: Option<String>,
        pub warnings: Vec<String>,
        pub paused: bool,
        pub columns: Vec<OrgBoardColumn>,
        pub teams: Vec<OrgBoardTeam>,
        pub cards: Vec<OrgBoardCard>,
        pub seats: Vec<OrgBoardSeat>,
        pub epics: Vec<OrgBoardEpic>,
        pub inbox: Vec<OrgInboxItem>,
        /// The newest event the snapshot reflects.
        pub seq: u64,
    }

    pub struct OrgTimelineEntry { pub seq: u64, pub at: i64, pub actor: String, pub kind: String, pub id: String, pub op: String, pub reason: Option<String> }

    pub struct OrgFinding { pub file: String, pub line: Option<u32>, pub severity: String, pub message: String }
    pub struct OrgReviewView { pub id: String, pub reviewer: String, pub verdict: String, pub current: bool, pub findings: Vec<OrgFinding>, pub created_at: i64 }
    pub struct OrgTestRun { pub command: String, pub passed: bool, pub duration_ms: Option<u64> }
    pub struct OrgTestReportView { pub id: String, pub seat: String, pub current: bool, pub runs: Vec<OrgTestRun>, pub new_tests: Vec<String>, pub created_at: i64 }
    pub struct OrgDiffstat { pub added: u32, pub removed: u32 }
    pub struct OrgOracleRun { pub kind: String, pub passed: bool, pub command: Option<String> }
    pub struct OrgChangeRequestView {
        pub id: String,
        pub author: String,
        pub branch: String,
        pub state: String,
        pub head_diff_hash: String,
        pub diffstat: IndexMap<String, OrgDiffstat>,
        pub oracles: Vec<OrgOracleRun>,
        /// Hash-checked and capped; `None` when missing or tampered with.
        pub patch: Option<String>,
        pub patch_truncated: Option<bool>,
    }

    pub struct OrgLedgerRow {
        pub id: String,
        pub seat: String,
        pub ticket_id: Option<String>,
        pub epic_id: Option<String>,
        pub model: String,
        pub tokens_in: u64,
        pub tokens_out: u64,
        pub cost_usd: Option<f64>,
        pub wall_ms: u64,
        pub steps: u32,
        pub oracle: Option<String>,
        pub at: i64,
    }

    pub struct OrgAcceptance { pub id: String, pub text: String, pub met: bool, pub evidence: Option<String> }
    pub struct OrgTicketView {
        pub id: String,
        pub title: String,
        #[serde(rename = "type")]
        pub kind: String,
        pub state: String,
        pub priority: String,
        pub risk: String,
        pub estimate: Option<f64>,
        pub assignee: Option<String>,
        pub reporter: String,
        pub epic_id: Option<String>,
        pub description: String,
        pub scope: Vec<String>,
        pub deps: Vec<String>,
        pub blocked_by: Option<Vec<String>>,
        pub acceptance: Vec<OrgAcceptance>,
        pub created_at: i64,
        pub updated_at: i64,
    }
    pub struct OrgHandoffView { pub id: String, pub from: String, pub to: Option<String>, pub reason: String, pub next_step: String, pub created_at: i64 }
    pub struct OrgMemoView { pub id: String, pub from: String, pub subject: String, pub body: String, pub created_at: i64 }
    pub struct OrgRound { pub n: u32, pub at: i64, pub seat: String, pub files: u32, pub passed: Option<bool>, pub attempt: Option<u32>, pub reviews: Vec<String> }
    pub struct OrgLandingView { pub change_request_id: String, pub checkpoint_id: String, pub at: i64, pub status: String, pub reason: Option<String>, pub cited: u32, pub learned: u32, pub recipe: Option<String> }
    /// ORG-194: kept rounds and the landing, oldest first.
    pub struct OrgTicketHistory { pub rounds: Vec<OrgRound>, pub landing: Option<OrgLandingView> }

    pub struct OrgTicketDetail {
        pub ticket: OrgTicketView,
        /// The states the CEO can move the ticket to now, guards checked.
        pub ceo_transitions: Vec<String>,
        pub timeline: Vec<OrgTimelineEntry>,
        pub change_request: Option<OrgChangeRequestView>,
        pub reviews: Vec<OrgReviewView>,
        pub test_reports: Vec<OrgTestReportView>,
        pub ledger: Vec<OrgLedgerRow>,
        pub handoffs: Vec<OrgHandoffView>,
        pub history: Option<OrgTicketHistory>,
        pub memos: Vec<OrgMemoView>,
    }
    /// Any other artifact: its stored row, redacted.
    pub struct OrgGenericDetail { pub artifact_kind: String, pub id: String, pub row: Value, pub timeline: Vec<OrgTimelineEntry> }

    pub struct OrgTicketDiff { pub diff: Option<String>, pub truncated: Option<bool>, pub error: Option<String> }

    pub struct OrgLesson { pub kind: String, pub text: String, pub closed: bool }
    pub struct OrgFileLanding {
        pub ticket_id: String,
        pub title: String,
        pub epic_id: Option<String>,
        pub change_request_id: String,
        pub checkpoint_id: String,
        pub at: i64,
        pub status: String,
        pub reason: Option<String>,
        pub author: Option<String>,
        pub reviewers: Vec<String>,
        pub check: Option<String>,
        pub recipe_id: Option<String>,
        pub learned: Vec<OrgLesson>,
    }
    pub struct OrgIncidentRef { pub id: String, pub severity: String, pub trigger: String }
    pub struct OrgDecisionRef { pub id: String, pub title: String, pub adr_number: Option<u32> }
    /// ORG-194: what the records say about one file.
    pub struct OrgWhyFile { pub path: String, pub owners: Vec<String>, pub landings: Vec<OrgFileLanding>, pub incidents: Vec<OrgIncidentRef>, pub decisions: Vec<OrgDecisionRef> }
    pub struct OrgWhyFileResult { pub why: Option<OrgWhyFile>, pub markdown: Option<String>, pub error: Option<String> }
    pub struct OrgTreeRestoredResult { pub off_tree: Vec<String>, pub back_on_tree: Vec<String> }

    pub struct OrgLedgerGroup {
        pub key: String,
        pub tokens_in: u64,
        pub tokens_out: u64,
        pub cost_usd: Option<f64>,
        pub wall_ms: u64,
        pub steps: u32,
        pub sessions: u32,
        pub red_oracles: u32,
    }
    pub struct OrgLedgerSummary { pub total: OrgLedgerGroup, pub by_epic: Vec<OrgLedgerGroup>, pub by_seat: Vec<OrgLedgerGroup>, pub by_model: Vec<OrgLedgerGroup>, pub recent: Vec<OrgLedgerRow> }

    /// `changed`: the artifact ids the action wrote.
    pub struct OrgActionResult { pub ok: bool, pub error: Option<String>, pub changed: Vec<String> }
    pub struct OrgEventsResult { pub events: Vec<OrgTimelineEntry>, pub seq: u64 }
    /// Pushed when the store changes; the view fetches the board again.
    pub struct OrgUpdate { pub seq: u64, pub ids: Vec<String> }

    pub struct OrgConfigTeam { pub id: String, pub name: String, pub lead: Option<String>, pub owns: Vec<String> }
    /// A seat row as org.yaml has it (`count` not expanded).
    pub struct OrgConfigSeat {
        pub id: Option<String>,
        pub charter: String,
        pub team: Option<String>,
        pub tier: Option<String>,
        pub model: Option<String>,
        pub holder: OrgHolder,
        pub sla_hours: Option<f64>,
        pub budget_tokens: Option<u64>,
        pub on_demand: bool,
        pub background: bool,
        pub count: Option<u32>,
    }
    pub struct OrgConfigCharter {
        pub name: String,
        pub description: String,
        pub role: String,
        pub tier: String,
        pub readonly: bool,
        pub authority: Vec<String>,
        pub write_scope: Option<Vec<String>>,
        pub model: Option<String>,
        pub origin: String,
        pub candidate: bool,
        pub uri: String,
        pub seats: Vec<String>,
    }
    pub struct OrgConfigFile { pub path: String, pub uri: Option<String>, pub exists: bool, pub hash: String }
    pub struct OrgHeadcount { pub seats_in_flight: u32, pub worktrees: u32, pub background: u32 }
    /// `trees`: git or checkpoint.
    pub struct OrgWorktreeConfig { pub setup: Option<String>, pub link: Vec<String>, pub link_dependencies: bool, pub trees: Option<String> }
    pub struct OrgDependencyConfig {
        pub allow_licenses: Vec<String>,
        pub deny_licenses: Vec<String>,
        pub builtin_allow: Vec<String>,
        pub builtin_deny: Vec<String>,
        pub audit_npm: bool,
        pub audit_cargo: bool,
    }
    pub struct OrgModelConfig { pub low: Vec<String>, pub mid: Vec<String>, pub top: Vec<String>, pub pins: IndexMap<String, String> }
    pub struct OrgPaths { pub roles_dir: String, pub global_roles_dir: String, pub adr_dir: String, pub state_dir: Option<String> }
    pub struct OrgConfigSnapshot {
        pub workspace: Option<String>,
        /// Why the Department cannot work in this folder.
        pub problem: Option<String>,
        pub file: OrgConfigFile,
        /// org.yaml does not validate; the Department will not run.
        pub errors: Vec<String>,
        pub warnings: Vec<String>,
        /// The preset in effect.
        pub preset: String,
        /// `preset` in org.yaml, which wins over the setting unless it is `auto`.
        pub file_preset: Option<String>,
        pub headcount: OrgHeadcount,
        pub headcount_caps: OrgHeadcount,
        pub epic_tokens: u64,
        pub worktree: OrgWorktreeConfig,
        pub risky_paths: Vec<String>,
        pub builtin_risky_paths: Vec<String>,
        pub dependencies: OrgDependencyConfig,
        pub models: OrgModelConfig,
        pub teams_from_file: bool,
        pub teams: Vec<OrgConfigTeam>,
        pub seats_from_file: bool,
        pub seats: Vec<OrgConfigSeat>,
        pub charters: Vec<OrgConfigCharter>,
        pub paths: OrgPaths,
    }
    pub struct OrgConfigResult { pub ok: bool, pub error: Option<String>, pub config: Option<OrgConfigSnapshot> }
    pub struct OrgCharterResult { pub ok: bool, pub error: Option<String>, pub config: Option<OrgConfigSnapshot>, pub uri: Option<String> }

    /// `k` of `n`.
    pub struct OrgRate { pub k: u32, pub n: u32 }
    pub struct OrgScorecardView {
        pub seat: String,
        pub role: String,
        pub tickets: u32,
        pub sessions: u32,
        pub first_pass: OrgRate,
        pub red_oracle: OrgRate,
        pub reopen: OrgRate,
        pub reverts: u32,
        pub bounces: u32,
        pub tokens: u64,
    }
    pub struct OrgRoadmapItem { pub id: String, pub title: String, pub milestone: String, pub epic_id: Option<String>, pub state: String }
    pub struct OrgRoadmapView {
        pub id: String,
        pub title: String,
        pub goal: String,
        pub start: i64,
        pub end: i64,
        pub budget_tokens: Option<u64>,
        pub spent_tokens: u64,
        pub items: Vec<OrgRoadmapItem>,
    }
    pub struct OrgInsights { pub roadmap: Option<OrgRoadmapView>, pub scorecards: Vec<OrgScorecardView> }

    /// The `knoxchat.*` settings the Department tab edits.
    pub struct OrgHostSettings { pub enabled: bool, pub preset: String, pub git_hosted: bool, pub recipe_replay: bool, pub verify_command: String }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum OrgArtifactDetail {
    Ticket(Box<OrgTicketDetail>),
    Artifact(OrgGenericDetail),
}

/// Each runs through the workflow guards as the `ceo` actor.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum OrgCeoAction {
    AnswerDecision {
        id: String,
        option_id: Option<String>,
        text: Option<String>,
    },
    Accept {
        ticket_id: String,
    },
    Reprioritise {
        ticket_id: String,
        priority: String,
    },
    Pause {
        epic_id: Option<String>,
    },
    Resume {
        epic_id: Option<String>,
    },
    /// ORG-160: continue every open epic that can move, and the ready backlog.
    #[default]
    Continue,
    Cancel {
        ticket_id: String,
        reason: Option<String>,
    },
    Transition {
        ticket_id: String,
        to: String,
        reason: Option<String>,
    },
    Comment {
        id: String,
        body: String,
    },
    ApproveRfc {
        id: String,
    },
    RejectRfc {
        id: String,
    },
    /// ORG-106: pause, abort seats, discard worktrees in flight. Needs `confirm`.
    StandDown {
        confirm: bool,
    },
    /// ORG-195: take every landing of an epic off the tree. Needs `confirm`.
    UndoEpic {
        epic_id: String,
        confirm: bool,
    },
    /// ORG-145: a review by the person who holds `seat`, bound to the head they read.
    SubmitReview {
        seat: String,
        change_request_id: String,
        diff_hash: String,
        /// `approve`, `request_changes` or `comment`.
        verdict: String,
        summary: Option<String>,
        findings: Option<Vec<OrgFinding>>,
    },
}

/// One edit of org.yaml. A path segment is a key or an index.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum OrgConfigOp {
    Set {
        path: Vec<Value>,
        value: Value,
    },
    Add {
        path: Vec<Value>,
        value: Value,
    },
    /// Back to the default or the preset.
    Unset {
        path: Vec<Value>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum OrgRunResult {
    /// L0 by rule: the UI runs a normal single-agent turn.
    FastPath {
        level: String,
        reasons: Vec<String>,
    },
    Started {
        run_id: String,
        level: String,
        reasons: Vec<String>,
    },
    Error {
        error: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum OrgRedBuildResult {
    Ignored { reason: String },
    Handled { outcome: String, incident_id: Option<String>, culprit: Option<String>, fix_ticket: Option<String>, postmortem: Option<bool> },
}

pub type OrgAuditExportResult = Result<OrgAuditExported, String>;
pub type OrgRoadmapResult = Result<String, String>;
pub type OrgSpecResult = Result<OrgSpecStarted, String>;

data! {
    pub struct OrgAuditExported { pub path: String, pub events: u64 }
    pub struct OrgSpecStarted { pub run_id: String, pub title: String, pub requirements: u32 }
}
